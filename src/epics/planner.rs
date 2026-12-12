//! An epic's planner: a long-lived agent in a workspace the epic owns
//! (`Owner::Epic`), which splits the epic's goal into tasks, keeps its docs
//! current, and hears when its tasks finish. The workspace is set up as a
//! standalone one is; the epic records only what its planner is yet to
//! hear (`Epic::planner`), which the task runner's passes send it as
//! follow-ups are sent (`tend`).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::{context, EpicId, EpicState, Heard, Planner};
use crate::session::manager::SessionManager;
use crate::session::AgentState;
use crate::tasks::{AgentCli, TaskId};
use crate::workspaces::control::{self as ws_control, Caller};
use crate::workspaces::{
    Owner, Workspace, WorkspaceAgent, WorkspaceId, WorkspaceInterface, WorkspacePhase,
};
use crate::ws::control::broadcast_state;
use crate::AppState;

/// How long nobody may have typed in the planner's pane before it's sent
/// anything.
#[cfg(not(test))]
const QUIET: Duration = Duration::from_secs(10);
#[cfg(test)]
const QUIET: Duration = Duration::ZERO;
/// Messages longer than this go through a file in the epic's `.prompts/`,
/// as a paste or a chat message takes at most 64 KiB.
const MAX_MESSAGE: usize = 48 * 1024;

/// Whether epic `id` may have a planner: it's open.
pub fn wanted(mgr: &SessionManager, id: EpicId) -> bool {
    mgr.epics
        .get(id)
        .is_some_and(|e| e.state == EpicState::Open)
}

/// Epic `id`'s planner's workspace: the one it owns that isn't cleaned up.
pub fn workspace(mgr: &SessionManager, id: EpicId) -> Option<Workspace> {
    mgr.workspaces
        .list()
        .into_iter()
        .filter(|w| !w.cleaned_up() && w.owner == Some(Owner::Epic(id)))
        .max_by_key(|w| w.id)
}

/// How long after oodi starts a planner's agent any program in its pane is
/// taken for it, until the agent reports (seconds).
const LAUNCH_GRACE: u64 = 60;

/// The agent CLI reporting in `pane`, if one oodi knows does.
fn reporting(mgr: &SessionManager, pane: Uuid) -> Option<AgentCli> {
    let status = mgr.agent_status(pane)?;
    <AgentCli as clap::ValueEnum>::from_str(status.agent.as_deref()?, false).ok()
}

/// Whether an agent reports in `pane` as `cli`, or unnamed (hooks from a
/// process oodi couldn't place) while a program runs there.
fn reporting_as(mgr: &SessionManager, pane: Uuid, cli: AgentCli) -> bool {
    match mgr.agent_status(pane) {
        Some(status) if status.agent.is_none() => mgr
            .find_pane(pane)
            .is_some_and(|p| p.pty.foreground_program().is_some()),
        Some(_) => reporting(mgr, pane) == Some(cli),
        None => false,
    }
}

/// The pane `ws`'s planner agent runs in, while it runs there: a live chat,
/// the agent reporting as the CLI oodi started or found (or unnamed), or, just after
/// oodi started it, any program, until it reports. Another program in that
/// pane later is no planner.
pub fn agent_pane(mgr: &SessionManager, ws: &Workspace) -> Option<Uuid> {
    let agent = ws.agent.as_ref()?;
    let pane = agent.pane_id?;
    let found = mgr.find_pane(pane)?;
    let starting = agent
        .launched_at
        .is_some_and(|at| crate::tasks::now().saturating_sub(at) < LAUNCH_GRACE)
        && (found.chat.is_some() || found.pty.foreground_program().is_some());
    let running = match agent.interface {
        WorkspaceInterface::Chat => mgr.chats.live(pane) || starting,
        WorkspaceInterface::Terminal => reporting_as(mgr, pane, agent.cli) || starting,
        WorkspaceInterface::None => false,
    };
    running.then_some(pane)
}

/// Publishes where epics' planner agents run, for tabs to show, as
/// `agent_pane` decides whether one may start.
pub fn sync_running(mgr: &SessionManager) {
    let running = mgr
        .workspaces
        .list()
        .into_iter()
        .filter(|w| !w.cleaned_up())
        .filter_map(|w| Some((w.owner?.epic()?, agent_pane(mgr, &w)?)))
        .collect();
    mgr.epics.set_planner_panes(running);
}

/// The epic whose planner runs in `pane`, if one does.
pub fn epic_of_agent(mgr: &SessionManager, pane: Uuid) -> Option<EpicId> {
    mgr.workspaces.list().into_iter().find_map(|w| {
        let epic = w.owner?.epic()?;
        (!w.cleaned_up() && w.agent.as_ref()?.pane_id == Some(pane)).then_some(epic)
    })
}

/// How a planner runs and which agent: `[epics]`, falling back as
/// workspaces do.
fn new_agent(config: &crate::config::FileConfig) -> WorkspaceAgent {
    WorkspaceAgent {
        interface: config.epics.interface(&config.tasks),
        cli: config.epics.agent.unwrap_or(config.chat.default_agent),
        model: None,
        effort: None,
        prompt: None,
        pane_id: None,
        chat_id: None,
        error: None,
        launched_at: None,
    }
}

/// Starts epic `id`'s planner: sets up a workspace in its primary
/// repository (`repo`, which becomes it, else the epic's) with a new agent,
/// or, if the epic has a workspace whose agent is gone, starts a new agent
/// there. `starts` sets whether it may start tasks, only once it's started.
/// Returns the workspace.
pub async fn start(
    state: &AppState,
    id: EpicId,
    repo: Option<String>,
    starts: Option<bool>,
) -> Result<WorkspaceId, String> {
    let repo = repo
        .filter(|r| !r.trim().is_empty())
        .map(|r| crate::tasks::check_repo(&r))
        .transpose()?;
    let (epic, existing, agent) = {
        let mgr = state.read().await;
        let epic = mgr.epics.get(id).ok_or_else(|| format!("No epic E{id}"))?;
        let existing = workspace(&mgr, id);
        (epic, existing, new_agent(mgr.file_config()))
    };
    if epic.state == EpicState::Closed {
        return Err(format!("E{id} is closed: reopen it first"));
    }
    if let Some(ws) = existing {
        if repo.is_some() {
            return Err(format!(
                "E{id}'s planner works in W{} already; close the epic to move it",
                ws.id
            ));
        }
        return restart(state, id, ws, starts).await;
    }
    let repo = repo
        .or(epic.repo.clone())
        .ok_or_else(|| format!("E{id} has no primary repository for its planner: give one"))?;
    let (workspaces, ws_id) = {
        let mgr = state.read().await;
        let title = crate::tasks::trimmed(
            &format!("E{id} planner: {}", epic.title),
            crate::tasks::MAX_TITLE,
        );
        let ws_id = mgr.workspaces.transact(|saved| {
            let taken = saved
                .workspaces
                .iter()
                .find(|w| !w.cleaned_up() && w.owner == Some(Owner::Epic(id)));
            if let Some(ws) = taken {
                return Err(format!("E{id}'s planner works in W{} already", ws.id));
            }
            Ok(saved.insert(|ws| Workspace {
                agent: Some(agent),
                ..Workspace::new(ws, title, repo.clone(), Some(Owner::Epic(id)))
            }))
        })?;
        mgr.epics.update(id, |e| e.repo = Some(repo));
        // Its first prompt has its job and the context as of then.
        set_starts(&mgr, id, starts);
        note_planner(&mgr, id, true);
        (mgr.workspaces.clone(), ws_id)
    };
    ws_control::spawn_setup(state, &workspaces, ws_id);
    Ok(ws_id)
}

/// Sets whether epic `id`'s planner may start tasks, if `starts` says;
/// returns what it was, to undo it.
fn set_starts(mgr: &SessionManager, id: EpicId, starts: Option<bool>) -> Option<bool> {
    let starts = starts?;
    mgr.epics
        .update(id, |e| std::mem::replace(&mut e.planner_starts, starts))
}

/// Records that epic `id` has a planner, `briefed` or yet to be, keeping
/// what it's yet to hear.
fn note_planner(mgr: &SessionManager, id: EpicId, briefed: bool) {
    mgr.epics.update(id, |e| {
        e.planner.get_or_insert_with(Planner::default).briefed = briefed;
    });
}

/// Starts a new planner agent in the epic's workspace `ws`, unless one
/// runs. Nothing changes if it's refused or fails to start.
async fn restart(
    state: &AppState,
    id: EpicId,
    ws: Workspace,
    starts: Option<bool>,
) -> Result<WorkspaceId, String> {
    let workspaces = state.read().await.workspaces.clone();
    match ws.phase {
        WorkspacePhase::Setup => {
            return Err(format!("E{id}'s planner is being set up in W{}", ws.id));
        }
        WorkspacePhase::Error => {
            // Set first: the agent's prompt, once set up, says it.
            let before = set_starts(&*state.read().await, id, starts);
            if let Err(error) = ws_control::retry_setup(state, ws.id).await {
                set_starts(&*state.read().await, id, before);
                return Err(error.message());
            }
            note_planner(&*state.read().await, id, true);
            return Ok(ws.id);
        }
        WorkspacePhase::Active | WorkspacePhase::CleanedUp => {}
    }
    let _busy = workspaces
        .claim(ws.id)
        .ok_or_else(|| format!("W{} is busy", ws.id))?;
    let (ws, agent) = {
        let mgr = state.read().await;
        let ws = workspaces
            .get(ws.id)
            .filter(|w| w.owner == Some(Owner::Epic(id)) && !w.cleaned_up())
            .ok_or_else(|| format!("W{} is no longer E{id}'s planner's", ws.id))?;
        if agent_pane(&mgr, &ws).is_some() {
            return Err(format!("E{id}'s planner runs in W{} already", ws.id));
        }
        (ws, new_agent(mgr.file_config()))
    };
    let target = target_pane(state, &ws).await?;
    let before = set_starts(&*state.read().await, id, starts);
    workspaces.update(ws.id, |w| w.agent = Some(agent));
    ws_control::launch_agent_in(state, ws.id, Some(target)).await;
    let error = workspaces.get(ws.id).and_then(|w| w.agent?.error);
    let mgr = state.read().await;
    if let Some(error) = error {
        set_starts(&mgr, id, before);
        return Err(format!("E{id}'s planner didn't start: {error}"));
    }
    // Its prompt has its job and the context; news of tasks waits.
    note_planner(&mgr, id, true);
    Ok(ws.id)
}

/// Where a new agent starts in `ws`: its shell's pane while only the shell
/// runs there and nothing typed is left unsent, else a new pane beside it,
/// so nothing running or typed is typed into; with no window, a new one.
async fn target_pane(state: &AppState, ws: &Workspace) -> Result<Uuid, String> {
    let worktree = ws.worktree.clone().map(PathBuf::from);
    let beside = {
        let mgr = state.read().await;
        let idle_shell = |pane: Uuid| {
            mgr.find_pane(pane).is_some_and(|p| {
                p.chat.is_none()
                    && p.pty.foreground_program().is_none()
                    && !p.pty.input_tx.draft()
                    && mgr.agent_status(pane).is_none()
            })
        };
        if let Some(shell) = ws.shell_pane.filter(|p| mgr.find_pane(*p).is_some()) {
            if idle_shell(shell) {
                return Ok(shell);
            }
            Some(shell)
        } else {
            mgr.sessions
                .iter()
                .flat_map(|s| &s.windows)
                .find(|w| Some(w.id) == ws.window_id)
                .and_then(|w| w.panes.first())
                .map(|p| p.id)
        }
    };
    let Some(beside) = beside else {
        let id = ws.id;
        let wanted = move |mgr: &SessionManager| {
            mgr.workspaces
                .get(id)
                .is_some_and(|w| !w.cleaned_up() && w.owner.is_some())
        };
        return crate::workspaces::reopen_window(state, ws.id, &wanted)
            .await?
            .ok_or_else(|| format!("No window for W{}", ws.id));
    };
    let mut mgr = state.write().await;
    let pane = mgr
        .split_pane_with(
            beside,
            "right",
            worktree,
            false,
            crate::pane_exit::Launch::default(),
        )
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| format!("Can't split W{}'s window", ws.id))?;
    broadcast_state(&mgr);
    Ok(pane)
}

/// The agent already in standalone workspace `ws` that can be a planner:
/// one oodi knows how to prompt, reporting in the pane it started in or
/// the shell's.
fn found_agent(mgr: &SessionManager, ws: &Workspace) -> Option<WorkspaceAgent> {
    let started = ws.agent.as_ref().and_then(|a| a.pane_id);
    let mut panes: Vec<Uuid> = started.into_iter().chain(ws.shell_pane).collect();
    panes.dedup();
    panes.into_iter().find_map(|pane| {
        let found = mgr.find_pane(pane)?;
        mgr.agent_status(pane)?;
        // Unnamed, the program in the foreground may name it.
        let cli = reporting(mgr, pane).or_else(|| {
            let program = found.pty.foreground_program()?;
            <AgentCli as clap::ValueEnum>::from_str(&program, false).ok()
        })?;
        if let Some(agent) = ws
            .agent
            .clone()
            .filter(|a| a.pane_id == Some(pane) && a.cli == cli)
        {
            return Some(agent);
        }
        let chat = mgr.chats.live(pane)
            || mgr
                .agent_status(pane)
                .is_some_and(|s| s.source.as_deref() == Some("chat"));
        Some(WorkspaceAgent {
            interface: if chat {
                WorkspaceInterface::Chat
            } else {
                WorkspaceInterface::Terminal
            },
            cli,
            model: None,
            effort: None,
            prompt: None,
            pane_id: Some(pane),
            chat_id: None,
            error: None,
            launched_at: None,
        })
    })
}

/// Checks that standalone workspace `id` can become a planner's, returning
/// its repository.
pub fn adoptable(mgr: &SessionManager, id: WorkspaceId) -> Result<String, String> {
    let ws = mgr
        .workspaces
        .get(id)
        .ok_or_else(|| format!("No workspace W{id}"))?;
    if let Some(owner) = ws.owner {
        return Err(format!("W{id} already belongs to {}", owner.describe()));
    }
    match ws.phase {
        WorkspacePhase::Active if ws.missing => Err(format!("W{id}'s worktree is gone")),
        WorkspacePhase::Active => ws
            .repo_root
            .clone()
            .ok_or_else(|| format!("W{id} has no repository")),
        WorkspacePhase::CleanedUp => Err(format!("W{id} was cleaned up")),
        WorkspacePhase::Setup | WorkspacePhase::Error => Err(format!("W{id} isn't set up")),
    }
}

/// Makes standalone workspace `ws_id` epic `id`'s planner's, and its
/// repository the epic's primary one. Its agent, if it has one oodi can
/// prompt, becomes the planner, keeping its conversation, and gets its job
/// once idle; else a new planner agent starts there, beside whatever runs.
pub async fn adopt(state: &AppState, id: EpicId, ws_id: WorkspaceId) -> Result<(), String> {
    let workspaces = state.read().await.workspaces.clone();
    let busy = workspaces
        .claim(ws_id)
        .ok_or_else(|| format!("W{ws_id} is busy"))?;
    let found = {
        let mgr = state.read().await;
        if !wanted(&mgr, id) {
            return Err(format!("E{id} isn't open"));
        }
        if let Some(ws) = workspace(&mgr, id) {
            return Err(format!("E{id}'s planner works in W{} already", ws.id));
        }
        let repo = adoptable(&mgr, ws_id)?;
        let ws = mgr
            .workspaces
            .get(ws_id)
            .ok_or_else(|| format!("No workspace W{ws_id}"))?;
        let found = found_agent(&mgr, &ws);
        let agent = found.clone();
        mgr.workspaces
            .update(ws_id, |w| {
                if w.owner.is_some() {
                    return Err(format!("W{ws_id} already belongs to another"));
                }
                w.owner = Some(Owner::Epic(id));
                // An agent that ended isn't the planner, nor is what runs
                // in its pane now.
                w.agent = agent;
                w.quiet_since = None;
                Ok(())
            })
            .unwrap_or_else(|| Err(format!("No workspace W{ws_id}")))?;
        mgr.epics.update(id, |e| e.repo = Some(repo));
        // A new agent gets its job in its first prompt.
        note_planner(&mgr, id, found.is_none());
        found
    };
    if found.is_none() {
        drop(busy);
        let ws = workspaces
            .get(ws_id)
            .ok_or_else(|| format!("No workspace W{ws_id}"))?;
        restart(state, id, ws, None).await?;
    }
    Ok(())
}

/// Closes epic `id` with `closing`, cleaning up its planner's workspace:
/// `closing` runs only once the workspace passed what a cleanup checks
/// (unless `force`) and is claimed, so a refusal changes nothing. The
/// planner's own agent, which closing ends, doesn't count as a program
/// running there. If the cleanup fails after `closing` ran, the epic stays
/// closed with its planner, and closing it again retries.
pub async fn close(
    state: &AppState,
    id: EpicId,
    caller: Caller,
    force: bool,
    closing: ws_control::Then,
) -> Result<(), String> {
    let found = {
        let mgr = state.read().await;
        workspace(&mgr, id).map(|ws| (ws.id, agent_pane(&mgr, &ws)))
    };
    let Some((ws, ending)) = found else {
        closing().await?;
        forget(state, id).await;
        return Ok(());
    };
    let outcome: Arc<Mutex<Option<Result<(), String>>>> = Arc::default();
    let then: ws_control::Then = {
        let outcome = outcome.clone();
        Box::new(move || {
            Box::pin(async move {
                let result = closing().await;
                *outcome.lock().unwrap() = Some(result.clone());
                result
            })
        })
    };
    let caller = Caller { ending, ..caller };
    let owner = Some(Owner::Epic(id));
    let result =
        ws_control::clean_up_owned_then(state, ws, owner, force, false, caller, then).await;
    let closed = outcome.lock().unwrap().take();
    match (result, closed) {
        (Ok(()), _) => {
            forget(state, id).await;
            Ok(())
        }
        (Err(_), Some(Err(error))) => Err(error),
        (Err(error), Some(Ok(()))) => Err(format!(
            "E{id} is closed, but its planner's workspace W{ws} wasn't cleaned up: {}. Close the \
epic again to retry.",
            error.message().replace(" with force", " with --force")
        )),
        (Err(error), None) => Err(format!(
            "E{id} wasn't closed: its planner's {}",
            error.message().replace(" with force", " with --force")
        )),
    }
}

/// Forgets closed epic `id`'s planner, once its workspace is gone.
async fn forget(state: &AppState, id: EpicId) {
    let mgr = state.read().await;
    if workspace(&mgr, id).is_none() {
        mgr.epics.update(id, |e| {
            if e.state == EpicState::Closed {
                e.planner = None;
            }
        });
    }
}

/// Queues news of finished task `task`, logged as `entry`, for epic `id`'s
/// planner, if it has one and `[epics] notify-planner` is on.
pub fn heard_of(mgr: &SessionManager, id: EpicId, task: TaskId, entry: String) {
    if !mgr.file_config().epics.notify_planner {
        return;
    }
    mgr.epics.update(id, |e| {
        if let Some(planner) = &mut e.planner {
            if !planner.unheard.iter().any(|h| h.task == task) {
                planner.unheard.push(Heard { task, entry });
            }
        }
    });
}

/// What a planner is told about its job.
fn job(id: EpicId, title: &str, dir: &str, repo: &str, starts: bool) -> String {
    let starting = if starts {
        format!(
            "E{id} lets you start tasks: create them without `--draft`, or start a draft with \
`oodi task start N`, once its plan is settled. Tasks start in a worktree of their own and end \
in a pull request."
        )
    } else {
        format!(
            "Create tasks as drafts (`--draft`): the user reviews and starts them, as E{id} \
doesn't let you start tasks."
        )
    };
    format!(
        "You are the planner of oodi epic E{id}: {title}. You split its goal into tasks, keep \
its docs current, and add tasks whenever the work shows they're needed. oodi's agents carry \
out each task in a worktree of its own, and each ends in one pull request.\n\n\
- Write the design and the decisions into the epic's docs in {dir}, not only into this \
conversation: index.md holds the goal and links to the other docs; add docs such as design.md \
or decisions.md and link them from it with relative links. Every agent of every task reads the \
included docs in full, so keep them to what tasks need. oodi commits edits there by itself.\n\
- Create tasks with `oodi task create --epic E{id} --draft --repo DIR TITLE -- DESCRIPTION`, \
with `--after N` for each task one must wait for, where order matters. The primary repository \
is {repo}; a task may be in another (`--repo`). Keep each task small enough for one pull \
request, and its description complete: its agents read it with the docs, not this \
conversation.\n\
- {starting}\n\
- You may edit drafts (`oodi task edit N`) and their dependencies (`oodi task deps N \
TASK...`) in this epic, and turn a blocked task back into a draft (`oodi task back-to-draft \
N`). You can't cancel or delete tasks, nor change tasks outside this epic: ask the user.\n\
- When a task finishes, oodi sends you its log entry and the epic's tasks. Then update the \
docs and the plan.\n\
- Once the goal is met and every started task has finished, close the epic with `oodi epic \
close E{id}`. Drafts left then stay parked as drafts until the epic is reopened. That also \
cleans up this workspace, ending this conversation.\n"
    )
}

/// The prompt a planner gets: `lead`, its job, and the epic's context as
/// tasks get it now.
pub async fn prompt(state: &AppState, id: EpicId, lead: &str) -> Result<String, String> {
    let quoted = context::quote_now(state, id).await?;
    let mut view = context::view(state, &quoted).await?;
    view.tasks_heading = "The epic's tasks:";
    view.no_tasks = "The epic has no tasks yet.";
    let others = context::others(state, id, None).await;
    let repo = match workspace(&*state.read().await, id) {
        Some(ws) => ws.repo_root.unwrap_or(ws.repo),
        None => view.epic.repo.clone().unwrap_or_default(),
    };
    let job = job(
        id,
        &view.epic.title,
        &view.dir.display().to_string(),
        &repo,
        view.epic.planner_starts,
    );
    let lead = if lead.is_empty() {
        String::new()
    } else {
        format!("{lead}\n\n")
    };
    Ok(format!(
        "{lead}{job}\nThe epic's shared context is the folder {}: Markdown docs, linked to each \
other with relative links, that people, the epic's agents, and you read and may edit.\n\n{}",
        view.dir.display(),
        view.contents(&others)
    ))
}

/// The epic folder a planner's agent works in beside its worktree.
pub fn add_dirs(mgr: &SessionManager, id: EpicId) -> Vec<String> {
    mgr.epics
        .dir(id)
        .filter(|dir| dir.is_dir())
        .map(|dir| dir.to_string_lossy().into_owned())
        .into_iter()
        .collect()
}

/// What finished since the planner last heard: each task's log entry, as
/// committed, then the epic's tasks.
pub(crate) async fn news(state: &AppState, id: EpicId, unheard: &[Heard]) -> String {
    let mut text = format!("Tasks of epic E{id} finished since you last heard from oodi:\n\n");
    for heard in unheard {
        text.push_str(&heard.entry);
        text.push('\n');
    }
    let others = context::others(state, id, None).await;
    text.push_str("The epic's tasks now:\n\n");
    for line in &others {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str(&format!(
        "\nUpdate the docs with what these tasks decided, and the plan: create the tasks the work \
now needs and edit drafts, or, once the goal is met and every started task has finished, close \
the epic (`oodi epic close E{id}`); drafts left stay parked."
    ));
    text
}

/// `message`, or, if too long to send, a pointer to a file holding it.
async fn fitted(state: &AppState, id: EpicId, message: String) -> Result<String, String> {
    if message.len() <= MAX_MESSAGE {
        return Ok(message);
    }
    let dir = state
        .read()
        .await
        .epics
        .dir(id)
        .ok_or("No state directory for epics' docs")?;
    let prompts = dir.join(super::folder::PROMPTS);
    tokio::fs::create_dir_all(&prompts)
        .await
        .map_err(|e| format!("Can't create {}: {e}", prompts.display()))?;
    let path = prompts.join(format!("planner-{}.md", crate::tasks::now()));
    tokio::fs::write(&path, &message)
        .await
        .map_err(|e| format!("Can't write {}: {e}", path.display()))?;
    Ok(format!(
        "oodi has news for you as epic E{id}'s planner, too long to send here, in {}: read that \
file in full, then follow it.",
        path.display()
    ))
}

/// What the runner keeps between passes to tend planners.
#[derive(Default)]
pub struct Tending {
    /// What was typed in each planner's pane when first seen, and since when.
    typed: HashMap<EpicId, (u64, Instant)>,
}

/// Sends each planner what it's yet to hear (its job, finished tasks) once
/// its agent is idle and nobody has typed in its pane for a while, nor left
/// a draft there, as follow-ups to tasks' agents are sent.
pub async fn tend(state: &AppState, tending: &mut Tending) {
    let due: Vec<(EpicId, Planner)> = state
        .read()
        .await
        .epics
        .list()
        .into_iter()
        .filter(|e| e.state == EpicState::Open)
        .filter_map(|e| {
            let planner = e.planner?;
            (!planner.briefed || !planner.unheard.is_empty()).then_some((e.id, planner))
        })
        .collect();
    tending
        .typed
        .retain(|id, _| due.iter().any(|(due, _)| due == id));
    for (id, planner) in due {
        if let Err(error) = tend_one(state, tending, id, &planner).await {
            tracing::debug!("epic E{id}: can't prompt its planner yet: {error}");
        }
    }
}

/// Whether the agent in `pane` is waiting for a prompt.
fn idle(mgr: &SessionManager, pane: Uuid) -> bool {
    mgr.agent_status(pane)
        .is_some_and(|s| matches!(s.state, AgentState::Idle | AgentState::Done))
}

/// How often someone typed in `pane`, to its chat or its terminal.
fn typed(mgr: &SessionManager, pane: Uuid) -> Option<u64> {
    if mgr.chats.live(pane) {
        return Some(mgr.chats.typed(pane));
    }
    Some(mgr.find_pane(pane)?.pty.input_tx.typed())
}

/// Epic `id`'s planner's agent, as what tells it apart from another.
fn identity(mgr: &SessionManager, id: EpicId) -> Option<(Uuid, AgentCli, Option<Uuid>)> {
    let ws = workspace(mgr, id).filter(|w| w.phase == WorkspacePhase::Active)?;
    let pane = agent_pane(mgr, &ws)?;
    let agent = ws.agent?;
    Some((pane, agent.cli, agent.chat_id))
}

async fn tend_one(
    state: &AppState,
    tending: &mut Tending,
    id: EpicId,
    planner: &Planner,
) -> Result<(), String> {
    let (agent, seen) = {
        let mgr = state.read().await;
        let Some(agent) = identity(&mgr, id) else {
            return Ok(());
        };
        let pane = agent.0;
        if !idle(&mgr, pane) || crate::automation::refuse_draft(&mgr, pane).is_some() {
            tending.typed.remove(&id);
            return Ok(());
        }
        let Some(typed) = typed(&mgr, pane) else {
            return Ok(());
        };
        let seen = tending.typed.entry(id).or_insert((typed, Instant::now()));
        if seen.0 != typed {
            *seen = (typed, Instant::now());
        }
        if seen.1.elapsed() < QUIET {
            return Ok(());
        }
        (agent, typed)
    };
    let pane = agent.0;
    // Its briefing carries no news, which follows once it's idle again.
    let (message, sent) = if planner.briefed {
        let sent: Vec<TaskId> = planner.unheard.iter().map(|h| h.task).collect();
        (news(state, id, &planner.unheard).await, sent)
    } else {
        let lead = "oodi made this workspace the planner's of a new epic, and you its planner. Go \
on from what you know from this conversation.";
        (prompt(state, id, lead).await?, Vec::new())
    };
    let message = fitted(state, id, message).await?;
    // Checked again before the paste and before its Enter: a prompt the user
    // sent meanwhile, or another agent, must not get it.
    let unchanged = move |mgr: &SessionManager| -> Option<&'static str> {
        if !wanted(mgr, id) {
            return Some("the epic was closed");
        }
        if identity(mgr, id) != Some(agent) {
            return Some("the planner's agent changed");
        }
        if !idle(mgr, pane) {
            return Some("the planner is busy");
        }
        if typed(mgr, pane) != Some(seen) {
            return Some("someone typed to the planner");
        }
        crate::automation::refuse_draft(mgr, pane)
    };
    crate::automation::send_prompt_unless(state, pane, &message, &unchanged)
        .await
        .map_err(|e| e.to_string())?;
    tending.typed.remove(&id);
    state.read().await.epics.update(id, |e| {
        if let Some(planner) = &mut e.planner {
            planner.briefed = true;
            planner.unheard.retain(|h| !sent.contains(&h.task));
        }
    });
    Ok(())
}
