//! The routes that manage epics, for automation and `oodi epic`.

use axum::{
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};

use super::control::{self, EpicAction, NewEpic};
#[cfg(test)]
use super::control::{EpicContext, EpicDetail, EpicSummary};
use super::EpicId;
use crate::tasks::control::TaskCaller;
use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/epics", get(list_epics).post(create_epic))
        .route("/api/epics/{epic_id}", get(get_epic))
        .route("/api/epics/{epic_id}/context", get(epic_context))
        .route("/api/epics/{epic_id}/action", post(epic_action))
        .route("/api/epics/{epic_id}/history", get(epic_history))
        .route("/api/epics/{epic_id}/history/{commit}", get(epic_commit))
        .route("/api/epics/{epic_id}/compaction", get(epic_compaction))
}

/// Names the epic a create made before its planner was refused.
const CREATED_EPIC: &str = "x-oodi-epic";

/// The most commits a history lists.
const HISTORY: usize = 500;
/// Lines of context around a commit's changes.
const CONTEXT_LINES: u32 = 3;

fn no_epic(id: EpicId) -> Response {
    (StatusCode::NOT_FOUND, format!("No epic E{id}")).into_response()
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/epics",
    tag = "Epics",
    operation_id = "list-epics",
    summary = "List epics",
    description = "Every epic, oldest first, with where it stands, its tasks counted by phase, and its docs with their estimated token counts.",
    responses(
        (status = 200, description = "Every epic", body = Vec<EpicSummary>),
    ),
))]
pub(crate) async fn list_epics(State(state): State<AppState>) -> Response {
    Json(control::list(&state).await).into_response()
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/epics",
    tag = "Epics",
    operation_id = "create-an-epic",
    summary = "Create an epic",
    description = "Creates an epic and its docs folder, a Git repository in oodi's state with `index.md` from the body and an empty `log.md`. Tasks join it with `epic` when created, or the `set_epic` task action. With `planner`, starts its planner in a workspace in `repo`; with `from_workspace`, a standalone workspace becomes its planner's. A planner is refused from the panes of an unfinished task or of a planner; one that didn't start is an error naming the epic, which stays, and its `X-Oodi-Epic` header gives its number.",
    request_body = NewEpic,
    responses(
        (status = 200, description = "The new epic", body = EpicSummary),
        (status = 400, description = "An invalid epic, or no state directory to keep its docs in; or the epic was created but its planner didn't start", body = String, content_type = "text/plain",
            headers(("X-Oodi-Epic" = u64, description = "The epic created before its planner was refused"))),
    ),
))]
pub(crate) async fn create_epic(
    State(state): State<AppState>,
    peer: Option<axum::Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    Json(new): Json<NewEpic>,
) -> Response {
    let caller = TaskCaller::from_request(
        &headers,
        peer.map(|axum::Extension(ConnectInfo(addr))| addr),
    );
    match control::create(&state, caller, new).await {
        Ok(epic) => Json(epic).into_response(),
        // Created, its planner refused: the header names it.
        Err(error) => match error.created {
            Some(id) => (
                StatusCode::BAD_REQUEST,
                [(CREATED_EPIC, id.to_string())],
                error.message,
            )
                .into_response(),
            None => (StatusCode::BAD_REQUEST, error.message).into_response(),
        },
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/epics/{epic_id}",
    tag = "Epics",
    operation_id = "get-an-epic",
    summary = "Get an epic",
    params(
        ("epic_id" = u64, Path, description = "Epic number"),
    ),
    responses(
        (status = 200, description = "The epic with its tasks", body = EpicDetail),
        (status = 404, description = "No such epic", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn get_epic(State(state): State<AppState>, Path(id): Path<EpicId>) -> Response {
    match control::detail(&state, id).await {
        Some(epic) => Json(epic).into_response(),
        None => no_epic(id),
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/epics/{epic_id}/context",
    tag = "Epics",
    operation_id = "get-an-epics-context",
    summary = "Get an epic's context",
    description = "The context its tasks' prompts quote, as a new agent gets it now: its docs in link order (included ones in full, by-reference ones by path and first line) and its tasks.",
    params(
        ("epic_id" = u64, Path, description = "Epic number"),
    ),
    responses(
        (status = 200, description = "The context", body = EpicContext),
        (status = 404, description = "No such epic", body = String, content_type = "text/plain"),
        (status = 409, description = "Its folder can't be read", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn epic_context(
    State(state): State<AppState>,
    Path(id): Path<EpicId>,
) -> Response {
    if state.read().await.epics.get(id).is_none() {
        return no_epic(id);
    }
    match control::context(&state, id).await {
        Ok(context) => Json(context).into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/epics/{epic_id}/action",
    tag = "Epics",
    operation_id = "act-on-an-epic",
    summary = "Act on an epic",
    description = "Closes or reopens it, deletes it (its folder goes to the trash, its system session is killed with every window in it, and its tasks leave it), starts every draft, cancels every unfinished task, starts its planner, switches a doc between included in full and listed by reference, or compacts its docs. Closing is refused while a started task is unfinished (blocked, setting up, running, or ready), unless with `cancel_tasks`, which cancels drafts too; otherwise drafts stay drafts, and starting one is refused until the epic is reopened. Deleting is refused while any task, drafts included, is unfinished; group actions name the tasks that failed. Closing cleans up its planner's workspace, refused while it has uncommitted changes, unpushed commits, or programs running (but the planner) unless `force`; deleting is refused while that workspace is there. From the panes of an unfinished task only docs switches and reopening are allowed; from its planner's, docs switches, closing without canceling tasks or `force`, and starting drafts if the epic lets it; from another planner's, nothing. `compact` starts an agent rewriting a doc, or every included doc, shorter in a worktree of the folder; once it finishes, `accept` merges what it did as one commit, keeping edits made meanwhile, and `discard` deletes it. Both name the compaction's `number`; `accept` also names the `head` reviewed and is refused if it moved since, or while the compaction changed files it wasn't asked to. Docs both changed need a side in `resolutions`, which count only while `current`, the folder's commit the conflicts were shown at, is still its head. Tasks' agents and planners may start a compaction (a planner, of its own epic's docs) but not accept or discard one, nor may the compaction's own agent; cleanup (window, worktree, branch) is retried until it succeeds.",
    params(
        ("epic_id" = u64, Path, description = "Epic number"),
    ),
    request_body = EpicAction,
    responses(
        (status = 200, description = "The epic after it", body = EpicSummary),
        (status = 204, description = "Deleted"),
        (status = 404, description = "No such epic", body = String, content_type = "text/plain"),
        (status = 409, description = "Refused", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn epic_action(
    State(state): State<AppState>,
    Path(id): Path<EpicId>,
    peer: Option<axum::Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    Json(action): Json<EpicAction>,
) -> Response {
    if state.read().await.epics.get(id).is_none() {
        return no_epic(id);
    }
    let caller = TaskCaller::from_request(
        &headers,
        peer.map(|axum::Extension(ConnectInfo(addr))| addr),
    );
    match control::act(&state, caller, id, action).await {
        Ok(Some(epic)) => Json(epic).into_response(),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/epics/{epic_id}/history",
    tag = "Epics",
    operation_id = "get-an-epics-history",
    summary = "Get an epic's history",
    description = "The commits of its docs folder's current branch (HEAD), newest first, at most 500: oodi's own (log entries) and the edits of people and agents, committed once the folder is quiet.",
    params(
        ("epic_id" = u64, Path, description = "Epic number"),
    ),
    responses(
        (status = 200, description = "The commits", body = crate::file_git::GitLogResult),
        (status = 404, description = "No such epic", body = String, content_type = "text/plain"),
        (status = 409, description = "Its folder can't be read", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn epic_history(
    State(state): State<AppState>,
    Path(id): Path<EpicId>,
) -> Response {
    let Some(dir) = folder(&state, id).await else {
        return no_epic(id);
    };
    // Not a repository above it, which discovery would find.
    if !dir.join(".git").exists() {
        let error = format!("E{id}'s docs folder isn't a Git repository");
        return (StatusCode::CONFLICT, error).into_response();
    }
    match crate::file_git::git_head_log(&dir, HISTORY).await {
        Ok(log) => Json(log).into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/epics/{epic_id}/history/{commit}",
    tag = "Epics",
    operation_id = "get-an-epic-commit",
    summary = "Get a commit of an epic's docs",
    description = "What a commit in its history changed, file by file. Long diffs are cut, with exact totals.",
    params(
        ("epic_id" = u64, Path, description = "Epic number"),
        ("commit" = String, Path, description = "The commit's full hash"),
    ),
    responses(
        (status = 200, description = "Its changes", body = crate::file_git::GitCommitDiff),
        (status = 404, description = "No such epic or commit", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn epic_commit(
    State(state): State<AppState>,
    Path((id, commit)): Path<(EpicId, String)>,
) -> Response {
    let Some(dir) = folder(&state, id)
        .await
        .filter(|dir| dir.join(".git").exists())
    else {
        return no_epic(id);
    };
    let missing = || {
        (
            StatusCode::NOT_FOUND,
            format!("No commit {commit} in E{id}'s history"),
        )
            .into_response()
    };
    // Only what Revert accepts.
    let Ok(full) = super::folder::in_history(&dir, &commit).await else {
        return missing();
    };
    match crate::file_git::git_commit_diff(&dir, &full, CONTEXT_LINES).await {
        Ok(diff) => Json(diff).into_response(),
        Err(_) => missing(),
    }
}

/// Epic `id`'s folder, if it exists.
async fn folder(state: &AppState, id: EpicId) -> Option<std::path::PathBuf> {
    let mgr = state.read().await;
    mgr.epics.get(id)?;
    mgr.epics.dir(id)
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/epics/{epic_id}/compaction",
    tag = "Epics",
    operation_id = "get-an-epics-compaction",
    summary = "Review an epic's compaction",
    description = "The compaction under way or waiting for review: its phase, the docs it changed with their estimated tokens before and after, and, once its agent finished, its diff. After an Accept refused for conflicts, also what the folder changed meanwhile in the conflicting docs, up to `conflicts_at`. Accept it or discard it with the `accept` and `discard` actions.",
    params(
        ("epic_id" = u64, Path, description = "Epic number"),
    ),
    responses(
        (status = 200, description = "The compaction", body = super::compact::CompactionReview),
        (status = 404, description = "No such epic, or it has no compaction", body = String, content_type = "text/plain"),
        (status = 409, description = "Its diff can't be read", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn epic_compaction(
    State(state): State<AppState>,
    Path(id): Path<EpicId>,
) -> Response {
    let epics = state.read().await.epics.clone();
    match epics.get(id) {
        None => return no_epic(id),
        Some(epic) if epic.compaction.is_none() => {
            let error = format!("E{id} has no compaction");
            return (StatusCode::NOT_FOUND, error).into_response();
        }
        Some(_) => {}
    }
    match super::compact::review(&epics, id).await {
        Ok(review) => Json(review).into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}
