//! Drives tasks from their saved state: each pass does the next thing a task
//! needs, so every action is safe to repeat and an upgrade or restart picks
//! up where it left off. Passes run on a tick, whenever an agent's state
//! changes, and when a task changes.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;
use uuid::Uuid;

use super::{
    git, now, prompts, Attention, AttentionReason, ChecksStatus, Fixer, MergeMode, Phase, PrStatus,
    ReportKind, Step, StepKind, Task, TaskId, TaskPr,
};
use crate::session::{AgentState, NotificationLevel};
use crate::ws::control::{broadcast_state, ServerMessage};
use crate::AppState;

const TICK: Duration = Duration::from_secs(5);
/// How often a ready task's pull request is checked.
const PR_POLL: Duration = Duration::from_secs(30);
/// How long an agent may take to show up after its pane starts it.
const START_GRACE: Duration = Duration::from_secs(90);
/// An agent idle this long without having been seen working is waiting.
const SETTLE_GRACE: Duration = Duration::from_secs(20);
/// Seconds an agent may keep working on its last message after reporting.
const WIND_DOWN: u64 = 60;
/// Seconds GitHub may take to report a pushed commit as the pull request's head.
const HEAD_GRACE: u64 = 120;
/// Seconds checks may take to start on a new commit.
const CHECKS_GRACE: u64 = 300;

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let (wake, mut statuses) = {
            let mgr = state.read().await;
            (mgr.tasks.waker(), mgr.statuses().subscribe())
        };
        resume_interrupted(&state).await;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut runner = Runner::default();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                _ = wake.notified() => {}
                event = statuses.recv() => {
                    if let Err(broadcast::error::RecvError::Closed) = event {
                        return;
                    }
                }
            }
            runner.pass(&state).await;
        }
    });
}

/// At startup, restarts steps whose agent didn't survive: after a restart,
/// panes come back with a fresh shell, or none until a tab attaches. After
/// `btmux upgrade` agents still run, and their steps go on.
pub(super) async fn resume_interrupted(state: &AppState) {
    let tasks = state.read().await.tasks.list();
    let mut mgr = state.write().await;
    let mut killed = false;
    for task in tasks {
        let Some(step) = task.current_step() else {
            continue;
        };
        let Some(pane) = step
            .pane_id
            .filter(|_| step.launched && step.report.is_none())
        else {
            continue;
        };
        // A closed pane is the runner's to report.
        match mgr.find_pane(pane) {
            Some(found) if found.pty.foreground_program().is_none() => {}
            _ => continue,
        }
        // Only the fresh shell goes.
        let _ = mgr.kill_pane_by_id(pane);
        killed = true;
        tracing::info!(task = task.id, "restarting a step whose agent was stopped");
        mgr.tasks.update(task.id, |task| {
            if task.implementer_pane == Some(pane) {
                task.implementer_pane = None;
            }
            if let Some(step) = task.current_step_mut() {
                step.pane_id = None;
                step.launched = false;
                step.started_at = now();
                step.restarted = true;
            }
        });
    }
    if killed {
        broadcast_state(&mgr);
    }
}

/// What a pass saw of a step's agent; not saved, so a restart starts over.
struct Watch {
    since: Instant,
    seen_agent: bool,
    seen_working: bool,
    settled_since: Option<Instant>,
}

impl Watch {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            seen_agent: false,
            seen_working: false,
            settled_since: None,
        }
    }
}

#[derive(Default)]
struct Runner {
    watches: HashMap<(TaskId, usize), Watch>,
    /// When each ready task's pull request was last polled, also in Unix seconds.
    polled: HashMap<TaskId, (Instant, u64)>,
}

type Need = Option<(AttentionReason, Option<String>, Option<Uuid>)>;

impl Runner {
    async fn pass(&mut self, state: &AppState) {
        let tasks = state.read().await.tasks.list();
        self.watches.retain(|(id, index), _| {
            tasks
                .iter()
                .any(|t| t.id == *id && t.phase == Phase::Running && t.steps.len() == index + 1)
        });
        self.polled
            .retain(|id, _| tasks.iter().any(|t| t.id == *id && t.phase == Phase::Ready));
        for task in tasks {
            if task.phase.finished() || task.attention.as_ref().is_some_and(|a| a.reason.holds()) {
                continue;
            }
            if let Err(error) = self.advance(state, &task).await {
                tracing::warn!("task #{}: {error}", task.id);
                attend(
                    state,
                    task.id,
                    Some((AttentionReason::Error, Some(error), None)),
                )
                .await;
            }
        }
    }

    async fn advance(&mut self, state: &AppState, task: &Task) -> Result<(), String> {
        match task.phase {
            Phase::Setup => setup(state, task).await,
            Phase::Running => self.step(state, task).await,
            Phase::Ready => self.ready(state, task).await,
            Phase::Merged => {
                // Not forced: edits made in the worktree meanwhile wait for the user.
                clean_up(state, task, false, false).await.map_err(|error| {
                    format!(
                        "Merged, but btmux can't remove the worktree: {error}. Retry once that's \
resolved, or choose Clean up to discard the worktree's changes."
                    )
                })?;
                state.read().await.tasks.update(task.id, |task| {
                    task.phase = Phase::Done;
                    task.finished_at = Some(now());
                    task.attention = None;
                });
                Ok(())
            }
            Phase::Done | Phase::Canceled => Ok(()),
        }
    }

    async fn step(&mut self, state: &AppState, task: &Task) -> Result<(), String> {
        let index = task
            .steps
            .len()
            .checked_sub(1)
            .ok_or("The task has no steps")?;
        let step = &task.steps[index];
        if !step.launched {
            self.watches.insert((task.id, index), Watch::new());
            return launch(state, task, index).await;
        }
        if step.report.is_some() {
            let working = match step.pane_id {
                Some(pane) => state
                    .read()
                    .await
                    .agent_status(pane)
                    .is_some_and(|s| s.state == AgentState::Working),
                None => false,
            };
            // Let the agent end its turn before its pane closes.
            if working && now() < step.reported_at.unwrap_or(0) + WIND_DOWN {
                return Ok(());
            }
            self.watches.remove(&(task.id, index));
            return finish(state, task, index).await;
        }
        let need = self.observe(state, task, index).await;
        attend(state, task.id, need).await;
        Ok(())
    }

    /// Whether the step's agent waits for the user, and why.
    async fn observe(&mut self, state: &AppState, task: &Task, index: usize) -> Need {
        let pane = task.steps[index].pane_id?;
        let (exists, status) = {
            let mgr = state.read().await;
            (mgr.find_pane(pane).is_some(), mgr.agent_status(pane))
        };
        let watch = self
            .watches
            .entry((task.id, index))
            .or_insert_with(Watch::new);
        if !exists {
            return Some((
                AttentionReason::PaneClosed,
                Some("The step's pane was closed. Restart the step to start a new agent.".into()),
                None,
            ));
        }
        let Some(status) = status else {
            if watch.seen_agent || watch.since.elapsed() > START_GRACE {
                let message = if watch.seen_agent {
                    "The agent exited without reporting."
                } else {
                    "The agent isn't running."
                };
                return Some((
                    AttentionReason::AgentExited,
                    Some(message.into()),
                    Some(pane),
                ));
            }
            return None;
        };
        watch.seen_agent = true;
        let message = status.message.filter(|m| !m.trim().is_empty());
        match status.state {
            AgentState::Working | AgentState::Waiting => {
                watch.seen_working |= status.state == AgentState::Working;
                watch.settled_since = None;
                None
            }
            AgentState::Blocked => Some((
                AttentionReason::Blocked,
                message.or_else(|| Some("The agent is waiting for you.".into())),
                Some(pane),
            )),
            AgentState::Idle | AgentState::Done => {
                let since = *watch.settled_since.get_or_insert_with(Instant::now);
                (watch.seen_working || since.elapsed() > SETTLE_GRACE).then(|| {
                    (
                        AttentionReason::Question,
                        message.or_else(|| {
                            Some(
                                "The agent stopped without reporting; it may be asking something."
                                    .into(),
                            )
                        }),
                        Some(pane),
                    )
                })
            }
            AgentState::Unknown => None,
        }
    }

    async fn ready(&mut self, state: &AppState, task: &Task) -> Result<(), String> {
        let Some(pr) = &task.pr else {
            // Nothing to wait for; the user cleans up.
            return Ok(());
        };
        // A merge requested since the last poll is looked at right away.
        let requested = task.merge_requested_at.unwrap_or(0);
        if self
            .polled
            .get(&task.id)
            .is_some_and(|(at, unix)| at.elapsed() < PR_POLL && requested < *unix)
        {
            return Ok(());
        }
        self.polled.insert(task.id, (Instant::now(), now()));
        let shell = state.read().await.shell().to_owned();
        let dir = task_dir(task)?;
        // By URL, which names its repository.
        let Some(current) = git::pr_view(&shell, &dir, &pr.url, None).await? else {
            return Ok(());
        };
        let fix_limit = state.read().await.tasks_config().fix_checks;
        let judged = judge_checks(task, &current, fix_limit, now());
        if judged == Checks::Stale && matches!(current.status, PrStatus::Draft | PrStatus::Open) {
            return Ok(());
        }
        state.read().await.tasks.update(task.id, |task| {
            if task.phase == Phase::Ready {
                task.pr = Some(current.clone());
            }
        });
        match current.status {
            PrStatus::Merged => {
                let mgr = state.read().await;
                mgr.tasks.update(task.id, |task| {
                    if task.phase == Phase::Ready {
                        task.phase = Phase::Merged;
                        task.merge_requested_at = None;
                        task.attention = None;
                    }
                });
                mgr.tasks.wake();
            }
            PrStatus::Closed => {
                let message = "The pull request was closed without being merged.";
                attend(
                    state,
                    task.id,
                    Some((AttentionReason::PrClosed, Some(message.into()), None)),
                )
                .await;
            }
            PrStatus::Draft | PrStatus::Open => match judged {
                Checks::Stale | Checks::Pending => attend(state, task.id, None).await,
                Checks::Passed => {
                    attend(state, task.id, None).await;
                    // Once asked, GitHub merges when it can; nothing to repeat.
                    let auto = task.merge == MergeMode::Auto && task.merge_requested_at.is_none();
                    if auto && current.status == PrStatus::Open {
                        merge(state, task.id).await?;
                    }
                }
                Checks::Fix => {
                    let mgr = state.read().await;
                    mgr.tasks.update(task.id, fix_checks);
                    mgr.tasks.wake();
                }
                Checks::Failed(message) => {
                    // A queue drops a pull request whose checks fail.
                    state.read().await.tasks.update(task.id, |task| {
                        task.merge_requested_at = None;
                    });
                    attend(
                        state,
                        task.id,
                        Some((AttentionReason::ChecksFailed, Some(message), None)),
                    )
                    .await;
                }
            },
        }
        Ok(())
    }
}

/// What a ready task's pull request checks call for.
#[derive(Debug, PartialEq)]
enum Checks {
    /// GitHub hasn't caught up with the last push.
    Stale,
    Pending,
    Passed,
    /// The implementer tries to fix them.
    Fix,
    /// The user decides, for this reason.
    Failed(String),
}

fn judge_checks(task: &Task, pr: &TaskPr, fix_limit: u32, now: u64) -> Checks {
    let pushed = task.steps.iter().rev().find(|s| s.head.is_some());
    let pushed_at = pushed.and_then(|s| s.ended_at).unwrap_or(0);
    let pushed = pushed.and_then(|s| s.head.as_deref());
    let catching_up = pr.head.is_some() && pushed.is_some() && pr.head.as_deref() != pushed;
    if catching_up && now < pushed_at + HEAD_GRACE {
        return Checks::Stale;
    }
    match pr.checks {
        Some(ChecksStatus::Pending) => Checks::Pending,
        // Checks may not have started on a new commit yet.
        None if now < pushed_at + CHECKS_GRACE => Checks::Pending,
        None | Some(ChecksStatus::Success) => Checks::Passed,
        Some(ChecksStatus::Failure) => {
            let steps = &task.steps;
            if let [.., before, last] = steps.as_slice() {
                if last.kind == StepKind::FixChecks
                    && last.head.is_some()
                    && last.head == before.head
                {
                    let summary = last.report.as_ref().map(|r| r.summary.trim()).unwrap_or("");
                    return Checks::Failed(if summary.is_empty() {
                        "Checks failed, and the implementer changed nothing.".into()
                    } else {
                        format!("Checks failed, and the implementer changed nothing: {summary}")
                    });
                }
            }
            let fixes = steps
                .iter()
                .filter(|s| s.kind == StepKind::FixChecks)
                .count();
            if fixes >= fix_limit as usize {
                return Checks::Failed(match fixes {
                    0 => "Checks failed on the pull request.".into(),
                    1 => "Checks failed again after the implementer's fix.".into(),
                    n => format!("Checks failed again after {n} fixes by the implementer."),
                });
            }
            Checks::Fix
        }
    }
}

/// Sends a ready task back to its implementer to fix failed checks.
pub fn fix_checks(task: &mut Task) {
    if task.phase != Phase::Ready {
        return;
    }
    let step = Step::new(StepKind::FixChecks, None, task.implementer.clone());
    task.steps.push(step);
    task.phase = Phase::Running;
    task.merge_requested_at = None;
    task.attention = None;
}

/// Sets what the task waits on, notifying when that's new.
async fn attend(state: &AppState, id: TaskId, need: Need) {
    let mgr = state.read().await;
    let mut notify = None;
    mgr.tasks
        .update(id, |task| match (need, task.attention.as_mut()) {
            (None, _) => task.attention = None,
            (Some((reason, message, pane_id)), Some(current)) if current.reason == reason => {
                current.message = message;
                current.pane_id = pane_id;
            }
            (Some((reason, message, pane_id)), _) => {
                notify = Some((task.title.clone(), message.clone()));
                task.attention = Some(Attention {
                    reason,
                    message,
                    pane_id,
                    since: now(),
                });
            }
        });
    if let Some((title, message)) = notify {
        let msg = ServerMessage::Notification {
            level: NotificationLevel::Attention,
            title: format!("Task #{id} needs you: {title}"),
            body: message,
            os_client: mgr.alert_client(),
        };
        let _ = mgr.events().send(serde_json::to_string(&msg).unwrap());
    }
}

fn task_dir(task: &Task) -> Result<PathBuf, String> {
    task.worktree
        .as_deref()
        .filter(|w| Path::new(w).is_dir())
        .or(task.repo_root.as_deref())
        .map(PathBuf::from)
        .ok_or_else(|| "The task has no repository".into())
}

/// Resolves the repository, creates the branch, worktree, and window, and
/// queues the implementer. Each part is kept as it's done, so a retry
/// after a failure goes on from there.
async fn setup(state: &AppState, task: &Task) -> Result<(), String> {
    let clone_dir = crate::config::expand_home(&state.read().await.tasks_config().clone_dir);
    let root = match &task.repo_root {
        Some(root) => PathBuf::from(root),
        None => {
            let dir = if git::is_url(&task.repo) {
                git::clone(&task.repo, &clone_dir).await?
            } else {
                crate::config::expand_home(&task.repo)
            };
            git::main_worktree(&dir).await?
        }
    };
    let base = match &task.base {
        Some(base) => base.clone(),
        None => git::default_branch(&root).await?,
    };
    let (base_commit, branch) = match (&task.base_commit, &task.branch) {
        (Some(commit), Some(branch)) => (commit.clone(), branch.clone()),
        _ => {
            let start = git::start_point(&root, &base).await?;
            let commit = git::git(&root, &["rev-parse", &format!("{start}^{{commit}}")]).await?;
            let branch = git::create_branch(&root, task.id, &commit).await?;
            (commit, branch)
        }
    };
    let root_text = root.to_string_lossy().into_owned();
    let alive = state.read().await.tasks.update(task.id, |t| {
        if t.phase != Phase::Setup {
            return false;
        }
        t.repo_root = Some(root_text.clone());
        t.base = Some(base.clone());
        t.base_commit = Some(base_commit.clone());
        t.branch = Some(branch.clone());
        true
    });
    if alive != Some(true) {
        return Ok(());
    }

    // The repo's session, by name.
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "task".into());
    let (session_id, created) = {
        let mut mgr = state.write().await;
        let existing = task
            .session_id
            .filter(|id| mgr.has_session(*id))
            .or_else(|| mgr.sessions.iter().find(|s| s.name == name).map(|s| s.id));
        match existing {
            Some(id) => (id, task.created_session && Some(id) == task.session_id),
            None => {
                let id = mgr
                    .create_session_in(
                        Some(name),
                        Some(root.clone()),
                        None,
                        crate::session::Runtime::Local,
                    )
                    .await;
                broadcast_state(&mgr);
                (id, true)
            }
        }
    };
    state.read().await.tasks.update(task.id, |t| {
        t.session_id = Some(session_id);
        t.created_session = created;
    });

    let created = crate::worktree::create_in(state, session_id, &root, &branch, None, false)
        .await
        .map_err(|e| e.to_string())?;
    let window_id = {
        let mgr = state.read().await;
        window_of(&mgr, created.pane_id)
    };
    state.read().await.tasks.update(task.id, |t| {
        t.worktree = Some(created.path.clone());
        t.window_id = window_id;
        t.shell_pane = Some(created.pane_id);
        if t.phase == Phase::Setup {
            t.phase = Phase::Running;
            t.steps = vec![Step::new(StepKind::Implement, None, t.implementer.clone())];
        }
    });
    state.read().await.tasks.wake();
    Ok(())
}

fn window_of(mgr: &crate::session::manager::SessionManager, pane_id: Uuid) -> Option<Uuid> {
    mgr.sessions
        .iter()
        .flat_map(|s| &s.windows)
        .find(|w| w.panes.iter().any(|p| p.id == pane_id))
        .map(|w| w.id)
}

/// Starts the step's agent: a fix goes to the implementer still running,
/// anything else to a new pane, whose shell runs `btmux task run-agent`.
async fn launch(state: &AppState, task: &Task, index: usize) -> Result<(), String> {
    let step = &task.steps[index];
    let worktree = PathBuf::from(task.worktree.as_deref().ok_or("The task has no worktree")?);
    if step.kind.follows_up() {
        if let Some(pane) = task.implementer_pane {
            let alive = {
                let mgr = state.read().await;
                mgr.find_pane(pane).is_some() && mgr.agent_status(pane).is_some()
            };
            if alive {
                match crate::automation::send_prompt(
                    state,
                    pane,
                    &prompts::follow_up(task, step),
                    false,
                    crate::automation::DEFAULT_WAIT,
                )
                .await
                {
                    Ok(_) => {
                        mark_launched(state, task.id, index, pane, false).await;
                        return Ok(());
                    }
                    // A new implementer takes over.
                    Err(e) => tracing::warn!(task = task.id, "can't prompt the implementer: {e}"),
                }
            }
        }
    }
    // The implementer goes beside the shell, the others under the implementer.
    let (target, direction) = match (step.kind, task.implementer_pane) {
        (StepKind::Review, Some(pane)) => (Some(pane), "down"),
        _ => (task.shell_pane, "right"),
    };
    let (pane_id, command) = {
        let mut mgr = state.write().await;
        let target = target
            .filter(|pane| mgr.find_pane(*pane).is_some())
            .or_else(|| {
                let window = task.window_id?;
                mgr.sessions
                    .iter()
                    .flat_map(|s| &s.windows)
                    .find(|w| w.id == window)
                    .and_then(|w| w.panes.first())
                    .map(|p| p.id)
            })
            .ok_or("The task's window was closed")?;
        let pane_id = mgr
            .split_pane_with(
                target,
                direction,
                Some(worktree),
                false,
                crate::pane_exit::Launch::default(),
            )
            .await
            .map_err(|e| e.to_string())?
            .ok_or("Can't split the task's window")?;
        broadcast_state(&mgr);
        let pane = mgr.find_pane(pane_id).ok_or("The new pane is gone")?;
        // Leading space: kept out of shell history.
        (pane_id, format!(" {} task run-agent", pane.pty.shell_bin()))
    };
    let implementer = step.kind.by_implementer();
    mark_launched(state, task.id, index, pane_id, implementer).await;
    // Typed into the shell, so the agent gets the user's environment.
    crate::automation::send_keys(
        state,
        pane_id,
        &command,
        &["Enter"],
        Some((
            crate::config::DEFAULT_PTY_COLS,
            crate::config::DEFAULT_PTY_ROWS,
        )),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

async fn mark_launched(state: &AppState, id: TaskId, index: usize, pane: Uuid, implementer: bool) {
    state.read().await.tasks.update(id, |task| {
        if task.phase != Phase::Running || task.steps.len() != index + 1 {
            return;
        }
        if implementer {
            task.implementer_pane = Some(pane);
        }
        let step = &mut task.steps[index];
        step.pane_id = Some(pane);
        step.launched = true;
        step.started_at = now();
    });
}

fn step_label(step: &Step) -> String {
    let stage = step.stage.map(|s| s + 1).unwrap_or(1);
    match step.kind {
        StepKind::Implement => "implementation".into(),
        StepKind::Review => format!("review {stage}"),
        StepKind::Fix => format!("fixes from review {stage}"),
        StepKind::FixChecks => "fixes for failed checks".into(),
    }
}

/// The step after `finished`, or `None` when the task is ready.
fn next_step(task: &Task, finished: &Step) -> Option<Step> {
    let review = |stage: usize| {
        task.stages
            .get(stage)
            .map(|s| Step::new(StepKind::Review, Some(stage), s.reviewer.clone()))
    };
    let stage = finished.stage.unwrap_or(0);
    match finished.kind {
        StepKind::Implement => review(0),
        StepKind::Review => {
            let fixer = task.stages.get(stage).map(|s| s.fixer);
            let findings = finished
                .report
                .as_ref()
                .is_some_and(|r| r.kind == ReportKind::Findings);
            if fixer == Some(Fixer::Implementer) && findings {
                Some(Step::new(
                    StepKind::Fix,
                    Some(stage),
                    task.implementer.clone(),
                ))
            } else {
                review(stage + 1)
            }
        }
        StepKind::Fix => review(stage + 1),
        // Back to waiting for the checks.
        StepKind::FixChecks => None,
    }
}

/// `origin`'s repository on GitHub, or a GitHub host the config names.
async fn github_repo(state: &AppState, worktree: &Path) -> Option<String> {
    let hosts = state.read().await.github_config().hosts.clone();
    git::github_repo(worktree, &hosts).await
}

/// Commits and pushes what the step left, opens the draft pull request after
/// the implementation, closes a reviewer's pane, and moves on.
async fn finish(state: &AppState, task: &Task, index: usize) -> Result<(), String> {
    let step = &task.steps[index];
    let worktree = PathBuf::from(task.worktree.as_deref().ok_or("The task has no worktree")?);
    let message = format!("Task {}: {}", task.id, step_label(step));
    git::commit_leftovers(&worktree, &message).await?;
    let head = git::head(&worktree).await?;
    let branch = git::branch(&worktree).await?;
    let shell = state.read().await.shell().to_owned();
    let mut pr = task.pr.clone();
    if git::has_origin(&worktree).await {
        git::push(&worktree, &branch).await?;
        let repo = match pr {
            None => github_repo(state, &worktree).await,
            Some(_) => None,
        };
        if let Some(repo) = repo {
            let summary = task.steps[0]
                .report
                .as_ref()
                .map(|r| r.summary.as_str())
                .unwrap_or("");
            // No `#`, which GitHub would link to another issue or pull request.
            let body = format!("{summary}\n\n---\nbtmux task {}", task.id);
            let base = task.base.as_deref().ok_or("The task has no base branch")?;
            pr = Some(
                git::pr_create(&shell, &worktree, &repo, &branch, base, &task.title, &body).await?,
            );
        }
    }
    let next = next_step(task, step);
    if next.is_none() {
        if let Some(open) = pr.as_mut().filter(|pr| pr.status == PrStatus::Draft) {
            git::pr_ready(&shell, &worktree, &open.url).await?;
            open.status = PrStatus::Open;
        }
    }
    {
        let mut mgr = state.write().await;
        if let Some(window) = task.window_id {
            if task.branch.as_deref() != Some(branch.as_str()) {
                mgr.rename_window_by_id(window, branch.clone());
            }
        }
        // A reviewer is done; the implementer stays for fixes.
        if let Some(pane) = step.pane_id {
            if step.kind == StepKind::Review
                && Some(pane) != task.implementer_pane
                && mgr.find_pane(pane).is_some()
            {
                let _ = mgr.kill_pane_by_id(pane);
            }
        }
        broadcast_state(&mgr);
    }
    let mgr = state.read().await;
    mgr.tasks.update(task.id, |t| {
        if t.phase != Phase::Running || t.steps.len() != index + 1 {
            return;
        }
        t.branch = Some(branch);
        t.pr = pr;
        t.attention = None;
        let step = &mut t.steps[index];
        step.ended_at = Some(now());
        step.head = Some(head);
        match next {
            Some(next) => t.steps.push(next),
            None => t.phase = Phase::Ready,
        }
    });
    mgr.tasks.wake();
    Ok(())
}

/// Asks GitHub to merge the task's pull request at the commit last checked.
/// The task is merged once a poll sees it: GitHub may only queue it.
pub async fn merge(state: &AppState, id: TaskId) -> Result<(), String> {
    // Claimed against the current task, so a cancel can't slip in.
    let claimed = state.read().await.tasks.update(id, |task| {
        if task.phase != Phase::Ready || task.merge_in_flight {
            return None;
        }
        let pr = task
            .pr
            .clone()
            .filter(|pr| matches!(pr.status, PrStatus::Draft | PrStatus::Open))?;
        let dir = task_dir(task).ok()?;
        task.merge_in_flight = true;
        Some((pr, dir))
    });
    let (pr, dir) = claimed.flatten().ok_or("The task isn't ready to merge")?;
    let (shell, method) = {
        let mgr = state.read().await;
        (mgr.shell().to_owned(), mgr.tasks_config().merge_method)
    };
    let result = git::pr_merge(&shell, &dir, &pr.url, method, pr.head.as_deref()).await;
    let mgr = state.read().await;
    mgr.tasks.update(id, |task| {
        task.merge_in_flight = false;
        if result.is_ok() {
            task.merge_requested_at = Some(now());
            task.attention = None;
        }
    });
    mgr.tasks.wake();
    result
}

/// Stops the task's agents, removes its worktree and window (with its
/// changes only if `force`), its branch unless `keep_branch`, and its
/// session if it was made for the task and is left with nothing else.
pub async fn clean_up(
    state: &AppState,
    task: &Task,
    keep_branch: bool,
    force: bool,
) -> Result<(), String> {
    {
        // Removing the worktree refuses while a pane runs a program.
        let mut mgr = state.write().await;
        for pane in task.agent_panes() {
            if mgr.find_pane(pane).is_some() {
                let _ = mgr.kill_pane_by_id(pane);
            }
        }
        broadcast_state(&mgr);
    }
    if let Some(worktree) = task.worktree.as_deref().map(Path::new) {
        if worktree.exists() {
            crate::worktree::remove_at(state, worktree, force)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    if let (Some(root), Some(branch)) = (task.repo_root.as_deref(), task.branch.as_deref()) {
        let root = Path::new(root);
        if !keep_branch {
            if let Err(error) = git::git(root, &["branch", "-D", "--", branch]).await {
                tracing::warn!("task #{}: {error}", task.id);
            }
            let merged = task
                .pr
                .as_ref()
                .is_some_and(|pr| pr.status == PrStatus::Merged)
                || task.phase == Phase::Merged;
            if merged && git::has_origin(root).await {
                // GitHub may have deleted it already.
                let _ = git::git(root, &["push", "origin", "--delete", "--", branch]).await;
            }
        }
    }
    {
        let mut mgr = state.write().await;
        if let Some(session_id) = task.session_id.filter(|_| task.created_session) {
            let others = mgr
                .tasks
                .list()
                .iter()
                .any(|t| t.id != task.id && t.session_id == Some(session_id) && !t.cleaned_up);
            let idle = mgr
                .sessions
                .iter()
                .find(|s| s.id == session_id)
                .is_some_and(|s| {
                    s.windows.len() == 1
                        && s.windows[0].panes.len() == 1
                        && s.windows[0].panes[0].pty.foreground_program().is_none()
                });
            if !others && idle {
                mgr.kill_session(session_id);
            }
        }
        broadcast_state(&mgr);
        mgr.tasks.update(task.id, |task| task.cleaned_up = true);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use super::*;

    fn agent(cli: AgentCli) -> AgentSpec {
        AgentSpec {
            cli,
            model: None,
            effort: None,
        }
    }

    fn task_of(fixers: &[Fixer]) -> Task {
        Task {
            id: 1,
            title: "t".into(),
            body: String::new(),
            repo: "/r".into(),
            repo_root: None,
            base: None,
            base_commit: None,
            implementer: agent(AgentCli::Claude),
            stages: fixers
                .iter()
                .map(|&fixer| ReviewStage {
                    reviewer: agent(AgentCli::Codex),
                    fixer,
                })
                .collect(),
            merge: MergeMode::Manual,
            created_at: 0,
            finished_at: None,
            phase: Phase::Running,
            steps: Vec::new(),
            session_id: None,
            window_id: None,
            shell_pane: None,
            implementer_pane: None,
            worktree: None,
            branch: None,
            created_session: false,
            pr: None,
            merge_requested_at: None,
            merge_in_flight: false,
            attention: None,
            cleaned_up: false,
        }
    }

    fn reported(mut step: Step, kind: ReportKind) -> Step {
        step.report = Some(Report {
            kind,
            summary: "s".into(),
            findings: (kind == ReportKind::Findings).then(|| "f".into()),
            by_user: false,
        });
        step
    }

    #[test]
    fn steps_follow_the_stages_and_their_fixers() {
        let task = task_of(&[Fixer::Implementer, Fixer::Reviewer]);
        let implement = Step::new(StepKind::Implement, None, task.implementer.clone());
        let review = next_step(&task, &implement).unwrap();
        assert_eq!((review.kind, review.stage), (StepKind::Review, Some(0)));
        assert_eq!(review.agent.cli, AgentCli::Codex);

        // Findings go to the implementer; none skip the fix.
        let fix = next_step(&task, &reported(review.clone(), ReportKind::Findings)).unwrap();
        assert_eq!((fix.kind, fix.stage), (StepKind::Fix, Some(0)));
        assert_eq!(fix.agent.cli, AgentCli::Claude);
        let second = next_step(&task, &reported(review, ReportKind::Done)).unwrap();
        assert_eq!((second.kind, second.stage), (StepKind::Review, Some(1)));
        assert_eq!(next_step(&task, &fix).unwrap().stage, Some(1));

        // A reviewer that fixes its own findings ends its stage.
        assert!(next_step(&task, &reported(second, ReportKind::Done)).is_none());
        assert!(next_step(&task_of(&[]), &implement).is_none());
    }

    /// A ready task whose implementation was pushed as `a` at time 1000.
    fn ready_task() -> Task {
        let mut task = task_of(&[]);
        let mut implement = reported(
            Step::new(StepKind::Implement, None, task.implementer.clone()),
            ReportKind::Done,
        );
        implement.head = Some("a".into());
        implement.ended_at = Some(1000);
        task.steps.push(implement);
        task.phase = Phase::Ready;
        task
    }

    fn pr(head: &str, checks: Option<ChecksStatus>) -> TaskPr {
        TaskPr {
            number: 7,
            url: "u".into(),
            status: PrStatus::Open,
            checks,
            failed: Vec::new(),
            head: Some(head.into()),
        }
    }

    /// The task after a check fix that ended on `head`.
    fn fixed(mut task: Task, head: &str, at: u64) -> Task {
        fix_checks(&mut task);
        let step = task.steps.last_mut().unwrap();
        step.head = Some(head.into());
        step.ended_at = Some(at);
        step.report = Some(Report {
            kind: ReportKind::Done,
            summary: "The test is flaky.".into(),
            findings: None,
            by_user: false,
        });
        task.phase = Phase::Ready;
        task
    }

    #[test]
    fn failed_checks_go_back_to_the_implementer_a_few_times() {
        let failure = Some(ChecksStatus::Failure);
        let task = ready_task();
        assert_eq!(judge_checks(&task, &pr("a", failure), 3, 1010), Checks::Fix);
        assert!(matches!(
            judge_checks(&task, &pr("a", failure), 0, 1010),
            Checks::Failed(m) if m == "Checks failed on the pull request."
        ));

        let mut started = task.clone();
        fix_checks(&mut started);
        assert_eq!(started.phase, Phase::Running);
        let step = started.steps.last().unwrap();
        assert_eq!(
            (step.kind, step.agent.cli),
            (StepKind::FixChecks, AgentCli::Claude)
        );
        assert!(next_step(&started, step).is_none(), "then the checks again");

        // GitHub still shows the last head's failure right after a push.
        let once = fixed(task.clone(), "b", 2000);
        assert_eq!(
            judge_checks(&once, &pr("a", failure), 3, 2010),
            Checks::Stale
        );
        assert_eq!(judge_checks(&once, &pr("b", failure), 3, 2010), Checks::Fix);
        // Long after, a head btmux didn't push (the user's) counts.
        assert_eq!(judge_checks(&once, &pr("z", failure), 3, 9000), Checks::Fix);

        // The limit, and a fix that changed nothing, leave it to the user.
        let thrice = fixed(fixed(once.clone(), "c", 3000), "d", 4000);
        assert!(matches!(
            judge_checks(&thrice, &pr("d", failure), 3, 4010),
            Checks::Failed(m) if m.contains("after 3 fixes")
        ));
        let unchanged = fixed(once, "b", 3000);
        assert!(matches!(
            judge_checks(&unchanged, &pr("b", failure), 3, 3010),
            Checks::Failed(m) if m.ends_with("changed nothing: The test is flaky.")
        ));
    }

    #[test]
    fn checks_yet_to_start_are_waited_for() {
        // Even on a first push, CI may not have started.
        let none = pr("a", None);
        assert_eq!(judge_checks(&ready_task(), &none, 3, 1010), Checks::Pending);
        let task = fixed(ready_task(), "b", 2000);
        let none = pr("b", None);
        assert_eq!(judge_checks(&task, &none, 3, 2010), Checks::Pending);
        // Not forever: a repository may have no checks.
        assert_eq!(
            judge_checks(&task, &none, 3, 2000 + CHECKS_GRACE),
            Checks::Passed
        );
        let pending = Some(ChecksStatus::Pending);
        assert_eq!(
            judge_checks(&task, &pr("b", pending), 3, 2010),
            Checks::Pending
        );
        let success = Some(ChecksStatus::Success);
        assert_eq!(
            judge_checks(&task, &pr("b", success), 3, 2010),
            Checks::Passed
        );
    }
}
