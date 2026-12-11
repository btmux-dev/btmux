//! What the control socket, REST, MCP, and `oodi workspace` share to create
//! and act on standalone workspaces: setting them up, starting their first
//! agent, and the checks before cleaning one up.

use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::lifecycle::{self, Cleanup, Start};
use super::{
    git, Owner, Workspace, WorkspaceAgent, WorkspaceId, WorkspaceInterface, WorkspacePhase,
};
use crate::session::manager::SessionManager;
use crate::tasks::control::TaskCaller;
use crate::tasks::AgentCli;
use crate::ws::control::broadcast_state;
use crate::AppState;

/// A workspace to create.
#[derive(Deserialize, schemars::JsonSchema, Clone, Debug, Default)]
#[serde(deny_unknown_fields)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct NewWorkspace {
    /// A directory in a Git repository (absolute), or a URL to clone.
    pub repo: String,
    /// A short name; by default the prompt's first line, else the branch.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub title: Option<String>,
    /// The first agent's first prompt, sent as written; nothing about
    /// reports or pull requests is added.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub prompt: Option<String>,
    /// The branch to start from; by default the remote's default branch.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub base: Option<String>,
    /// A tag, branch, or commit to check out detached, with no branch,
    /// instead of a branch from `base`.
    #[serde(default, rename = "ref")]
    #[cfg_attr(test, ts(optional, rename = "ref"))]
    #[cfg_attr(test, schema(rename = "ref"))]
    #[schemars(rename = "ref")]
    pub git_ref: Option<String>,
    /// The branch: a local one to work on, which cleanup never deletes;
    /// else `origin`'s, through a local branch tracking it that cleanup
    /// deletes (keeping `origin`'s); else a new one; by default a new `ws-N`.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub branch: Option<String>,
    /// How the first agent runs: chat, terminal, or none; by default
    /// `[workspaces] interface`, else `[tasks] interface`'s.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub interface: Option<WorkspaceInterface>,
    /// claude, codex, agy, or grok; by default `[chat] default-agent`.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub agent: Option<AgentCli>,
    /// The agent's model; by default the CLI's.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub model: Option<String>,
    /// The agent's effort; by default the CLI's.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub effort: Option<String>,
}

/// What can be done to a workspace.
#[derive(Serialize, Deserialize, schemars::JsonSchema, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum WorkspaceAction {
    /// Open a window on the worktree again if its own was closed.
    Open,
    /// Set it up again after an error, or start its agent again after that
    /// failed.
    Retry,
    /// Check its Git state now.
    Refresh,
    /// Remove its worktree, window, and branch (only one setup created).
    /// Refused while it has uncommitted changes, commits no other branch,
    /// tag, or remote branch has on the branch it deletes (none with
    /// `keep_branch`) or a detached HEAD, programs running in its panes, or
    /// Git can't tell, unless `force`; the refusal lists them.
    CleanUp {
        #[serde(default)]
        #[cfg_attr(test, ts(as = "Option<bool>", optional))]
        force: bool,
        #[serde(default)]
        #[cfg_attr(test, ts(as = "Option<bool>", optional))]
        keep_branch: bool,
    },
    /// Forget a cleaned-up workspace.
    Delete,
    /// Make it task `task`'s, which then owns it: the task skips setup and
    /// works on the workspace's branch, from its base (a detached one's,
    /// once on a branch, is `task`'s `base` or the remote's default), and
    /// its first step goes to the workspace's agent if that is an idle
    /// Claude Code or Codex chat and the task runs chats, switched to the task's approval mode, else
    /// to a new one. `task` takes
    /// create_task's fields; `repo` is the workspace's, and `title` its
    /// title unless given. Refused for a detached checkout until its
    /// worktree is on a branch, and from the panes of an unfinished task.
    Promote {
        task: Box<crate::tasks::TaskRequest>,
    },
}

/// A workspace with what's derived from it.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct WorkspaceSummary {
    #[serde(flatten)]
    pub workspace: Workspace,
    /// Merged and clean for `[workspaces] stale-after-days`: safe to clean up.
    pub stale: bool,
    /// The epic its task belongs to, or whose planner works in it.
    pub epic: Option<WorkspaceEpic>,
}

/// The epic a workspace's task belongs to, or that owns it, for its agents.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct WorkspaceEpic {
    pub id: crate::epics::EpicId,
    pub title: String,
    /// Its docs folder.
    pub dir: Option<String>,
}

impl WorkspaceSummary {
    pub fn of(mgr: &SessionManager, workspace: Workspace) -> Self {
        let days = mgr.file_config().workspaces.stale_after_days;
        let epic = match workspace.owner {
            Some(Owner::Task(task)) => mgr.tasks.get(task).and_then(|t| t.epic),
            Some(Owner::Epic(epic)) => Some(epic),
            None => None,
        };
        let epic = epic
            .and_then(|id| mgr.epics.get(id))
            .map(|epic| WorkspaceEpic {
                id: epic.id,
                dir: mgr
                    .epics
                    .dir(epic.id)
                    .map(|dir| dir.to_string_lossy().into_owned()),
                title: epic.title,
            });
        Self {
            stale: workspace.stale(days, crate::tasks::now()),
            workspace,
            epic,
        }
    }
}

/// Why a cleanup was refused.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum CleanupReason {
    /// Uncommitted or untracked changes, which removing the worktree deletes.
    Changes {
        count: u32,
        /// The first few, as `git status` names them.
        files: Vec<String>,
    },
    /// Commits no other branch, tag, or remote branch has, which deleting
    /// the branch, or removing a detached checkout, loses.
    Commits {
        count: u32,
        /// `None` for a detached checkout, whose commits no branch keeps.
        branch: Option<String>,
    },
    /// Programs running in the workspace's panes; idle agents don't count.
    Programs { programs: Vec<RunningProgram> },
    /// Git couldn't tell what cleaning up would lose.
    Unverified { error: String },
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct RunningProgram {
    pub pane_id: Uuid,
    pub program: String,
}

/// A refused action: why, and for a refused cleanup, what would be lost.
#[derive(Serialize, Deserialize, Debug)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct WorkspaceError {
    pub error: String,
    pub reasons: Vec<CleanupReason>,
}

pub enum ActError {
    Missing(WorkspaceId),
    Refused(WorkspaceError),
}

impl ActError {
    pub fn message(self) -> String {
        match self {
            Self::Missing(id) => format!("No workspace W{id}"),
            Self::Refused(error) => error.error,
        }
    }

    fn conflict(error: impl Into<String>) -> Self {
        Self::Refused(WorkspaceError {
            error: error.into(),
            reasons: Vec::new(),
        })
    }
}

pub use crate::tasks::control::CreateError;

/// The process group the CLI runs in, sent with its pane.
pub const PGRP_HEADER: &str = "x-oodi-pgrp";

/// Who asks: the CLI names its pane and process group, which a cleanup
/// doesn't count as a program running in the workspace; a promotion checks
/// the caller isn't a task's agent.
#[derive(Clone, Copy, Debug, Default)]
pub struct Caller {
    pub pane: Option<Uuid>,
    pub pgrp: Option<crate::process::Pid>,
    pub peer: Option<std::net::SocketAddr>,
    /// A pane whose agent the cleanup ends on purpose, which doesn't count
    /// as a program running: an epic's planner, as its epic closes.
    pub ending: Option<Uuid>,
}

impl Caller {
    pub fn from_request(
        headers: &axum::http::HeaderMap,
        peer: Option<std::net::SocketAddr>,
    ) -> Self {
        let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
        Self {
            pane: header(crate::tasks::control::PANE_HEADER).and_then(|v| v.parse().ok()),
            pgrp: header(PGRP_HEADER).and_then(|v| v.parse().ok()),
            peer,
            ending: None,
        }
    }

    /// A control socket's or MCP's caller, which names no process group.
    pub fn of_task_caller(caller: TaskCaller) -> Self {
        Self {
            pane: caller.pane,
            pgrp: None,
            peer: caller.peer,
            ending: None,
        }
    }

    fn task_caller(&self) -> TaskCaller {
        TaskCaller {
            pane: self.pane,
            peer: self.peer,
        }
    }

    /// Whether `pane`'s foreground program is the caller.
    fn runs_in(&self, mgr: &SessionManager, pane: Uuid) -> bool {
        self.pane == Some(pane)
            && self.pgrp.is_some()
            && mgr.find_pane(pane).and_then(|p| p.pty.foreground_pgrp()) == self.pgrp
    }
}

const MAX_NAME: usize = 200;
/// Files a refusal names.
const MAX_FILES: usize = 20;

/// A branch, ref, model, or effort as given, trimmed; refused if it could
/// pass for an option or holds whitespace or control characters.
fn checked_name(value: Option<&str>, what: &str) -> Result<Option<String>, String> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if value.starts_with('-')
        || value.len() > MAX_NAME
        || value.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err(format!("Invalid {what}: {value:?}"));
    }
    Ok(Some(value.to_string()))
}

/// The workspace `new` asks for, numbered `id`, before setup.
fn checked(
    new: NewWorkspace,
    config: &crate::config::FileConfig,
) -> Result<impl FnOnce(WorkspaceId) -> Workspace, String> {
    let repo = crate::tasks::check_repo(&new.repo)?;
    let base = crate::tasks::check_base(new.base.as_deref())?;
    let git_ref = checked_name(new.git_ref.as_deref(), "ref")?;
    let branch = checked_name(new.branch.as_deref(), "branch name")?;
    if git_ref.is_some() && (base.is_some() || branch.is_some()) {
        return Err("A detached checkout of a ref takes no base or branch".into());
    }
    let model = checked_name(new.model.as_deref(), "model")?;
    let effort = checked_name(new.effort.as_deref(), "effort")?;
    // As written: trimmed only to tell a blank one.
    let prompt = new.prompt.filter(|p| !p.trim().is_empty());
    if prompt
        .as_ref()
        .is_some_and(|p| p.len() > crate::tasks::MAX_BODY)
    {
        return Err("The prompt is over 64 KiB".into());
    }
    let interface = new
        .interface
        .unwrap_or_else(|| config.workspaces.interface(&config.tasks));
    let agent = (interface != WorkspaceInterface::None).then(|| WorkspaceAgent {
        interface,
        cli: new.agent.unwrap_or(config.chat.default_agent),
        model,
        effort,
        prompt: prompt.clone(),
        pane_id: None,
        chat_id: None,
        error: None,
        launched_at: None,
    });
    let title = new
        .title
        .as_deref()
        .map(|t| crate::tasks::trimmed(t, crate::tasks::MAX_TITLE))
        .filter(|t| !t.is_empty())
        .or_else(|| {
            let line = prompt.as_deref()?.lines().find(|l| !l.trim().is_empty())?;
            Some(crate::tasks::trimmed(line, 80))
        });
    Ok(move |id| {
        let title = title
            .or_else(|| branch.clone())
            .or_else(|| git_ref.clone())
            .unwrap_or_else(|| format!("ws-{id}"));
        Workspace {
            base: git_ref.clone().or(base),
            detached: git_ref.is_some(),
            requested_branch: branch,
            agent,
            ..Workspace::new(id, title, repo, None)
        }
    })
}

/// Creates a standalone workspace and starts setting it up. Refused from
/// the panes of an unfinished task.
pub async fn create(
    state: &AppState,
    caller: TaskCaller,
    new: NewWorkspace,
) -> Result<WorkspaceSummary, CreateError> {
    crate::tasks::control::refuse_task_agents(state, caller, |id| {
        format!(
            "This pane belongs to task {id}, and a task's agents can't create workspaces. Do the \
work as part of the task, or suggest it in your report."
        )
    })
    .await
    .map_err(CreateError::TaskPane)?;
    let mgr = state.read().await;
    let make = checked(new, mgr.file_config()).map_err(CreateError::Invalid)?;
    let id = mgr.workspaces.transact(|saved| saved.insert(make));
    let ws = mgr
        .workspaces
        .get(id)
        .ok_or_else(|| CreateError::Invalid("The workspace was deleted".into()))?;
    let summary = WorkspaceSummary::of(&mgr, ws);
    let workspaces = mgr.workspaces.clone();
    drop(mgr);
    spawn_setup(state, &workspaces, id);
    Ok(summary)
}

/// Sets the workspace up in the background, unless a setup or cleanup has it.
pub(crate) fn spawn_setup(
    state: &AppState,
    workspaces: &std::sync::Arc<super::Workspaces>,
    id: WorkspaceId,
) {
    if let Some(busy) = workspaces.claim(id) {
        spawn_claimed(state, id, busy);
    }
}

fn spawn_claimed(state: &AppState, id: WorkspaceId, busy: super::Busy) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = set_up(&state, id, busy).await {
            tracing::warn!("workspace W{id}: {error}");
        }
    });
}

/// Sets a standalone workspace or an epic's planner's up, then starts its
/// agent.
async fn set_up(state: &AppState, id: WorkspaceId, _busy: super::Busy) -> Result<(), String> {
    let workspaces = state.read().await.workspaces.clone();
    let ws = workspaces
        .get(id)
        .ok_or_else(|| format!("No workspace W{id}"))?;
    let owner = ws.owner;
    if owner.is_some_and(|o| o.task().is_some()) {
        return Ok(());
    }
    let name = default_branch(id, owner);
    let start = match (&ws.requested_branch, ws.detached) {
        (_, true) => Start::Detached(&name),
        (Some(branch), false) => Start::Named(branch),
        (None, false) => Start::New(&name),
    };
    // A planner's only while its epic is open.
    let wanted = move |mgr: &SessionManager| {
        let open = owner
            .and_then(Owner::epic)
            .is_none_or(|epic| crate::epics::planner::wanted(mgr, epic));
        open && mgr
            .workspaces
            .get(id)
            .is_some_and(|w| !w.cleaned_up() && w.owner == owner)
    };
    lifecycle::setup(state, id, start, false, &wanted).await?;
    launch_agent_in(state, id, None).await;
    workspaces.request_check(id);
    Ok(())
}

/// The branch oodi names when none was asked for: `epic-N-planner` for an
/// epic's planner, else `ws-N`.
fn default_branch(id: WorkspaceId, owner: Option<Owner>) -> String {
    match owner.and_then(Owner::epic) {
        Some(epic) => format!("epic-{epic}-planner"),
        None => format!("ws-{id}"),
    }
}

/// Starts the workspace's first agent in `target`, else its shell's pane,
/// once. An epic's planner gets its job and the epic's context as its
/// prompt, and the epic's folder.
pub(crate) async fn launch_agent_in(state: &AppState, id: WorkspaceId, target: Option<Uuid>) {
    let (agent, pane, epic) = {
        let mgr = state.read().await;
        let Some(ws) = mgr.workspaces.get(id) else {
            return;
        };
        let (Some(agent), Some(pane)) = (ws.agent, target.or(ws.shell_pane)) else {
            return;
        };
        let epic = ws.owner.and_then(Owner::epic);
        // No planner for an epic that closed (its cleanup failed).
        if ws.phase != WorkspacePhase::Active
            || agent.pane_id.is_some()
            || mgr.find_pane(pane).is_none()
            || epic.is_some_and(|epic| !crate::epics::planner::wanted(&mgr, epic))
        {
            return;
        }
        (agent, pane, epic)
    };
    let planner = match epic {
        Some(epic) => match crate::epics::planner::prompt(state, epic, "").await {
            Ok(prompt) => {
                let dirs = crate::epics::planner::add_dirs(&*state.read().await, epic);
                Some((prompt, dirs))
            }
            Err(error) => {
                state.read().await.workspaces.update(id, |w| {
                    if let Some(agent) = &mut w.agent {
                        agent.error = Some(error);
                    }
                });
                return;
            }
        },
        None => None,
    };
    let chat = (agent.interface == WorkspaceInterface::Chat).then(Uuid::new_v4);
    // Recorded first, so the pane's `run-agent` finds it.
    state.read().await.workspaces.update(id, |w| {
        if let Some(agent) = &mut w.agent {
            agent.pane_id = Some(pane);
            agent.chat_id = chat;
            agent.error = None;
            agent.launched_at = Some(crate::tasks::now());
        }
    });
    let result = match agent.interface {
        WorkspaceInterface::Chat => {
            let (prompt, add_dirs) = match planner {
                Some((prompt, dirs)) => (Some(prompt), dirs),
                None => (agent.prompt.clone(), Vec::new()),
            };
            let launch = crate::chat::store::Launch {
                agent: agent.cli,
                model: agent.model.clone(),
                effort: agent.effort.clone(),
                resume: None,
                chat,
                prompt,
                add_dirs,
            };
            crate::chat::sockets::start(state, pane, launch).await
        }
        WorkspaceInterface::Terminal => {
            let command = {
                let mgr = state.read().await;
                match mgr.find_pane(pane) {
                    // Leading space: kept out of shell history.
                    Some(p) => format!(" {} workspace run-agent", p.pty.shell_bin()),
                    None => return,
                }
            };
            // Never after a draft, or into a program, that came meanwhile.
            crate::automation::run_in_shell(state, pane, &command).await
        }
        WorkspaceInterface::None => Ok(()),
    };
    if let Err(error) = result {
        tracing::warn!("workspace W{id}: can't start its agent: {error}");
        state.read().await.workspaces.update(id, |w| {
            if let Some(agent) = &mut w.agent {
                agent.pane_id = None;
                agent.launched_at = None;
                agent.chat_id = None;
                agent.error = Some(error);
            }
        });
    }
}

/// After a restart: goes on with setups it interrupted and starts agents
/// it didn't.
pub(super) async fn resume(state: &AppState) {
    let workspaces = state.read().await.workspaces.clone();
    let mine = |w: &Workspace| w.owner.is_none_or(|o| o.epic().is_some());
    for ws in workspaces.list().into_iter().filter(mine) {
        match ws.phase {
            WorkspacePhase::Setup => spawn_setup(state, &workspaces, ws.id),
            WorkspacePhase::Active => launch_agent_in(state, ws.id, None).await,
            WorkspacePhase::Error | WorkspacePhase::CleanedUp => {}
        }
    }
}

/// Resumes interrupted setups and starts the stale checker.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        resume(&state).await;
        super::stale::run(state).await;
    });
}

/// The workspace `pane` is in: the one whose window it's in, else the one
/// whose worktree holds its directory (the innermost).
pub fn of_pane(mgr: &SessionManager, pane: Uuid) -> Option<Workspace> {
    let window = super::window_of(mgr, pane);
    let cwd = mgr.find_pane(pane).and_then(|p| p.pty.local_cwd());
    let list = mgr.workspaces.list();
    let live = || list.iter().filter(|w| !w.cleaned_up());
    live()
        .find(|w| window.is_some() && w.window_id == window)
        .or_else(|| {
            live()
                .filter(|w| w.holds(None, cwd.as_deref()))
                .max_by_key(|w| w.worktree.as_ref().map_or(0, String::len))
        })
        .cloned()
}

/// Runs an action on a workspace; the workspace after it, unless deleted.
pub async fn act(
    state: &AppState,
    id: WorkspaceId,
    action: WorkspaceAction,
    caller: Caller,
) -> Result<Option<WorkspaceSummary>, ActError> {
    let ws = state
        .read()
        .await
        .workspaces
        .get(id)
        .ok_or(ActError::Missing(id))?;
    if let Some(owner) = ws.owner {
        if matches!(action, WorkspaceAction::Promote { .. }) {
            return Err(ActError::conflict(format!(
                "W{id} already belongs to {}",
                owner.describe()
            )));
        }
        // A planner's is retried while its epic is open, which starts its
        // agent, and cleaned up only once it closed; deleted once cleaned up,
        // as a standalone one is.
        let allowed = match (owner, &action) {
            (_, WorkspaceAction::Open | WorkspaceAction::Refresh) => true,
            (Owner::Task(_), _) => false,
            (Owner::Epic(_), WorkspaceAction::Delete) => true,
            (Owner::Epic(epic), WorkspaceAction::Retry) => {
                crate::epics::planner::wanted(&*state.read().await, epic)
            }
            (Owner::Epic(epic), _) => !crate::epics::planner::wanted(&*state.read().await, epic),
        };
        if !allowed {
            return Err(ActError::conflict(match (owner, &action) {
                (Owner::Epic(epic), WorkspaceAction::Retry) => {
                    format!("E{epic} isn't open, so its planner doesn't start: clean W{id} up")
                }
                _ => owned_message(id, owner),
            }));
        }
    }
    match action {
        WorkspaceAction::Open => open(state, &ws).await?,
        WorkspaceAction::Retry => retry(state, &ws).await?,
        WorkspaceAction::Refresh => state.read().await.workspaces.request_check(id),
        WorkspaceAction::CleanUp { force, keep_branch } => {
            // Its own task, so it finishes when it closes the caller's pane.
            let state = state.clone();
            let owner = ws.owner;
            tokio::spawn(async move {
                clean_up_owned(&state, id, owner, force, keep_branch, caller).await
            })
            .await
            .map_err(|e| ActError::conflict(format!("W{id}'s cleanup failed: {e}")))??
        }
        WorkspaceAction::Promote { task } => {
            // A task starts, outside any epic: neither tasks' agents nor
            // planners may.
            let refusal = match crate::tasks::control::role_of(state, caller.task_caller()).await {
                Some(crate::tasks::control::Role::Task(task)) => Some(format!(
                    "This pane belongs to task {task}, and a task's agents can't promote \
workspaces. Suggest it in your report instead."
                )),
                Some(crate::tasks::control::Role::Planner(epic)) => Some(format!(
                    "This pane is epic E{epic}'s planner's, which can't promote workspaces: that \
starts a task outside the epic. Suggest it to the user instead."
                )),
                None => None,
            };
            if let Some(refusal) = refusal {
                return Err(ActError::conflict(refusal));
            }
            // Its own task, so it finishes when the caller goes.
            let state = state.clone();
            let task = *task;
            tokio::spawn(async move { crate::tasks::promote(&state, id, task).await })
                .await
                .map_err(|e| ActError::conflict(format!("W{id}'s promotion failed: {e}")))?
                .map_err(ActError::conflict)?;
        }
        WorkspaceAction::Delete => {
            state
                .read()
                .await
                .workspaces
                .remove(id, |w| {
                    if w.cleaned_up() {
                        Ok(())
                    } else {
                        Err(format!("Clean W{id} up before deleting it"))
                    }
                })
                .map_err(ActError::conflict)?;
            return Ok(None);
        }
    }
    let mgr = state.read().await;
    Ok(mgr
        .workspaces
        .get(id)
        .map(|ws| WorkspaceSummary::of(&mgr, ws)))
}

async fn open(state: &AppState, ws: &Workspace) -> Result<(), ActError> {
    if ws.phase != WorkspacePhase::Active {
        return Err(ActError::conflict(match ws.phase {
            WorkspacePhase::CleanedUp => format!("W{} was cleaned up", ws.id),
            _ => format!("W{} isn't set up", ws.id),
        }));
    }
    let id = ws.id;
    let workspaces = state.read().await.workspaces.clone();
    // One at a time, so two can't each open a window, and not during a
    // cleanup.
    let _opening = workspaces.opening.lock().await;
    let _busy = workspaces
        .claim(id)
        .ok_or_else(|| ActError::conflict(format!("W{id} is busy")))?;
    let ws = workspaces.get(id).ok_or(ActError::Missing(id))?;
    if ws.phase != WorkspacePhase::Active {
        return Err(ActError::conflict(format!("W{id} isn't set up")));
    }
    {
        let mgr = state.read().await;
        let window = mgr
            .sessions
            .iter()
            .flat_map(|s| &s.windows)
            .find(|w| Some(w.id) == ws.window_id);
        if let Some(window) = window {
            // Its shell, else the pane the window shows.
            let live = |pane: &Uuid| window.panes.iter().any(|p| p.id == *pane);
            let pane = ws
                .shell_pane
                .filter(live)
                .or_else(|| window.panes.get(window.active_pane).map(|p| p.id))
                .or_else(|| window.panes.first().map(|p| p.id));
            if let Some(pane) = pane {
                workspaces.update(id, |w| w.shell_pane = Some(pane));
                return Ok(());
            }
        }
    }
    let wanted =
        move |mgr: &SessionManager| mgr.workspaces.get(id).is_some_and(|w| !w.cleaned_up());
    lifecycle::reopen_window(state, id, &wanted)
        .await
        .map(drop)
        .map_err(ActError::conflict)
}

/// Sets workspace `id` up again after an error.
pub(crate) async fn retry_setup(state: &AppState, id: WorkspaceId) -> Result<(), ActError> {
    let ws = state
        .read()
        .await
        .workspaces
        .get(id)
        .ok_or(ActError::Missing(id))?;
    retry(state, &ws).await
}

async fn retry(state: &AppState, ws: &Workspace) -> Result<(), ActError> {
    let busy = |id| ActError::conflict(format!("W{id} is busy"));
    match ws.phase {
        WorkspacePhase::Error | WorkspacePhase::Setup => {
            let workspaces = state.read().await.workspaces.clone();
            // Not while a setup runs; it ends in an error or active.
            let claimed = workspaces.claim(ws.id).ok_or_else(|| busy(ws.id))?;
            // Saved before it starts, so a restart goes on with it.
            let setting_up = workspaces.update(ws.id, |w| {
                let retried = matches!(w.phase, WorkspacePhase::Error | WorkspacePhase::Setup);
                if retried {
                    w.phase = WorkspacePhase::Setup;
                    w.error = None;
                }
                retried
            });
            if setting_up != Some(true) {
                return Err(ActError::conflict(format!(
                    "W{} has nothing to retry",
                    ws.id
                )));
            }
            spawn_claimed(state, ws.id, claimed);
            Ok(())
        }
        WorkspacePhase::Active if ws.agent.as_ref().is_some_and(|a| a.error.is_some()) => {
            launch_agent_in(state, ws.id, None).await;
            Ok(())
        }
        _ => Err(ActError::conflict(format!(
            "W{} has nothing to retry",
            ws.id
        ))),
    }
}

/// Whether the pane's program is an agent waiting for the user, which
/// cleanup may stop.
fn idle_agent(mgr: &SessionManager, pane: Uuid) -> bool {
    use crate::session::AgentState;
    mgr.agent_status(pane)
        .is_some_and(|status| matches!(status.state, AgentState::Idle | AgentState::Done))
}

/// The panes in the workspace: in its window, or in its worktree.
fn panes_of(mgr: &SessionManager, ws: &Workspace) -> Vec<Uuid> {
    let mut panes: Vec<Uuid> = mgr
        .sessions
        .iter()
        .flat_map(|s| &s.windows)
        .filter(|w| Some(w.id) == ws.window_id)
        .flat_map(|w| w.panes.iter().map(|p| p.id))
        .collect();
    if let Some(worktree) = ws.worktree.as_deref() {
        panes.extend(mgr.panes_under(&[Path::new(worktree)]));
    }
    panes.sort();
    panes.dedup();
    panes
}

/// What cleaning the workspace up would lose, or stop. The caller's own
/// program doesn't count.
pub async fn holds(
    state: &AppState,
    ws: &Workspace,
    keep_branch: bool,
    caller: Caller,
) -> Vec<CleanupReason> {
    let mut reasons = git_holds(ws, keep_branch).await;
    let mgr = state.read().await;
    let programs: Vec<RunningProgram> = panes_of(&mgr, ws)
        .into_iter()
        .filter(|pane| {
            !idle_agent(&mgr, *pane) && !caller.runs_in(&mgr, *pane) && caller.ending != Some(*pane)
        })
        .filter_map(|pane_id| {
            let pane = mgr.find_pane(pane_id)?;
            let program = match &pane.chat {
                // Its foreground program is oodi's host.
                Some(_) => mgr
                    .agent_status(pane_id)
                    .and_then(|s| s.agent)
                    .unwrap_or_else(|| "a chat's agent".into()),
                None => pane.pty.foreground_program()?,
            };
            Some(RunningProgram { pane_id, program })
        })
        .collect();
    if !programs.is_empty() {
        reasons.push(CleanupReason::Programs { programs });
    }
    reasons
}

/// What removing the worktree and deleting the branch cleanup deletes
/// would lose: changes, that branch's commits, and a detached HEAD's.
async fn git_holds(ws: &Workspace, keep_branch: bool) -> Vec<CleanupReason> {
    let mut reasons = Vec::new();
    let unverified = |error: String| {
        tracing::warn!("workspace W{}: {error}", ws.id);
        CleanupReason::Unverified { error }
    };
    let Some(root) = ws.repo_root.as_deref().map(Path::new) else {
        return reasons;
    };
    let worktree = ws.worktree.as_deref().map(Path::new).filter(|w| w.is_dir());
    let mut current = None;
    let mut detached = false;
    if let Some(worktree) = worktree {
        match git::changed_files(worktree).await {
            Ok(files) if !files.is_empty() => reasons.push(CleanupReason::Changes {
                count: files.len() as u32,
                files: files.into_iter().take(MAX_FILES).collect(),
            }),
            Ok(_) => {}
            Err(error) => reasons.push(unverified(error)),
        }
        match git::head_branch(worktree).await {
            Ok(branch) => {
                detached = branch.is_none();
                current = branch;
            }
            Err(error) => {
                reasons.push(unverified(error));
                return reasons;
            }
        }
    }
    let base_commit = ws.base_commit.as_deref();
    let target = match keep_branch {
        true => None,
        false => lifecycle::deletion_target(root, ws, current.as_deref(), true).await,
    };
    if let Some(target) = &target {
        let full = format!("refs/heads/{target}");
        let tip = git::git(
            root,
            &["for-each-ref", "--format=%(refname) %(objectname)", &full],
        )
        .await
        .map(|out| {
            out.lines()
                .find_map(|l| l.strip_prefix(&format!("{full} ")).map(str::to_owned))
        });
        match tip {
            // Gone already: nothing to delete.
            Ok(None) => {}
            Ok(Some(tip)) => match git::lost_commits(root, &tip, Some(target), base_commit).await {
                Ok(0) => {}
                Ok(count) => reasons.push(CleanupReason::Commits {
                    count,
                    branch: Some(target.clone()),
                }),
                Err(error) => reasons.push(unverified(error)),
            },
            Err(error) => reasons.push(unverified(error)),
        }
    }
    // Removing the worktree drops a detached HEAD, kept branch or not.
    if let (Some(worktree), true) = (worktree, detached) {
        let lost = match git::git(worktree, &["rev-parse", "HEAD"]).await {
            Ok(head) => git::lost_commits(root, &head, target.as_deref(), base_commit).await,
            Err(error) => Err(error),
        };
        match lost {
            Ok(0) => {}
            Ok(count) => reasons.push(CleanupReason::Commits {
                count,
                branch: None,
            }),
            Err(error) => reasons.push(unverified(error)),
        }
    }
    reasons
}

/// Why a workspace that belongs to `owner` refuses an action.
fn owned_message(id: WorkspaceId, owner: Owner) -> String {
    match owner {
        Owner::Task(task) => {
            format!("W{id} belongs to task {task}, which cleans it up; act on the task instead")
        }
        Owner::Epic(epic) => format!(
            "W{id} belongs to epic E{epic}'s planner, and is cleaned up when the epic closes \
(`oodi epic close E{epic}`)"
        ),
    }
}

fn describe_owner(owner: Option<Owner>) -> String {
    owner.map_or_else(|| "no one".into(), Owner::describe)
}

pub(crate) fn describe(id: WorkspaceId, reasons: &[CleanupReason]) -> String {
    let lines: Vec<String> = reasons
        .iter()
        .map(|reason| match reason {
            CleanupReason::Changes { count: 1, .. } => "1 file has uncommitted changes".to_string(),
            CleanupReason::Changes { count, .. } => {
                format!("{count} files have uncommitted changes")
            }
            CleanupReason::Commits { count, branch } => {
                let commits = match count {
                    1 => "1 commit".to_string(),
                    count => format!("{count} commits"),
                };
                match branch {
                    Some(branch) => format!(
                        "{commits} on {branch}, which cleanup deletes, are on no other branch, tag, or remote branch"
                    ),
                    None => format!("{commits} on its detached HEAD are on no branch"),
                }
            }
            CleanupReason::Programs { programs } => {
                let names: Vec<&str> = programs.iter().map(|p| p.program.as_str()).collect();
                format!("its panes run {}", names.join(", "))
            }
            CleanupReason::Unverified { error } => {
                format!("Git couldn't check what it would lose ({error})")
            }
        })
        .collect();
    let branch = reasons.iter().any(|r| {
        matches!(
            r,
            CleanupReason::Commits {
                branch: Some(_),
                ..
            }
        )
    });
    format!(
        "W{id} wasn't cleaned up: {}. Clean it up anyway with force{}.",
        lines.join("; "),
        if branch { ", or keep the branch" } else { "" }
    )
}

/// Checks what cleaning the workspace up would lose, unless `force`, then
/// stops its agents, closes its panes, and removes its worktree, window,
/// and branch (unless `keep_branch`, or setup didn't create it). A
/// workspace whose worktree is gone is only forgotten.
#[cfg(test)]
pub async fn clean_up(
    state: &AppState,
    id: WorkspaceId,
    force: bool,
    keep_branch: bool,
    caller: Caller,
) -> Result<(), ActError> {
    clean_up_owned(state, id, None, force, keep_branch, caller).await
}

/// `clean_up` for a workspace that belongs to `expected`: `None` for a
/// standalone one, an epic for its planner's.
pub async fn clean_up_owned(
    state: &AppState,
    id: WorkspaceId,
    expected: Option<Owner>,
    force: bool,
    keep_branch: bool,
    caller: Caller,
) -> Result<(), ActError> {
    let then: Then = Box::new(|| Box::pin(async { Ok(()) }));
    clean_up_owned_then(state, id, expected, force, keep_branch, caller, then).await
}

/// What runs once a cleanup's checks passed, before anything stops.
pub(crate) type Then =
    Box<dyn FnOnce() -> futures_util::future::BoxFuture<'static, Result<(), String>> + Send>;

/// `clean_up_owned`, running `then` once the workspace is claimed and
/// passed every check that comes before stopping anything (or is already
/// cleaned up); its error refuses the cleanup.
pub(crate) async fn clean_up_owned_then(
    state: &AppState,
    id: WorkspaceId,
    expected: Option<Owner>,
    force: bool,
    keep_branch: bool,
    caller: Caller,
    then: Then,
) -> Result<(), ActError> {
    let workspaces = state.read().await.workspaces.clone();
    let Some(_busy) = workspaces.claim(id) else {
        return Err(ActError::conflict(format!("W{id} is busy")));
    };
    let ws = workspaces.get(id).ok_or(ActError::Missing(id))?;
    if ws.cleaned_up() {
        return then().await.map_err(ActError::conflict);
    }
    // Checked again under the claim: a promotion may have come first.
    if ws.owner != expected {
        return Err(ActError::conflict(match ws.owner {
            Some(owner) => owned_message(id, owner),
            None => format!("W{id} no longer belongs to {}", describe_owner(expected)),
        }));
    }
    let refuse = |reasons: Vec<CleanupReason>| {
        Err(ActError::Refused(WorkspaceError {
            error: describe(id, &reasons),
            reasons,
        }))
    };
    let worktree = ws.worktree.as_deref().map(Path::new);
    let missing = worktree.is_some_and(|w| !w.exists());
    if !force && !missing {
        let reasons = holds(state, &ws, keep_branch, caller).await;
        if !reasons.is_empty() {
            return refuse(reasons);
        }
    }
    // What removal itself refuses, before anything stops.
    if let (Some(worktree), Some(root), false) =
        (worktree, ws.repo_root.as_deref().map(Path::new), missing)
    {
        if git::is_worktree(root, worktree).await {
            crate::worktree::check_removable(worktree, force)
                .await
                .map_err(|e| ActError::conflict(format!("W{id} wasn't cleaned up: {e}")))?;
        }
    }
    then().await.map_err(ActError::conflict)?;
    let panes = {
        let mgr = state.read().await;
        panes_of(&mgr, &ws)
    };
    let stopping = {
        let mgr = state.read().await;
        panes
            .iter()
            .copied()
            .filter(|pane| crate::tasks::stop_chat(&mgr, *pane))
            .collect::<Vec<_>>()
    };
    crate::tasks::wait_for_chats_to_stop(state, &stopping).await;
    {
        let mut mgr = state.write().await;
        for pane in panes {
            if mgr.find_pane(pane).is_some() {
                let _ = mgr.kill_pane_by_id(pane);
            }
        }
        broadcast_state(&mgr);
    }
    // Again, as what ran there may have changed it meanwhile.
    if !force && !missing {
        let reasons = git_holds(&ws, keep_branch).await;
        if !reasons.is_empty() {
            return refuse(reasons);
        }
    }
    let how = Cleanup {
        keep_branch: keep_branch || missing,
        force,
        renamable: true,
        delete_remote: false,
    };
    lifecycle::clean_up(state, id, how)
        .await
        .map_err(ActError::conflict)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    async fn run(dir: &Path, args: &[&str]) -> String {
        let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
        all.extend(args);
        git::git(dir, &all).await.unwrap()
    }

    /// A server with another session (the last is never closed) and a
    /// repository with a commit on main.
    async fn repo() -> (AppState, PathBuf) {
        let parent = std::env::temp_dir().join(format!("oodi-ws-ctl-{}", Uuid::new_v4()));
        let repo = crate::pane_git::real_path(&{
            std::fs::create_dir_all(parent.join("proj")).unwrap();
            parent.join("proj")
        });
        run(&repo, &["init", "-q", "-b", "main"]).await;
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]).await;
        let mut mgr = crate::tasks::tests::manager();
        mgr.create_session(Some("other".into())).await;
        (std::sync::Arc::new(tokio::sync::RwLock::new(mgr)), repo)
    }

    /// A standalone workspace without an agent, set up.
    async fn standalone(
        state: &AppState,
        repo: &Path,
        f: impl FnOnce(&mut NewWorkspace),
    ) -> Workspace {
        let mut new = NewWorkspace {
            repo: repo.display().to_string(),
            interface: Some(WorkspaceInterface::None),
            ..NewWorkspace::default()
        };
        f(&mut new);
        let make = checked(new, &crate::config::FileConfig::default()).unwrap();
        let id = state
            .read()
            .await
            .workspaces
            .transact(|saved| saved.insert(make));
        set_up_now(state, id).await.unwrap();
        let ws = state.read().await.workspaces.get(id).unwrap();
        assert_eq!(ws.phase, WorkspacePhase::Active, "{:?}", ws.error);
        ws
    }

    async fn set_up_now(state: &AppState, id: WorkspaceId) -> Result<(), String> {
        let busy = state.read().await.workspaces.claim(id).unwrap();
        set_up(state, id, busy).await
    }

    async fn clean(
        state: &AppState,
        id: WorkspaceId,
        force: bool,
        keep: bool,
    ) -> Result<(), ActError> {
        clean_up(state, id, force, keep, Caller::default()).await
    }

    fn reasons(result: Result<(), ActError>) -> Vec<CleanupReason> {
        match result {
            Err(ActError::Refused(refusal)) => refusal.reasons,
            Ok(()) => panic!("cleaned up"),
            Err(ActError::Missing(id)) => panic!("no W{id}"),
        }
    }

    async fn branches(repo: &Path) -> String {
        run(repo, &["branch", "--format=%(refname:short)"]).await
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cleanup_refuses_what_it_would_lose() {
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        assert_eq!(ws.branch.as_deref(), Some("ws-1"));
        assert!(ws.own_branch);
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());

        std::fs::write(worktree.join("new.txt"), "x").unwrap();
        assert_eq!(
            reasons(clean(&state, ws.id, false, false).await),
            [CleanupReason::Changes {
                count: 1,
                files: vec!["new.txt".into()],
            }]
        );
        run(&worktree, &["add", "new.txt"]).await;
        run(&worktree, &["commit", "-q", "-m", "new"]).await;
        assert_eq!(
            reasons(clean(&state, ws.id, false, false).await),
            [CleanupReason::Commits {
                count: 1,
                branch: Some("ws-1".into()),
            }]
        );

        // Kept, the branch keeps them; a program in its window still refuses.
        let pane = ws.shell_pane.unwrap();
        {
            let mut mgr = state.write().await;
            let pty = &mut mgr.find_pane_mut(pane).unwrap().pty;
            pty.ensure_spawned(80, 24).unwrap();
            pty.input_tx.send(b"exec sleep 30\n".to_vec()).unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let running = state
                    .read()
                    .await
                    .find_pane(pane)
                    .is_some_and(|p| p.pty.foreground_program().is_some());
                if running {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // Not the CLI that asks, from that pane's foreground.
        let pgrp = state
            .read()
            .await
            .find_pane(pane)
            .unwrap()
            .pty
            .foreground_pgrp();
        let asking = Caller {
            pane: Some(pane),
            pgrp,
            peer: None,
            ending: None,
        };
        assert_eq!(holds(&state, &ws, true, asking).await, []);
        let other = Caller {
            pane: Some(pane),
            pgrp: Some(1),
            peer: None,
            ending: None,
        };
        assert_eq!(holds(&state, &ws, true, other).await.len(), 1);
        let held = reasons(clean(&state, ws.id, false, true).await);
        let [CleanupReason::Programs { programs }] = held.as_slice() else {
            panic!("{held:?}");
        };
        assert_eq!(programs[0].pane_id, pane);
        // `coreutils` where sleep is a link to it.
        assert!(!programs[0].program.is_empty());
        assert!(worktree.exists() && branches(&repo).await.contains("ws-1"));

        // Forced, it all goes.
        clean(&state, ws.id, true, false).await.ok().unwrap();
        let cleaned = state.read().await.workspaces.get(ws.id).unwrap();
        assert!(cleaned.cleaned_up());
        assert!(!worktree.exists());
        assert!(state.read().await.find_pane(pane).is_none());
        assert!(!branches(&repo).await.contains("ws-1"));
        // Only then can it be deleted.
        act(&state, ws.id, WorkspaceAction::Delete, Caller::default())
            .await
            .ok()
            .unwrap();
        assert!(state.read().await.workspaces.get(ws.id).is_none());
    }

    #[tokio::test]
    async fn planners_branches_are_named_after_their_epic() {
        let (state, repo) = repo().await;
        let scratch = crate::epics::Scratch::new();
        state
            .write()
            .await
            .epics
            .set_dir(scratch.path().to_path_buf());
        let new = crate::epics::control::NewEpic {
            title: "Search".into(),
            ..Default::default()
        };
        let epic = crate::epics::control::create(&state, TaskCaller::default(), new)
            .await
            .unwrap()
            .epic
            .epic
            .id;
        let planner = async || {
            let id = state.read().await.workspaces.transact(|saved| {
                saved.insert(|id| {
                    let repo = repo.display().to_string();
                    Workspace::new(id, "planner".into(), repo, Some(Owner::Epic(epic)))
                })
            });
            set_up_now(&state, id).await.unwrap();
            let ws = state.read().await.workspaces.get(id).unwrap();
            assert_eq!(ws.phase, WorkspacePhase::Active, "{:?}", ws.error);
            ws
        };
        let name = format!("epic-{epic}-planner");
        let ws = planner().await;
        assert_eq!(ws.branch.as_deref(), Some(name.as_str()));
        // oodi's name, not one asked for.
        assert!(ws.own_branch && ws.requested_branch.is_none());
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        assert!(
            worktree.ends_with(format!("proj-{name}")),
            "{}",
            worktree.display()
        );

        // Taken, the next is `-2`, and so is its worktree.
        let second = planner().await;
        assert_eq!(second.branch, Some(format!("{name}-2")));
        let path = PathBuf::from(second.worktree.clone().unwrap());
        assert!(
            path.ends_with(format!("proj-{name}-2")),
            "{}",
            path.display()
        );

        let suffixed = format!("{name}-2");
        for (dir, branch) in [(&worktree, &name), (&path, &suffixed)] {
            let head = run(dir, &["rev-parse", "--abbrev-ref", "HEAD"]).await;
            assert_eq!(&head, branch);
        }

        // Cleanup deletes it, as it does `ws-N`.
        for ws in [&ws, &second] {
            let how = Cleanup {
                renamable: true,
                ..Default::default()
            };
            lifecycle::clean_up(&state, ws.id, how).await.unwrap();
        }
        assert!(!worktree.exists() && !path.exists());
        let left = branches(&repo).await;
        assert!(left.lines().all(|b| b != name && b != suffixed), "{left}");
    }

    #[tokio::test]
    async fn existing_branches_are_worked_on_and_kept() {
        let (state, repo) = repo().await;
        let main = run(&repo, &["rev-parse", "HEAD"]).await;
        run(&repo, &["checkout", "-q", "-b", "theirs"]).await;
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "theirs"]).await;
        run(&repo, &["checkout", "-q", "main"]).await;
        let ws = standalone(&state, &repo, |n| n.branch = Some("theirs".into())).await;
        assert_eq!(ws.branch.as_deref(), Some("theirs"));
        assert!(!ws.own_branch, "setup didn't create it");
        assert_eq!(ws.base_commit.as_deref(), Some(main.as_str()));
        let root = Path::new(ws.repo_root.as_deref().unwrap());
        assert!(!lifecycle::owns_branch(root, &ws, "theirs", true).await);
        // Its commits are someone's branch's, not lost with the worktree.
        assert_eq!(holds(&state, &ws, false, Caller::default()).await, []);
        clean(&state, ws.id, false, false).await.ok().unwrap();
        assert!(branches(&repo).await.contains("theirs"));

        // A new branch of the name asked for is its own.
        let ws = standalone(&state, &repo, |n| n.branch = Some("fix/new".into())).await;
        assert_eq!(ws.branch.as_deref(), Some("fix/new"));
        assert!(ws.own_branch);
        let root = Path::new(ws.repo_root.as_deref().unwrap());
        assert!(lifecycle::owns_branch(root, &ws, "fix/new", true).await);
        clean(&state, ws.id, false, false).await.ok().unwrap();
        assert!(!branches(&repo).await.contains("fix/new"));
    }

    #[tokio::test]
    async fn detached_checkouts_keep_no_commits() {
        let (state, repo) = repo().await;
        run(&repo, &["tag", "v1"]).await;
        let v1 = run(&repo, &["rev-parse", "v1"]).await;
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "b"]).await;
        let ws = standalone(&state, &repo, |n| n.git_ref = Some("v1".into())).await;
        assert_eq!(ws.branch, None);
        assert_eq!(ws.base_commit.as_deref(), Some(v1.as_str()));
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        assert!(worktree.ends_with("proj-ws-1"), "{}", worktree.display());
        assert_eq!(run(&worktree, &["rev-parse", "HEAD"]).await, v1);
        run(&worktree, &["commit", "-q", "--allow-empty", "-m", "c"]).await;
        // No branch would keep them.
        assert_eq!(
            reasons(clean(&state, ws.id, false, true).await),
            [CleanupReason::Commits {
                count: 1,
                branch: None,
            }]
        );
        clean(&state, ws.id, true, true).await.ok().unwrap();
        assert!(!worktree.exists());
    }

    #[tokio::test]
    async fn setup_goes_on_from_a_worktree_it_added_before_a_restart() {
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        // As a restart while the window was being opened leaves it.
        {
            let mut mgr = state.write().await;
            let _ = mgr.kill_pane_by_id(ws.shell_pane.unwrap());
            mgr.workspaces.update(ws.id, |w| {
                w.phase = WorkspacePhase::Setup;
                w.window_id = None;
                w.shell_pane = None;
            });
        }
        set_up_now(&state, ws.id).await.unwrap();
        let resumed = state.read().await.workspaces.get(ws.id).unwrap();
        assert_eq!(resumed.phase, WorkspacePhase::Active, "{:?}", resumed.error);
        assert_eq!(resumed.worktree, ws.worktree);
        assert_eq!(resumed.branch.as_deref(), Some("ws-1"));
        assert!(resumed.window_id.is_some() && resumed.window_id != ws.window_id);
        // The closed window is opened again by `open`.
        {
            let mut mgr = state.write().await;
            let _ = mgr.kill_pane_by_id(resumed.shell_pane.unwrap());
            broadcast_state(&mgr);
            mgr.workspaces.forget_closed(&mgr);
        }
        let opened = act(&state, ws.id, WorkspaceAction::Open, Caller::default())
            .await
            .ok()
            .unwrap()
            .unwrap();
        assert!(opened.workspace.shell_pane.is_some());
    }

    #[tokio::test]
    async fn refused_cleanups_check_git_first_and_close_nothing() {
        let (state, repo) = repo().await;
        std::fs::write(repo.join("a"), "1").unwrap();
        run(&repo, &["add", "a"]).await;
        run(&repo, &["commit", "-q", "-m", "a"]).await;
        let ws = standalone(&state, &repo, |_| {}).await;
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        // ` M a`: the status's first line starts with a space.
        std::fs::write(worktree.join("a"), "2").unwrap();
        assert_eq!(
            reasons(clean(&state, ws.id, false, false).await),
            [CleanupReason::Changes {
                count: 1,
                files: vec!["a".into()],
            }]
        );
        let mgr = state.read().await;
        assert!(mgr.find_pane(ws.shell_pane.unwrap()).is_some());
        assert!(mgr
            .sessions
            .iter()
            .flat_map(|s| &s.windows)
            .any(|w| Some(w.id) == ws.window_id));
        drop(mgr);
        // Removal's own refusals come before anything closes too.
        run(
            &repo,
            &["worktree", "lock", &worktree.display().to_string()],
        )
        .await;
        assert!(clean(&state, ws.id, true, false).await.is_err());
        assert!(state
            .read()
            .await
            .find_pane(ws.shell_pane.unwrap())
            .is_some());
    }

    #[tokio::test]
    async fn cleanup_checks_the_branch_it_deletes_and_a_detached_head() {
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        run(&worktree, &["commit", "-q", "--allow-empty", "-m", "b"]).await;
        run(&worktree, &["checkout", "-q", "--detach", "main"]).await;
        // HEAD is main's, but deleting ws-1 loses its commit.
        assert_eq!(
            reasons(clean(&state, ws.id, false, false).await),
            [CleanupReason::Commits {
                count: 1,
                branch: Some("ws-1".into()),
            }]
        );
        // A commit on the detached HEAD is lost even with the branch kept.
        run(&worktree, &["commit", "-q", "--allow-empty", "-m", "c"]).await;
        assert_eq!(
            reasons(clean(&state, ws.id, false, true).await),
            [CleanupReason::Commits {
                count: 1,
                branch: None,
            }]
        );
        // A tag keeps it.
        run(&worktree, &["tag", "kept"]).await;
        clean(&state, ws.id, false, true).await.ok().unwrap();
        assert!(!worktree.exists() && branches(&repo).await.contains("ws-1"));
    }

    #[tokio::test]
    async fn setup_never_takes_a_worktree_it_didnt_add() {
        let (state, repo) = repo().await;
        run(&repo, &["branch", "theirs"]).await;
        let first = standalone(&state, &repo, |n| n.branch = Some("theirs".into())).await;
        let worktree = PathBuf::from(first.worktree.clone().unwrap());
        // The same branch again plans the same path.
        let make = checked(
            NewWorkspace {
                repo: repo.display().to_string(),
                interface: Some(WorkspaceInterface::None),
                branch: Some("theirs".into()),
                ..NewWorkspace::default()
            },
            &crate::config::FileConfig::default(),
        )
        .unwrap();
        let id = state
            .read()
            .await
            .workspaces
            .transact(|saved| saved.insert(make));
        let error = set_up_now(&state, id).await.unwrap_err();
        assert!(error.contains("already exists"), "{error}");
        let second = state.read().await.workspaces.get(id).unwrap();
        assert_eq!(second.phase, WorkspacePhase::Error);
        assert_eq!(second.worktree, None);
        clean(&state, id, false, false).await.ok().unwrap();
        assert!(worktree.exists());
        let first = state.read().await.workspaces.get(first.id).unwrap();
        assert_eq!(first.phase, WorkspacePhase::Active);

        // Nor a directory left where the worktree goes.
        let make = checked(
            NewWorkspace {
                repo: repo.display().to_string(),
                interface: Some(WorkspaceInterface::None),
                ..NewWorkspace::default()
            },
            &crate::config::FileConfig::default(),
        )
        .unwrap();
        let id = state
            .read()
            .await
            .workspaces
            .transact(|saved| saved.insert(make));
        let planned = worktree.with_file_name(format!("proj-ws-{id}"));
        std::fs::create_dir(&planned).unwrap();
        assert!(set_up_now(&state, id)
            .await
            .unwrap_err()
            .contains("already exists"));
        // Retried, it's saved as setting up before it runs.
        std::fs::remove_dir(&planned).unwrap();
        let retry = WorkspaceAction::Retry;
        act(&state, id, retry, Caller::default())
            .await
            .ok()
            .unwrap();
        // Recorded (and so saved) before the setup task runs.
        let retried = state.read().await.workspaces.get(id).unwrap();
        assert_eq!(
            (retried.phase, retried.error),
            (WorkspacePhase::Setup, None)
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                loop {
                    let ws = state.read().await.workspaces.get(id).unwrap();
                    if ws.phase != WorkspacePhase::Setup {
                        return ws.phase;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap()
                == WorkspacePhase::Active
        );
    }

    #[tokio::test]
    async fn open_shows_a_surviving_pane_of_its_window() {
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        let shell = ws.shell_pane.unwrap();
        let survivor = {
            let mut mgr = state.write().await;
            let survivor = mgr
                .split_pane(shell, "vertical", None, false)
                .await
                .unwrap();
            let _ = mgr.kill_pane_by_id(shell);
            broadcast_state(&mgr);
            mgr.workspaces.forget_closed(&mgr);
            survivor
        };
        assert_eq!(
            state.read().await.workspaces.get(ws.id).unwrap().shell_pane,
            None
        );
        let windows = || async {
            let mgr = state.read().await;
            mgr.sessions.iter().map(|s| s.windows.len()).sum::<usize>()
        };
        let before = windows().await;
        // Concurrent opens find the same window.
        let open = || act(&state, ws.id, WorkspaceAction::Open, Caller::default());
        let (a, b) = tokio::join!(open(), open());
        for opened in [a, b] {
            let opened = opened.ok().unwrap().unwrap().workspace;
            assert_eq!(opened.window_id, ws.window_id);
            assert_eq!(opened.shell_pane, Some(survivor));
        }
        assert_eq!(windows().await, before);
    }

    fn promotion(title: &str) -> WorkspaceAction {
        let spec = crate::tasks::TaskSpec {
            title: title.into(),
            repo: String::new(),
            stages: Vec::new(),
            ..crate::tasks::tests::spec()
        };
        WorkspaceAction::Promote {
            task: Box::new(crate::tasks::TaskRequest::Explicit(spec)),
        }
    }

    async fn promote(state: &AppState, id: WorkspaceId, title: &str) -> Result<u64, String> {
        match act(state, id, promotion(title), Caller::default()).await {
            Ok(ws) => Ok(ws.unwrap().workspace.owner.and_then(Owner::task).unwrap()),
            Err(error) => Err(error.message()),
        }
    }

    type Commands = std::sync::Arc<std::sync::Mutex<Vec<crate::chat::event::HostCommand>>>;

    /// An idle Claude chat in `pane`, in mode `mode`, whose host confirms
    /// modes it's asked for and takes no prompts. Returns the commands it got.
    async fn chat_in(state: &AppState, pane: Uuid, mode: &str) -> Commands {
        use crate::chat::event::{ChatEvent, HostCommand, SeqEvent, ServerToHost, SessionInfo};
        let event = |seq, mode: &str| SeqEvent {
            seq,
            at: 0,
            event: ChatEvent::SessionInfo {
                info: SessionInfo {
                    mode: Some(mode.into()),
                    ..SessionInfo::default()
                },
            },
        };
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let chat = crate::chat::store::PaneChat {
            id: Uuid::new_v4(),
            agent: AgentCli::Claude,
            session_id: None,
        };
        let mut mgr = state.write().await;
        let (_, conn, _) = mgr.chats.attach(pane, chat, true, tx);
        mgr.chats.host_events(pane, conn, vec![event(1, mode)]);
        let status = crate::session::AgentStatus {
            state: crate::session::AgentState::Idle,
            agent: Some("claude".into()),
            source: Some("chat".into()),
            ..Default::default()
        };
        mgr.set_agent_status(pane, status);
        drop(mgr);
        let got = Commands::default();
        let (state, commands) = (state.clone(), got.clone());
        tokio::spawn(async move {
            let mut seq = 1;
            while let Some(message) = rx.recv().await {
                let ServerToHost::Command { command, .. } = message else {
                    continue;
                };
                if let HostCommand::SetMode { mode } = &command {
                    seq += 1;
                    let mgr = state.read().await;
                    mgr.chats.host_events(pane, conn, vec![event(seq, mode)]);
                }
                commands.lock().unwrap().push(command);
            }
        });
        got
    }

    #[tokio::test]
    async fn promotion_keeps_the_branch_base_and_idle_agent() {
        use crate::chat::event::HostCommand;
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        run(&worktree, &["commit", "-q", "--allow-empty", "-m", "work"]).await;
        // An idle chat in its shell takes the first step, switched from
        // Bypass to the task's Ask before it's borrowed.
        let pane = ws.shell_pane.unwrap();
        let commands = chat_in(&state, pane, "bypassPermissions").await;
        let spec = crate::tasks::TaskSpec {
            title: String::new(),
            repo: String::new(),
            stages: Vec::new(),
            permissions: Some(crate::tasks::Permissions::Ask),
            ..crate::tasks::tests::spec()
        };
        let request = WorkspaceAction::Promote {
            task: Box::new(crate::tasks::TaskRequest::Explicit(spec)),
        };
        let promoted = act(&state, ws.id, request, Caller::default()).await;
        let task = promoted
            .ok()
            .unwrap()
            .unwrap()
            .workspace
            .owner
            .and_then(Owner::task)
            .unwrap();
        assert_eq!(
            *commands.lock().unwrap(),
            [HostCommand::SetMode {
                mode: "default".into()
            }]
        );
        let mode = state.read().await.chats.state(pane).unwrap().info.mode;
        assert_eq!(mode.as_deref(), Some("default"));
        let placed = state.read().await.tasks.placed(task).unwrap();
        assert_eq!(placed.phase, crate::tasks::Phase::Running);
        assert_eq!(placed.title, ws.title, "the workspace's title");
        assert_eq!(placed.branch(), Some("ws-1"));
        assert_eq!(placed.base(), Some("main"));
        assert_eq!(placed.base_commit(), ws.base_commit.as_deref());
        assert_eq!(placed.repo, ws.repo_root.clone().unwrap());
        let step = &placed.steps[0];
        assert!(step.adopted);
        assert_eq!(step.agent.cli, AgentCli::Claude);
        assert_eq!(placed.permissions, crate::tasks::Permissions::Ask);
        assert_eq!(placed.interface, crate::tasks::Interface::Chat);
        assert_eq!(placed.implementer_pane, Some(pane));
        let owned = state.read().await.workspaces.get(ws.id).unwrap();
        assert_eq!(owned.owner, Some(Owner::Task(task)));
        // Once.
        assert!(promote(&state, ws.id, "again")
            .await
            .unwrap_err()
            .contains("belongs to task"));

        // Released, it's standalone again, and the task's cleanup leaves it.
        crate::tasks::act(
            &state,
            task,
            crate::tasks::TaskAction::Cancel {
                keep_workspace: true,
            },
        )
        .await
        .unwrap();
        let kept = state.read().await.workspaces.get(ws.id).unwrap();
        assert_eq!((kept.owner, kept.phase), (None, WorkspacePhase::Active));
        // Its agent stays, without the task's turn or queued prompts.
        assert_eq!(commands.lock().unwrap().last(), Some(&HostCommand::Halt));
        let canceled = state.read().await.tasks.get(task).unwrap();
        assert_eq!(canceled.phase, crate::tasks::Phase::Canceled);
        assert_eq!(
            (canceled.workspace, canceled.released_workspace),
            (None, Some(ws.id))
        );
        assert!(state.read().await.find_pane(pane).is_some());
        let cleanup = crate::tasks::TaskAction::CleanUp { keep_branch: true };
        assert!(crate::tasks::act(&state, task, cleanup).await.is_err());
        assert!(worktree.exists());
        // Deleting the task keeps it.
        crate::tasks::act(&state, task, crate::tasks::TaskAction::Delete)
            .await
            .unwrap();
        assert!(state.read().await.workspaces.get(ws.id).is_some());
        // And it can be promoted again, to a new agent as it's busy.
        state.write().await.set_agent_status(
            pane,
            crate::session::AgentStatus {
                state: crate::session::AgentState::Working,
                agent: Some("claude".into()),
                source: Some("chat".into()),
                ..Default::default()
            },
        );
        let again = promote(&state, ws.id, "Again").await.unwrap();
        let placed = state.read().await.tasks.placed(again).unwrap();
        assert!(!placed.steps[0].adopted);
        assert_eq!(placed.implementer_pane, None);
    }

    #[tokio::test]
    async fn promotions_and_releases_survive_failed_and_partial_saves() {
        let (_, repo) = repo().await;
        let dir = repo.with_file_name("state");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("tasks.json"), "{}").unwrap();
        let load = async || {
            let mut mgr = crate::tasks::tests::loaded_from(&dir);
            mgr.create_session(Some("other".into())).await;
            std::sync::Arc::new(tokio::sync::RwLock::new(mgr))
        };
        let state: AppState = load().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        let read = |name: &str| std::fs::read(dir.join(name)).unwrap();
        let write = |name: &str, bytes: &[u8]| std::fs::write(dir.join(name), bytes).unwrap();
        let owner =
            async |state: &AppState| state.read().await.workspaces.get(ws.id).unwrap().owner;
        // tasks.json can't be written: refused, still standalone.
        let blocker = dir.join("tasks.json.tmp");
        std::fs::create_dir_all(&blocker).unwrap();
        let error = promote(&state, ws.id, "Fix").await.unwrap_err();
        assert!(error.contains("wasn't made a task"), "{error}");
        assert_eq!(owner(&state).await, None);
        assert!(state.read().await.tasks.list().is_empty());
        std::fs::remove_dir(&blocker).unwrap();
        let (tasks_before, workspaces_before) = (read("tasks.json"), read("workspaces.json"));
        let task = promote(&state, ws.id, "Fix").await.unwrap();
        // Saved before workspaces.json: the task gets it back.
        let (tasks_after, workspaces_after) = (read("tasks.json"), read("workspaces.json"));
        write("workspaces.json", &workspaces_before);
        assert_eq!(owner(&load().await).await, Some(Owner::Task(task)));
        // A task tasks.json never had leaves it standalone.
        write("tasks.json", &tasks_before);
        write("workspaces.json", &workspaces_after);
        let reloaded = load().await;
        assert_eq!(owner(&reloaded).await, None);
        assert!(reloaded.read().await.tasks.get(task).is_none());
        write("tasks.json", &tasks_after);

        // A release tasks.json didn't take is undone.
        let keep = crate::tasks::TaskAction::Cancel {
            keep_workspace: true,
        };
        std::fs::create_dir_all(&blocker).unwrap();
        let error = crate::tasks::act(&state, task, keep.clone())
            .await
            .unwrap_err();
        assert!(error.contains("wasn't canceled"), "{error}");
        let running = state.read().await.tasks.get(task).unwrap();
        assert_eq!(
            (running.phase, running.workspace),
            (crate::tasks::Phase::Running, Some(ws.id))
        );
        assert_eq!(owner(&state).await, Some(Owner::Task(task)));
        std::fs::remove_dir(&blocker).unwrap();
        // Saved before workspaces.json: the release goes on.
        let owned = read("workspaces.json");
        crate::tasks::act(&state, task, keep).await.unwrap();
        write("workspaces.json", &owned);
        let reloaded = load().await;
        assert_eq!(owner(&reloaded).await, None);
        let canceled = reloaded.read().await.tasks.get(task).unwrap();
        assert_eq!(
            (canceled.workspace, canceled.released_workspace),
            (None, Some(ws.id))
        );
    }

    #[tokio::test]
    async fn agents_in_terminals_are_not_borrowed() {
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        // Its approval mode is unknown.
        let status = crate::session::AgentStatus {
            state: crate::session::AgentState::Idle,
            agent: Some("claude".into()),
            ..Default::default()
        };
        state
            .write()
            .await
            .set_agent_status(ws.shell_pane.unwrap(), status);
        let task = promote(&state, ws.id, "Fix").await.unwrap();
        let placed = state.read().await.tasks.placed(task).unwrap();
        assert!(!placed.steps[0].adopted);
        assert_eq!(placed.implementer_pane, None);
    }

    #[tokio::test]
    async fn chats_are_borrowed_only_by_tasks_running_chats() {
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        let pane = ws.shell_pane.unwrap();
        let commands = chat_in(&state, pane, "bypassPermissions").await;
        let spec = crate::tasks::TaskSpec {
            title: "Fix".into(),
            repo: String::new(),
            stages: Vec::new(),
            interface: Some(crate::tasks::Interface::Tui),
            permissions: Some(crate::tasks::Permissions::Ask),
            ..crate::tasks::tests::spec()
        };
        let request = WorkspaceAction::Promote {
            task: Box::new(crate::tasks::TaskRequest::Explicit(spec)),
        };
        let promoted = act(&state, ws.id, request, Caller::default()).await;
        let task = promoted
            .ok()
            .unwrap()
            .unwrap()
            .workspace
            .owner
            .and_then(Owner::task)
            .unwrap();
        let placed = state.read().await.tasks.placed(task).unwrap();
        assert!(!placed.steps[0].adopted);
        assert_eq!(placed.interface, crate::tasks::Interface::Tui);
        // Left in its mode.
        assert!(commands.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn cleanup_and_release_wait_for_each_other() {
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        let task = promote(&state, ws.id, "Fix").await.unwrap();
        let workspaces = state.read().await.workspaces.clone();
        let keep = crate::tasks::TaskAction::Cancel {
            keep_workspace: true,
        };
        // A task's cleanup holds the workspace: no release meanwhile.
        let snapshot = state.read().await.tasks.placed(task).unwrap();
        let busy = workspaces.claim(ws.id).unwrap();
        let refused = crate::tasks::act(&state, task, keep.clone()).await;
        assert!(refused.unwrap_err().contains("busy"));
        assert_eq!(
            state.read().await.tasks.get(task).unwrap().phase,
            crate::tasks::Phase::Running
        );
        assert!(crate::tasks::clean_up(&state, &snapshot, false, true)
            .await
            .unwrap_err()
            .contains("busy"));
        drop(busy);
        // Released first, a cleanup from before leaves it.
        crate::tasks::act(&state, task, keep).await.unwrap();
        let stale = crate::tasks::clean_up(&state, &snapshot, false, true).await;
        assert!(stale.unwrap_err().contains("no longer belongs"));
        assert!(worktree.exists());
        let kept = state.read().await.workspaces.get(ws.id).unwrap();
        assert_eq!((kept.owner, kept.phase), (None, WorkspacePhase::Active));
        // A standalone cleanup that a promotion overtook refuses under its claim.
        let again = promote(&state, ws.id, "Again").await.unwrap();
        let late = clean_up(&state, ws.id, true, false, Caller::default()).await;
        let error = late.unwrap_err().message();
        assert!(
            error.contains(&format!("belongs to task {again}")),
            "{error}"
        );
        assert!(worktree.exists());
    }

    #[tokio::test]
    async fn detached_checkouts_are_promoted_once_on_a_branch() {
        let (state, repo) = repo().await;
        run(&repo, &["tag", "v1"]).await;
        let v1 = run(&repo, &["rev-parse", "v1"]).await;
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "b"]).await;
        let ws = standalone(&state, &repo, |n| n.git_ref = Some("v1".into())).await;
        let error = promote(&state, ws.id, "Fix").await.unwrap_err();
        assert!(error.contains("detached"), "{error}");
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        run(&worktree, &["switch", "-q", "-c", "fix-v1"]).await;
        run(&worktree, &["commit", "-q", "--allow-empty", "-m", "fix"]).await;
        let task = promote(&state, ws.id, "Fix").await.unwrap();
        let placed = state.read().await.tasks.placed(task).unwrap();
        // The pull request goes to the default branch; reviews start where
        // the branch left it.
        assert_eq!(placed.branch(), Some("fix-v1"));
        assert_eq!(placed.base(), Some("main"));
        assert_eq!(placed.base_commit(), Some(v1.as_str()));
        let owned = placed.workspace.clone().unwrap();
        assert!(!owned.detached && !owned.own_branch);
        // The user named it.
        assert_eq!(owned.requested_branch.as_deref(), Some("fix-v1"));
    }

    #[tokio::test]
    async fn detached_promotions_review_from_the_ref_off_the_base() {
        let (state, repo) = repo().await;
        // A tag on a topic branch, after a commit main lacks.
        run(&repo, &["switch", "-q", "-c", "topic"]).await;
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "unrelated"]).await;
        run(&repo, &["tag", "v2"]).await;
        let v2 = run(&repo, &["rev-parse", "v2"]).await;
        run(&repo, &["switch", "-q", "main"]).await;
        let ws = standalone(&state, &repo, |n| n.git_ref = Some("v2".into())).await;
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        run(&worktree, &["switch", "-q", "-c", "fix-v2"]).await;
        run(&worktree, &["commit", "-q", "--allow-empty", "-m", "fix"]).await;
        let task = promote(&state, ws.id, "Fix").await.unwrap();
        let placed = state.read().await.tasks.placed(task).unwrap();
        assert_eq!(placed.base(), Some("main"));
        assert_eq!(placed.base_commit(), Some(v2.as_str()));

        // A branch that left the ref is refused.
        let (state, repo) = self::repo().await;
        run(&repo, &["tag", "v3"]).await;
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "later"]).await;
        let ws = standalone(&state, &repo, |n| n.git_ref = Some("v3".into())).await;
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        run(&worktree, &["switch", "-q", "--orphan", "fresh"]).await;
        run(&worktree, &["commit", "-q", "--allow-empty", "-m", "fresh"]).await;
        let error = promote(&state, ws.id, "Fix").await.unwrap_err();
        assert!(error.contains("no longer contains"), "{error}");
        assert_eq!(
            state.read().await.workspaces.get(ws.id).unwrap().owner,
            None
        );
    }

    #[tokio::test]
    async fn promotion_refuses_the_base_branch() {
        let (state, repo) = repo().await;
        let ws = standalone(&state, &repo, |_| {}).await;
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        run(&repo, &["switch", "-q", "--detach"]).await;
        run(&worktree, &["switch", "-q", "main"]).await;
        let error = promote(&state, ws.id, "Fix").await.unwrap_err();
        assert!(error.contains("merges into"), "{error}");
        assert_eq!(
            state.read().await.workspaces.get(ws.id).unwrap().owner,
            None
        );
    }

    #[test]
    fn refusals_offer_keeping_the_branch_only_for_its_commits() {
        let changes = CleanupReason::Changes {
            count: 1,
            files: vec!["a".into()],
        };
        assert!(!describe(1, std::slice::from_ref(&changes)).contains("keep the branch"));
        let commits = CleanupReason::Commits {
            count: 2,
            branch: Some("ws-1".into()),
        };
        assert!(describe(1, &[changes, commits]).contains("keep the branch"));
    }

    #[test]
    fn requests_are_checked() {
        let config = crate::config::FileConfig::default();
        let new = |f: &dyn Fn(&mut NewWorkspace)| {
            let mut new = NewWorkspace {
                repo: if cfg!(windows) {
                    r"C:\src\repo"
                } else {
                    "/src/repo"
                }
                .into(),
                ..NewWorkspace::default()
            };
            f(&mut new);
            checked(new, &config).map(|make| make(7))
        };
        let ws = new(&|_| {}).unwrap();
        assert_eq!(ws.title, "ws-7");
        assert_eq!(ws.owner, None);
        // `[tasks] interface` is chat by default, and the agent `[chat]`'s.
        let agent = ws.agent.unwrap();
        assert_eq!(agent.interface, WorkspaceInterface::Chat);
        assert_eq!(agent.cli, AgentCli::Claude);
        let ws = new(&|n| {
            n.prompt = Some("\n  Why does it crash?\nLook at the log.".into());
            n.interface = Some(WorkspaceInterface::None);
        })
        .unwrap();
        assert_eq!(ws.title, "Why does it crash?");
        assert_eq!(ws.agent, None);
        // Sent as written.
        let prompt = "  indented\n\tcode  \n";
        let ws = new(&|n| n.prompt = Some(prompt.into())).unwrap();
        assert_eq!(ws.title, "indented");
        assert_eq!(ws.agent.unwrap().prompt.as_deref(), Some(prompt));
        let ws = new(&|n| n.prompt = Some(" \n ".into())).unwrap();
        assert_eq!(ws.agent.unwrap().prompt, None);
        let ws = new(&|n| n.git_ref = Some("v1.2".into())).unwrap();
        assert!(ws.detached);
        assert_eq!(ws.base.as_deref(), Some("v1.2"));
        assert_eq!(ws.title, "v1.2");
        let ws = new(&|n| n.branch = Some("fix/it".into())).unwrap();
        assert_eq!(ws.requested_branch.as_deref(), Some("fix/it"));
        for bad in [
            &|n: &mut NewWorkspace| n.repo = "relative".into(),
            &|n: &mut NewWorkspace| n.branch = Some("-D".into()),
            &|n: &mut NewWorkspace| n.branch = Some("a b".into()),
            &|n: &mut NewWorkspace| {
                n.git_ref = Some("v1".into());
                n.branch = Some("b".into());
            },
            &|n: &mut NewWorkspace| {
                n.git_ref = Some("v1".into());
                n.base = Some("main".into());
            },
            &|n: &mut NewWorkspace| n.model = Some("--yolo".into()),
        ] as [&dyn Fn(&mut NewWorkspace); 6]
        {
            assert!(new(bad).is_err());
        }
    }
}
