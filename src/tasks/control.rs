//! What REST, MCP, and the `oodi task` commands share to create and watch
//! tasks, and the check that keeps tasks' agents from creating more.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::time::Duration;

use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    Attention, Dependency, MergeMode, Phase, Placed, StepKind, Task, TaskAction, TaskId, TaskPr,
    TaskRequest, Tasks,
};
use crate::session::manager::SessionManager;
use crate::AppState;

/// Where a task stands for someone waiting on it.
#[derive(
    Serialize, Deserialize, schemars::JsonSchema, clap::ValueEnum, Clone, Copy, PartialEq, Eq, Debug,
)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub enum TaskState {
    /// A draft: nothing runs until someone starts it.
    Draft,
    /// Started, waiting for the tasks it depends on to be merged.
    Blocked,
    /// Setting up, working, or merging; nothing to do but wait.
    Running,
    /// Waiting for the user; its `attention` says why.
    Attention,
    /// Every step is done; waiting for someone to merge it or clean it up.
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
            Phase::Draft => Self::Draft,
            Phase::Blocked => Self::Blocked,
            phase if phase.finished() => Self::Finished,
            _ if task.attention.is_some() => Self::Attention,
            Phase::Ready if !merging => Self::Ready,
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

/// A task with where it works, from its workspace.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct TaskDetail {
    #[serde(flatten)]
    pub task: Task,
    /// The repository's main worktree, once resolved.
    pub repo_root: Option<String>,
    pub repo_name: Option<String>,
    /// The branch it started from, else the one asked for.
    pub base: Option<String>,
    /// The commit it started from.
    pub base_commit: Option<String>,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub session_id: Option<Uuid>,
    /// The session was created for it.
    pub created_session: bool,
    pub window_id: Option<Uuid>,
    /// The window's first pane, a shell in the worktree.
    pub shell_pane: Option<Uuid>,
    /// The worktree and window were removed.
    pub cleaned_up: bool,
    /// Where it stands while ready: mergeable, merging, or what it waits on.
    pub readiness: Option<super::Readiness>,
}

impl TaskDetail {
    /// Task `id`, if there is one.
    pub fn of(tasks: &Tasks, id: TaskId) -> Option<Self> {
        let placed = tasks.placed(id)?;
        let ws = placed.workspace.as_ref();
        let repo_name = ws
            .and_then(|w| w.repo_name.clone())
            .or_else(|| tasks.label(&placed.repo));
        Some(Self {
            repo_root: placed.repo_root().map(str::to_owned),
            repo_name,
            base: placed.base().map(str::to_owned),
            base_commit: placed.base_commit().map(str::to_owned),
            branch: placed.branch().map(str::to_owned),
            worktree: placed.worktree().map(str::to_owned),
            session_id: ws.and_then(|w| w.session_id),
            created_session: ws.is_some_and(|w| w.created_session),
            window_id: placed.window_id(),
            shell_pane: placed.shell_pane(),
            cleaned_up: placed.cleaned_up(),
            readiness: placed.readiness(),
            task: placed.task,
        })
    }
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
    /// Tasks it starts after, once they are merged.
    pub dependencies: Vec<Dependency>,
    /// Why oodi canceled it, as when a task it depends on was.
    pub cancel_reason: Option<String>,
    /// Unix seconds.
    pub created_at: u64,
    pub finished_at: Option<u64>,
    /// What its agents used, summed over its steps; `None` without telemetry.
    pub usage: Option<crate::telemetry::AgentUsage>,
    /// The epic it belongs to.
    pub epic: Option<crate::epics::EpicId>,
}

impl From<&Placed> for TaskSummary {
    fn from(task: &Placed) -> Self {
        let workspace = task.workspace.as_ref();
        Self {
            id: task.id,
            title: task.title.clone(),
            state: TaskState::of(task),
            phase: task.phase,
            repo: task.repo_root().unwrap_or(&task.repo).to_owned(),
            base: task.base().map(str::to_owned),
            branch: task.branch().map(str::to_owned),
            worktree: task.worktree().map(str::to_owned),
            session_id: workspace.and_then(|w| w.session_id),
            window_id: task.window_id(),
            step: task.current_step().map(|step| CurrentStep {
                number: task.steps.len(),
                kind: step.kind,
                stage: step.stage,
                pane_id: step.pane_id,
            }),
            merge: task.merge,
            pr: task.pr.clone(),
            attention: task.attention.clone(),
            dependencies: task.dependencies.clone(),
            cancel_reason: task.cancel_reason.clone(),
            created_at: task.created_at,
            finished_at: task.finished_at,
            usage: task.usage.clone(),
            epic: task.epic,
        }
    }
}

#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct TaskWait {
    pub task: TaskSummary,
    pub timed_out: bool,
}

/// A task to create: its settings or a profile, and whether it's a draft.
#[derive(Deserialize, Debug)]
pub struct NewTask {
    #[serde(flatten)]
    pub request: TaskRequest,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
    #[serde(default)]
    pub epic: Option<crate::epics::EpicId>,
}

const NEW_TASK: &str = "A task to create: its settings or a profile, whether it's a draft, and \
the tasks it waits for.";
const DRAFT: &str = "Save it without starting it, to amend and start later. Allowed from tasks' \
panes, as a draft runs nothing.";
const DEPENDENCIES: &str = "Tasks to wait for: once started, it stays blocked until each is \
merged. `on_cancel` says what a cancellation of one does: `cancel` (default) cancels this task \
too, `unblock` counts the dependency as met.";
const EPIC: &str = "The epic it joins, which must be open; its agents' prompts quote the epic's \
docs. A draft created by a task's agent joins that task's epic by default.";

// Each kind of request with `draft` among its properties, as both deny
// unknown fields.
impl schemars::JsonSchema for NewTask {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "NewTask".into()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        let mut dependencies = generator.subschema_for::<Vec<Dependency>>().to_value();
        if let Some(object) = dependencies.as_object_mut() {
            object.insert("default".into(), serde_json::json!([]));
            object.insert("description".into(), DEPENDENCIES.into());
        }
        let with_draft = |mut schema: schemars::Schema| {
            if let Some(properties) = schema
                .get_mut("properties")
                .and_then(serde_json::Value::as_object_mut)
            {
                properties.insert(
                    "draft".into(),
                    serde_json::json!({"type": "boolean", "default": false, "description": DRAFT}),
                );
                properties.insert("dependencies".into(), dependencies.clone());
                properties.insert(
                    "epic".into(),
                    serde_json::json!({"type": ["integer", "null"], "minimum": 0, "description": EPIC}),
                );
            }
            schema
        };
        let profile = with_draft(super::ProfileTaskSpec::json_schema(generator));
        let explicit = with_draft(super::TaskSpec::json_schema(generator));
        schemars::json_schema!({
            "description": NEW_TASK,
            "type": "object",
            "anyOf": [profile, explicit],
        })
    }
}

#[cfg(test)]
impl utoipa::PartialSchema for NewTask {
    fn schema() -> utoipa::openapi::RefOr<utoipa::openapi::schema::Schema> {
        use utoipa::openapi::schema::{ObjectBuilder, OneOfBuilder, Schema, Type};
        use utoipa::openapi::RefOr;
        let with_draft = |schema| match schema {
            RefOr::T(Schema::Object(mut object)) => {
                let draft = ObjectBuilder::new()
                    .schema_type(Type::Boolean)
                    .default(Some(false.into()))
                    .description(Some(DRAFT));
                object.properties.insert("draft".into(), draft.into());
                let dependencies = utoipa::openapi::schema::ArrayBuilder::new()
                    .items(<Dependency as utoipa::PartialSchema>::schema())
                    .default(Some(serde_json::json!([])))
                    .description(Some(DEPENDENCIES));
                object
                    .properties
                    .insert("dependencies".into(), dependencies.into());
                let epic = ObjectBuilder::new()
                    .schema_type(utoipa::openapi::schema::SchemaType::from_iter([
                        Type::Integer,
                        Type::Null,
                    ]))
                    .minimum(Some(0))
                    .description(Some(EPIC));
                object.properties.insert("epic".into(), epic.into());
                RefOr::T(Schema::Object(object))
            }
            other => other,
        };
        OneOfBuilder::new()
            .item(with_draft(super::ProfileTaskSpec::schema()))
            .item(with_draft(super::TaskSpec::schema()))
            .description(Some(NEW_TASK))
            .into()
    }
}

#[cfg(test)]
impl utoipa::ToSchema for NewTask {
    fn schemas(
        schemas: &mut Vec<(
            String,
            utoipa::openapi::RefOr<utoipa::openapi::schema::Schema>,
        )>,
    ) {
        <super::ProfileTaskSpec as utoipa::ToSchema>::schemas(schemas);
        <super::TaskSpec as utoipa::ToSchema>::schemas(schemas);
        <Dependency as utoipa::ToSchema>::schemas(schemas);
    }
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

/// Creates a task, or a draft, which a task's agents may create too: in
/// its task's epic, if it has one, else in `epic`. An epic's planner creates
/// drafts in its epic, and tasks it starts only with `planner_starts`.
pub async fn create(
    state: &AppState,
    caller: TaskCaller,
    request: TaskRequest,
    dependencies: &[Dependency],
    draft: bool,
    epic: Option<crate::epics::EpicId>,
) -> Result<TaskSummary, CreateError> {
    let role = role_of(state, caller).await;
    let epic = match role {
        Some(Role::Task(id)) if !draft => {
            return Err(CreateError::TaskPane(task_refusal(id)));
        }
        Some(Role::Task(id)) => {
            let own = state.read().await.tasks.get(id).and_then(|t| t.epic);
            match (own, epic) {
                (Some(own), Some(epic)) if epic != own => {
                    return Err(CreateError::TaskPane(format!(
                        "This pane belongs to task {id}, whose drafts join its epic, E{own}, not \
E{epic}. Suggest the task to the user instead."
                    )));
                }
                (Some(own), _) => Some(own),
                (None, epic) => epic,
            }
        }
        Some(Role::Planner(own)) => {
            let epic = epic.unwrap_or(own);
            planner_may(state, own, epic, !draft, "create tasks")
                .await
                .map_err(CreateError::TaskPane)?;
            Some(epic)
        }
        None => epic,
    };
    let mgr = state.write().await;
    let id =
        super::submit_in(&mgr, request, dependencies, draft, epic).map_err(CreateError::Invalid)?;
    let task = mgr
        .tasks
        .placed(id)
        .ok_or_else(|| CreateError::Invalid("The task was deleted".into()))?;
    Ok((&task).into())
}

/// Refuses an epic's planner (of `own`) acting on epic `epic`'s tasks,
/// unless it's its own epic, and starting them unless the epic lets its
/// planner start tasks.
async fn planner_may(
    state: &AppState,
    own: crate::epics::EpicId,
    epic: crate::epics::EpicId,
    starts: bool,
    what: &str,
) -> Result<(), String> {
    if epic != own {
        return Err(format!(
            "This pane is epic E{own}'s planner's, which can't {what} outside its epic (E{epic}). \
Suggest it to the user instead."
        ));
    }
    let lets_start = state
        .read()
        .await
        .epics
        .get(own)
        .is_some_and(|e| e.planner_starts);
    if starts && !lets_start {
        return Err(format!(
            "This pane is epic E{own}'s planner's, which creates draft tasks (`--draft`) for the \
user to start: E{own} doesn't let its planner start tasks."
        ));
    }
    Ok(())
}

/// Runs a user action on a task, returning the task it created, if any. A
/// task's agents may not start, edit, reorder, cancel, delete, or move
/// tasks. An epic's planner may amend its epic's drafts, set their
/// dependencies, and turn blocked ones back into drafts, start them only
/// with `planner_starts`, and do nothing else; what it may is checked again
/// with the write.
pub async fn act(
    state: &AppState,
    caller: TaskCaller,
    id: TaskId,
    action: TaskAction,
) -> Result<Option<TaskSummary>, String> {
    let (blocked, epic) = {
        let mgr = state.read().await;
        let task = mgr.tasks.get(id);
        (
            task.as_ref().is_some_and(|t| t.phase == Phase::Blocked),
            task.and_then(|t| t.epic),
        )
    };
    let starts = match &action {
        TaskAction::Start { .. } => true,
        TaskAction::SetDependencies { .. } => blocked,
        _ => false,
    };
    let mut within = None;
    match role_of(state, caller).await {
        Some(Role::Task(task)) if starts => return Err(task_refusal(task)),
        Some(Role::Task(task)) => {
            if let Some(what) = changes_tasks(&action) {
                return Err(format!(
                    "This pane belongs to task {task}, and a task's agents can't {what}. Suggest \
it to the user, or in your report, instead."
                ));
            }
        }
        Some(Role::Planner(own)) => {
            let allowed = match &action {
                TaskAction::UpdateDraft { epic: moved, .. }
                | TaskAction::Start { epic: moved, .. } => {
                    moved.is_none_or(|moved| moved == Some(own))
                }
                TaskAction::SetDependencies { .. } | TaskAction::BackToDraft => true,
                _ => false,
            };
            if !allowed {
                return Err(format!(
                    "This pane is epic E{own}'s planner's, which may create and edit draft tasks \
in its epic and set their dependencies, but not {}. Ask the user to.",
                    action_name(&action)
                ));
            }
            let epic = epic.ok_or_else(|| {
                format!(
                    "This pane is epic E{own}'s planner's, which can't change task {id}: it isn't \
in an epic."
                )
            })?;
            planner_may(state, own, epic, starts, "change tasks").await?;
            within = Some(super::Within {
                epic: own,
                planner: true,
            });
        }
        _ => {}
    }
    let Some(created) = super::act_within(state, id, action, within).await? else {
        return Ok(None);
    };
    let task = state.read().await.tasks.placed(created);
    Ok(task.map(|task| (&task).into()))
}

/// What `action` does, if it edits, reorders, cancels, deletes, copies, or
/// moves a task, which tasks' agents may not.
fn changes_tasks(action: &TaskAction) -> Option<&'static str> {
    Some(match action {
        TaskAction::UpdateDraft { .. } => "edit drafts",
        TaskAction::SetDependencies { .. } => "change dependencies",
        TaskAction::BackToDraft => "turn tasks back into drafts",
        TaskAction::Cancel { .. } => "cancel tasks",
        TaskAction::Delete => "delete tasks",
        TaskAction::Duplicate => "duplicate tasks",
        TaskAction::SetEpic { .. } => "move tasks between epics",
        _ => return None,
    })
}

/// What an action does, for a refusal.
fn action_name(action: &TaskAction) -> String {
    let value = serde_json::to_value(action).unwrap_or_default();
    let name = value["type"].as_str().unwrap_or("this").replace('_', " ");
    match action {
        TaskAction::Cancel { .. } | TaskAction::Delete => format!("{name} tasks"),
        TaskAction::SetEpic { .. } => "move tasks between epics".into(),
        _ => format!("{name} them"),
    }
}

/// Waits until a task is in one of `states`, or is a draft, which nothing
/// would change; `None` if there is no such task.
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
        let task = state.read().await.tasks.placed(id)?;
        let draft = task.phase == Phase::Draft;
        let reached = states.contains(&TaskState::of(&task));
        if reached || draft || tokio::time::Instant::now() >= deadline {
            return Some(TaskWait {
                task: (&task).into(),
                timed_out: !reached && !draft,
            });
        }
        let _ = tokio::time::timeout_at(deadline, changed.changed()).await;
    }
}

/// Names the pane a CLI command runs in.
pub const PANE_HEADER: &str = "x-oodi-pane";

#[derive(Clone, Copy, Debug, Default)]
pub struct TaskCaller {
    pub(crate) pane: Option<Uuid>,
    pub(crate) peer: Option<SocketAddr>,
}

impl TaskCaller {
    pub fn from_request(headers: &HeaderMap, peer: Option<SocketAddr>) -> Self {
        let pane = headers
            .get(PANE_HEADER)
            .and_then(|pane| pane.to_str().ok()?.parse().ok());
        Self { pane, peer }
    }
}

/// Whose pane a caller is in, for what it may do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// An unfinished task's: one of its agents', or one in its workspace.
    Task(TaskId),
    /// An epic's planner's: one in its workspace, until it's cleaned up.
    Planner(crate::epics::EpicId),
}

/// Whose pane `pane` is: an unfinished task's (one of its agents', or one
/// in the workspace it owns: its window, or its shell in the worktree), or
/// an epic's planner's (in the workspace the epic owns). Panes of a
/// standalone workspace are no one's.
pub(crate) fn role_of_pane(mgr: &SessionManager, pane: Uuid) -> Option<Role> {
    let tasks = mgr.tasks.list_placed();
    if let Some(task) = tasks
        .iter()
        .find(|task| active(task) && task.agent_panes().contains(&pane))
    {
        return Some(Role::Task(task.id));
    }
    match crate::workspaces::control::of_pane(mgr, pane)?.owner? {
        crate::workspaces::Owner::Task(owner) => tasks
            .iter()
            .any(|task| task.id == owner && active(task))
            .then_some(Role::Task(owner)),
        // Until its workspace is cleaned up, also once the epic closed.
        crate::workspaces::Owner::Epic(epic) => Some(Role::Planner(epic)),
    }
}

/// Started and not finished.
fn active(task: &Task) -> bool {
    !task.phase.finished() && task.phase != Phase::Draft
}

fn unfinished(tasks: &Tasks) -> bool {
    tasks.list().iter().any(active)
}

/// Whether any epic's planner has a workspace, whose panes have rules of
/// their own.
fn planners(mgr: &SessionManager) -> bool {
    mgr.workspaces
        .list()
        .iter()
        .any(|w| !w.cleaned_up() && w.owner.is_some_and(|o| o.epic().is_some()))
}

fn task_refusal(id: TaskId) -> String {
    format!(
        "This pane belongs to task {id}, and a task's agents can't create or start tasks. Do the \
work as part of the task, create a draft task (`--draft`) for the user to start, or suggest a new \
task in your report."
    )
}

/// Refuses a caller in a task's pane, so tasks' agents don't start tasks.
#[cfg(test)]
pub(crate) async fn refuse_agents(state: &AppState, caller: TaskCaller) -> Result<(), String> {
    refuse_task_agents(state, caller, task_refusal).await
}

/// Refuses a caller in an unfinished task's pane with `refusal`'s message.
pub(crate) async fn refuse_task_agents(
    state: &AppState,
    caller: TaskCaller,
    refusal: impl Fn(TaskId) -> String,
) -> Result<(), String> {
    match role_of(state, caller).await {
        Some(Role::Task(id)) => Err(refusal(id)),
        _ => Ok(()),
    }
}

/// Whose pane the caller is in. The pane is the one the CLI names, or the
/// one the process at the other end of a local connection runs in, for MCP
/// clients and `curl`.
pub(crate) async fn role_of(state: &AppState, caller: TaskCaller) -> Option<Role> {
    let (shells, port) = {
        let mgr = state.read().await;
        if !unfinished(&mgr.tasks) && !planners(&mgr) {
            return None;
        }
        if let Some(role) = caller.pane.and_then(|pane| role_of_pane(&mgr, pane)) {
            return Some(role);
        }
        let shells: HashMap<u32, Uuid> = mgr
            .shell_pids()
            .into_iter()
            .map(|(pane, shell, _)| (shell, pane))
            .collect();
        (shells, mgr.port())
    };
    let peer = caller.peer?;
    let pane = match crate::pane_ports::snapshot(std::time::Instant::now()).await {
        Ok(snapshot) => snapshot.client_pane(&shells, peer, port),
        Err(error) => {
            tracing::warn!("cannot tell which pane creates a task: {error}");
            None
        }
    };
    role_of_pane(&*state.read().await, pane?)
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
            forge: crate::forge::Forge::Github,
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
            let attention = [TaskState::Attention];
            async move { wait(&state, id, &attention, Duration::from_secs(30)).await }
        });
        tokio::task::yield_now().await;
        let mgr = tasks().await;
        assert!(mgr.tasks.remove(id).is_err());
        mgr.tasks.update(id, |t| t.phase = Phase::Done);
        mgr.tasks.remove(id).unwrap();
        drop(mgr);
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
            let request = super::super::act(
                &state,
                id,
                super::super::TaskAction::Cancel {
                    keep_workspace: false,
                },
            );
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
        set(Box::new(move |t| t.implementer_pane = None)).await;
        state
            .read()
            .await
            .tasks
            .set_workspace(id, |w| w.window_id = Some(window));
        assert!(refuse_agents(&state, caller).await.is_err());

        set(Box::new(|t| t.phase = Phase::Canceled)).await;
        assert!(refuse_agents(&state, caller).await.is_ok());
    }

    #[test]
    fn new_tasks_take_draft_beside_the_request() {
        let new: NewTask = serde_json::from_value(serde_json::json!({
            "title": "t", "profile": "p", "draft": true,
        }))
        .unwrap();
        assert!(new.draft);
        assert!(matches!(new.request, TaskRequest::Profile(_)));
        let new: NewTask =
            serde_json::from_value(serde_json::json!({"title": "t", "repo": "/r"})).unwrap();
        assert!(!new.draft);
        let unknown = serde_json::json!({"title": "t", "repo": "/r", "drafts": true});
        assert!(serde_json::from_value::<NewTask>(unknown).is_err());
    }

    fn request() -> TaskRequest {
        TaskRequest::Explicit(super::super::tests::spec())
    }

    #[tokio::test]
    async fn drafts_are_saved_amended_started_and_deleted() {
        let (state, _, _) = app().await;
        let caller = TaskCaller::from_request(&HeaderMap::new(), None);
        let draft = create(&state, caller, request(), &[], true, None)
            .await
            .ok()
            .unwrap();
        assert_eq!(draft.state, TaskState::Draft);
        let id = draft.id;
        let task = state.read().await.tasks.get(id).unwrap();
        assert_eq!(task.phase, Phase::Draft);
        assert_eq!(task.title, "Fix it");
        assert_eq!(task.request, Some(request()));

        // Checked as a create is.
        let mut invalid = super::super::tests::spec();
        invalid.title = " ".into();
        let invalid = TaskRequest::Explicit(invalid);
        assert!(create(&state, caller, invalid.clone(), &[], true, None)
            .await
            .is_err());
        let update = |request| TaskAction::UpdateDraft {
            request: Box::new(request),
            epic: None,
        };
        assert!(act(&state, caller, id, update(invalid.clone()))
            .await
            .is_err());
        let start_with = |request| TaskAction::Start {
            request,
            epic: None,
        };
        assert!(act(&state, caller, id, start_with(Some(Box::new(invalid))))
            .await
            .is_err());
        assert_eq!(
            state.read().await.tasks.get(id).unwrap().request,
            Some(request())
        );

        let mut amended = super::super::tests::spec();
        amended.title = "Fix it better".into();
        amended.stages.clear();
        let amended = TaskRequest::Explicit(amended);
        act(&state, caller, id, update(amended.clone()))
            .await
            .unwrap();
        let task = state.read().await.tasks.get(id).unwrap();
        assert_eq!(task.title, "Fix it better");
        assert!(task.stages.is_empty());
        assert_eq!(task.request, Some(amended.clone()));

        // A draft waits for nothing.
        let outcome = wait(&state, id, &SETTLED, Duration::from_secs(30))
            .await
            .unwrap();
        assert_eq!(outcome.task.state, TaskState::Draft);
        assert!(!outcome.timed_out);
        // Nor can it be canceled or have its stages changed.
        assert!(act(
            &state,
            caller,
            id,
            TaskAction::Cancel {
                keep_workspace: false
            }
        )
        .await
        .is_err());
        let stages = TaskAction::AddStages {
            stages: super::super::tests::spec().stages,
        };
        assert!(act(&state, caller, id, stages).await.is_err());

        let mut starting = super::super::tests::spec();
        starting.title = "Fix the draft at start".into();
        let starting = TaskRequest::Explicit(starting);
        act(&state, caller, id, start_with(Some(Box::new(starting))))
            .await
            .unwrap();
        let task = state.read().await.tasks.get(id).unwrap();
        assert_eq!(task.id, id);
        assert_eq!(task.phase, Phase::Setup);
        assert_eq!(task.title, "Fix the draft at start");
        assert_eq!(task.request, None);
        assert_eq!(TaskState::of(&task), TaskState::Running);
        for action in [start_with(None), update(amended), TaskAction::Delete] {
            assert!(act(&state, caller, id, action).await.is_err());
        }

        let other = create(&state, caller, request(), &[], true, None)
            .await
            .ok()
            .unwrap();
        act(&state, caller, other.id, TaskAction::Delete)
            .await
            .unwrap();
        assert!(state.read().await.tasks.get(other.id).is_none());
    }

    #[tokio::test]
    async fn tasks_panes_may_draft_but_not_start_or_change_tasks() {
        let (state, id, pane) = app().await;
        state
            .read()
            .await
            .tasks
            .update(id, |t| t.implementer_pane = Some(pane));
        let mut headers = HeaderMap::new();
        headers.insert(PANE_HEADER, pane.to_string().parse().unwrap());
        let caller = TaskCaller::from_request(&headers, None);

        assert!(matches!(
            create(&state, caller, request(), &[], false, None).await,
            Err(CreateError::TaskPane(_))
        ));
        let draft = create(&state, caller, request(), &[], true, None)
            .await
            .ok()
            .unwrap();
        // Nor edit or delete them.
        let update = TaskAction::UpdateDraft {
            request: Box::new(request()),
            epic: None,
        };
        let error = act(&state, caller, draft.id, update).await.unwrap_err();
        assert!(error.contains("can't edit drafts"), "{error}");
        let error = act(&state, caller, draft.id, TaskAction::Delete)
            .await
            .unwrap_err();
        assert!(error.contains("can't delete tasks"), "{error}");
        let error = act(
            &state,
            caller,
            draft.id,
            TaskAction::Start {
                request: Some(Box::new(request())),
                epic: None,
            },
        )
        .await
        .unwrap_err();
        assert!(error.contains(&format!("task {id}")), "{error}");
        act(&state, TaskCaller::default(), draft.id, TaskAction::Delete)
            .await
            .unwrap();

        // Drafts don't make their creators' panes a task's.
        let draft = create(&state, caller, request(), &[], true, None)
            .await
            .ok()
            .unwrap();
        state
            .read()
            .await
            .tasks
            .update(id, |t| t.phase = Phase::Canceled);
        assert!(refuse_agents(&state, caller).await.is_ok());
        let anyone = TaskCaller::from_request(&HeaderMap::new(), None);
        act(
            &state,
            anyone,
            draft.id,
            TaskAction::Start {
                request: None,
                epic: None,
            },
        )
        .await
        .unwrap();
    }
}
