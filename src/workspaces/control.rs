//! What the control socket, REST, MCP, and `btmux workspace` share to create
//! and act on standalone workspaces: setting them up, starting their first
//! agent, and the checks before cleaning one up.

use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::lifecycle::{self, Cleanup, Start};
use super::{git, Workspace, WorkspaceAgent, WorkspaceId, WorkspaceInterface, WorkspacePhase};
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
    /// The branch: an existing one (local, else `origin`'s) to work on,
    /// which cleanup never deletes, or a new one's name; by default a new
    /// `ws-N`.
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
    /// Refused while it has uncommitted changes, commits in neither its base
    /// nor any remote branch (unless `keep_branch`), or programs running in
    /// its window, unless `force`; the refusal lists them.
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
}

/// A workspace with what's derived from it.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct WorkspaceSummary {
    #[serde(flatten)]
    pub workspace: Workspace,
    /// Merged and clean for `[workspaces] stale-after-days`: safe to clean up.
    pub stale: bool,
}

impl WorkspaceSummary {
    pub fn of(mgr: &SessionManager, workspace: Workspace) -> Self {
        let days = mgr.file_config().workspaces.stale_after_days;
        Self {
            stale: workspace.stale(days, crate::tasks::now()),
            workspace,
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
    /// Commits in neither the base nor any remote branch, which deleting
    /// the branch (or a detached checkout) loses.
    Commits {
        count: u32,
        /// `None` for a detached checkout, whose commits no branch keeps.
        branch: Option<String>,
    },
    /// Programs running in the workspace's panes; idle agents don't count.
    Programs { programs: Vec<RunningProgram> },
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
    let prompt = new
        .prompt
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .map(str::to_owned);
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
    drop(mgr);
    spawn_setup(state, id);
    Ok(summary)
}

fn spawn_setup(state: &AppState, id: WorkspaceId) {
    let state = state.clone();
    tokio::spawn(async move {
        if let Err(error) = set_up(&state, id).await {
            tracing::warn!("workspace W{id}: {error}");
        }
    });
}

/// Sets a standalone workspace up, then starts its agent.
async fn set_up(state: &AppState, id: WorkspaceId) -> Result<(), String> {
    let workspaces = state.read().await.workspaces.clone();
    let Some(_busy) = workspaces.claim(id) else {
        return Err(format!("W{id} is busy"));
    };
    let ws = workspaces
        .get(id)
        .ok_or_else(|| format!("No workspace W{id}"))?;
    if ws.owner.is_some() {
        return Ok(());
    }
    let name = format!("ws-{id}");
    let start = match (&ws.requested_branch, ws.detached) {
        (_, true) => Start::Detached(&name),
        (Some(branch), false) => Start::Named(branch),
        (None, false) => Start::New(&name),
    };
    let wanted = move |mgr: &SessionManager| {
        mgr.workspaces
            .get(id)
            .is_some_and(|w| !w.cleaned_up() && w.owner.is_none())
    };
    lifecycle::setup(state, id, start, false, &wanted).await?;
    launch_agent(state, id).await;
    workspaces.request_check(id);
    Ok(())
}

/// Starts the workspace's first agent in its shell's pane, once.
async fn launch_agent(state: &AppState, id: WorkspaceId) {
    let (agent, pane) = {
        let mgr = state.read().await;
        let Some(ws) = mgr.workspaces.get(id) else {
            return;
        };
        let (Some(agent), Some(pane)) = (ws.agent, ws.shell_pane) else {
            return;
        };
        if ws.phase != WorkspacePhase::Active
            || agent.pane_id.is_some()
            || mgr.find_pane(pane).is_none()
        {
            return;
        }
        (agent, pane)
    };
    let chat = (agent.interface == WorkspaceInterface::Chat).then(Uuid::new_v4);
    // Recorded first, so the pane's `run-agent` finds it.
    state.read().await.workspaces.update(id, |w| {
        if let Some(agent) = &mut w.agent {
            agent.pane_id = Some(pane);
            agent.chat_id = chat;
            agent.error = None;
        }
    });
    let result = match agent.interface {
        WorkspaceInterface::Chat => {
            let launch = crate::chat::store::Launch {
                agent: agent.cli,
                model: agent.model.clone(),
                effort: agent.effort.clone(),
                resume: None,
                chat,
                prompt: agent.prompt.clone(),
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
            crate::automation::send_keys(
                state,
                pane,
                &command,
                &["Enter"],
                Some((
                    crate::config::DEFAULT_PTY_COLS,
                    crate::config::DEFAULT_PTY_ROWS,
                )),
            )
            .await
            .map(drop)
            .map_err(|e| e.to_string())
        }
        WorkspaceInterface::None => Ok(()),
    };
    if let Err(error) = result {
        tracing::warn!("workspace W{id}: can't start its agent: {error}");
        state.read().await.workspaces.update(id, |w| {
            if let Some(agent) = &mut w.agent {
                agent.pane_id = None;
                agent.chat_id = None;
                agent.error = Some(error);
            }
        });
    }
}

/// After a restart: goes on with setups it interrupted and starts agents
/// it didn't.
pub(super) async fn resume(state: &AppState) {
    let workspaces = state.read().await.workspaces.list();
    for ws in workspaces.into_iter().filter(|w| w.owner.is_none()) {
        match ws.phase {
            WorkspacePhase::Setup => spawn_setup(state, ws.id),
            WorkspacePhase::Active => launch_agent(state, ws.id).await,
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
) -> Result<Option<WorkspaceSummary>, ActError> {
    let ws = state
        .read()
        .await
        .workspaces
        .get(id)
        .ok_or(ActError::Missing(id))?;
    if let Some(task) = ws.owner {
        if !matches!(action, WorkspaceAction::Open | WorkspaceAction::Refresh) {
            return Err(ActError::conflict(format!(
                "W{id} belongs to task {task}, which cleans it up; act on the task instead"
            )));
        }
    }
    match action {
        WorkspaceAction::Open => open(state, &ws).await?,
        WorkspaceAction::Retry => retry(state, &ws).await?,
        WorkspaceAction::Refresh => state.read().await.workspaces.request_check(id),
        WorkspaceAction::CleanUp { force, keep_branch } => {
            clean_up(state, id, force, keep_branch).await?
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
    let open = {
        let mgr = state.read().await;
        ws.window_id.is_some() && ws.shell_pane.is_some_and(|p| mgr.find_pane(p).is_some())
    };
    if open {
        return Ok(());
    }
    let id = ws.id;
    let wanted =
        move |mgr: &SessionManager| mgr.workspaces.get(id).is_some_and(|w| !w.cleaned_up());
    lifecycle::reopen_window(state, id, &wanted)
        .await
        .map(drop)
        .map_err(ActError::conflict)
}

async fn retry(state: &AppState, ws: &Workspace) -> Result<(), ActError> {
    let busy = |id| ActError::conflict(format!("W{id} is busy"));
    match ws.phase {
        WorkspacePhase::Error | WorkspacePhase::Setup => {
            let workspaces = state.read().await.workspaces.clone();
            // Not while a setup runs; it ends in an error or active.
            drop(workspaces.claim(ws.id).ok_or_else(|| busy(ws.id))?);
            spawn_setup(state, ws.id);
            Ok(())
        }
        WorkspacePhase::Active if ws.agent.as_ref().is_some_and(|a| a.error.is_some()) => {
            launch_agent(state, ws.id).await;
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

/// What cleaning the workspace up would lose, or stop.
pub async fn holds(state: &AppState, ws: &Workspace, keep_branch: bool) -> Vec<CleanupReason> {
    let mut reasons = Vec::new();
    let worktree = ws.worktree.as_deref().map(Path::new).filter(|w| w.is_dir());
    if let Some(worktree) = worktree {
        match git::changed_files(worktree).await {
            Ok(files) if !files.is_empty() => reasons.push(CleanupReason::Changes {
                count: files.len() as u32,
                files: files.into_iter().take(MAX_FILES).collect(),
            }),
            Ok(_) => {}
            Err(error) => tracing::warn!("workspace W{}: {error}", ws.id),
        }
    }
    let detached = ws.branch.is_none();
    if detached || (ws.own_branch && !keep_branch) {
        if let Some(count) = unpushed(ws, worktree).await.filter(|n| *n > 0) {
            reasons.push(CleanupReason::Commits {
                count,
                branch: ws.branch.clone(),
            });
        }
    }
    let mgr = state.read().await;
    let programs: Vec<RunningProgram> = panes_of(&mgr, ws)
        .into_iter()
        .filter(|pane| !idle_agent(&mgr, *pane))
        .filter_map(|pane_id| {
            let pane = mgr.find_pane(pane_id)?;
            let program = match &pane.chat {
                // Its foreground program is btmux's host.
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

/// Commits that deleting the branch or worktree would lose.
async fn unpushed(ws: &Workspace, worktree: Option<&Path>) -> Option<u32> {
    let root = Path::new(ws.repo_root.as_deref()?);
    let base_commit = ws.base_commit.as_deref()?;
    let base = ws.base.as_deref().unwrap_or_default();
    let tip = match (worktree, &ws.branch) {
        (Some(worktree), _) => git::git(worktree, &["rev-parse", "HEAD"]).await.ok()?,
        (None, Some(branch)) => git::git(
            root,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("refs/heads/{branch}"),
            ],
        )
        .await
        .ok()?,
        (None, None) => return None,
    };
    match git::unpushed(root, &tip, base, base_commit).await {
        Ok(count) => Some(count),
        Err(error) => {
            tracing::warn!("workspace W{}: {error}", ws.id);
            None
        }
    }
}

fn describe(id: WorkspaceId, reasons: &[CleanupReason]) -> String {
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
                        "{commits} on {branch} are in neither its base nor any remote branch"
                    ),
                    None => format!("{commits} on its detached checkout are on no branch"),
                }
            }
            CleanupReason::Programs { programs } => {
                let names: Vec<&str> = programs.iter().map(|p| p.program.as_str()).collect();
                format!("its panes run {}", names.join(", "))
            }
        })
        .collect();
    format!(
        "W{id} wasn't cleaned up: {}. Clean it up anyway with force, or keep the branch.",
        lines.join("; ")
    )
}

/// Checks what cleaning the workspace up would lose, unless `force`, then
/// stops its agents, closes its panes, and removes its worktree, window,
/// and branch (unless `keep_branch`, or setup didn't create it). A
/// workspace whose worktree is gone is only forgotten.
pub async fn clean_up(
    state: &AppState,
    id: WorkspaceId,
    force: bool,
    keep_branch: bool,
) -> Result<(), ActError> {
    let workspaces = state.read().await.workspaces.clone();
    let Some(_busy) = workspaces.claim(id) else {
        return Err(ActError::conflict(format!("W{id} is busy")));
    };
    let ws = workspaces.get(id).ok_or(ActError::Missing(id))?;
    if ws.cleaned_up() {
        return Ok(());
    }
    let missing = ws
        .worktree
        .as_deref()
        .is_some_and(|w| !Path::new(w).exists());
    if !force && !missing {
        let reasons = holds(state, &ws, keep_branch).await;
        if !reasons.is_empty() {
            return Err(ActError::Refused(WorkspaceError {
                error: describe(id, &reasons),
                reasons,
            }));
        }
    }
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
        let parent = std::env::temp_dir().join(format!("btmux-ws-ctl-{}", Uuid::new_v4()));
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
        set_up(state, id).await.unwrap();
        let ws = state.read().await.workspaces.get(id).unwrap();
        assert_eq!(ws.phase, WorkspacePhase::Active, "{:?}", ws.error);
        ws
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
            reasons(clean_up(&state, ws.id, false, false).await),
            [CleanupReason::Changes {
                count: 1,
                files: vec!["new.txt".into()],
            }]
        );
        run(&worktree, &["add", "new.txt"]).await;
        run(&worktree, &["commit", "-q", "-m", "new"]).await;
        assert_eq!(
            reasons(clean_up(&state, ws.id, false, false).await),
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
        let held = reasons(clean_up(&state, ws.id, false, true).await);
        let [CleanupReason::Programs { programs }] = held.as_slice() else {
            panic!("{held:?}");
        };
        assert_eq!(programs[0].pane_id, pane);
        // `coreutils` where sleep is a link to it.
        assert!(!programs[0].program.is_empty());
        assert!(worktree.exists() && branches(&repo).await.contains("ws-1"));

        // Forced, it all goes.
        clean_up(&state, ws.id, true, false).await.ok().unwrap();
        let cleaned = state.read().await.workspaces.get(ws.id).unwrap();
        assert!(cleaned.cleaned_up());
        assert!(!worktree.exists());
        assert!(state.read().await.find_pane(pane).is_none());
        assert!(!branches(&repo).await.contains("ws-1"));
        // Only then can it be deleted.
        act(&state, ws.id, WorkspaceAction::Delete)
            .await
            .ok()
            .unwrap();
        assert!(state.read().await.workspaces.get(ws.id).is_none());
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
        assert_eq!(holds(&state, &ws, false).await, []);
        clean_up(&state, ws.id, false, false).await.ok().unwrap();
        assert!(branches(&repo).await.contains("theirs"));

        // A new branch of the name asked for is its own.
        let ws = standalone(&state, &repo, |n| n.branch = Some("fix/new".into())).await;
        assert_eq!(ws.branch.as_deref(), Some("fix/new"));
        assert!(ws.own_branch);
        let root = Path::new(ws.repo_root.as_deref().unwrap());
        assert!(lifecycle::owns_branch(root, &ws, "fix/new", true).await);
        clean_up(&state, ws.id, false, false).await.ok().unwrap();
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
            reasons(clean_up(&state, ws.id, false, true).await),
            [CleanupReason::Commits {
                count: 1,
                branch: None,
            }]
        );
        clean_up(&state, ws.id, true, true).await.ok().unwrap();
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
        set_up(&state, ws.id).await.unwrap();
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
        let opened = act(&state, ws.id, WorkspaceAction::Open)
            .await
            .ok()
            .unwrap()
            .unwrap();
        assert!(opened.workspace.shell_pane.is_some());
    }

    #[test]
    fn requests_are_checked() {
        let config = crate::config::FileConfig::default();
        let new = |f: &dyn Fn(&mut NewWorkspace)| {
            let mut new = NewWorkspace {
                repo: "/src/repo".into(),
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
