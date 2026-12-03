//! What REST, MCP, and the `btmux task` commands share to create and watch
//! tasks, and the check that keeps tasks' agents from creating more.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{Attention, MergeMode, Phase, StepKind, Task, TaskId, TaskPr, TaskSpec, Tasks};
use crate::session::manager::SessionManager;
use crate::AppState;

/// Where a task stands for someone waiting on it.
#[derive(
    Serialize, Deserialize, schemars::JsonSchema, clap::ValueEnum, Clone, Copy, PartialEq, Eq, Debug,
)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub enum TaskState {
    /// Setting up, working, running checks, or merging; nothing to do but wait.
    Running,
    /// Waiting for the user; its `attention` says why.
    Attention,
    /// Every step is done and checks passed; waiting for someone to merge it
    /// or clean it up.
    Ready,
    /// Done or canceled.
    Finished,
}

/// The states a wait ends on by default.
pub const SETTLED: [TaskState; 3] = [TaskState::Attention, TaskState::Ready, TaskState::Finished];

impl TaskState {
    pub fn of(task: &Task) -> Self {
        let merging = task.pr.is_some()
            && (task.merge == MergeMode::Auto || task.merge_requested_at.is_some());
        match task.phase {
            phase if phase.finished() => Self::Finished,
            _ if task.attention.is_some() => Self::Attention,
            Phase::Ready if !merging && task.checks_passed() => Self::Ready,
            _ => Self::Running,
        }
    }

    pub fn parse_list(names: &str) -> Result<Vec<Self>, String> {
        let states = names
            .split(',')
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(|name| {
                <Self as clap::ValueEnum>::from_str(name, false)
                    .map_err(|_| format!("unknown task state: {name}"))
            })
            .collect::<Result<Vec<_>, _>>()?;
        if states.is_empty() {
            return Err("no task states given".into());
        }
        Ok(states)
    }
}

#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct CurrentStep {
    /// From 1.
    pub number: usize,
    pub kind: StepKind,
    /// The review stage, from 0, for reviews and fixes.
    pub stage: Option<usize>,
    /// Where its agent runs.
    pub pane_id: Option<Uuid>,
}

/// A task without its description and step reports.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct TaskSummary {
    pub id: TaskId,
    pub title: String,
    pub state: TaskState,
    pub phase: Phase,
    /// The repository's root once resolved, else as submitted.
    pub repo: String,
    pub base: Option<String>,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub session_id: Option<Uuid>,
    pub window_id: Option<Uuid>,
    /// The step underway.
    pub step: Option<CurrentStep>,
    pub merge: MergeMode,
    pub pr: Option<TaskPr>,
    /// Why it waits for the user.
    pub attention: Option<Attention>,
    /// Unix seconds.
    pub created_at: u64,
    pub finished_at: Option<u64>,
}

impl From<&Task> for TaskSummary {
    fn from(task: &Task) -> Self {
        Self {
            id: task.id,
            title: task.title.clone(),
            state: TaskState::of(task),
            phase: task.phase,
            repo: task.repo_root.as_ref().unwrap_or(&task.repo).clone(),
            base: task.base.clone(),
            branch: task.branch.clone(),
            worktree: task.worktree.clone(),
            session_id: task.session_id,
            window_id: task.window_id,
            step: task.current_step().map(|step| CurrentStep {
                number: task.steps.len(),
                kind: step.kind,
                stage: step.stage,
                pane_id: step.pane_id,
            }),
            merge: task.merge,
            pr: task.pr.clone(),
            attention: task.attention.clone(),
            created_at: task.created_at,
            finished_at: task.finished_at,
        }
    }
}

#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct TaskWait {
    pub task: TaskSummary,
    pub timed_out: bool,
}

pub enum CreateError {
    TaskPane(String),
    Invalid(String),
}

impl CreateError {
    pub fn message(self) -> String {
        match self {
            Self::TaskPane(message) | Self::Invalid(message) => message,
        }
    }
}

pub async fn create(
    state: &AppState,
    caller: TaskCaller,
    spec: TaskSpec,
) -> Result<TaskSummary, CreateError> {
    refuse_agents(state, caller)
        .await
        .map_err(CreateError::TaskPane)?;
    let mgr = state.write().await;
    let id = super::create(&mgr, spec).map_err(CreateError::Invalid)?;
    let task = mgr
        .tasks
        .get(id)
        .ok_or_else(|| CreateError::Invalid("The task was deleted".into()))?;
    Ok((&task).into())
}

/// Waits until a task is in one of `states`; `None` if there is no such task.
pub async fn wait(
    state: &AppState,
    id: TaskId,
    states: &[TaskState],
    timeout: Duration,
) -> Option<TaskWait> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut changed = state.read().await.tasks.changes();
    loop {
        // Before reading, so a change after it isn't missed.
        changed.borrow_and_update();
        let task = state.read().await.tasks.get(id)?;
        let reached = states.contains(&TaskState::of(&task));
        if reached || tokio::time::Instant::now() >= deadline {
            return Some(TaskWait {
                task: (&task).into(),
                timed_out: !reached,
            });
        }
        let _ = tokio::time::timeout_at(deadline, changed.changed()).await;
    }
}

/// Names the pane a CLI command runs in.
pub const PANE_HEADER: &str = "x-btmux-pane";

#[derive(Clone, Copy)]
pub struct TaskCaller {
    pane: Option<Uuid>,
    peer: Option<SocketAddr>,
}

impl TaskCaller {
    pub fn from_request(headers: &HeaderMap, peer: Option<SocketAddr>) -> Self {
        let pane = headers
            .get(PANE_HEADER)
            .and_then(|pane| pane.to_str().ok()?.parse().ok());
        Self { pane, peer }
    }
}

/// The unfinished task `pane` belongs to: one of its agents', in its window,
/// or with its shell in its worktree.
fn task_of_pane(mgr: &SessionManager, pane: Uuid) -> Option<TaskId> {
    let window = mgr
        .sessions
        .iter()
        .flat_map(|s| &s.windows)
        .find(|w| w.panes.iter().any(|p| p.id == pane))
        .map(|w| w.id);
    let cwd = mgr.find_pane(pane).and_then(|p| p.pty.local_cwd());
    mgr.tasks.list().into_iter().find_map(|task| {
        let within = !task.phase.finished()
            && (task.agent_panes().contains(&pane)
                || (window.is_some() && task.window_id == window)
                || task
                    .worktree
                    .as_ref()
                    .zip(cwd.as_ref())
                    .is_some_and(|(worktree, cwd)| {
                        std::path::Path::new(cwd).starts_with(worktree)
                    }));
        within.then_some(task.id)
    })
}

fn unfinished(tasks: &Tasks) -> bool {
    tasks.list().iter().any(|task| !task.phase.finished())
}

/// Refuses a caller in a task's pane, so tasks' agents don't create tasks.
/// The pane is the one the CLI names, or the one the process at the other
/// end of a local connection runs in, for MCP clients and `curl`.
async fn refuse_agents(state: &AppState, caller: TaskCaller) -> Result<(), String> {
    let refuse = |id: TaskId| {
        Err(format!(
            "This pane belongs to task {id}, and a task's agents can't create tasks. Do the \
work as part of the task, or suggest a new task in your report."
        ))
    };
    let (shells, port) = {
        let mgr = state.read().await;
        if !unfinished(&mgr.tasks) {
            return Ok(());
        }
        if let Some(id) = caller.pane.and_then(|pane| task_of_pane(&mgr, pane)) {
            return refuse(id);
        }
        let shells: HashMap<u32, Uuid> = mgr
            .shell_pids()
            .into_iter()
            .map(|(pane, shell, _)| (shell, pane))
            .collect();
        (shells, mgr.port())
    };
    let Some(peer) = caller.peer else {
        return Ok(());
    };
    let pane = match crate::pane_ports::snapshot(std::time::Instant::now()).await {
        Ok(snapshot) => snapshot.client_pane(&shells, peer, port),
        Err(error) => {
            tracing::warn!("cannot tell which pane creates a task: {error}");
            None
        }
    };
    let Some(pane) = pane else { return Ok(()) };
    match task_of_pane(&*state.read().await, pane) {
        Some(id) => refuse(id),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{manager, spec};
    use super::super::{AttentionReason, PrStatus};
    use super::*;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    async fn app() -> (AppState, TaskId, Uuid) {
        let mut mgr = manager();
        let session = mgr.create_session(None).await;
        let pane = mgr
            .sessions
            .iter()
            .find(|s| s.id == session)
            .unwrap()
            .windows[0]
            .panes[0]
            .id;
        let id = super::super::create(&mgr, spec()).unwrap();
        (Arc::new(RwLock::new(mgr)), id, pane)
    }

    #[test]
    fn state_says_whether_someone_is_waited_for() {
        let mgr = manager();
        let id = super::super::create(&mgr, spec()).unwrap();
        let mut task = mgr.tasks.get(id).unwrap();
        assert_eq!(TaskState::of(&task), TaskState::Running);
        task.phase = Phase::Ready;
        task.merge = MergeMode::Auto;
        assert_eq!(TaskState::of(&task), TaskState::Ready, "no pull request");
        task.pr = Some(TaskPr {
            number: 1,
            url: String::new(),
            status: PrStatus::Open,
            checks: None,
            failed: Vec::new(),
            head: None,
            auto_merge: false,
            conflicts: false,
            base: None,
            checks_done: 0,
            checks_total: 0,
        });
        assert_eq!(TaskState::of(&task), TaskState::Running, "merges itself");
        task.merge = MergeMode::Manual;
        assert_eq!(
            TaskState::of(&task),
            TaskState::Running,
            "checks yet to run"
        );
        let mut round = super::super::ChecksRound {
            after: task.steps.len(),
            head: None,
            started_at: 0,
            ended_at: None,
            state: super::super::ChecksState::Running,
            done: 1,
            total: 2,
            failed: Vec::new(),
        };
        task.check_rounds.push(round.clone());
        assert_eq!(TaskState::of(&task), TaskState::Running, "checks running");
        round.state = super::super::ChecksState::Passed;
        task.check_rounds = vec![round.clone()];
        assert_eq!(TaskState::of(&task), TaskState::Ready);
        // Passed before a fix, whose checks are yet to run.
        let fix = super::super::Step::new(StepKind::FixChecks, None, task.implementer.clone());
        task.steps.push(fix);
        assert_eq!(
            TaskState::of(&task),
            TaskState::Running,
            "the last step's round counts"
        );
        round.after = task.steps.len();
        task.check_rounds.push(round);
        assert_eq!(TaskState::of(&task), TaskState::Ready);
        task.merge_requested_at = Some(1);
        assert_eq!(TaskState::of(&task), TaskState::Running, "merging");
        task.attention = Some(Attention {
            reason: AttentionReason::ChecksFailed,
            message: None,
            pane_id: None,
            since: 0,
        });
        assert_eq!(TaskState::of(&task), TaskState::Attention);
        task.phase = Phase::Canceled;
        assert_eq!(TaskState::of(&task), TaskState::Finished);
    }

    #[test]
    fn state_lists_parse() {
        assert_eq!(
            TaskState::parse_list("ready, finished").unwrap(),
            [TaskState::Ready, TaskState::Finished]
        );
        assert!(TaskState::parse_list("done").is_err());
        assert!(TaskState::parse_list(",").is_err());
    }

    #[tokio::test]
    async fn wait_ends_on_a_state_a_timeout_or_deletion() {
        let (state, id, _) = app().await;
        let none = Duration::ZERO;
        let outcome = wait(&state, id, &SETTLED, none).await.unwrap();
        assert!(outcome.timed_out);
        let outcome = wait(&state, id, &[TaskState::Running], none).await.unwrap();
        assert!(!outcome.timed_out);
        assert!(wait(&state, id + 1, &SETTLED, none).await.is_none());

        let waiting = tokio::spawn({
            let state = state.clone();
            async move { wait(&state, id, &SETTLED, Duration::from_secs(30)).await }
        });
        tokio::task::yield_now().await;
        let tasks = || state.read();
        tasks().await.tasks.update(id, |t| t.phase = Phase::Ready);
        let outcome = waiting.await.unwrap().unwrap();
        assert!(!outcome.timed_out);
        assert_eq!(outcome.task.state, TaskState::Ready);

        let waiting = tokio::spawn({
            let state = state.clone();
            let finished = [TaskState::Finished];
            async move { wait(&state, id, &finished, Duration::from_secs(30)).await }
        });
        tokio::task::yield_now().await;
        tasks().await.tasks.remove(id);
        assert!(waiting.await.unwrap().is_none());
    }

    #[tokio::test]
    async fn cancel_stops_the_agent_after_the_request_is_dropped() {
        let (state, id, pane) = app().await;
        let mut mgr = state.write().await;
        mgr.create_session(None).await;
        mgr.tasks
            .update(id, |task| task.implementer_pane = Some(pane));
        {
            let request = super::super::act(&state, id, super::super::TaskAction::Cancel);
            tokio::pin!(request);
            assert!(futures_util::poll!(request).is_pending());
        }
        drop(mgr);
        let outcome = wait(&state, id, &[TaskState::Finished], Duration::from_secs(5))
            .await
            .unwrap();
        assert_eq!(outcome.task.phase, Phase::Canceled);
        assert!(state.read().await.find_pane(pane).is_none());
    }

    #[tokio::test]
    async fn tasks_panes_cannot_create_tasks() {
        let (state, id, pane) = app().await;
        let mut headers = HeaderMap::new();
        assert!(
            refuse_agents(&state, TaskCaller::from_request(&headers, None))
                .await
                .is_ok()
        );
        headers.insert(PANE_HEADER, pane.to_string().parse().unwrap());
        let caller = TaskCaller::from_request(&headers, None);
        assert!(refuse_agents(&state, caller).await.is_ok());

        // Its agent's pane, then any pane of its window.
        let set = |f: Box<dyn FnOnce(&mut Task) + Send>| {
            let state = state.clone();
            async move { state.read().await.tasks.update(id, f).unwrap() }
        };
        set(Box::new(move |t| t.implementer_pane = Some(pane))).await;
        let error = refuse_agents(&state, caller).await.unwrap_err();
        assert!(error.contains(&format!("task {id}")), "{error}");
        let window = state.read().await.sessions.last().unwrap().windows[0].id;
        set(Box::new(move |t| {
            t.implementer_pane = None;
            t.window_id = Some(window);
        }))
        .await;
        assert!(refuse_agents(&state, caller).await.is_err());

        set(Box::new(|t| t.phase = Phase::Canceled)).await;
        assert!(refuse_agents(&state, caller).await.is_ok());
    }
}
