//! Drives tasks from their saved state: each pass does the next thing a task
//! needs, so every action is safe to repeat and an upgrade or restart picks
//! up where it left off. Passes run on a tick, whenever an agent's state
//! changes, and when a task changes.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tokio::sync::broadcast;
use uuid::Uuid;

use super::{
    git, now, now_millis, prompts, Attention, AttentionReason, ChecksRound, ChecksState,
    ChecksStatus, Interface, MergeMode, ModelWindow, Phase, Placed, PrStatus, Questions, Readiness,
    ReportKind, Step, StepKind, Task, TaskId, TaskPr,
};
use crate::session::manager::SessionManager;
use crate::session::{AgentState, NotificationLevel, PaneAlert};
use crate::workspaces::{self, Cleanup};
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
/// Seconds the forge may take to report a pushed commit as the pull request's head.
const HEAD_GRACE: u64 = 120;
/// Seconds before passed checks count: more may start after a push, or once
/// the pull request isn't a draft.
const SETTLE: u64 = 60;
/// Seconds a merge request may take to show in the forge's merge queue.
const QUEUE_GRACE: u64 = 20;
/// Failed polls in a row before the user hears of it.
const POLL_FAILURES: u32 = 5;
/// Seconds checks may take to start on a new commit.
const CHECKS_GRACE: u64 = 300;
/// Conflict resolutions in a row before the user hears of it.
const RESOLUTIONS: usize = 3;

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let (wake, mut statuses, mut changes) = {
            let mgr = state.read().await;
            (
                mgr.tasks.waker(),
                mgr.statuses().subscribe(),
                mgr.tasks.changes(),
            )
        };
        resume_interrupted(&state).await;
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut runner = Runner::default();
        loop {
            let ticked = tokio::select! {
                _ = tick.tick() => true,
                _ = wake.notified() => false,
                event = statuses.recv() => {
                    if let Err(broadcast::error::RecvError::Closed) = event {
                        return;
                    }
                    false
                }
                // Changes settle blocked tasks at once; a full pass follows
                // only if any moved.
                changed = changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    if !state.read().await.tasks.settle_dependencies() {
                        continue;
                    }
                    false
                }
            };
            runner.pass(&state).await;
            // Usage arrives with every export, so it goes out on the tick.
            if ticked {
                state.read().await.tasks.flush();
            }
        }
    });
}

/// At startup, restarts steps whose agent didn't survive: after a restart,
/// panes come back with a fresh shell, or none until a tab attaches. After
/// `oodi upgrade` agents still run, and their steps go on.
pub(super) async fn resume_interrupted(state: &AppState) {
    let (tasks, stopped) = {
        let mgr = state.read().await;
        (mgr.tasks.list(), mgr.tasks.stopped_at())
    };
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
        // Only the fresh shell goes, never its workspace's own.
        let ws = task.workspace.and_then(|ws| mgr.workspaces.get(ws));
        if !super::borrowed(ws.as_ref(), pane) {
            let _ = mgr.kill_pane_by_id(pane);
        }
        killed = true;
        tracing::info!(task = task.id, "restarting a step whose agent was stopped");
        mgr.tasks.update(task.id, |task| {
            if task.implementer_pane == Some(pane) {
                task.implementer_pane = None;
            }
            if task.planner_pane == Some(pane) {
                task.planner_pane = None;
            }
            if let Some(step) = task.current_step_mut() {
                // The agent stopped with the server, if it stopped cleanly.
                step.restart_from(stopped);
            }
        });
    }
    if killed {
        broadcast_state(&mgr);
    }
}

fn typed(mgr: &SessionManager, pane: Uuid, interface: Interface) -> Option<u64> {
    let found = mgr.find_pane(pane)?;
    Some(match interface {
        Interface::Chat => mgr.chats.typed(pane),
        Interface::Tui => found.pty.input_tx.typed(),
    })
}

/// Whether the pane's agent can take a follow-up: a chat's only while its
/// host runs.
fn agent_alive(mgr: &SessionManager, task: &Task, pane: Uuid) -> bool {
    match task.interface {
        Interface::Chat => mgr
            .agent_status(pane)
            .is_some_and(|status| status.source.as_deref() == Some("chat")),
        Interface::Tui => mgr.find_pane(pane).is_some() && mgr.agent_status(pane).is_some(),
    }
}

/// What a pass saw of a step's agent; not saved, so a restart starts over.
struct Watch {
    since: Instant,
    seen_agent: bool,
    seen_working: bool,
    settled_since: Option<Instant>,
    /// What was typed in the pane once this server launched the step.
    typed: Option<u64>,
    /// Why a reminder couldn't be submitted, until the agent works again.
    unsent: Option<String>,
    blocked: bool,
}

impl Watch {
    fn new() -> Self {
        Self {
            since: Instant::now(),
            seen_agent: false,
            seen_working: false,
            settled_since: None,
            typed: None,
            unsent: None,
            blocked: false,
        }
    }
}

#[derive(Default)]
struct Runner {
    watches: HashMap<(TaskId, usize), Watch>,
    polled: HashMap<TaskId, Poll>,
    planners: crate::epics::planner::Tending,
}

/// The last poll of a ready task's pull request.
struct Poll {
    at: Instant,
    /// The merge request it knew of.
    merge_requested_at: Option<u64>,
    head: Option<String>,
    /// Unix seconds when that head was first seen.
    head_since: u64,
    /// Failed polls in a row.
    failures: u32,
    /// The task was held since, so a retry polls at once.
    held: bool,
}

type Need = Option<(AttentionReason, Option<String>, Option<Uuid>)>;

impl Runner {
    async fn pass(&mut self, state: &AppState) {
        state.read().await.tasks.settle_dependencies();
        // Before any step launches, so a dependent's prompt has the entry.
        crate::epics::log::log_finished(state).await;
        // Planners hear of finished tasks once their entries are logged.
        crate::epics::planner::tend(state, &mut self.planners).await;
        // A planner's launch grace ends, or its program exits, without a broadcast.
        crate::epics::planner::sync_running(&*state.read().await);
        let tasks = state.read().await.tasks.list_placed();
        // From the list steps launch from: a task finished since the logging
        // above is unlogged here too.
        let unlogged: HashSet<(TaskId, Option<crate::epics::EpicId>)> = tasks
            .iter()
            .filter(|t| crate::epics::log::unlogged(t))
            .map(|t| (t.id, t.epic))
            .collect();
        self.watches.retain(|(id, index), _| {
            tasks
                .iter()
                .any(|t| t.id == *id && t.phase == Phase::Running && t.steps.len() == index + 1)
        });
        self.polled
            .retain(|id, _| tasks.iter().any(|t| t.id == *id && t.phase == Phase::Ready));
        for task in tasks {
            if matches!(task.phase, Phase::Draft | Phase::Blocked) {
                continue;
            }
            // A merge the runner saw, before cleanup ends the task.
            announce(state, task.id, Announcing::Merged).await;
            // Its epic's log lacks a dependency's entry, so it waits.
            if task.epic.is_some()
                && task
                    .dependencies
                    .iter()
                    .any(|d| unlogged.contains(&(d.task, task.epic)))
            {
                continue;
            }
            if task.phase.finished() || task.attention.as_ref().is_some_and(|a| a.reason.holds()) {
                if let Some(poll) = self.polled.get_mut(&task.id) {
                    poll.held = true;
                }
                continue;
            }
            if let Err(error) = self.advance(state, &task).await {
                tracing::warn!("task #{}: {error}", task.id);
                attend(
                    state,
                    &task,
                    Some((AttentionReason::Error, Some(error), None)),
                )
                .await;
            }
        }
    }

    async fn advance(&mut self, state: &AppState, task: &Placed) -> Result<(), String> {
        match task.phase {
            Phase::Setup => setup(state, task).await,
            Phase::Running => self.step(state, task).await,
            Phase::Ready => self.ready(state, task).await,
            Phase::Merged => {
                if let (Some(root), Some(branch), Some(head)) = (
                    task.repo_root(),
                    task.branch(),
                    task.pr.as_ref().and_then(|pr| pr.head.as_deref()),
                ) {
                    if !git::holds_branch(Path::new(root), branch, head).await {
                        return Err(format!(
                            "Merged without the newest commits on {branch}, so oodi keeps it. \
Retry once they're elsewhere, or choose Clean up, which keeps the branch."
                        ));
                    }
                }
                // Not forced: edits made in the worktree meanwhile wait for the user.
                clean_up(state, task, false, false).await.map_err(|error| {
                    format!(
                        "Merged, but oodi can't remove the worktree: {error}. Retry once that's \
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
            Phase::Draft | Phase::Blocked | Phase::Done | Phase::Canceled => Ok(()),
        }
    }

    async fn step(&mut self, state: &AppState, task: &Placed) -> Result<(), String> {
        let index = task
            .steps
            .len()
            .checked_sub(1)
            .ok_or("The task has no steps")?;
        let step = &task.steps[index];
        if !step.launched
            && matches!(step.kind, StepKind::Review | StepKind::SelfReview)
            && !redraft(state, task, index).await?
        {
            return Ok(());
        }
        // Unless the user marked it done meanwhile.
        if !step.launched && step.report.is_none() {
            self.watches.insert((task.id, index), Watch::new());
            let launched = launch(state, task, index).await;
            // After launching, which types.
            let mgr = state.read().await;
            let pane = mgr.tasks.get(task.id).and_then(|t| t.steps[index].pane_id);
            if let Some(watch) = self.watches.get_mut(&(task.id, index)) {
                watch.typed = pane.and_then(|pane| typed(&mgr, pane, task.interface));
            }
            return launched;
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
        let mut need = self.observe(state, task, index).await;
        let asks = matches!(need, Some((AttentionReason::Question, ..)));
        if asks && !step.reminded && task.questions(step) == Questions::Decide {
            need = self.remind(state, task, index, need).await;
        }
        attend(state, task, need).await;
        Ok(())
    }

    /// Reminds an agent that stopped without reporting, though told to decide
    /// itself, to do so: once, after a while, as the user may have stopped it,
    /// and only if no one typed since the step launched, as that could be a
    /// draft the reminder would submit. Returns what's needed of the user.
    async fn remind(&mut self, state: &AppState, task: &Placed, index: usize, need: Need) -> Need {
        let step = &task.steps[index];
        let (Some(watch), Some(pane)) = (self.watches.get_mut(&(task.id, index)), step.pane_id)
        else {
            return need;
        };
        // Unknown after a server restart.
        let Some(before) = watch.typed else {
            return need;
        };
        let typed =
            |mgr: &SessionManager| typed(mgr, pane, task.interface).is_none_or(|now| now != before);
        if typed(&*state.read().await) {
            return need;
        }
        if watch
            .settled_since
            .is_none_or(|since| since.elapsed() < SETTLE_GRACE)
        {
            return None;
        }
        let id = task.id;
        let current = |task: &Task| {
            task.phase == Phase::Running
                && task.steps.len() == index + 1
                && task.steps[index].pane_id == Some(pane)
                && task.steps[index].report.is_none()
        };
        let refuse = |mgr: &SessionManager| {
            if !mgr.tasks.get(id).is_some_and(|task| current(&task)) {
                Some("the step has ended")
            } else if typed(mgr) {
                Some("someone is typing in the pane")
            } else {
                None
            }
        };
        let prompt = prompts::nudge(task, step);
        let sent = crate::automation::send_prompt_unless(state, pane, &prompt, &refuse).await;
        let mgr = state.read().await;
        let Err(error) = sent else {
            // Its next turn counts, not the one it ended.
            watch.seen_working = false;
            watch.settled_since = None;
            mgr.tasks.update(id, |task| {
                if current(task) {
                    task.steps[index].reminded = true;
                }
            });
            return None;
        };
        if !mgr.tasks.get(id).is_some_and(|t| current(&t)) {
            return None;
        }
        let error = error.to_string();
        if !error.contains("pasted but not submitted") {
            // Tried again, unless the next pass sees why.
            tracing::debug!("task #{id}: can't remind its agent: {error}");
            return need;
        }
        tracing::warn!("task #{id}: can't remind its agent: {error}");
        let message = format!(
            "The agent stopped without reporting, and oodi couldn't remind it: {error}. Clear \
its input with Ctrl+U in the pane, or submit it."
        );
        watch.unsent = Some(message.clone());
        Some((AttentionReason::Question, Some(message), Some(pane)))
    }

    /// Whether the step's agent waits for the user, and why.
    async fn observe(&mut self, state: &AppState, task: &Task, index: usize) -> Need {
        let pane = task.steps[index].pane_id?;
        let (exists, status, failure) = {
            let mgr = state.read().await;
            let chat = task.interface == Interface::Chat;
            let status = mgr
                .agent_status(pane)
                .filter(|status| !chat || status.source.as_deref() == Some("chat"));
            let failure = mgr.agent_failure(pane).or_else(|| {
                if chat && status.is_none() {
                    let turn = mgr.chats.state(pane)?.last_turn?;
                    use crate::chat::event::TurnEnd;
                    if matches!(turn.reason, TurnEnd::Error | TurnEnd::Limit) {
                        return turn.message.or_else(|| Some("The turn failed".into()));
                    }
                }
                None
            });
            (mgr.find_pane(pane).is_some(), status, failure)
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
            if let Some(failure) = failure.filter(|_| !task.steps[index].dismissed) {
                return Some((AttentionReason::AgentError, Some(failure), Some(pane)));
            }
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
        let blocked = status.state == AgentState::Blocked;
        if watch.blocked && !blocked {
            // The dialog took what was typed.
            if let Some(pane) = state.read().await.find_pane(pane) {
                pane.pty.input_tx.clear_draft();
            }
        }
        watch.blocked = blocked;
        let message = status.message.filter(|m| !m.trim().is_empty());
        match status.state {
            AgentState::Working | AgentState::Waiting => {
                watch.seen_working |= status.state == AgentState::Working;
                watch.settled_since = None;
                watch.unsent = None;
                if status.state == AgentState::Working {
                    // Its next stop asks again. Checked on the task itself, as
                    // the user may have dismissed it since `task` was read.
                    state.read().await.tasks.update(task.id, |task| {
                        if let Some(step) = task.steps.get_mut(index) {
                            step.dismissed = false;
                        }
                    });
                }
                None
            }
            AgentState::Blocked => Some((
                AttentionReason::Blocked,
                message.or_else(|| Some("The agent is waiting for you.".into())),
                Some(pane),
            )),
            AgentState::Idle | AgentState::Done => {
                let since = *watch.settled_since.get_or_insert_with(Instant::now);
                if task.steps[index].dismissed {
                    return None;
                }
                let settled = watch.seen_working || since.elapsed() > SETTLE_GRACE;
                if let Some(failure) = failure.filter(|_| settled) {
                    // Not reminded: the next turn would likely fail too.
                    let stop = if failure.ends_with(['.', '!', '?', '…']) {
                        ""
                    } else {
                        "."
                    };
                    let mut text = format!("The agent stopped on an error: {failure}{stop}");
                    if let Some(message) = message {
                        let detail = message.strip_prefix("Error: ").unwrap_or(&message);
                        if !detail.eq_ignore_ascii_case(&failure) {
                            text.push(' ');
                            text.push_str(&message);
                        }
                    }
                    return Some((AttentionReason::AgentError, Some(text), Some(pane)));
                }
                settled.then(|| {
                    (
                        AttentionReason::Question,
                        watch.unsent.clone().or(message).or_else(|| {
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

    async fn ready(&mut self, state: &AppState, task: &Placed) -> Result<(), String> {
        let Some(pr) = &task.pr else {
            // Nothing to wait for; the user cleans up.
            return Ok(());
        };
        // A merge requested since the last poll is looked at right away.
        let requested = task.merge_requested_at;
        let last = self.polled.get(&task.id);
        if last.is_some_and(|last| {
            last.at.elapsed() < PR_POLL
                && !last.held
                && (requested.is_none() || requested == last.merge_requested_at)
        }) {
            return Ok(());
        }
        let (head, head_since, failures) = match last {
            Some(last) => (last.head.clone(), last.head_since, last.failures),
            None => (None, now(), 0),
        };
        self.polled.insert(
            task.id,
            Poll {
                at: Instant::now(),
                merge_requested_at: requested,
                head: head.clone(),
                head_since,
                failures: failures + 1,
                held: false,
            },
        );
        let shell = state.read().await.shell().to_owned();
        let dir = task.dir()?;
        // By URL, which names its repository.
        let current = match git::pr_view(&shell, &dir, pr.forge, &pr.url).await {
            Ok(current) => current,
            Err(error) => {
                // Such as waking without a network: polled again, and cleared then.
                tracing::warn!("task #{}: {error}", task.id);
                if failures + 1 >= POLL_FAILURES {
                    unreachable(state, task, error).await;
                }
                return Ok(());
            }
        };
        let Some(current) = current else {
            // Deleted, moved, or hidden from the CLI's login; or a hiccup,
            // so counted as a failed poll.
            tracing::warn!("task #{}: no pull request at {}", task.id, pr.url);
            if failures + 1 >= POLL_FAILURES {
                let error = format!(
                    "{} has no pull request at {}: it may have been deleted or moved, or the \
forge CLI's login can't see it. oodi keeps checking.",
                    pr.forge.name(),
                    pr.url
                );
                unreachable(state, task, error).await;
            }
            return Ok(());
        };
        let mut seen_since = head_since;
        if let Some(poll) = self.polled.get_mut(&task.id) {
            poll.failures = 0;
            if current.head != head {
                seen_since = now();
                poll.head = current.head.clone();
                poll.head_since = seen_since;
            }
        }
        let fix_limit = state.read().await.tasks_config().fix_checks;
        let judged = judge_checks(task, &current, seen_since, fix_limit, now());
        if judged == Checks::Stale && matches!(current.status, PrStatus::Draft | PrStatus::Open) {
            state.read().await.tasks.update(task.id, |task| {
                record_checks(task, &current, &judged, now());
            });
            attend(state, task, None).await;
            return Ok(());
        }
        state.read().await.tasks.update(task.id, |task| {
            if task.phase == Phase::Ready {
                let at = now();
                task.pr = Some(current.clone());
                record_checks(task, &current, &judged, at);
                if current.status == PrStatus::Merged {
                    task.end_checks();
                    task.phase = Phase::Merged;
                    // The request stays, so the timeline can place the merge queue.
                    task.merge_duration = task
                        .merge_requested_at
                        .map(|start| at.saturating_sub(start));
                    task.attention = None;
                }
            }
        });
        let open = matches!(current.status, PrStatus::Draft | PrStatus::Open);
        let seen = Placed {
            task: Task {
                pr: Some(current.clone()),
                ..task.task.clone()
            },
            workspace: task.workspace.clone(),
        };
        // Before checks, which may not run on a pull request that conflicts.
        if open && current.conflicts {
            if let Err(error) = disarm(state, &seen).await {
                unreachable(state, task, error).await;
                return Ok(());
            }
            conflicted(state, &seen).await;
            return Ok(());
        }
        if open && matches!(judged, Checks::Fix | Checks::Failed(_)) {
            if let Err(error) = disarm(state, &seen).await {
                unreachable(state, task, error).await;
                return Ok(());
            }
        }
        let waited = requested.is_some_and(|at| now() >= at + QUEUE_GRACE);
        if open
            && waited
            && !current.auto_merge
            && matches!(judged, Checks::Pending | Checks::Passed)
            && matches!(
                git::pr_queued(&shell, &dir, pr.forge, &pr.url).await,
                Ok(Some(false))
            )
        {
            // Not one oodi took back meanwhile, or is taking back.
            let owned = state.read().await.tasks.update(task.id, |task| {
                let owned = task.merge_requested_at == requested && !task.merge_in_flight;
                if owned {
                    // Neither queued nor set to merge automatically.
                    task.merge_requested_at = None;
                    task.merge_armed = false;
                }
                owned
            });
            if owned != Some(true) {
                return Ok(());
            }
            return Err(format!(
                "{} dropped the merge oodi asked for, such as after its merge queue's \
checks failed. Retry, or merge again, once that's resolved.",
                pr.forge.name()
            ));
        }
        match current.status {
            PrStatus::Merged => {
                state.read().await.tasks.wake();
            }
            PrStatus::Closed => {
                let message = "The pull request was closed without being merged.";
                attend(
                    state,
                    task,
                    Some((AttentionReason::PrClosed, Some(message.into()), None)),
                )
                .await;
            }
            PrStatus::Draft | PrStatus::Open => match judged {
                Checks::Stale | Checks::Pending => attend(state, task, None).await,
                Checks::Passed => {
                    attend(state, task, None).await;
                    // Once asked, the forge merges when it can; nothing to repeat.
                    let auto = task.merge == MergeMode::Auto && task.merge_requested_at.is_none();
                    if auto && current.status == PrStatus::Open {
                        // Not if the user acted meanwhile.
                        merge(state, task.id, true).await?;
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
                        task,
                        Some((AttentionReason::ChecksFailed, Some(message), None)),
                    )
                    .await;
                }
            },
        }
        // Only once a poll confirmed the head, not from state saved before a restart.
        announce(state, task.id, Announcing::Ready).await;
        Ok(())
    }
}

/// What a ready task's pull request checks call for.
#[derive(Debug, PartialEq)]
enum Checks {
    /// The forge hasn't caught up with the last push.
    Stale,
    Pending,
    Passed,
    /// The implementer tries to fix them.
    Fix,
    /// The user decides, for this reason.
    Failed(String),
}

/// Records where the round of checks since the last step stands, starting
/// one when the task has just become ready.
fn record_checks(task: &mut Task, pr: &TaskPr, judged: &Checks, at: u64) {
    if task.phase != Phase::Ready {
        return;
    }
    let open = matches!(pr.status, PrStatus::Draft | PrStatus::Open);
    let stale = open && *judged == Checks::Stale;
    let head = if stale {
        task.steps.iter().rev().find_map(|step| step.head.clone())
    } else {
        pr.head.clone()
    };
    let after = task.steps.len();
    let new_head = task
        .current_round()
        .and_then(|round| round.head.as_ref())
        .zip(head.as_ref())
        .is_some_and(|(last, current)| last != current);
    if new_head {
        task.end_checks();
    }
    if new_head || task.current_round().is_none() {
        task.check_rounds.push(ChecksRound {
            after,
            head: None,
            started_at: at,
            ended_at: None,
            state: ChecksState::Waiting,
            done: 0,
            total: 0,
            failed: Vec::new(),
        });
    }
    let Some(round) = task.check_rounds.last_mut() else {
        return;
    };
    let state = if open && !pr.conflicts {
        match judged {
            Checks::Stale => ChecksState::Waiting,
            Checks::Pending if pr.checks.is_none() => ChecksState::Waiting,
            Checks::Pending => ChecksState::Running,
            Checks::Passed => ChecksState::Passed,
            Checks::Fix | Checks::Failed(_) => ChecksState::Failed,
        }
    } else {
        // A conflict or an ended PR can stop checks. Record any actual result.
        match pr.checks.filter(|_| !stale) {
            Some(ChecksStatus::Success) => ChecksState::Passed,
            Some(ChecksStatus::Failure) => ChecksState::Failed,
            None if pr.status == PrStatus::Merged => ChecksState::Passed,
            _ => ChecksState::Stopped,
        }
    };
    round.head = head;
    if stale {
        // What GitHub reports is for an older commit.
        round.done = 0;
        round.total = 0;
        round.failed.clear();
    } else {
        round.done = pr.checks_done;
        round.total = pr.checks_total;
        round.failed = pr.failed.clone();
    }
    let ends = matches!(
        state,
        ChecksState::Passed | ChecksState::Failed | ChecksState::Stopped
    );
    round.ended_at = match round.ended_at {
        Some(ended) if ends && round.state == state => Some(ended),
        _ if ends => Some(at),
        _ => None,
    };
    round.state = state;
}

/// `head_since` is when the pull request's head was first seen, as someone
/// else may have pushed it.
fn judge_checks(task: &Task, pr: &TaskPr, head_since: u64, fix_limit: u32, now: u64) -> Checks {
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
        None if now < pushed_at.max(head_since) + CHECKS_GRACE => Checks::Pending,
        // More checks may yet start.
        Some(ChecksStatus::Success) if now < pushed_at.max(head_since) + SETTLE => Checks::Pending,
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

async fn unreachable(state: &AppState, task: &Task, error: String) {
    let need = (AttentionReason::ForgeUnreachable, Some(error), None);
    attend(state, task, Some(need)).await;
}

/// Turns off the auto-merge a merge oodi asked for left on.
pub async fn disarm(state: &AppState, task: &Placed) -> Result<(), String> {
    let Some(pr) = task
        .pr
        .as_ref()
        .filter(|pr| task.merge_asked() && pr.auto_merge)
    else {
        return Ok(());
    };
    disable_auto(state, task, pr).await?;
    state.read().await.tasks.update(task.id, |task| {
        task.merge_armed = false;
        task.merge_requested_at = None;
        if let Some(pr) = task.pr.as_mut() {
            pr.auto_merge = false;
        }
    });
    Ok(())
}

/// Whether the implementer should resolve the pull request's conflicts
/// again, or why the user should.
fn judge_conflicts(task: &Placed) -> Result<(), String> {
    let base = super::prompts::pr_base(task).unwrap_or("its base");
    if let [.., before, last] = task.steps.as_slice() {
        if last.kind == StepKind::ResolveConflicts
            && last.head.is_some()
            && last.head == before.head
        {
            let summary = last.report.as_ref().map(|r| r.summary.trim()).unwrap_or("");
            let mut message = format!(
                "The pull request conflicts with {base}, and the implementer changed nothing"
            );
            if !summary.is_empty() {
                message.push_str(&format!(": {summary}"));
            }
            message.push('.');
            return Err(message);
        }
    }
    let rounds = task
        .steps
        .iter()
        .rev()
        .take_while(|s| s.kind == StepKind::ResolveConflicts)
        .count();
    if rounds >= RESOLUTIONS {
        return Err(format!(
            "The pull request still conflicts with {base} after {rounds} resolutions by the \
implementer."
        ));
    }
    Ok(())
}

/// Sends a ready task whose pull request conflicts back to its implementer,
/// or to the user once that didn't help.
async fn conflicted(state: &AppState, seen: &Placed) {
    match judge_conflicts(seen) {
        Ok(()) => {
            let mgr = state.read().await;
            mgr.tasks.update(seen.id, resolve_conflicts);
            mgr.tasks.wake();
        }
        Err(message) => {
            state.read().await.tasks.update(seen.id, |task| {
                task.merge_requested_at = None;
            });
            let need = (AttentionReason::Conflicts, Some(message), None);
            attend(state, seen, Some(need)).await;
        }
    }
}

/// Sends a ready task back to its implementer to merge its base, resolving conflicts.
pub fn resolve_conflicts(task: &mut Task) {
    if task.phase != Phase::Ready || task.merge_in_flight {
        return;
    }
    task.end_checks();
    let step = Step::new(StepKind::ResolveConflicts, None, task.implementer.clone());
    task.steps.push(step);
    task.phase = Phase::Running;
    task.merge_requested_at = None;
    task.attention = None;
}

/// Sends a ready task back to review a stage added to it.
pub fn review_again(task: &mut Task) {
    if task.phase != Phase::Ready || task.merge_in_flight {
        return;
    }
    let Some(step) = review_step(task, task.stages_started()) else {
        return;
    };
    if task.pr.is_some() {
        // A ready task saved before we tracked this likely marked its PR ready.
        task.marked_ready.get_or_insert(true);
    }
    task.end_checks();
    task.steps.push(step);
    task.phase = Phase::Running;
    task.merge_requested_at = None;
    task.attention = None;
}

/// Before a review added once the pull request was ready: turns off the
/// merge oodi requested and drafts the pull request again if oodi marked it
/// ready. Returns whether the review can proceed.
async fn redraft(state: &AppState, task: &Placed, index: usize) -> Result<bool, String> {
    let marked_ready = task.marked_ready == Some(true);
    let Some(pr) = task
        .pr
        .as_ref()
        .filter(|_| marked_ready || task.merge_asked())
    else {
        return Ok(true);
    };
    let shell = state.read().await.shell().to_owned();
    let dir = task.dir()?;
    // The last poll may predate an auto-merge.
    let mut seen = git::pr_view(&shell, &dir, pr.forge, &pr.url)
        .await?
        .ok_or("The pull request could not be found")?;
    let current = |t: &Task| t.phase == Phase::Running && t.steps.len() == index + 1;
    if matches!(seen.status, PrStatus::Merged | PrStatus::Closed) {
        let merged = seen.status == PrStatus::Merged;
        let mgr = state.read().await;
        mgr.tasks.update(task.id, |t| {
            if current(t) {
                t.pr = Some(seen);
                if merged {
                    t.phase = Phase::Merged;
                    t.attention = None;
                    t.merge_armed = false;
                }
            }
        });
        mgr.tasks.wake();
        drop(mgr);
        if !merged {
            let message = "The pull request was closed without being merged. Reopen it and retry.";
            attend(
                state,
                task,
                Some((AttentionReason::PrClosed, Some(message.into()), None)),
            )
            .await;
        }
        return Ok(false);
    }
    if task.merge_asked() {
        withdraw(state, task, &mut seen).await?;
    }
    if marked_ready && seen.status == PrStatus::Open {
        git::pr_draft(&shell, &dir, seen.forge, &seen.url).await?;
        seen.status = PrStatus::Draft;
    }
    let mgr = state.read().await;
    let prepared = mgr.tasks.update(task.id, |t| {
        if current(t) {
            t.pr = Some(seen);
            t.marked_ready = Some(false);
            t.merge_armed = false;
            return t.steps[index].report.is_some() == task.steps[index].report.is_some();
        }
        false
    });
    Ok(prepared == Some(true))
}

async fn disable_auto(state: &AppState, task: &Placed, pr: &TaskPr) -> Result<(), String> {
    let shell = state.read().await.shell().to_owned();
    git::pr_disable_auto(&shell, &task.dir()?, pr.forge, &pr.url).await
}

/// Stops the forge merging `seen`, as oodi asked it to: turns off its
/// auto-merge, else takes it out of the merge queue. Callers record it.
async fn withdraw(state: &AppState, task: &Placed, seen: &mut TaskPr) -> Result<(), String> {
    if seen.auto_merge {
        disable_auto(state, task, seen).await?;
        seen.auto_merge = false;
    } else {
        let shell = state.read().await.shell().to_owned();
        git::pr_dequeue(&shell, &task.dir()?, seen.forge, &seen.url).await?;
    }
    Ok(())
}

pub const ALREADY_MERGED: &str = "The pull request has already merged";

/// Takes back a merge oodi asked for, which the forge may still carry out,
/// for a task to be merged by hand. The caller holds its merge claim and
/// records the result.
pub async fn withdraw_merge(state: &AppState, task: &Placed) -> Result<(), String> {
    let Some(pr) = task.pr.as_ref() else {
        return Ok(());
    };
    let shell = state.read().await.shell().to_owned();
    // The last poll may predate an auto-merge.
    let mut seen = git::pr_view(&shell, &task.dir()?, pr.forge, &pr.url)
        .await?
        .ok_or("The pull request could not be found")?;
    match seen.status {
        // The poll records it.
        PrStatus::Merged => Err(ALREADY_MERGED.into()),
        // Nothing merges a closed one.
        PrStatus::Closed => Ok(()),
        PrStatus::Draft | PrStatus::Open => withdraw(state, task, &mut seen).await,
    }
}

/// Sends a ready task back to its implementer to fix failed checks.
pub fn fix_checks(task: &mut Task) {
    if task.phase != Phase::Ready || task.merge_in_flight {
        return;
    }
    task.end_checks();
    if let Some(round) = task.check_rounds.last_mut() {
        if round.after == task.steps.len() && !round.failed.is_empty() {
            round.state = ChecksState::Failed;
        }
    }
    let step = Step::new(StepKind::FixChecks, None, task.implementer.clone());
    task.steps.push(step);
    task.phase = Phase::Running;
    task.merge_requested_at = None;
    task.attention = None;
}

/// Sets what the task waits on, notifying when that's new. Does nothing once
/// the task left the phase it was `seen` in, as when the user canceled it.
async fn attend(state: &AppState, seen: &Task, need: Need) {
    let id = seen.id;
    // Returns what to notify of, or None with `notifying` false when a new
    // attention needs the write lock, so the pane is marked under the same
    // lock and a cancel can't come between.
    let record = |task: &mut Task, need: &Need, notifying: bool| -> Option<Option<_>> {
        if task.phase != seen.phase || task.steps.len() != seen.steps.len() {
            return Some(None);
        }
        // Dismissed since `seen`.
        let dismissed = |reason: AttentionReason| {
            reason.dismissible()
                && task.phase == Phase::Running
                && task.steps.last().is_some_and(|step| step.dismissed)
        };
        let need = need.clone().filter(|(reason, ..)| !dismissed(*reason));
        match (need, task.attention.as_mut()) {
            (None, _) => task.attention = None,
            (Some((reason, message, pane_id)), Some(current)) if current.reason == reason => {
                current.message = message;
                current.pane_id = pane_id;
            }
            (Some(_), _) if !notifying => return None,
            (Some((reason, message, pane_id)), _) => {
                task.attention = Some(Attention {
                    reason,
                    message: message.clone(),
                    pane_id,
                    since: now(),
                });
                return Some(Some((task.title.clone(), reason, message, pane_id)));
            }
        }
        Some(None)
    };
    // Most passes notify of nothing, so they don't hold up readers.
    let recorded = state
        .read()
        .await
        .tasks
        .update(id, |task| record(task, &need, false));
    if recorded != Some(None) {
        return;
    }
    let mut mgr = state.write().await;
    let notify = mgr
        .tasks
        .update(id, |task| record(task, &need, true))
        .flatten()
        .flatten();
    let Some((title, reason, body, pane_id)) = notify else {
        return;
    };
    let level = match reason {
        AttentionReason::AgentError => NotificationLevel::Error,
        _ => NotificationLevel::Attention,
    };
    let title = format!("Task #{id} needs you: {title}");
    // Marked like an agent's alert, so no toast shows while its pane is in
    // view; a click shows the task.
    if let Some(pane_id) = pane_id {
        let alert = PaneAlert {
            level,
            title: Some(title.clone()),
            body: body.clone(),
        };
        if crate::server::alert_pane(&mut mgr, pane_id, "TaskAttention".into(), alert, Some(id)) {
            return;
        }
    }
    let msg = ServerMessage::Notification {
        level,
        title,
        body,
        os_client: mgr.alert_client(),
        task_id: Some(id),
    };
    let _ = mgr.events().send(serde_json::to_string(&msg).unwrap());
}

/// Tells the user, once, that a task waits for them to merge it (per pull
/// request head) or that its pull request merged.
async fn announce(state: &AppState, id: TaskId, what: Announcing) {
    let due = |task: &Task| match (what, task.phase) {
        (Announcing::Ready, Phase::Ready) => {
            let head = task.pr.as_ref().and_then(|pr| pr.head.clone())?;
            // Mergeable means no merge the forge accepted, as the poll just
            // saw: `merge_armed` alone outlives a queue that dropped the pull
            // request for conflicts or failed checks, which waits on the user.
            let waits = task.merge == MergeMode::Manual
                && task.readiness() == Some(Readiness::Mergeable)
                && !task.ready_notified.contains(&head);
            waits.then_some(Some(head))
        }
        (Announcing::Merged, Phase::Merged) if !task.merged_notified => Some(None),
        _ => None,
    };
    let mgr = state.read().await;
    let announced = mgr.tasks.update(id, |task| {
        match due(task)? {
            Some(head) => task.ready_notified.push(head),
            None => task.merged_notified = true,
        }
        Some(task.title.clone())
    });
    let Some(title) = announced.flatten() else {
        return;
    };
    let (level, title) = match what {
        Announcing::Ready => (
            NotificationLevel::Attention,
            format!("Task #{id} is ready to merge: {title}"),
        ),
        Announcing::Merged => (
            NotificationLevel::Success,
            format!("Task #{id} merged: {title}"),
        ),
    };
    let msg = ServerMessage::Notification {
        level,
        title,
        body: None,
        os_client: mgr.alert_client(),
        task_id: Some(id),
    };
    let _ = mgr.events().send(serde_json::to_string(&msg).unwrap());
}

#[derive(Clone, Copy)]
enum Announcing {
    /// Ready for the user to merge, at a head not announced before.
    Ready,
    Merged,
}

/// Has the task's workspace set up, then queues its first step.
async fn setup(state: &AppState, task: &Placed) -> Result<(), String> {
    let id = task.id;
    let workspace = state.read().await.tasks.own_workspace(id)?;
    let wanted = move |mgr: &SessionManager| {
        mgr.tasks
            .get(id)
            .is_some_and(|task| task.phase == Phase::Setup)
    };
    // A task that waited for others needs their merged work.
    let fetched = !task.dependencies.is_empty();
    let branch = format!("task-{id}");
    let start = workspaces::Start::New(&branch);
    workspaces::setup(state, workspace, start, fetched, &wanted).await?;
    let mgr = state.read().await;
    let active = mgr
        .workspaces
        .get(workspace)
        .is_some_and(|w| w.phase == workspaces::WorkspacePhase::Active);
    if active {
        mgr.tasks.update(id, |t| {
            if t.phase == Phase::Setup {
                t.phase = Phase::Running;
                t.steps = vec![t.first_step()];
            }
        });
    }
    mgr.tasks.wake();
    Ok(())
}

/// Starts the step's agent: a follow-up goes to the implementer (or planner)
/// still running, anything else to a new pane, whose shell runs `oodi task
/// run-agent`.
async fn launch(state: &AppState, task: &Placed, index: usize) -> Result<(), String> {
    let step = &task.steps[index];
    let worktree = PathBuf::from(task.worktree().ok_or("The task has no worktree")?);
    // What it quotes from its epic, kept for a restart.
    let quoted = crate::epics::context::quote_for(state, task, step).await?;
    if task.follows_up(step) {
        if let Some(pane) = task.follow_up_pane(step) {
            let alive = agent_alive(&*state.read().await, task, pane);
            let replaced =
                alive && replace_unrooted(state, task, step, pane, quoted.as_ref()).await;
            if replaced && step.adopted {
                // A new agent takes it; the borrowed one's chat stays its workspace's.
                state.read().await.tasks.update(task.id, |t| {
                    if let Some(step) = t.steps.get_mut(index) {
                        step.adopted = false;
                        step.chat = None;
                    }
                });
            }
            let alive = alive && !replaced;
            let role = if step.kind.by_planner() {
                "planner"
            } else {
                "implementer"
            };
            if alive {
                let started = now_millis();
                let epic =
                    crate::epics::context::follow_up(state, task, step, quoted.as_ref()).await?;
                match crate::automation::send_prompt_unless(
                    state,
                    pane,
                    &prompts::follow_up(task, step, &epic),
                    &|mgr| {
                        // Canceled meanwhile: a borrowed agent stays, idle.
                        let current = mgr.tasks.get(task.id).is_some_and(|t| {
                            t.phase == Phase::Running && t.steps.len() == index + 1
                        });
                        if !current {
                            return Some("the step has ended");
                        }
                        // Such as a reminder that wasn't submitted.
                        crate::automation::refuse_draft(mgr, pane)
                    },
                )
                .await
                {
                    Ok(_) => {
                        let roles = Roles::default();
                        mark_launched(state, task.id, index, pane, roles, started, quoted).await;
                        let mgr = state.read().await;
                        if let Some(chat) = mgr.chats.info(pane) {
                            mgr.tasks.record_chat(pane, &chat);
                        }
                        return Ok(());
                    }
                    // Not a second implementer beside it: they'd edit the same files.
                    Err(e) if e.to_string().contains("pasted but not submitted") => {
                        return Err(format!(
                            "The {role}'s prompt: {e}. Clear its input with Ctrl+U and retry, \
or press Enter there and mark the step done once it is."
                        ));
                    }
                    Err(e) => {
                        let message = format!(
                            "Can't prompt the {role} yet: {e}. oodi tries again; close its \
pane to start a new {role}."
                        );
                        let need = (AttentionReason::Blocked, Some(message), Some(pane));
                        attend(state, task, Some(need)).await;
                        return Ok(());
                    }
                }
            }
        }
    }
    // The planner and implementer go beside the shell, reviewers under them.
    let (target, direction) = match (step.kind, task.planner_pane, task.implementer_pane) {
        (StepKind::PlanReview, Some(pane), _) | (StepKind::Review, _, Some(pane)) => {
            (Some(pane), "down")
        }
        _ => (task.shell_pane(), "right"),
    };
    let target = {
        let mgr = state.read().await;
        target
            .filter(|pane| mgr.find_pane(*pane).is_some())
            .or_else(|| {
                let window = task.window_id()?;
                mgr.sessions
                    .iter()
                    .flat_map(|s| &s.windows)
                    .find(|w| w.id == window)
                    .and_then(|w| w.panes.first())
                    .map(|p| p.id)
            })
    };
    let target = match target {
        Some(target) => target,
        None => {
            let id = task.id;
            let workspace = task.workspace.as_ref().ok_or("The task has no worktree")?;
            let running = move |mgr: &SessionManager| {
                mgr.tasks
                    .get(id)
                    .is_some_and(|task| task.phase == Phase::Running)
            };
            match workspaces::reopen_window(state, workspace.id, &running).await? {
                Some(target) => target,
                None => return Ok(()),
            }
        }
    };
    let (pane_id, command) = {
        let mut mgr = state.write().await;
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
    let roles = Roles {
        implementer: task.by_implementer(step),
        planner: step.kind.by_planner(),
    };
    if !mark_launched(state, task.id, index, pane_id, roles, now_millis(), quoted).await {
        // Canceled while the pane was made, so nothing else would close it.
        let mut mgr = state.write().await;
        let _ = mgr.kill_pane_by_id(pane_id);
        broadcast_state(&mgr);
        return Ok(());
    }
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

/// Whether a follow-up quoting `quoted` needs a new agent, as the one in
/// `pane` was started without access to that epic's folder: it joined or
/// moved since, or the agent is one the task borrowed. The old agent's pane
/// closes, unless it was borrowed, which stays, idle.
async fn replace_unrooted(
    state: &AppState,
    task: &Task,
    step: &Step,
    pane: Uuid,
    quoted: Option<&crate::epics::context::Quoted>,
) -> bool {
    let Some(quoted) = quoted else {
        return false;
    };
    if crate::epics::context::agent_epic(task, pane) == Some(quoted.epic) {
        return false;
    }
    let borrowed = step.adopted
        || task
            .steps
            .iter()
            .any(|s| s.pane_id == Some(pane) && s.adopted);
    if !borrowed {
        let mut mgr = state.write().await;
        super::close_agent_pane(state, &mut mgr, pane);
        broadcast_state(&mgr);
    }
    true
}

/// Which follow-ups a new agent's pane takes.
#[derive(Default, Clone, Copy)]
struct Roles {
    implementer: bool,
    planner: bool,
}

/// Records the step's pane, unless the task moved on meanwhile.
async fn mark_launched(
    state: &AppState,
    id: TaskId,
    index: usize,
    pane: Uuid,
    roles: Roles,
    started: u64,
    quoted: Option<crate::epics::context::Quoted>,
) -> bool {
    let marked = state.read().await.tasks.update(id, |task| {
        if task.phase != Phase::Running || task.steps.len() != index + 1 {
            return false;
        }
        if roles.implementer {
            task.implementer_pane = Some(pane);
        }
        if roles.planner {
            task.planner_pane = Some(pane);
        }
        let step = &mut task.steps[index];
        step.pane_id = Some(pane);
        step.launched = true;
        step.quoted = quoted;
        step.started_at = started / 1000;
        step.model_window = Some(ModelWindow {
            since: started,
            until: None,
        });
        true
    });
    marked == Some(true)
}

fn step_label(step: &Step) -> String {
    let stage = step.stage.map(|s| s + 1).unwrap_or(1);
    match step.kind {
        StepKind::Plan => "plan".into(),
        StepKind::PlanReview => "plan review".into(),
        StepKind::Revise => "plan revision".into(),
        StepKind::Implement => "implementation".into(),
        StepKind::Review | StepKind::SelfReview => format!("review {stage}"),
        StepKind::Fix => format!("fixes from review {stage}"),
        StepKind::FixChecks => "fixes for failed checks".into(),
        StepKind::ResolveConflicts => "conflict resolution".into(),
    }
}

/// The review of `stage`, if the task has it.
fn review_step(task: &Task, stage: usize) -> Option<Step> {
    task.stages.get(stage).map(|s| match &s.reviewer {
        Some(reviewer) => Step::new(StepKind::Review, Some(stage), reviewer.clone()),
        None => Step::new(StepKind::SelfReview, Some(stage), task.implementer.clone()),
    })
}

/// The step after `finished`, or `None` when the task is ready.
fn next_step(task: &Task, finished: &Step) -> Option<Step> {
    // The first stage that hasn't started, as stages may be added or removed.
    let pending = task
        .stages_started()
        .max(finished.stage.map_or(0, |s| s + 1));
    let review = || review_step(task, pending);
    let implement = || Step::new(StepKind::Implement, None, task.implementer.clone());
    let stage = finished.stage.unwrap_or(0);
    match finished.kind {
        StepKind::Plan => Some(match task.plan.as_ref().and_then(|p| p.review.as_ref()) {
            Some(review) => Step::new(StepKind::PlanReview, None, review.reviewer.clone()),
            None => implement(),
        }),
        StepKind::PlanReview => Some(match &task.plan {
            Some(plan) if task.reports_findings(finished) && has_findings(finished) => {
                Step::new(StepKind::Revise, None, plan.planner.clone())
            }
            _ => implement(),
        }),
        StepKind::Revise => Some(implement()),
        StepKind::Review if task.reports_findings(finished) && has_findings(finished) => Some(
            Step::new(StepKind::Fix, Some(stage), task.implementer.clone()),
        ),
        // Back to waiting for the checks after those, unless a stage was added.
        StepKind::Implement
        | StepKind::Review
        | StepKind::SelfReview
        | StepKind::Fix
        | StepKind::FixChecks
        | StepKind::ResolveConflicts => review(),
    }
}

fn has_findings(step: &Step) -> bool {
    step.report
        .as_ref()
        .is_some_and(|r| r.kind == ReportKind::Findings)
}

/// `origin`'s repository on a forge's own site or a host the config names.
async fn forge_repo(state: &AppState, worktree: &Path) -> Option<crate::forge::Repo> {
    let hosts = state.read().await.forge_hosts();
    git::forge_repo(worktree, &hosts).await
}

/// Whether the reported step `index` is still the task's current one.
fn finishing(task: &Task, index: usize) -> bool {
    task.phase == Phase::Running
        && task.steps.len() == index + 1
        && task.steps[index].report.is_some()
}

/// The task's worktree and the branch it's on, which must be the task's:
/// another, such as the base, isn't the task's to commit to or push. Before
/// its pull request, which tracks the name, the agent may rename it, which
/// the workspace and window then follow.
async fn on_branch(state: &AppState, task: &Placed) -> Result<(PathBuf, String), String> {
    let worktree = PathBuf::from(task.worktree().ok_or("The task has no worktree")?);
    let branch = git::branch(&worktree).await?;
    // A workspace's branch is its task's, as promotion keeps one it checked out.
    let owned = match &task.workspace {
        Some(ws) => {
            ws.branch.as_deref() == Some(branch.as_str())
                || workspaces::owns_branch(&worktree, ws, &branch, task.pr.is_none()).await
        }
        None => false,
    };
    if !owned {
        let own = task.branch().unwrap_or("its branch");
        return Err(format!(
            "The worktree is on {branch}, not the task's branch {own}, so nothing was committed \
or pushed. Switch it back to {own}, then retry."
        ));
    }
    if task.branch() != Some(branch.as_str()) {
        let mut mgr = state.write().await;
        if let Some(ws) = &task.workspace {
            mgr.workspaces
                .update(ws.id, |w| w.branch = Some(branch.clone()));
        }
        if let Some(window) = task.window_id() {
            mgr.rename_window_by_id(window, branch.clone());
            broadcast_state(&mgr);
        }
    }
    Ok((worktree, branch))
}

/// Commits and pushes what the step left, opens the draft pull request after
/// the implementation, closes a reviewer's pane, and moves on.
async fn finish(state: &AppState, task: &Placed, index: usize) -> Result<(), String> {
    let step = &task.steps[index];
    if step.kind.plans() {
        return finish_plan(state, task, index).await;
    }
    let (worktree, branch) = on_branch(state, task).await?;
    let message = format!("Task {}: {}", task.id, step_label(step));
    git::commit_leftovers(&worktree, &message).await?;
    let head = git::head(&worktree).await?;
    let current = || async {
        let mgr = state.read().await;
        mgr.tasks
            .get(task.id)
            .is_some_and(|task| finishing(&task, index))
    };
    let shell = state.read().await.shell().to_owned();
    let mut pr = task.pr.clone();
    if git::has_origin(&worktree).await {
        if !current().await {
            return Ok(());
        }
        // The user may have merged or closed it meanwhile; pushing would
        // bring back its branch.
        if let Some(known) = &pr {
            if let Some(seen) = git::pr_view(&shell, &worktree, known.forge, &known.url).await? {
                pr = Some(seen);
            }
        }
        match pr.as_ref().map(|pr| pr.status) {
            Some(PrStatus::Merged) => {
                let mgr = state.read().await;
                mgr.tasks.update(task.id, |t| {
                    if finishing(t, index) {
                        t.pr = pr;
                        t.phase = Phase::Merged;
                        t.attention = None;
                        t.steps[index].ended_at = Some(now());
                    }
                });
                mgr.tasks.wake();
                return Ok(());
            }
            Some(PrStatus::Closed) => {
                let message = "The pull request was closed without being merged. Reopen it and \
retry, or cancel the task.";
                let need = (AttentionReason::PrClosed, Some(message.into()), None);
                attend(state, task, Some(need)).await;
                return Ok(());
            }
            _ => {}
        }
        git::push(&worktree, &branch).await?;
        let repo = match pr {
            None => forge_repo(state, &worktree).await,
            Some(_) => None,
        };
        if let Some(repo) = repo {
            if !current().await {
                return Ok(());
            }
            let summary = task
                .steps
                .iter()
                .find(|s| s.kind == StepKind::Implement)
                .and_then(|s| s.report.as_ref())
                .map(|r| r.summary.as_str())
                .unwrap_or("");
            // No `#`, which forges would link to another issue or pull request.
            let body = format!("{summary}\n\n---\noodi task {}", task.id);
            let base = task.base().ok_or("The task has no base branch")?;
            pr = Some(
                git::pr_create(&shell, &worktree, &repo, &branch, base, &task.title, &body).await?,
            );
            // Kept even if the task was canceled meanwhile.
            let mgr = state.read().await;
            mgr.tasks.update(task.id, |t| t.pr = pr.clone());
        }
    }
    let next = next_step(task, step);
    if next.is_none() {
        if let Some(open) = pr.as_mut().filter(|pr| pr.status == PrStatus::Draft) {
            let mgr = state.read().await;
            let preparing = mgr.tasks.update(task.id, |t| {
                if !finishing(t, index) || t.stages != task.stages {
                    return false;
                }
                // Saved before the remote change so a restart can undo it.
                t.marked_ready = Some(true);
                true
            });
            if preparing != Some(true) {
                mgr.tasks.wake();
                return Ok(());
            }
            drop(mgr);
            git::pr_ready(&shell, &worktree, open.forge, &open.url).await?;
            open.status = PrStatus::Open;
        }
    }
    // The lock keeps a cancel or restart from coming between.
    let mut mgr = state.write().await;
    let moved_on = mgr.tasks.update(task.id, |t| {
        if !finishing(t, index) {
            return false;
        }
        // Stages changed meanwhile: the next pass finishes with them.
        if t.stages != task.stages {
            return false;
        }
        t.pr = pr;
        t.attention = None;
        let step = &mut t.steps[index];
        step.ended_at = Some(now());
        step.head = Some(head);
        match next {
            Some(next) => t.steps.push(next),
            None => t.phase = Phase::Ready,
        }
        true
    });
    if moved_on != Some(true) {
        mgr.tasks.wake();
        return Ok(());
    }
    // A reviewer is done; the implementer stays for fixes.
    if let Some(pane) = step.pane_id {
        if step.kind == StepKind::Review
            && Some(pane) != task.implementer_pane
            && !task.borrowed(pane)
            && mgr.find_pane(pane).is_some()
        {
            super::close_agent_pane(state, &mut mgr, pane);
            broadcast_state(&mgr);
        }
    }
    mgr.tasks.wake();
    Ok(())
}

/// Moves on from a planning step, which leaves nothing to commit, but for
/// the first of a promoted task, which commits its workspace's changes. A
/// plan reviewer's pane closes, as does the planner's once the
/// implementation is next, unless it implements or is its workspace's own.
async fn finish_plan(state: &AppState, task: &Placed, index: usize) -> Result<(), String> {
    let step = &task.steps[index];
    let next = next_step(task, step).ok_or("Planning has no next step")?;
    if task.promoted && index == 0 {
        let (worktree, _) = on_branch(state, task).await?;
        let ws = task.workspace.as_ref().map_or(0, |ws| ws.id);
        git::commit_leftovers(&worktree, &format!("Task {}: work from W{ws}", task.id)).await?;
    }
    let mut close = Vec::new();
    if step.kind == StepKind::PlanReview {
        close.extend(step.pane_id);
    }
    if next.kind == StepKind::Implement && !task.planner_implements {
        close.extend(task.planner_pane);
    }
    close.retain(|pane| Some(*pane) != task.implementer_pane && !task.borrowed(*pane));
    let mut mgr = state.write().await;
    let moved_on = mgr.tasks.update(task.id, |t| {
        if !finishing(t, index) {
            return false;
        }
        t.attention = None;
        t.steps[index].ended_at = Some(now());
        t.steps.push(next);
        true
    });
    if moved_on != Some(true) {
        return Ok(());
    }
    let mut closed = false;
    for pane in close {
        if mgr.find_pane(pane).is_some() {
            super::close_agent_pane(state, &mut mgr, pane);
            closed = true;
        }
    }
    if closed {
        broadcast_state(&mgr);
    }
    mgr.tasks.wake();
    Ok(())
}

/// Asks the forge to merge the task's pull request at the commit last checked.
/// The task is merged once a poll sees it: the forge may only queue it.
/// Returns whether the task was ready to merge. `auto` is the runner's merge,
/// which the task must still want.
pub async fn merge(state: &AppState, id: TaskId, auto: bool) -> Result<bool, String> {
    let Some(dir) = state
        .read()
        .await
        .tasks
        .placed(id)
        .and_then(|task| task.dir().ok())
    else {
        return Ok(false);
    };
    // Claimed against the current task, so a cancel can't slip in.
    let claimed = state.read().await.tasks.update(id, |task| {
        if task.phase != Phase::Ready || task.merge_in_flight {
            return None;
        }
        if auto && (task.merge != MergeMode::Auto || task.merge_requested_at.is_some()) {
            return None;
        }
        let pr = task
            .pr
            .clone()
            .filter(|pr| matches!(pr.status, PrStatus::Draft | PrStatus::Open))?;
        task.merge_in_flight = true;
        Some((pr, dir))
    });
    let Some((pr, dir)) = claimed.flatten() else {
        return Ok(false);
    };
    let (shell, method) = {
        let mgr = state.read().await;
        (mgr.shell().to_owned(), mgr.tasks_config().merge_method)
    };
    let result = git::pr_merge(&shell, &dir, pr.forge, &pr.url, method, pr.head.as_deref()).await;
    // The forge may find conflicts, as with a base that moved on, only when asked to merge.
    let conflicts = match &result {
        Ok(()) => None,
        Err(_) => git::pr_view_mergeable(&shell, &dir, pr.forge, &pr.url)
            .await
            .ok()
            .flatten()
            .filter(|seen| seen.conflicts),
    };
    let mgr = state.read().await;
    mgr.tasks.update(id, |task| {
        task.merge_in_flight = false;
        if result.is_ok() {
            task.merge_requested_at = Some(now());
            task.merge_armed = true;
            task.attention = None;
        }
        if let Some(seen) = conflicts.clone().filter(|_| task.phase == Phase::Ready) {
            task.pr = Some(seen);
        }
    });
    let task = mgr.tasks.placed(id);
    mgr.tasks.wake();
    drop(mgr);
    if let (Some(_), Some(task)) = (conflicts, task) {
        if task.phase == Phase::Ready {
            conflicted(state, &task).await;
            return Ok(true);
        }
    }
    result.map(|()| true)
}

/// Stops the task's agents, then cleans up its workspace: removes its
/// worktree and window (with its changes only if `force`), its branch unless
/// `keep_branch`, and its session if it was made for it and is left with
/// nothing else.
pub async fn clean_up(
    state: &AppState,
    task: &Placed,
    keep_branch: bool,
    force: bool,
) -> Result<(), String> {
    // As release and promotion take it. Then still the task's: a release
    // may have come first.
    let workspaces = state.read().await.workspaces.clone();
    let _claim = match &task.workspace {
        Some(ws) => {
            let claim = workspaces
                .claim(ws.id)
                .ok_or_else(|| format!("W{} is busy", ws.id))?;
            let owner = workspaces.get(ws.id).and_then(|w| w.owner);
            if owner != Some(workspaces::Owner::Task(task.id)) {
                return Err(format!("W{} no longer belongs to the task", ws.id));
            }
            Some(claim)
        }
        None => None,
    };
    let stopping = {
        let mgr = state.read().await;
        task.agent_panes()
            .into_iter()
            .filter(|pane| super::stop_chat(&mgr, *pane))
            .collect::<Vec<_>>()
    };
    super::wait_for_chats_to_stop(state, &stopping).await;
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
    let Some(workspace) = &task.workspace else {
        return state.read().await.tasks.cleaned_up_unplaced(task.id);
    };
    let merged = task
        .pr
        .as_ref()
        .is_some_and(|pr| pr.status == PrStatus::Merged)
        || task.phase == Phase::Merged;
    let how = Cleanup {
        keep_branch,
        force,
        renamable: task.pr.is_none(),
        delete_remote: merged,
    };
    workspaces::clean_up(state, workspace.id, how).await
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
            requested_base: None,
            plan: None,
            implementer: agent(AgentCli::Claude),
            planner_implements: false,
            stages: fixers
                .iter()
                .map(|&fixer| ReviewStage {
                    reviewer: Some(agent(AgentCli::Codex)),
                    fixer,
                })
                .collect(),
            merge: MergeMode::Manual,
            planner_questions: Questions::Ask,
            implementer_questions: Questions::Ask,
            reviewer_questions: Questions::Ask,
            interface: Interface::Tui,
            permissions: Permissions::Auto,
            created_at: 0,
            finished_at: None,
            blocked: None,
            phase: Phase::Running,
            steps: Vec::new(),
            workspace: None,
            planner_pane: None,
            implementer_pane: None,
            pr: None,
            merge_requested_at: None,
            merge_duration: None,
            merge_armed: false,
            marked_ready: Some(false),
            merge_in_flight: false,
            attention: None,
            waits: Vec::new(),
            usage: None,
            check_rounds: Vec::new(),
            request: None,
            dependencies: Vec::new(),
            cancel_reason: None,
            released_workspace: None,
            promoted: false,
            epic: None,
            epic_logged: None,
            ready_notified: Vec::new(),
            merged_notified: false,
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

        // The implementer's own review has no fix step.
        let mut task = task_of(&[Fixer::Implementer, Fixer::Implementer]);
        task.stages[0].reviewer = None;
        let own = next_step(&task, &implement).unwrap();
        assert_eq!((own.kind, own.stage), (StepKind::SelfReview, Some(0)));
        assert_eq!(own.agent, task.implementer);
        assert!(own.kind.follows_up() && own.kind.by_implementer());
        let second = next_step(&task, &reported(own, ReportKind::Done)).unwrap();
        assert_eq!((second.kind, second.stage), (StepKind::Review, Some(1)));
    }

    #[test]
    fn added_stages_run_after_the_others_and_removed_ones_are_skipped() {
        let mut task = task_of(&[Fixer::Implementer]);
        let implement = reported(
            Step::new(StepKind::Implement, None, task.implementer.clone()),
            ReportKind::Done,
        );
        let review = reported(next_step(&task, &implement).unwrap(), ReportKind::Findings);
        let fix = next_step(&task, &review).unwrap();
        task.steps = vec![implement, review, fix.clone()];
        assert!(next_step(&task, &fix).is_none());

        // Added while the fix runs: it comes next.
        task.stages.push(ReviewStage {
            reviewer: Some(agent(AgentCli::Agy)),
            fixer: Fixer::Reviewer,
        });
        task.stages.push(ReviewStage {
            reviewer: None,
            fixer: Fixer::Implementer,
        });
        let added = next_step(&task, &fix).unwrap();
        assert_eq!((added.kind, added.stage), (StepKind::Review, Some(1)));
        assert_eq!(added.agent.cli, AgentCli::Agy);
        // Removed before it started: the one after it comes instead.
        task.stages.remove(1);
        let own = next_step(&task, &fix).unwrap();
        assert_eq!((own.kind, own.stage), (StepKind::SelfReview, Some(1)));

        // After fixing checks, a stage added meanwhile; else back to waiting.
        task.steps.push(reported(own, ReportKind::Done));
        let checks = Step::new(StepKind::FixChecks, None, task.implementer.clone());
        task.steps.push(checks.clone());
        assert!(next_step(&task, &checks).is_none());
        task.stages.push(ReviewStage {
            reviewer: Some(agent(AgentCli::Codex)),
            fixer: Fixer::Reviewer,
        });
        assert_eq!(next_step(&task, &checks).unwrap().stage, Some(2));
    }

    #[test]
    fn ready_tasks_go_back_to_review_an_added_stage() {
        let mut task = ready_task();
        task.merge_requested_at = Some(1);
        review_again(&mut task);
        assert_eq!(task.phase, Phase::Ready, "no stage to review");
        task.stages.push(ReviewStage {
            reviewer: Some(agent(AgentCli::Codex)),
            fixer: Fixer::Reviewer,
        });
        task.merge_in_flight = true;
        review_again(&mut task);
        assert_eq!(task.phase, Phase::Ready, "not while merging");
        task.merge_in_flight = false;
        // Checks running on the pull request stop there.
        task.check_rounds.push(ChecksRound {
            after: task.steps.len(),
            head: Some("a".into()),
            started_at: 1000,
            ended_at: None,
            state: ChecksState::Running,
            done: 0,
            total: 1,
            failed: Vec::new(),
        });
        review_again(&mut task);
        assert_eq!(task.phase, Phase::Running);
        assert_eq!(task.merge_requested_at, None);
        assert_eq!(task.check_rounds[0].state, ChecksState::Stopped);
        assert!(task.check_rounds[0].ended_at.is_some());
        let step = task.current_step().unwrap();
        assert_eq!((step.kind, step.stage), (StepKind::Review, Some(0)));
    }

    #[tokio::test]
    async fn finishing_waits_for_stages_changed_meanwhile() {
        let (parent, state, id) = repository().await;
        let seen = get(&state, id).await;
        state.read().await.tasks.update(id, |t| t.stages.clear());
        finish(&state, &seen, 0).await.unwrap();
        let task = get(&state, id).await;
        assert_eq!(task.steps.len(), 1);
        assert_eq!(task.steps[0].ended_at, None);
        finish(&state, &task, 0).await.unwrap();
        assert_eq!(get(&state, id).await.phase, Phase::Ready);
        let _ = std::fs::remove_dir_all(parent);
    }

    #[test]
    fn plans_are_reviewed_revised_and_implemented() {
        let mut task = task_of(&[Fixer::Reviewer]);
        task.plan = Some(PlanStage {
            planner: agent(AgentCli::Agy),
            review: Some(PlanReview {
                reviewer: agent(AgentCli::Codex),
                reviser: Reviser::Planner,
            }),
        });
        let plan = task.first_step();
        assert_eq!((plan.kind, plan.agent.cli), (StepKind::Plan, AgentCli::Agy));
        let review = next_step(&task, &reported(plan.clone(), ReportKind::Done)).unwrap();
        assert_eq!(
            (review.kind, review.agent.cli),
            (StepKind::PlanReview, AgentCli::Codex)
        );
        // Findings go back to the planner; none go on to the implementation.
        let revise = next_step(&task, &reported(review.clone(), ReportKind::Findings)).unwrap();
        assert_eq!(
            (revise.kind, revise.agent.cli),
            (StepKind::Revise, AgentCli::Agy)
        );
        assert!(revise.kind.follows_up() && !revise.kind.by_implementer());
        let implement = next_step(&task, &reported(revise, ReportKind::Done)).unwrap();
        assert_eq!(
            (implement.kind, implement.agent.cli),
            (StepKind::Implement, AgentCli::Claude)
        );
        let implement = next_step(&task, &reported(review, ReportKind::Done)).unwrap();
        assert_eq!(implement.kind, StepKind::Implement);
        assert_eq!(next_step(&task, &implement).unwrap().kind, StepKind::Review);

        // Without a review, the plan goes straight to the implementer.
        task.plan.as_mut().unwrap().review = None;
        let implement = next_step(&task, &reported(plan, ReportKind::Done)).unwrap();
        assert_eq!(implement.kind, StepKind::Implement);
    }

    #[tokio::test]
    async fn dependents_wait_until_the_log_entry_is_committed() {
        let scratch = crate::epics::Scratch::new();
        let mgr = super::super::tests::manager();
        mgr.epics.set_dir(scratch.path().to_path_buf());
        let state: AppState = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        let new = crate::epics::control::NewEpic {
            title: "Ship it".into(),
            body: String::new(),
            ..Default::default()
        };
        let epic = crate::epics::control::create(&state, Default::default(), new)
            .await
            .unwrap()
            .epic
            .epic
            .id;
        let (upstream, dependent, outside) = {
            let mgr = state.read().await;
            let spec = super::super::tests::spec;
            let new = || create(&mgr, spec()).unwrap();
            (new(), new(), new())
        };
        state.read().await.tasks.update(upstream, |t| {
            t.epic = Some(epic);
            t.phase = Phase::Canceled;
            t.finished_at = Some(0);
        });
        // Held, so a pass that gets past the log's wait only marks its poll.
        let held = |t: &mut Task, epic| {
            t.epic = epic;
            t.phase = Phase::Ready;
            t.dependencies = vec![Dependency {
                task: upstream,
                on_cancel: OnCancel::Unblock,
            }];
            t.attention = Some(Attention {
                reason: AttentionReason::Error,
                message: None,
                pane_id: None,
                since: 0,
            });
        };
        {
            let mgr = state.read().await;
            mgr.tasks.update(dependent, |t| held(t, Some(epic)));
            // Only a dependent in the same epic quotes its log.
            mgr.tasks.update(outside, |t| held(t, None));
        }
        let poll = || Poll {
            at: Instant::now(),
            merge_requested_at: None,
            head: None,
            head_since: 0,
            failures: 0,
            held: false,
        };
        let dir = state.read().await.epics.dir(epic).unwrap();
        let log = || std::fs::read_to_string(dir.join(crate::epics::folder::LOG)).unwrap();
        let logged = async || state.read().await.tasks.get(upstream).unwrap().epic_logged;
        // Its folder isn't a repository: nothing is marked logged.
        std::fs::rename(dir.join(".git"), dir.join("git-away")).unwrap();
        let mut runner = Runner::default();
        runner.polled.insert(dependent, poll());
        runner.polled.insert(outside, poll());
        runner.pass(&state).await;
        assert_eq!(logged().await, None);
        assert_eq!(log(), "");
        assert!(!runner.polled[&dependent].held, "the dependent went on");
        assert!(runner.polled[&outside].held);
        // Once it is again, the entry is committed, and the dependent goes on.
        std::fs::rename(dir.join("git-away"), dir.join(".git")).unwrap();
        runner.pass(&state).await;
        assert_eq!(logged().await, Some(epic));
        assert!(log().contains(&format!("#{upstream} ")), "{}", log());
        assert!(runner.polled[&dependent].held);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_implementer_started_outside_the_epic_is_replaced_for_its_fix() {
        let (parent, state, id) = repository().await;
        let scratch = crate::epics::Scratch::new();
        state
            .read()
            .await
            .epics
            .set_dir(scratch.path().to_path_buf());
        let split = async || {
            let mut mgr = state.write().await;
            let shell = get_sync(&mgr, id).shell_pane().unwrap();
            mgr.split_pane_with(
                shell,
                "right",
                None,
                false,
                crate::pane_exit::Launch::default(),
            )
            .await
            .unwrap()
            .unwrap()
        };
        let (implementer, borrowed) = (split().await, split().await);
        state.read().await.tasks.update(id, |t| {
            let step = &mut t.steps[0];
            step.pane_id = Some(implementer);
            step.launched = true;
            step.new_agent = true;
            t.implementer_pane = Some(implementer);
        });
        set_state(&state, implementer, AgentState::Idle).await;
        // The task joins an epic before its first fix.
        let new = crate::epics::control::NewEpic {
            title: "Ship it".into(),
            body: "Goal.".into(),
            ..Default::default()
        };
        let epic = crate::epics::control::create(&state, Default::default(), new)
            .await
            .unwrap()
            .epic
            .epic
            .id;
        {
            let mgr = state.read().await;
            mgr.tasks.set_epic(id, Some(epic), &mgr.epics).unwrap();
        }
        let fix = Step::new(StepKind::Fix, Some(0), agent(AgentCli::Claude));
        let task = get(&state, id).await;
        let quoted = crate::epics::context::quote_for(&state, &task, &fix)
            .await
            .unwrap();
        assert_eq!(quoted.as_ref().map(|q| q.epic), Some(epic));
        // Its agent lacks the epic's folder, so a new one takes the fix.
        assert!(replace_unrooted(&state, &task, &fix, implementer, quoted.as_ref()).await);
        assert!(state.read().await.find_pane(implementer).is_none());

        // One started with the folder takes it.
        state.read().await.tasks.update(id, |t| {
            let step = &mut t.steps[0];
            step.pane_id = Some(borrowed);
            step.quoted = quoted.clone();
        });
        let task = get(&state, id).await;
        assert!(!replace_unrooted(&state, &task, &fix, borrowed, quoted.as_ref()).await);
        // Outside an epic, any agent takes it.
        assert!(!replace_unrooted(&state, &task, &fix, borrowed, None).await);
        // A borrowed agent is left as it is.
        let mut adopted = fix.clone();
        adopted.adopted = true;
        state
            .read()
            .await
            .tasks
            .update(id, |t| t.steps[0].quoted = None);
        let task = get(&state, id).await;
        assert!(replace_unrooted(&state, &task, &adopted, borrowed, quoted.as_ref()).await);
        assert!(state.read().await.find_pane(borrowed).is_some());
        let _ = std::fs::remove_dir_all(parent);
    }

    #[tokio::test]
    async fn planning_commits_nothing_and_closes_its_panes() {
        let (parent, state, id) = repository().await;
        let worktree = parent.join("worktree");
        let (reviewer, planner) = {
            let mut mgr = state.write().await;
            let shell = get_sync(&mgr, id).shell_pane().unwrap();
            let mut split = async || {
                mgr.split_pane_with(
                    shell,
                    "right",
                    None,
                    false,
                    crate::pane_exit::Launch::default(),
                )
                .await
                .unwrap()
                .unwrap()
            };
            (split().await, split().await)
        };
        state.read().await.tasks.update(id, |t| {
            t.plan = Some(PlanStage {
                planner: agent(AgentCli::Claude),
                review: Some(PlanReview {
                    reviewer: agent(AgentCli::Codex),
                    reviser: Reviser::Reviewer,
                }),
            });
            t.planner_pane = Some(planner);
            let mut plan = reported(t.first_step(), ReportKind::Done);
            plan.pane_id = Some(planner);
            plan.ended_at = Some(1);
            let mut review = reported(
                Step::new(StepKind::PlanReview, None, agent(AgentCli::Codex)),
                ReportKind::Done,
            );
            review.pane_id = Some(reviewer);
            t.steps = vec![plan, review];
        });
        std::fs::write(worktree.join("notes.txt"), "x").unwrap();
        let before = git::head(&worktree).await.unwrap();
        finish(&state, &get(&state, id).await, 1).await.unwrap();
        assert_eq!(git::head(&worktree).await.unwrap(), before);
        let task = get(&state, id).await;
        assert!(task.steps[1].ended_at.is_some() && task.steps[1].head.is_none());
        assert_eq!(task.steps[2].kind, StepKind::Implement);
        let mgr = state.read().await;
        assert!(mgr.find_pane(reviewer).is_none() && mgr.find_pane(planner).is_none());
        drop(mgr);

        // A planner that implements keeps its pane.
        let (parent2, state, id) = repository().await;
        let planner = get(&state, id).await.shell_pane();
        state.read().await.tasks.update(id, |t| {
            t.plan = Some(PlanStage {
                planner: agent(AgentCli::Claude),
                review: None,
            });
            t.planner_implements = true;
            t.planner_pane = planner;
            t.implementer_pane = planner;
            t.steps = vec![reported(t.first_step(), ReportKind::Done)];
        });
        finish(&state, &get(&state, id).await, 0).await.unwrap();
        let task = get(&state, id).await;
        assert!(task.follows_up(&task.steps[1]));
        assert!(state.read().await.find_pane(planner.unwrap()).is_some());
        let _ = std::fs::remove_dir_all(parent);
        let _ = std::fs::remove_dir_all(parent2);
    }

    fn get_sync(mgr: &SessionManager, id: TaskId) -> Placed {
        mgr.tasks.placed(id).unwrap()
    }

    /// A task whose reviewer stopped without reporting, in a pane that takes
    /// pastes, and a runner that launched it and waited long enough.
    #[cfg(unix)]
    async fn stalled() -> (Runner, AppState, Placed, Uuid) {
        let mut mgr = crate::tasks::tests::manager();
        let session = mgr.create_session(None).await;
        let pane = mgr.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let pty = &mut mgr.find_pane_mut(pane).unwrap().pty;
        pty.ensure_spawned(80, 24).unwrap();
        pty.input_tx
            .send(b"stty -icanon; printf '\\033[?2004h'; cat\r".to_vec())
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !crate::pty::screen::capture(&pty.journal(), 0).bracketed_paste {
            assert!(Instant::now() < deadline, "the pane never took pastes");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let id = crate::tasks::create(&mgr, crate::tasks::tests::spec()).unwrap();
        mgr.tasks.update(id, |task| {
            task.phase = Phase::Running;
            task.interface = Interface::Tui;
            task.reviewer_questions = Questions::Decide;
            let mut step = Step::new(StepKind::Review, Some(0), agent(AgentCli::Claude));
            step.pane_id = Some(pane);
            step.launched = true;
            task.steps.push(step);
        });
        let task = mgr.tasks.placed(id).unwrap();
        let mut runner = Runner::default();
        let mut watch = Watch::new();
        watch.settled_since = Instant::now().checked_sub(SETTLE_GRACE);
        watch.typed = typed(&mgr, pane, Interface::Tui);
        runner.watches.insert((id, 0), watch);
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        set_state(&state, pane, AgentState::Idle).await;
        (runner, state, task, pane)
    }

    #[cfg(unix)]
    async fn set_state(state: &AppState, pane: Uuid, agent_state: AgentState) {
        let status = crate::session::AgentStatus {
            state: agent_state,
            agent: Some("claude".into()),
            ..Default::default()
        };
        state.write().await.set_agent_status(pane, status);
    }

    #[cfg(unix)]
    async fn screen(state: &AppState, pane: Uuid) -> String {
        tokio::time::sleep(Duration::from_millis(200)).await;
        let journal = state.read().await.find_pane(pane).unwrap().pty.journal();
        crate::pty::screen::capture(&journal, 500).text
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn reminds_agents_only_without_a_draft() {
        let need = || Some((AttentionReason::Question, None, None));
        let (mut runner, state, task, pane) = stalled().await;
        assert!(runner.remind(&state, &task, 0, need()).await.is_none());
        assert!(get(&state, task.id).await.steps[0].reminded);
        assert!(screen(&state, pane).await.contains("is waiting for you"));

        // What's typed may be a draft, which the reminder would submit.
        let (mut runner, state, task, pane) = stalled().await;
        crate::automation::send_keys(&state, pane, "draft", &[] as &[&str], None)
            .await
            .unwrap();
        assert!(runner.remind(&state, &task, 0, need()).await.is_some());
        assert!(!get(&state, task.id).await.steps[0].reminded);

        // Typed once the reminder is pasted: not submitted, and the user is told.
        let (mut runner, state, task, pane) = stalled().await;
        let typing = {
            let state = state.clone();
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(150)).await;
                crate::automation::send_keys(&state, pane, "draft", &[] as &[&str], None).await
            })
        };
        runner.step(&state, &task).await.unwrap();
        typing.await.unwrap().unwrap();
        // Still so on later passes, until the agent works again.
        for _ in 0..2 {
            let seen = get(&state, task.id).await;
            let message = seen.task.attention.unwrap().message.unwrap();
            assert!(message.contains("pasted but not submitted"), "{message}");
            runner.step(&state, &task).await.unwrap();
        }
        set_state(&state, pane, AgentState::Working).await;
        runner.step(&state, &task).await.unwrap();
        assert!(get(&state, task.id).await.attention.is_none());

        // Not pasted, as a dialog came up: the reminder isn't used up.
        let (mut runner, state, task, pane) = stalled().await;
        set_state(&state, pane, AgentState::Blocked).await;
        assert!(runner.remind(&state, &task, 0, need()).await.is_some());
        assert!(!get(&state, task.id).await.steps[0].reminded);
        set_state(&state, pane, AgentState::Idle).await;
        assert!(runner.remind(&state, &task, 0, need()).await.is_none());
        assert!(get(&state, task.id).await.steps[0].reminded);

        // After a restart, oodi can't tell.
        let (mut runner, state, task, _) = stalled().await;
        runner.watches.get_mut(&(task.id, 0)).unwrap().typed = None;
        assert!(runner.remind(&state, &task, 0, need()).await.is_some());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dismissed_until_the_agent_works_again() {
        let dismiss = crate::tasks::TaskAction::Dismiss;
        let (mut runner, state, task, pane) = stalled().await;
        state.read().await.tasks.update(task.id, |t| {
            t.reviewer_questions = Questions::Ask;
        });
        let task = get(&state, task.id).await;
        // Nothing to dismiss yet.
        assert!(crate::tasks::act(&state, task.id, dismiss.clone())
            .await
            .is_err());
        runner.step(&state, &task).await.unwrap();
        let seen = get(&state, task.id).await;
        assert_eq!(
            seen.task.attention.unwrap().reason,
            AttentionReason::Question
        );
        crate::tasks::act(&state, task.id, dismiss.clone())
            .await
            .unwrap();
        let seen = get(&state, task.id).await;
        assert!(seen.attention.is_none() && seen.steps[0].dismissed);
        // The wait it opened is closed.
        assert!(seen.steps[0].waits.iter().all(|w| w.until.is_some()));
        // A pass that saw it before the dismissal doesn't bring it back.
        attend(
            &state,
            &task,
            Some((AttentionReason::Question, None, Some(pane))),
        )
        .await;
        assert!(get(&state, task.id).await.attention.is_none());
        // Nor do later passes.
        for _ in 0..2 {
            runner
                .step(&state, &get(&state, task.id).await)
                .await
                .unwrap();
            assert!(get(&state, task.id).await.attention.is_none());
        }
        // Dismissed after a pass read the task, as the agent works again:
        // still cleared.
        set_state(&state, pane, AgentState::Working).await;
        runner
            .step(&state, &get(&state, task.id).await)
            .await
            .unwrap();
        set_state(&state, pane, AgentState::Idle).await;
        runner
            .step(&state, &get(&state, task.id).await)
            .await
            .unwrap();
        let stale = get(&state, task.id).await;
        assert!(stale.attention.is_some() && !stale.steps[0].dismissed);
        crate::tasks::act(&state, task.id, dismiss.clone())
            .await
            .unwrap();
        set_state(&state, pane, AgentState::Working).await;
        runner.step(&state, &stale).await.unwrap();
        assert!(!get(&state, task.id).await.steps[0].dismissed);

        // Another turn without a report asks again.
        set_state(&state, pane, AgentState::Working).await;
        runner
            .step(&state, &get(&state, task.id).await)
            .await
            .unwrap();
        assert!(!get(&state, task.id).await.steps[0].dismissed);
        set_state(&state, pane, AgentState::Idle).await;
        runner
            .step(&state, &get(&state, task.id).await)
            .await
            .unwrap();
        let seen = get(&state, task.id).await;
        assert_eq!(
            seen.task.attention.unwrap().reason,
            AttentionReason::Question
        );
    }

    /// `stalled`, with its agent in a chat whose host commands come out of
    /// the receiver.
    #[cfg(unix)]
    async fn stalled_chat() -> (
        Runner,
        AppState,
        Placed,
        Uuid,
        tokio::sync::mpsc::UnboundedReceiver<crate::chat::event::ServerToHost>,
        u64,
    ) {
        let (runner, state, task, pane) = stalled().await;
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let conn = {
            let mgr = state.read().await;
            mgr.tasks
                .update(task.id, |task| task.interface = Interface::Chat);
            let chat = crate::chat::store::PaneChat {
                id: Uuid::new_v4(),
                agent: AgentCli::Claude,
                session_id: None,
            };
            mgr.chats.attach(pane, chat, true, tx).1
        };
        let task = get(&state, task.id).await;
        (runner, state, task, pane, rx, conn)
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn chat_steps_are_reminded_with_prompts() {
        use crate::chat::event::{ChatEvent, HostCommand, SeqEvent, ServerToHost};
        let need = || Some((AttentionReason::Question, None, None));
        let (mut runner, state, task, _, mut commands, _) = stalled_chat().await;
        assert!(runner.remind(&state, &task, 0, need()).await.is_none());
        assert!(get(&state, task.id).await.steps[0].reminded);
        match commands.try_recv() {
            Ok(ServerToHost::Command {
                command: HostCommand::Prompt { text, .. },
                automated: true,
            }) => assert!(text.contains("is waiting for you"), "{text}"),
            _ => panic!("no prompt"),
        }

        // Someone wrote to it in the chat: not reminded.
        let (mut runner, state, task, pane, mut commands, conn) = stalled_chat().await;
        let message = ChatEvent::UserMessage {
            text: "a draft of mine".into(),
            images: 0,
            queued: false,
            now: false,
            automated: false,
        };
        let event = SeqEvent {
            seq: 1,
            at: 0,
            event: message,
        };
        state
            .read()
            .await
            .chats
            .host_events(pane, conn, vec![event]);
        assert!(runner.remind(&state, &task, 0, need()).await.is_some());
        assert!(commands.try_recv().is_err());

        // What's typed in its terminal is no draft of the chat's.
        let (_, state, _, pane, _, conn) = stalled_chat().await;
        crate::automation::send_keys(&state, pane, "draft", &[] as &[&str], None)
            .await
            .unwrap();
        assert!(crate::automation::refuse_draft(&*state.read().await, pane).is_none());
        state.read().await.chats.detach(pane, conn);
        assert!(crate::automation::refuse_draft(&*state.read().await, pane).is_some());

        // Its host ended: the agent exited.
        let (mut runner, state, task, pane, _, conn) = stalled_chat().await;
        state.write().await.set_host_status(
            pane,
            crate::session::AgentStatus {
                state: AgentState::Working,
                source: Some("chat".into()),
                ..Default::default()
            },
            None,
        );
        runner.observe(&state, &task, 0).await;
        state.read().await.chats.detach(pane, conn);
        assert!(runner.observe(&state, &task, 0).await.is_none());
        state.write().await.end_host(pane);
        let (reason, ..) = runner.observe(&state, &task, 0).await.unwrap();
        assert_eq!(reason, AttentionReason::AgentExited);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn steps_marked_done_get_no_reminder() {
        let need = || Some((AttentionReason::Question, None, None));
        let (mut runner, state, task, pane) = stalled().await;
        let done = || crate::tasks::TaskAction::MarkDone { summary: None };
        crate::tasks::act(&state, task.id, done()).await.unwrap();
        assert!(runner.remind(&state, &task, 0, need()).await.is_none());
        assert!(!screen(&state, pane).await.contains("is waiting for you"));

        // Marked as it's pasted: waits for the Enter, rather than leave it in the input.
        let (mut runner, state, task, pane) = stalled().await;
        let marking = {
            let (state, id) = (state.clone(), task.id);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(150)).await;
                let done = crate::tasks::TaskAction::MarkDone { summary: None };
                crate::tasks::act(&state, id, done).await
            })
        };
        assert!(runner.remind(&state, &task, 0, need()).await.is_none());
        marking.await.unwrap().unwrap();
        let mgr = state.read().await;
        assert_eq!(
            typed(&mgr, pane, Interface::Tui),
            runner.watches[&(task.id, 0)].typed,
            "left in the input"
        );
        let late = crate::tasks::report(&mgr, pane, ReportKind::Done, "Late", None, Some(1));
        assert!(late.is_err());
        assert!(
            mgr.tasks.get(task.id).unwrap().steps[0]
                .report
                .as_ref()
                .unwrap()
                .by_user
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn errored_stops_need_the_user_without_a_reminder() {
        use crate::session::agent::{AgentEvent, AgentReport};
        let (mut runner, state, task, pane) = stalled().await;
        assert_eq!(task.questions(&task.steps[0]), Questions::Decide);
        let report = |event, failure: Option<&str>| AgentReport {
            event,
            session_id: Some("s".into()),
            turn_id: None,
            tool: None,
            process: None,
            ancestors: Vec::new(),
            agent: Some("claude".into()),
            source: Some("hook".into()),
            message: Some("API Error: 529 overloaded".into()),
            failure: failure.map(str::to_owned),
        };
        {
            let mut mgr = state.write().await;
            let now = Instant::now();
            mgr.apply_agent_report(pane, report(AgentEvent::TurnStart, None), now);
            let failed = report(AgentEvent::TurnFinished, Some("overloaded"));
            mgr.apply_agent_report(pane, failed, now);
        }
        let mut events = state.read().await.events().subscribe();
        runner.step(&state, &task).await.unwrap();
        let seen = get(&state, task.id).await;
        let attention = seen.task.attention.clone().unwrap();
        assert_eq!(attention.reason, AttentionReason::AgentError);
        assert_eq!(attention.pane_id, Some(pane));
        let message = attention.message.unwrap();
        assert!(message.contains("overloaded"), "{message}");
        assert!(message.contains("529"), "{message}");
        assert!(!seen.steps[0].reminded);
        assert!(!screen(&state, pane).await.contains("is waiting for you"));
        let notification = std::iter::from_fn(|| events.try_recv().ok())
            .map(|event| serde_json::from_str::<serde_json::Value>(&event).unwrap())
            .find(|event| !matches!(event["type"].as_str(), Some("tasks" | "state")))
            .unwrap();
        assert_eq!(notification["type"], "pane_notification");
        assert_eq!(notification["pane_id"], pane.to_string());
        assert_eq!(notification["level"], "error");
        assert_eq!(
            notification["title"],
            format!("Task #{} needs you: Fix it", task.id)
        );

        // Working again: the error is past.
        state.write().await.apply_agent_report(
            pane,
            report(AgentEvent::TurnStart, None),
            Instant::now(),
        );
        assert_eq!(state.read().await.agent_failure(pane), None);
        runner.step(&state, &task).await.unwrap();
        assert!(get(&state, task.id).await.attention.is_none());

        // A message quoting the failure isn't repeated.
        {
            let mut mgr = state.write().await;
            let failed = AgentReport {
                message: Some("Error: tests failed.".into()),
                ..report(AgentEvent::TurnFinished, Some("tests failed."))
            };
            mgr.apply_agent_report(pane, failed, Instant::now());
        }
        runner.step(&state, &task).await.unwrap();
        let attention = get(&state, task.id).await.task.attention.unwrap();
        assert_eq!(
            attention.message.as_deref(),
            Some("The agent stopped on an error: tests failed.")
        );

        // Dismissed, the error doesn't come back while the agent stays stopped.
        let dismiss = crate::tasks::TaskAction::Dismiss;
        crate::tasks::act(&state, task.id, dismiss).await.unwrap();
        runner
            .step(&state, &get(&state, task.id).await)
            .await
            .unwrap();
        assert!(get(&state, task.id).await.attention.is_none());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn attention_notifies_about_its_pane() {
        let (_, state, task, pane) = stalled().await;
        let mut events = state.read().await.events().subscribe();
        let mut next = || {
            std::iter::from_fn(|| events.try_recv().ok())
                .map(|event| serde_json::from_str::<serde_json::Value>(&event).unwrap())
                .find(|event| !matches!(event["type"].as_str(), Some("tasks" | "state")))
                .unwrap()
        };
        let asks = (
            AttentionReason::Question,
            Some("Which one?".into()),
            Some(pane),
        );
        attend(&state, &task, Some(asks)).await;
        let event = next();
        assert_eq!(event["type"], "pane_notification");
        assert_eq!(event["pane_id"], pane.to_string());
        assert_eq!(event["level"], "attention");
        assert_eq!(event["body"], "Which one?");
        // A click shows the task.
        assert_eq!(event["task_id"], task.id);
        assert!(event["title"]
            .as_str()
            .unwrap()
            .contains("needs you: Fix it"));
        // Marked unread, as an agent's own alert would be.
        let unread = state.read().await.find_pane(pane).unwrap().unread.clone();
        assert_eq!(unread.unwrap().body.as_deref(), Some("Which one?"));

        let checks = (
            AttentionReason::ChecksFailed,
            Some("CI failed".into()),
            None,
        );
        attend(&state, &task, Some(checks)).await;
        let event = next();
        assert_eq!(event["type"], "notification");
        assert_eq!(event["level"], "attention");
        assert_eq!(event["body"], "CI failed");
        assert_eq!(event["task_id"], task.id);
    }

    /// Notifications the runner sent since the last call.
    fn notifications(events: &mut broadcast::Receiver<String>) -> Vec<serde_json::Value> {
        std::iter::from_fn(|| events.try_recv().ok())
            .map(|event| serde_json::from_str::<serde_json::Value>(&event).unwrap())
            .filter(|event| event["type"] == "notification")
            .collect()
    }

    #[tokio::test]
    async fn ready_to_merge_notifies_once_per_head() {
        let dir = std::env::temp_dir().join(format!("oodi-tasks-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mgr = crate::tasks::tests::loaded_from(&dir);
        let id = crate::tasks::create(&mgr, crate::tasks::tests::spec()).unwrap();
        let ready = crate::tasks::tests::ready(Some(ChecksState::Passed));
        mgr.tasks.update(id, |task| {
            task.phase = Phase::Ready;
            task.merge = MergeMode::Manual;
            task.steps = ready.steps.clone();
            task.pr = ready.pr.clone();
            task.check_rounds = ready.check_rounds.clone();
        });
        let title = mgr.tasks.get(id).unwrap().title;
        let mut events = mgr.events().subscribe();
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        let ready = Announcing::Ready;
        let at = |head: &'static str| {
            move |task: &mut Task| {
                task.pr.as_mut().unwrap().head = Some(head.into());
                task.check_rounds[0].head = Some(head.into());
            }
        };

        // Only from a poll: the pass's announcement before cleanup is for merges.
        announce(&state, id, Announcing::Merged).await;
        assert!(notifications(&mut events).is_empty());
        announce(&state, id, ready).await;
        let sent = notifications(&mut events);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["level"], "attention");
        assert_eq!(sent[0]["task_id"], id);
        assert_eq!(
            sent[0]["title"],
            format!("Task #{id} is ready to merge: {title}")
        );
        announce(&state, id, ready).await;
        assert!(notifications(&mut events).is_empty());

        // Checks run again on a new head: once they pass, it notifies again.
        {
            let tasks = &state.read().await.tasks;
            tasks.update(id, |task| {
                task.pr.as_mut().unwrap().head = Some("def".into());
            });
        }
        announce(&state, id, ready).await;
        assert!(notifications(&mut events).is_empty());
        state.read().await.tasks.update(id, at("def"));
        announce(&state, id, ready).await;
        assert_eq!(notifications(&mut events).len(), 1);

        // Back at a head it announced, also after a restart: saved in tasks.json.
        let again = crate::tasks::tests::loaded_from(&dir);
        again.tasks.update(id, at("abc"));
        let mut events = again.events().subscribe();
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(again));
        announce(&state, id, ready).await;
        state.read().await.tasks.update(id, at("def"));
        announce(&state, id, ready).await;
        assert!(notifications(&mut events).is_empty());
        assert_eq!(get(&state, id).await.ready_notified, ["abc", "def"]);

        // Auto merge, or a merge the forge accepted, doesn't wait on the user.
        let at_ghi = |f: fn(&mut Task)| {
            let state = state.clone();
            async move {
                state.read().await.tasks.update(id, at("ghi"));
                state.read().await.tasks.update(id, f);
            }
        };
        at_ghi(|task| task.merge = MergeMode::Auto).await;
        announce(&state, id, ready).await;
        at_ghi(|task| {
            task.merge = MergeMode::Manual;
            task.merge_requested_at = Some(now());
        })
        .await;
        announce(&state, id, ready).await;
        at_ghi(|task| {
            task.merge_requested_at = None;
            task.pr.as_mut().unwrap().auto_merge = true;
        })
        .await;
        announce(&state, id, ready).await;
        assert!(notifications(&mut events).is_empty());
        // A queue that dropped it, such as for conflicts, leaves only
        // `merge_armed`: the user merges again.
        at_ghi(|task| {
            task.merge_armed = true;
            task.pr.as_mut().unwrap().auto_merge = false;
        })
        .await;
        announce(&state, id, ready).await;
        assert_eq!(notifications(&mut events).len(), 1);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn merged_notifies_once() {
        let mgr = crate::tasks::tests::manager();
        let id = crate::tasks::create(&mgr, crate::tasks::tests::spec()).unwrap();
        let ready = crate::tasks::tests::ready(Some(ChecksState::Passed));
        mgr.tasks.update(id, |task| {
            task.phase = Phase::Merged;
            task.merge = MergeMode::Auto;
            task.pr = ready.pr.clone();
            task.pr.as_mut().unwrap().status = PrStatus::Merged;
        });
        let title = mgr.tasks.get(id).unwrap().title;
        let mut events = mgr.events().subscribe();
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));

        announce(&state, id, Announcing::Merged).await;
        let sent = notifications(&mut events);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["level"], "success");
        assert_eq!(sent[0]["task_id"], id);
        assert_eq!(sent[0]["title"], format!("Task #{id} merged: {title}"));
        assert!(get(&state, id).await.merged_notified);
        announce(&state, id, Announcing::Merged).await;
        assert!(notifications(&mut events).is_empty());
        // Nor once cleaned up.
        state
            .read()
            .await
            .tasks
            .update(id, |task| task.phase = Phase::Done);
        announce(&state, id, Announcing::Merged).await;
        assert!(notifications(&mut events).is_empty());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_before_attention_marks_no_pane() {
        let (_, state, task, pane) = stalled().await;
        let mgr = state.read().await;
        let mut events = mgr.events().subscribe();
        let need = Some((AttentionReason::Blocked, None, Some(pane)));
        let mut notifying = std::pin::pin!(attend(&state, &task, need));
        assert!(futures_util::poll!(&mut notifying).is_pending());
        mgr.tasks.update(task.id, |t| {
            t.phase = Phase::Canceled;
            t.attention = None;
        });
        drop(mgr);
        notifying.await;

        assert!(state.read().await.find_pane(pane).unwrap().unread.is_none());
        while let Ok(event) = events.try_recv() {
            let event: serde_json::Value = serde_json::from_str(&event).unwrap();
            assert_eq!(event["type"], "tasks");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn follow_ups_wait_for_drafts() {
        let (mut runner, state, task, pane) = stalled().await;
        state
            .read()
            .await
            .tasks
            .set_workspace(task.id, |w| w.worktree = Some("/".into()));
        state.read().await.tasks.update(task.id, |task| {
            task.implementer_pane = Some(pane);
            let step = &mut task.steps[0];
            step.kind = StepKind::SelfReview;
            step.pane_id = None;
            step.launched = false;
        });
        let task = get(&state, task.id).await;
        let type_keys = async |text: &str, keys: &[&str]| {
            crate::automation::send_keys(&state, pane, text, keys, None)
                .await
                .unwrap();
        };
        type_keys("draft", &[]).await;
        runner.step(&state, &task).await.unwrap();
        let seen = get(&state, task.id).await;
        let attention = seen.task.attention.clone().unwrap();
        assert_eq!(attention.reason, AttentionReason::Blocked);
        assert!(attention.message.unwrap().contains("unsent draft"));
        assert!(!seen.steps[0].launched);
        assert!(!screen(&state, pane).await.contains("review the work"));
        // The user's own reminder would submit it, too.
        state
            .read()
            .await
            .tasks
            .update(task.id, |task| task.steps[0].pane_id = Some(pane));
        let nudge = crate::tasks::TaskAction::Nudge;
        assert!(crate::tasks::act(&state, task.id, nudge).await.is_err());

        type_keys("", &["C-u"]).await;
        runner.step(&state, &task).await.unwrap();
        assert!(get(&state, task.id).await.steps[0].launched);
        assert!(screen(&state, pane).await.contains("review the work"));

        // A dialog takes what's typed while it's up.
        set_state(&state, pane, AgentState::Blocked).await;
        let task = get(&state, task.id).await;
        runner.step(&state, &task).await.unwrap();
        type_keys("1", &[]).await;
        let draft = async || {
            let mgr = state.read().await;
            mgr.find_pane(pane).unwrap().pty.input_tx.draft()
        };
        assert!(draft().await);
        set_state(&state, pane, AgentState::Working).await;
        runner.step(&state, &task).await.unwrap();
        assert!(!draft().await);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn restarting_a_chat_follow_up_stops_the_old_chat() {
        use crate::chat::event::{HostCommand, ServerToHost};
        let (_, state, task, pane, mut commands, _) = stalled_chat().await;
        // The follow-up never reached the implementer.
        state.read().await.tasks.update(task.id, |task| {
            task.implementer_pane = Some(pane);
            task.steps[0].kind = StepKind::SelfReview;
            task.steps[0].pane_id = None;
            task.steps[0].launched = false;
        });
        crate::tasks::act(&state, task.id, crate::tasks::TaskAction::RestartStep)
            .await
            .unwrap();
        assert!(matches!(
            commands.try_recv(),
            Ok(ServerToHost::Command {
                command: HostCommand::Stop,
                ..
            })
        ));
        assert_eq!(get(&state, task.id).await.implementer_pane, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn restarts_wait_for_a_reminder_being_submitted() {
        let (mut runner, state, task, pane) = stalled().await;
        state.read().await.tasks.update(task.id, |task| {
            task.implementer_questions = Questions::Decide;
            task.implementer_pane = Some(pane);
            task.steps[0].kind = StepKind::SelfReview;
        });
        let task = get(&state, task.id).await;
        let restarting = {
            let (state, id) = (state.clone(), task.id);
            tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(150)).await;
                crate::tasks::act(&state, id, crate::tasks::TaskAction::RestartStep).await
            })
        };
        let need = Some((AttentionReason::Question, None, None));
        assert!(runner.remind(&state, &task, 0, need).await.is_none());
        restarting.await.unwrap().unwrap();
        let mgr = state.read().await;
        assert_eq!(
            typed(&mgr, pane, Interface::Tui),
            runner.watches[&(task.id, 0)].typed,
            "left in the input"
        );
        let step = &mgr.tasks.get(task.id).unwrap().steps[0];
        assert!(step.restarted && !step.launched && !step.reminded);
    }

    /// A repository on `main` with a worktree on `task-1`, whose task has
    /// reported its implementation. The window's shell is elsewhere.
    async fn repository() -> (PathBuf, AppState, TaskId) {
        let parent = std::env::temp_dir().join(format!("oodi-task-run-{}", Uuid::new_v4()));
        let repo = parent.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let parent = crate::pane_git::real_path(&parent);
        let (repo, worktree) = (parent.join("repo"), parent.join("worktree"));
        let path = worktree.to_str().unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "t"],
            &["config", "user.email", "t@t"],
            &["commit", "-q", "--allow-empty", "-m", "a"],
            &["worktree", "add", "-q", "-b", "task-1", path],
            // Free for the worktree to check out.
            &["checkout", "-q", "--detach"],
        ] {
            git::git(&repo, args).await.unwrap();
        }
        let mut mgr = super::super::tests::manager();
        mgr.create_session(Some("other".into())).await;
        let session = mgr.create_session(Some("repo".into())).await;
        let window = &mgr
            .sessions
            .iter()
            .find(|s| s.id == session)
            .unwrap()
            .windows[0];
        let (window_id, shell) = (window.id, window.panes[0].id);
        let id = create(&mgr, super::super::tests::spec()).unwrap();
        mgr.tasks.set_workspace(id, |w| {
            w.repo_root = Some(repo.to_str().unwrap().into());
            w.worktree = Some(path.into());
            w.base = Some("main".into());
            w.branch = Some("task-1".into());
            w.session_id = Some(session);
            w.window_id = Some(window_id);
            w.shell_pane = Some(shell);
        });
        mgr.tasks.update(id, |t| {
            t.phase = Phase::Running;
            t.requested_base = Some("main".into());
            t.steps = vec![reported(
                Step::new(StepKind::Implement, None, t.implementer.clone()),
                ReportKind::Done,
            )];
        });
        (
            parent,
            std::sync::Arc::new(tokio::sync::RwLock::new(mgr)),
            id,
        )
    }

    async fn get(state: &AppState, id: TaskId) -> Placed {
        state.read().await.tasks.placed(id).unwrap()
    }

    /// A task without a workspace, as runner functions take it.
    fn unplaced(task: Task) -> Placed {
        Placed {
            task,
            workspace: None,
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn merges_taken_back_during_a_poll_are_not_reported_dropped() {
        let gh = crate::tasks::tests::FakeGh::new();
        gh.touch("queued");
        let (state, id) = crate::tasks::tests::asked_to_merge(&gh);
        // The poll asks whether the queue still has it as the user switches
        // to merging by hand, which takes it out of the queue.
        gh.touch("hold-queue");
        let task = get(&state, id).await;
        let poll = tokio::spawn({
            let state = state.clone();
            async move { Runner::default().ready(&state, &task).await }
        });
        gh.held("queue").await;
        let manual = crate::tasks::TaskAction::SetMerge {
            merge: MergeMode::Manual,
        };
        crate::tasks::act(&state, id, manual).await.unwrap();
        assert!(!gh.has("queued"));
        gh.remove("hold-queue");
        poll.await.unwrap().unwrap();
        let task = get(&state, id).await;
        assert_eq!(task.attention, None);
        assert_eq!(task.merge, MergeMode::Manual);
        assert_eq!(task.merge_requested_at, None);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn missing_pull_requests_need_the_user_after_repeated_polls() {
        let gh = crate::tasks::tests::FakeGh::new();
        gh.touch("missing");
        let (state, id) = crate::tasks::tests::asked_to_merge(&gh);
        state.read().await.tasks.update(id, |task| {
            task.merge = MergeMode::Manual;
            task.merge_requested_at = None;
            task.merge_armed = false;
        });
        let mut events = state.read().await.events().subscribe();
        let mut runner = Runner::default();
        let poll = async |runner: &mut Runner| {
            // Due at once, as after PR_POLL.
            if let Some(poll) = runner.polled.get_mut(&id) {
                poll.held = true;
            }
            let task = get(&state, id).await;
            runner.ready(&state, &task).await.unwrap();
            get(&state, id).await
        };
        // A miss or two is a hiccup.
        for _ in 1..POLL_FAILURES {
            assert_eq!(poll(&mut runner).await.attention, None);
        }
        assert!(notifications(&mut events).is_empty());
        let task = poll(&mut runner).await;
        let attention = task.attention.clone().unwrap();
        assert_eq!(attention.reason, AttentionReason::ForgeUnreachable);
        let message = attention.message.unwrap();
        assert!(
            message.contains("no pull request at https://github.com/o/r/pull/7"),
            "{message}"
        );
        assert_eq!(task.readiness(), Some(crate::tasks::Readiness::Unreachable));
        let sent = notifications(&mut events);
        assert_eq!(sent.len(), 1, "{sent:?}");
        assert_eq!(sent[0]["task_id"], id);
        // Once only, while it stays missing.
        assert!(poll(&mut runner).await.attention.is_some());
        assert!(notifications(&mut events).is_empty());
        // Found again: cleared, and the count starts over.
        gh.remove("missing");
        assert_eq!(poll(&mut runner).await.attention, None);
        gh.touch("missing");
        assert_eq!(poll(&mut runner).await.attention, None);
    }

    #[tokio::test]
    async fn skips_drafts() {
        let mgr = crate::tasks::tests::manager();
        let mut spec = crate::tasks::tests::spec();
        // Setup would fail here, asking for attention.
        spec.repo = std::env::temp_dir()
            .join(format!("oodi-missing-{}", Uuid::new_v4()))
            .to_string_lossy()
            .into_owned();
        let request = crate::tasks::TaskRequest::Explicit(spec.clone());
        let draft = crate::tasks::create_draft(&mgr, request).unwrap();
        let task = crate::tasks::create(&mgr, spec).unwrap();
        let sessions = mgr.sessions.len();
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        Runner::default().pass(&state).await;
        let draft = get(&state, draft).await;
        assert_eq!(draft.phase, Phase::Draft);
        assert!(draft.attention.is_none());
        assert!(draft.worktree().is_none() && draft.branch().is_none());
        assert!(get(&state, task).await.attention.is_some());
        assert_eq!(state.read().await.sessions.len(), sessions);
    }

    #[tokio::test]
    async fn blocked_tasks_wait_then_set_up() {
        use crate::tasks::{Dependency, OnCancel, TaskRequest};
        let mgr = crate::tasks::tests::manager();
        let mut spec = crate::tasks::tests::spec();
        // Setup would fail here, asking for attention.
        spec.repo = std::env::temp_dir()
            .join(format!("oodi-missing-{}", Uuid::new_v4()))
            .to_string_lossy()
            .into_owned();
        let request = TaskRequest::Explicit(spec.clone());
        let first = crate::tasks::create_draft(&mgr, request.clone()).unwrap();
        let after = [Dependency {
            task: first,
            on_cancel: OnCancel::Cancel,
        }];
        let blocked = crate::tasks::submit(&mgr, request, &after, false).unwrap();
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        let mut runner = Runner::default();
        runner.pass(&state).await;
        let task = get(&state, blocked).await;
        assert_eq!(task.phase, Phase::Blocked);
        assert!(task.attention.is_none());
        state
            .read()
            .await
            .tasks
            .update(first, |t| t.phase = Phase::Merged);
        runner.pass(&state).await;
        let task = get(&state, blocked).await;
        // Unblocked in the same pass, and set up.
        assert_eq!(task.phase, Phase::Setup);
        assert!(task.attention.is_some());
    }

    #[tokio::test]
    async fn finishes_only_on_the_tasks_branch() {
        let (parent, state, id) = repository().await;
        let worktree = parent.join("worktree");
        std::fs::write(worktree.join("new.txt"), "x").unwrap();
        // The base, then another branch: nothing is committed there.
        for args in [
            &["switch", "-q", "main"][..],
            &["switch", "-q", "-c", "other"],
        ] {
            git::git(&worktree, args).await.unwrap();
            let before = git::head(&worktree).await.unwrap();
            let error = finish(&state, &get(&state, id).await, 0).await.unwrap_err();
            assert!(error.contains("not the task's branch task-1"), "{error}");
            assert_eq!(git::head(&worktree).await.unwrap(), before);
        }
        // Renamed, as agents are told to.
        git::git(&worktree, &["switch", "-q", "task-1"])
            .await
            .unwrap();
        git::git(&worktree, &["branch", "-m", "1-fix"])
            .await
            .unwrap();
        // Canceled meanwhile: nothing moves on.
        let seen = get(&state, id).await;
        let update = async |f: fn(&mut Task)| {
            state.read().await.tasks.update(id, f);
        };
        update(|t| t.phase = Phase::Canceled).await;
        finish(&state, &seen, 0).await.unwrap();
        assert_eq!(get(&state, id).await.steps[0].ended_at, None);
        update(|t| t.phase = Phase::Running).await;
        finish(&state, &get(&state, id).await, 0).await.unwrap();
        let task = get(&state, id).await;
        assert_eq!(task.branch(), Some("1-fix"));
        assert!(task.steps[0].ended_at.is_some());
        // Not once a pull request tracks the name.
        git::git(&worktree, &["branch", "-m", "1-other"])
            .await
            .unwrap();
        let ws = task.workspace.as_ref().unwrap();
        assert!(workspaces::owns_branch(&worktree, ws, "1-other", true).await);
        assert!(!workspaces::owns_branch(&worktree, ws, "1-other", false).await);
        let _ = std::fs::remove_dir_all(parent);
    }

    #[tokio::test]
    async fn cleans_up_renamed_branches_and_missing_worktrees() {
        for missing in [false, true] {
            let (parent, state, id) = repository().await;
            let (repo, worktree) = (parent.join("repo"), parent.join("worktree"));
            git::git(&worktree, &["branch", "-m", "1-fix"])
                .await
                .unwrap();
            if missing {
                std::fs::remove_dir_all(&worktree).unwrap();
            }
            let task = get(&state, id).await;
            clean_up(&state, &task, false, true).await.unwrap();
            let branches = git::git(&repo, &["branch", "--format=%(refname:short)"]).await;
            let branches = branches.unwrap();
            assert!(!branches.contains("1-fix"), "{missing}: {branches}");
            let listed = git::git(&repo, &["worktree", "list"]).await.unwrap();
            assert_eq!(listed.lines().count(), 1, "{listed}");
            let mgr = state.read().await;
            assert!(mgr.find_pane(task.shell_pane().unwrap()).is_none());
            assert!(get_sync(&mgr, id).cleaned_up());
            let _ = std::fs::remove_dir_all(parent);
        }
    }

    #[tokio::test]
    async fn clean_up_keeps_branches_that_are_not_the_tasks() {
        let (parent, state, id) = repository().await;
        let (repo, worktree) = (parent.join("repo"), parent.join("worktree"));
        git::git(&worktree, &["switch", "-q", "-c", "other"])
            .await
            .unwrap();
        clean_up(&state, &get(&state, id).await, false, true)
            .await
            .unwrap();
        let branches = git::git(&repo, &["branch"]).await.unwrap();
        assert!(branches.contains("other"), "{branches}");
        assert!(!branches.contains("task-1"), "{branches}");
        let _ = std::fs::remove_dir_all(parent);
    }

    #[tokio::test]
    async fn merged_tasks_keep_branches_with_newer_commits() {
        let (parent, _state, _id) = repository().await;
        let (repo, worktree) = (parent.join("repo"), parent.join("worktree"));
        let merged = git::head(&worktree).await.unwrap();
        assert!(git::holds_branch(&repo, "task-1", &merged).await);
        git::git(&worktree, &["commit", "-q", "--allow-empty", "-m", "b"])
            .await
            .unwrap();
        assert!(!git::holds_branch(&repo, "task-1", &merged).await);
        let newer = git::head(&worktree).await.unwrap();
        git::git(&worktree, &["reset", "-q", "--hard", &merged])
            .await
            .unwrap();
        assert!(git::holds_branch(&repo, "task-1", &newer).await);
        assert!(git::holds_branch(&repo, "gone", &merged).await);
        let _ = std::fs::remove_dir_all(parent);
    }

    #[tokio::test]
    async fn reopens_a_closed_window() {
        let (parent, state, id) = repository().await;
        let seen = get(&state, id).await;
        {
            let mut mgr = state.write().await;
            mgr.kill_pane_by_id(seen.shell_pane().unwrap()).unwrap();
            broadcast_state(&mgr);
        }
        // The workspace forgets the window but stays active.
        let closed = get(&state, id).await;
        assert_eq!((closed.window_id(), closed.shell_pane()), (None, None));
        let phase = closed.workspace.as_ref().unwrap().phase;
        assert_eq!(phase, crate::workspaces::WorkspacePhase::Active);
        let workspace = seen.task.workspace.unwrap();
        let running = move |mgr: &SessionManager| {
            mgr.tasks.get(id).is_some_and(|t| t.phase == Phase::Running)
        };
        let reopen = async || workspaces::reopen_window(&state, workspace, &running).await;
        let pane = reopen().await.unwrap();
        let task = get(&state, id).await;
        assert!(pane.is_some() && task.shell_pane() == pane);
        assert_ne!(task.window_id(), seen.window_id());
        {
            let mgr = state.read().await;
            assert_eq!(workspaces::window_of(&mgr, pane.unwrap()), task.window_id());
        }
        // Canceled meanwhile: none is left open.
        let panes = async || {
            let mgr = state.read().await;
            mgr.sessions
                .iter()
                .flat_map(|s| &s.windows)
                .map(|w| w.panes.len())
                .sum::<usize>()
        };
        let before = panes().await;
        state
            .read()
            .await
            .tasks
            .update(id, |t| t.phase = Phase::Canceled);
        assert_eq!(reopen().await.unwrap(), None);
        assert_eq!(panes().await, before);
        let _ = std::fs::remove_dir_all(parent);
    }

    #[tokio::test]
    async fn sandboxed_sessions_are_not_used() {
        let (parent, state, id) = repository().await;
        let repo = parent.join("repo");
        let task = get(&state, id).await;
        let ws = task.workspace.clone().unwrap();
        let task_session = async |ws, repo| workspaces::lifecycle::session(&state, ws, repo).await;
        let named = async |name: &str| {
            let mgr = state.read().await;
            mgr.sessions.iter().find(|s| s.name == name).unwrap().id
        };
        let local = named("repo").await;
        assert_eq!(task_session(&ws, &repo).await, (local, false));
        {
            let mut mgr = state.write().await;
            let session = mgr.sessions.iter_mut().find(|s| s.id == local).unwrap();
            session.runtime = crate::session::Runtime::Multipass {
                mounts: vec![repo.to_string_lossy().into_owned()],
                shell: crate::multipass::GuestShell::Bash,
            };
        }
        let (session, created) = task_session(&ws, &repo).await;
        assert!(session != local && created);
        let _ = std::fs::remove_dir_all(parent);
    }

    #[tokio::test]
    async fn canceled_tasks_get_no_attention_or_panes() {
        let (parent, state, id) = repository().await;
        state.read().await.tasks.update(id, |t| {
            t.steps[0].report = None;
        });
        let seen = get(&state, id).await;
        state
            .read()
            .await
            .tasks
            .update(id, |t| t.phase = Phase::Canceled);
        let mut events = state.read().await.events().subscribe();
        let need = Some((AttentionReason::Error, Some("late".into()), None));
        attend(&state, &seen, need).await;
        assert!(get(&state, id).await.attention.is_none());
        assert!(events.try_recv().is_err());
        let panes = async || {
            let mgr = state.read().await;
            mgr.sessions
                .iter()
                .flat_map(|s| &s.windows)
                .map(|w| w.panes.len())
                .sum::<usize>()
        };
        let before = panes().await;
        launch(&state, &seen, 0).await.unwrap();
        assert_eq!(panes().await, before);
        let _ = std::fs::remove_dir_all(parent);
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
            forge: crate::forge::Forge::Github,
            number: 7,
            url: "u".into(),
            status: PrStatus::Open,
            checks,
            failed: Vec::new(),
            head: Some(head.into()),
            auto_merge: false,
            conflicts: false,
            base: None,
            checks_done: 0,
            checks_total: 0,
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
    fn each_ready_run_of_steps_gets_a_round_of_checks() {
        let mut task = ready_task();
        task.pr = Some(pr("a", None));
        let mut running = pr("a", Some(ChecksStatus::Pending));
        running.checks_done = 1;
        running.checks_total = 3;
        record_checks(&mut task, &pr("z", None), &Checks::Stale, 1001);
        let round = task.current_round().unwrap();
        assert_eq!(
            (round.state, round.head.as_deref()),
            (ChecksState::Waiting, Some("a"))
        );
        record_checks(&mut task, &running, &Checks::Pending, 1010);
        let round = task.current_round().unwrap();
        assert_eq!(
            (round.state, round.done, round.total),
            (ChecksState::Running, 1, 3)
        );
        assert_eq!(
            (round.after, round.started_at, round.ended_at),
            (1, 1001, None)
        );
        // Failed: a fix follows the round, and its own starts once it's ready.
        let mut failed = pr("a", Some(ChecksStatus::Failure));
        failed.failed = vec![super::super::FailedCheck {
            name: "CI / test".into(),
            url: None,
        }];
        record_checks(&mut task, &failed, &Checks::Fix, 1020);
        record_checks(&mut task, &failed, &Checks::Fix, 1030);
        assert_eq!(task.current_round().unwrap().ended_at, Some(1020));
        let mut task = fixed(task, "b", 2000);
        assert!(task.current_round().is_none());
        record_checks(
            &mut task,
            &pr("b", Some(ChecksStatus::Success)),
            &Checks::Passed,
            2070,
        );
        assert_eq!(task.check_rounds.len(), 2);
        let [first, second] = &task.check_rounds[..] else {
            unreachable!()
        };
        assert_eq!((first.after, first.state), (1, ChecksState::Failed));
        assert_eq!(first.failed.len(), 1);
        assert_eq!((second.after, second.state), (2, ChecksState::Passed));
        // Someone pushed: a new round runs.
        record_checks(
            &mut task,
            &pr("c", Some(ChecksStatus::Pending)),
            &Checks::Pending,
            2100,
        );
        assert_eq!(task.check_rounds[1].state, ChecksState::Passed);
        assert_eq!(task.check_rounds[2].ended_at, None);
        // A conflict stops them, and the resolution starts another round.
        let mut conflicting = pr("c", Some(ChecksStatus::Pending));
        conflicting.conflicts = true;
        record_checks(&mut task, &conflicting, &Checks::Pending, 2110);
        assert_eq!(task.check_rounds[2].state, ChecksState::Stopped);
        resolve_conflicts(&mut task);
        assert_eq!(task.check_rounds[2].ended_at, Some(2110));
        // Not recorded while the resolution runs.
        record_checks(&mut task, &pr("c", None), &Checks::Pending, 2120);
        assert_eq!(task.check_rounds.len(), 3);
    }

    #[test]
    fn an_ended_pull_request_preserves_an_observed_check_result() {
        let mut task = ready_task();
        let mut result = pr("a", Some(ChecksStatus::Success));
        result.status = PrStatus::Merged;
        record_checks(&mut task, &result, &Checks::Pending, 1010);
        assert_eq!(task.current_round().unwrap().state, ChecksState::Passed);

        let mut task = ready_task();
        result.status = PrStatus::Closed;
        result.checks = Some(ChecksStatus::Pending);
        record_checks(&mut task, &result, &Checks::Pending, 1010);
        assert_eq!(task.current_round().unwrap().state, ChecksState::Stopped);
    }

    #[test]
    fn moving_on_ends_a_round_of_checks() {
        let mut task = ready_task();
        record_checks(
            &mut task,
            &pr("a", Some(ChecksStatus::Pending)),
            &Checks::Pending,
            1010,
        );
        task.end_checks();
        assert_eq!(task.current_round().unwrap().state, ChecksState::Stopped);
        assert!(task.current_round().unwrap().ended_at.is_some());
        // Failed checks the user has fixed before the rest ended.
        let mut task = ready_task();
        let mut failing = pr("a", Some(ChecksStatus::Pending));
        failing.failed = vec![super::super::FailedCheck {
            name: "lint".into(),
            url: None,
        }];
        record_checks(&mut task, &failing, &Checks::Pending, 1010);
        fix_checks(&mut task);
        assert_eq!(task.check_rounds[0].state, ChecksState::Failed);
    }

    #[test]
    fn failed_checks_go_back_to_the_implementer_a_few_times() {
        let failure = Some(ChecksStatus::Failure);
        let task = ready_task();
        assert_eq!(
            judge_checks(&task, &pr("a", failure), 0, 3, 1010),
            Checks::Fix
        );
        assert!(matches!(
            judge_checks(&task, &pr("a", failure), 0, 0, 1010),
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

        // The forge still shows the last head's failure right after a push.
        let once = fixed(task.clone(), "b", 2000);
        assert_eq!(
            judge_checks(&once, &pr("a", failure), 0, 3, 2010),
            Checks::Stale
        );
        assert_eq!(
            judge_checks(&once, &pr("b", failure), 0, 3, 2010),
            Checks::Fix
        );
        // Long after, a head oodi didn't push (the user's) counts.
        assert_eq!(
            judge_checks(&once, &pr("z", failure), 0, 3, 9000),
            Checks::Fix
        );

        // The limit, and a fix that changed nothing, leave it to the user.
        let thrice = fixed(fixed(once.clone(), "c", 3000), "d", 4000);
        assert!(matches!(
            judge_checks(&thrice, &pr("d", failure), 0, 3, 4010),
            Checks::Failed(m) if m.contains("after 3 fixes")
        ));
        let unchanged = fixed(once, "b", 3000);
        assert!(matches!(
            judge_checks(&unchanged, &pr("b", failure), 0, 3, 3010),
            Checks::Failed(m) if m.ends_with("changed nothing: The test is flaky.")
        ));
    }

    #[test]
    fn conflicts_go_back_to_the_implementer_a_few_times() {
        let judge_conflicts = |task: &Task| super::judge_conflicts(&unplaced(task.clone()));
        let mut task = ready_task();
        task.requested_base = Some("main".into());
        assert_eq!(judge_conflicts(&task), Ok(()));
        let mut started = task.clone();
        resolve_conflicts(&mut started);
        assert_eq!(started.phase, Phase::Running);
        let step = started.steps.last().unwrap();
        assert!(step.kind.follows_up());
        assert!(next_step(&started, step).is_none(), "then the checks again");

        let resolved = |mut task: Task, head: &str| {
            resolve_conflicts(&mut task);
            task.steps.last_mut().unwrap().head = Some(head.into());
            task.phase = Phase::Ready;
            task
        };
        let once = resolved(task.clone(), "b");
        assert_eq!(judge_conflicts(&once), Ok(()), "the base may have moved on");
        let unchanged = resolved(task.clone(), "a");
        assert_eq!(
            judge_conflicts(&unchanged),
            Err(
                "The pull request conflicts with main, and the implementer changed nothing.".into()
            )
        );
        let thrice = resolved(resolved(once.clone(), "c"), "d");
        assert!(judge_conflicts(&thrice).is_err_and(|m| m.contains("after 3 resolutions")));
        // Counted in a row: a check fix between starts over.
        let mut between = resolved(once, "c");
        fix_checks(&mut between);
        between.steps.last_mut().unwrap().head = Some("e".into());
        between.phase = Phase::Ready;
        assert_eq!(judge_conflicts(&resolved(between, "f")), Ok(()));
    }

    #[test]
    fn checks_yet_to_start_are_waited_for() {
        // Even on a first push, CI may not have started.
        let none = pr("a", None);
        assert_eq!(
            judge_checks(&ready_task(), &none, 0, 3, 1010),
            Checks::Pending
        );
        let task = fixed(ready_task(), "b", 2000);
        let none = pr("b", None);
        assert_eq!(judge_checks(&task, &none, 0, 3, 2010), Checks::Pending);
        // Not forever: a repository may have no checks.
        assert_eq!(
            judge_checks(&task, &none, 0, 3, 2000 + CHECKS_GRACE),
            Checks::Passed
        );
        let pending = Some(ChecksStatus::Pending);
        assert_eq!(
            judge_checks(&task, &pr("b", pending), 0, 3, 2010),
            Checks::Pending
        );
        let success = Some(ChecksStatus::Success);
        assert_eq!(
            judge_checks(&task, &pr("b", success), 0, 3, 2010),
            Checks::Pending,
            "more may start"
        );
        assert_eq!(
            judge_checks(&task, &pr("b", success), 0, 3, 2000 + SETTLE),
            Checks::Passed
        );
        // Someone else's push, long after oodi's.
        let none = pr("z", None);
        let seen = 9000;
        assert_eq!(
            judge_checks(&task, &none, seen, 3, seen + 10),
            Checks::Pending
        );
        assert_eq!(
            judge_checks(&task, &none, seen, 3, seen + CHECKS_GRACE),
            Checks::Passed
        );
    }
}
