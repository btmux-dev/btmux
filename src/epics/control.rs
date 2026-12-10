//! What control commands, REST, MCP, and the `btmux epic` commands share
//! to create epics and act on them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{folder, refresh, EpicId, EpicState, EpicView, Epics};
use crate::tasks::control::{TaskCaller, TaskSummary};
use crate::tasks::{Phase, Task, TaskAction, TaskId};
use crate::AppState;

/// Where an epic stands: open while a task is unfinished, idle once all
/// finished (or before it has any), closed once someone closed it.
#[derive(
    Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, clap::ValueEnum, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum EpicStatus {
    Open,
    Idle,
    Closed,
}

/// Whether a task in an epic is still to finish: a draft, blocked, setting
/// up, running, or ready. Merged counts as finished, though it cleans up.
pub fn unfinished(task: &Task) -> bool {
    !task.phase.finished() && task.phase != Phase::Merged
}

impl EpicStatus {
    pub fn of(state: EpicState, tasks: &[&Task]) -> Self {
        match state {
            EpicState::Closed => Self::Closed,
            EpicState::Open if tasks.iter().any(|t| unfinished(t)) => Self::Open,
            EpicState::Open => Self::Idle,
        }
    }
}

/// An epic's tasks counted by phase, merged tasks apart from done ones.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Progress {
    pub draft: u32,
    pub blocked: u32,
    /// Setting up or running.
    pub running: u32,
    pub ready: u32,
    pub merged: u32,
    /// Done without a merged pull request.
    pub done: u32,
    pub canceled: u32,
}

impl Progress {
    pub fn of(tasks: &[&Task]) -> Self {
        let mut progress = Self::default();
        for task in tasks {
            let count = match (task.phase, super::log::outcome(task)) {
                (_, Some("merged")) => &mut progress.merged,
                (_, Some("done")) => &mut progress.done,
                (_, Some(_)) => &mut progress.canceled,
                (Phase::Draft, _) => &mut progress.draft,
                (Phase::Blocked, _) => &mut progress.blocked,
                (Phase::Ready, _) => &mut progress.ready,
                _ => &mut progress.running,
            };
            *count += 1;
        }
        progress
    }
}

/// An epic with its docs, where it stands, and its tasks' numbers.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct EpicSummary {
    #[serde(flatten)]
    pub epic: EpicView,
    pub status: EpicStatus,
    pub progress: Progress,
    pub tasks: Vec<TaskId>,
}

/// An epic with its tasks.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct EpicDetail {
    #[serde(flatten)]
    pub epic: EpicView,
    pub status: EpicStatus,
    pub progress: Progress,
    pub tasks: Vec<TaskSummary>,
}

/// The context prompts quote.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct EpicContext {
    /// As a task's new agent gets it, after the task's description.
    pub text: String,
    /// Estimated tokens of the included docs.
    pub tokens: u64,
    /// The folder's commit it quotes.
    pub commit: String,
    /// `[epics] context-warn-tokens`: more included tokens deserve a warning.
    pub warn_tokens: u64,
}

/// An epic to create.
#[derive(Deserialize, Debug, schemars::JsonSchema)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
#[serde(deny_unknown_fields)]
pub struct NewEpic {
    /// A short name.
    pub title: String,
    /// The goal, which becomes `index.md`.
    #[serde(default)]
    #[cfg_attr(test, ts(as = "Option<String>", optional))]
    pub body: String,
    /// The primary repository (a directory or a URL), for its planner.
    #[serde(default)]
    #[cfg_attr(test, ts(optional))]
    pub repo: Option<String>,
}

/// What can be done to an epic.
#[derive(Serialize, Deserialize, Clone, Debug, schemars::JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum EpicAction {
    /// Close it, refused while a task is unfinished unless `cancel_tasks`
    /// cancels them first. Its docs stay.
    Close {
        #[serde(default)]
        #[cfg_attr(test, ts(as = "Option<bool>", optional))]
        cancel_tasks: bool,
    },
    /// Open a closed epic again.
    Reopen,
    /// Move its folder to the trash; its tasks stay and leave it. Refused
    /// while a task is unfinished.
    Delete,
    /// Start every draft; dependencies still hold.
    StartAll,
    /// Cancel every unfinished task, drafts too.
    CancelAll,
    /// Quote a doc in full in prompts (the default).
    Include { doc: String },
    /// List a doc by path and first line in prompts, for agents to read
    /// when they need it.
    Reference { doc: String },
    /// Create a doc, headed by its name, and commit it.
    NewDoc { doc: String },
    /// Undo a commit of its folder with a new commit, after committing
    /// pending edits. Refused for the first commit and when later edits
    /// conflict with it.
    Revert { commit: String },
    /// Have an agent rewrite `doc`, or every included doc without it,
    /// shorter, in a worktree of the folder, for review. One at a time.
    Compact {
        #[serde(default)]
        #[cfg_attr(test, ts(optional))]
        doc: Option<String>,
    },
    /// Merge compaction `number` into the folder as one commit, keeping
    /// edits made meanwhile, if its head is still `head`, the commit
    /// reviewed. Docs both changed take their side in `resolutions`, which
    /// count only while `current`, the folder's commit the conflicts were
    /// shown at (`conflicts_at`), is its head. Refused while its agent
    /// works, while it changed files it wasn't asked to, and from task and
    /// compaction panes.
    Accept {
        #[cfg_attr(test, ts(type = "number"))]
        number: u64,
        head: String,
        #[serde(default)]
        #[cfg_attr(test, ts(optional))]
        current: Option<String>,
        #[serde(default)]
        #[cfg_attr(
            test,
            ts(as = "Option<BTreeMap<String, super::folder::Resolution>>", optional)
        )]
        resolutions: BTreeMap<String, super::folder::Resolution>,
    },
    /// Delete compaction `number`: its agent, window, worktree, and branch.
    Discard {
        #[cfg_attr(test, ts(type = "number"))]
        number: u64,
    },
}

/// Epic `id` as REST and the CLI list it.
pub fn summary(epics: &Epics, tasks: &[Task], id: EpicId) -> Option<EpicSummary> {
    let epic = epics.get(id)?;
    let mine: Vec<&Task> = tasks.iter().filter(|t| t.epic == Some(id)).collect();
    Some(EpicSummary {
        status: EpicStatus::of(epic.state, &mine),
        progress: Progress::of(&mine),
        tasks: mine.iter().map(|t| t.id).collect(),
        epic: epics.view(epic),
    })
}

pub async fn list(state: &AppState) -> Vec<EpicSummary> {
    let mgr = state.read().await;
    let tasks = mgr.tasks.list();
    mgr.epics
        .list()
        .iter()
        .filter_map(|e| summary(&mgr.epics, &tasks, e.id))
        .collect()
}

pub async fn detail(state: &AppState, id: EpicId) -> Option<EpicDetail> {
    let mgr = state.read().await;
    let tasks = mgr.tasks.list_placed();
    let epic = mgr.epics.get(id)?;
    let mine: Vec<&Task> = tasks
        .iter()
        .filter(|t| t.epic == Some(id))
        .map(|t| &t.task)
        .collect();
    Some(EpicDetail {
        status: EpicStatus::of(epic.state, &mine),
        progress: Progress::of(&mine),
        tasks: tasks
            .iter()
            .filter(|t| t.epic == Some(id))
            .map(TaskSummary::from)
            .collect(),
        epic: mgr.epics.view(epic),
    })
}

pub async fn context(state: &AppState, id: EpicId) -> Result<EpicContext, String> {
    let warn_tokens = {
        let mgr = state.read().await;
        if mgr.epics.get(id).is_none() {
            return Err(format!("No epic E{id}"));
        }
        mgr.file_config().epics.context_warn_tokens
    };
    let (text, tokens, commit) = super::context::current(state, id).await?;
    Ok(EpicContext {
        text,
        tokens,
        commit,
        warn_tokens,
    })
}

/// Creates an epic and its folder, with `index.md` from its body.
pub async fn create(state: &AppState, new: NewEpic) -> Result<EpicSummary, String> {
    // A disconnected client mustn't leave it halfway.
    let state = state.clone();
    tokio::spawn(async move { create_inner(&state, new).await })
        .await
        .map_err(|error| format!("Creating the epic failed: {error}"))?
}

async fn create_inner(state: &AppState, new: NewEpic) -> Result<EpicSummary, String> {
    // One line: it heads index.md.
    let title = new.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let title = title.as_str();
    if title.is_empty() {
        return Err("An epic needs a title".into());
    }
    if title.chars().any(char::is_control) {
        return Err("The title has control characters".into());
    }
    if title.len() > super::MAX_TITLE {
        return Err(format!(
            "The title is longer than {} bytes",
            super::MAX_TITLE
        ));
    }
    if new.body.len() > crate::tasks::MAX_BODY {
        return Err(format!(
            "The description is longer than {} KiB",
            crate::tasks::MAX_BODY / 1024
        ));
    }
    let repo = new
        .repo
        .as_deref()
        .filter(|r| !r.trim().is_empty())
        .map(crate::tasks::check_repo)
        .transpose()?;
    let epics = state.read().await.epics.clone();
    if epics.root().is_none() {
        return Err("btmux keeps no state here, so it has nowhere to keep an epic's docs".into());
    }
    let title = title.to_string();
    // Listed only once its folder has its first commit, so no task joins an
    // epic without docs.
    let id = epics.reserve();
    let dir = epics.dir(id).ok_or("No folder for the epic")?;
    let created = {
        let _git = epics.git.lock().await;
        folder::create(&dir, &title, &new.body).await
    };
    if let Err(error) = created {
        return Err(format!("Can't create the epic's docs: {error}"));
    }
    refresh(&epics, id).await;
    epics.add(super::new_epic(id, title, repo));
    let mgr = state.read().await;
    summary(&mgr.epics, &mgr.tasks.list(), id).ok_or_else(|| "The epic was deleted".into())
}

/// Refuses a caller in an unfinished task's pane: group actions start,
/// cancel, or delete tasks, which tasks' agents can't.
async fn refuse_agents(state: &AppState, caller: TaskCaller) -> Result<(), String> {
    crate::tasks::control::refuse_task_agents(state, caller, |id| {
        format!(
            "This pane belongs to task {id}, and a task's agents can't start, cancel, close, or \
delete an epic's tasks."
        )
    })
    .await
}

/// Runs an action on an epic; the epic after it, unless deleted.
pub async fn act(
    state: &AppState,
    caller: TaskCaller,
    id: EpicId,
    action: EpicAction,
) -> Result<Option<EpicSummary>, String> {
    // A disconnected client mustn't interrupt it halfway.
    let state = state.clone();
    tokio::spawn(async move { act_inner(&state, caller, id, action).await })
        .await
        .map_err(|error| format!("The epic action failed: {error}"))?
}

async fn act_inner(
    state: &AppState,
    caller: TaskCaller,
    id: EpicId,
    action: EpicAction,
) -> Result<Option<EpicSummary>, String> {
    let epics = state.read().await.epics.clone();
    if epics.get(id).is_none() {
        return Err(format!("No epic E{id}"));
    }
    match action {
        EpicAction::Include { doc } => set_included(&epics, id, &doc, true)?,
        EpicAction::Reference { doc } => set_included(&epics, id, &doc, false)?,
        EpicAction::NewDoc { doc } => {
            let doc = check_doc(&doc)?;
            in_folder(&epics, id, |dir| async move {
                folder::create_doc(&dir, &doc).await
            })
            .await?
        }
        EpicAction::Revert { commit } => {
            in_folder(&epics, id, |dir| async move {
                folder::revert(&dir, &commit).await
            })
            .await?
        }
        EpicAction::Compact { doc } => super::compact::start(state, id, doc).await?,
        EpicAction::Accept {
            number,
            head,
            current,
            resolutions,
        } => {
            refuse_agents(state, caller).await?;
            refuse_compactor(&epics, id, caller)?;
            let reviewed = super::compact::Reviewed {
                number,
                head,
                current,
                resolutions,
            };
            super::compact::accept(state, id, reviewed).await?
        }
        EpicAction::Discard { number } => {
            refuse_agents(state, caller).await?;
            refuse_compactor(&epics, id, caller)?;
            super::compact::discard(state, id, number).await?
        }
        EpicAction::Reopen => {
            let reopened = epics.update(id, |epic| {
                if epic.state != EpicState::Closed {
                    return Err(format!("E{id} isn't closed"));
                }
                epic.state = EpicState::Open;
                epic.closed_at = None;
                Ok(())
            });
            reopened.unwrap_or_else(|| Err(format!("No epic E{id}")))?;
        }
        EpicAction::Close { cancel_tasks } => {
            if cancel_tasks {
                refuse_agents(state, caller).await?;
                cancel_all(state, id).await?;
            }
            close(state, id).await?;
        }
        EpicAction::StartAll => {
            refuse_agents(state, caller).await?;
            start_all(state, id).await?;
        }
        EpicAction::CancelAll => {
            refuse_agents(state, caller).await?;
            cancel_all(state, id).await?;
        }
        EpicAction::Delete => {
            refuse_agents(state, caller).await?;
            delete(state, id).await?;
            return Ok(None);
        }
    }
    let mgr = state.read().await;
    Ok(summary(&mgr.epics, &mgr.tasks.list(), id))
}

/// Refuses the compaction's own agent: the user reviews what it did.
fn refuse_compactor(epics: &Epics, id: EpicId, caller: TaskCaller) -> Result<(), String> {
    let pane = epics.get(id).and_then(|e| e.compaction?.pane);
    if pane.is_some() && caller.pane == pane {
        return Err("The compaction's agent can't accept or discard it: the user does".into());
    }
    Ok(())
}

/// A doc's path in the folder, checked: relative, inside it, and Markdown.
pub fn check_doc(doc: &str) -> Result<String, String> {
    let doc = doc.trim().replace('\\', "/");
    let doc = doc.trim_start_matches("./").to_string();
    let inside = !doc.is_empty()
        && !doc.starts_with('/')
        && doc
            .split('/')
            .all(|part| !part.is_empty() && part != "." && part != "..");
    if !inside {
        return Err(format!("{doc:?} isn't a path in the epic's folder"));
    }
    if !doc.ends_with(".md") {
        return Err(format!("{doc} isn't a Markdown doc (.md)"));
    }
    Ok(doc)
}

/// Runs `change` in epic `id`'s folder once pending edits are committed,
/// all under the folder's Git lock, then recounts its docs. Refused while
/// a Git operation is in progress there.
pub(crate) async fn in_folder<T, F, Fut>(epics: &Epics, id: EpicId, change: F) -> Result<T, String>
where
    F: FnOnce(std::path::PathBuf) -> Fut,
    Fut: std::future::Future<Output = Result<T, String>>,
{
    let changed = {
        let _git = epics.git.lock().await;
        let dir = epics
            .dir(id)
            .filter(|dir| dir.join(".git").exists())
            .ok_or_else(|| format!("E{id}'s docs folder isn't a Git repository"))?;
        if let Some(what) = folder::busy(&dir).await? {
            return Err(format!(
                "E{id}'s docs folder is in the middle of {what}: finish or abort it first"
            ));
        }
        super::watch::commit_changes(&dir)
            .await
            .map_err(|error| format!("Can't commit E{id}'s pending edits: {error}"))?;
        change(dir).await
    };
    refresh(epics, id).await;
    changed
}

fn set_included(epics: &Epics, id: EpicId, doc: &str, included: bool) -> Result<(), String> {
    let doc = check_doc(doc)?;
    epics.update(id, |epic| {
        if included {
            epic.by_reference.remove(&doc);
        } else {
            epic.by_reference.insert(doc);
        }
    });
    Ok(())
}

/// The epic's unfinished tasks, for refusals.
fn unfinished_list(tasks: &[Task], id: EpicId) -> Vec<TaskId> {
    tasks
        .iter()
        .filter(|t| t.epic == Some(id) && unfinished(t))
        .map(|t| t.id)
        .collect()
}

fn names(ids: &[TaskId]) -> String {
    let names: Vec<String> = ids.iter().map(|id| format!("task {id}")).collect();
    names.join(", ")
}

/// Closes epic `id`, refused while a task is unfinished; checked under the
/// tasks' lock, so none joins or starts meanwhile.
pub async fn close(state: &AppState, id: EpicId) -> Result<(), String> {
    let mgr = state.read().await;
    mgr.tasks.with_tasks(|tasks| {
        let open = unfinished_list(tasks, id);
        if !open.is_empty() {
            return Err(format!(
                "E{id} has unfinished tasks ({}): cancel them, or close with --cancel-tasks",
                names(&open)
            ));
        }
        mgr.epics
            .update(id, |epic| {
                if epic.state == EpicState::Closed {
                    return Err(format!("E{id} is already closed"));
                }
                epic.state = EpicState::Closed;
                epic.closed_at = Some(crate::tasks::now());
                Ok(())
            })
            .unwrap_or_else(|| Err(format!("No epic E{id}")))
    })
}

/// Starts every draft in epic `id`, as one start each.
pub async fn start_all(state: &AppState, id: EpicId) -> Result<(), String> {
    let drafts: Vec<TaskId> = {
        let mgr = state.read().await;
        if mgr
            .epics
            .get(id)
            .is_some_and(|e| e.state == EpicState::Closed)
        {
            return Err(format!("E{id} is closed: reopen it first"));
        }
        let mut tasks = mgr.tasks.list();
        tasks.sort_by_key(|t| t.id);
        tasks
            .iter()
            .filter(|t| t.epic == Some(id) && t.phase == Phase::Draft)
            .map(|t| t.id)
            .collect()
    };
    let mut errors = Vec::new();
    for task in drafts {
        let start = TaskAction::Start {
            request: None,
            epic: None,
        };
        if let Err(error) = crate::tasks::act(state, task, start).await {
            errors.push(format!("task {task}: {error}"));
        }
    }
    joined(errors)
}

/// Cancels every unfinished task in epic `id`, as one cancel each; drafts,
/// which never started, are canceled as they are.
pub async fn cancel_all(state: &AppState, id: EpicId) -> Result<(), String> {
    let open: Vec<Task> = {
        let mgr = state.read().await;
        let mut tasks = mgr.tasks.list();
        tasks.sort_by_key(|t| t.id);
        tasks
            .into_iter()
            .filter(|t| t.epic == Some(id) && unfinished(t))
            .collect()
    };
    let mut errors = Vec::new();
    for task in open {
        let canceled = if task.phase == Phase::Draft {
            state
                .read()
                .await
                .tasks
                .cancel_draft(task.id, &format!("Canceled with epic E{id}"))
        } else {
            let cancel = TaskAction::Cancel {
                keep_workspace: false,
            };
            crate::tasks::act(state, task.id, cancel).await.map(drop)
        };
        if let Err(error) = canceled {
            errors.push(format!("task {}: {error}", task.id));
        }
    }
    joined(errors)
}

fn joined(errors: Vec<String>) -> Result<(), String> {
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Moves epic `id`'s folder to the trash and forgets it; its tasks stay and
/// leave it. Refused while a task is unfinished.
pub async fn delete(state: &AppState, id: EpicId) -> Result<(), String> {
    let refuse = |tasks: &[Task]| {
        let open = unfinished_list(tasks, id);
        if open.is_empty() {
            Ok(())
        } else {
            Err(format!(
                "E{id} has unfinished tasks ({}): cancel them first",
                names(&open)
            ))
        }
    };
    // Claimed under the lock joins are checked under, so none joins until
    // the epic is gone or the deletion failed.
    let epics = {
        let mgr = state.read().await;
        mgr.tasks.with_tasks(|tasks| {
            refuse(tasks)?;
            mgr.epics.claim(id)
        })?;
        mgr.epics.clone()
    };
    if let Err(error) = super::compact::discard_any(state, &epics, id).await {
        epics.release(id);
        return Err(format!("Can't discard E{id}'s compaction: {error}"));
    }
    if let Err(error) = trash_folder(&epics, id).await {
        epics.release(id);
        return Err(error);
    }
    let mgr = state.read().await;
    mgr.tasks.try_update_all(|tasks| {
        for task in tasks.iter_mut().filter(|t| t.epic == Some(id)) {
            task.epic = None;
        }
        mgr.epics.remove(id);
        Ok(())
    })
}

async fn trash_folder(epics: &super::Epics, id: EpicId) -> Result<(), String> {
    let Some(dir) = epics.dir(id).filter(|dir| dir.exists()) else {
        return Ok(());
    };
    let _git = epics.git.lock().await;
    // Tests leave the user's trash alone.
    #[cfg(not(test))]
    let trashed = tokio::task::spawn_blocking(move || trash::delete(&dir))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string());
    #[cfg(test)]
    let trashed = std::fs::remove_dir_all(&dir).map_err(|e| e.to_string());
    trashed.map_err(|e| format!("Can't move the epic's docs to the trash: {e}"))
}
