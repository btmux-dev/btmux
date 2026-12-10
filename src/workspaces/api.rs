//! The routes that manage workspaces, for automation and `btmux workspace`,
//! and the one a workspace's terminal agent starts from.

use axum::{
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use uuid::Uuid;

#[cfg(test)]
use super::control::WorkspaceError;
use super::control::{
    self, ActError, CreateError, NewWorkspace, WorkspaceAction, WorkspaceSummary,
};
use super::{WorkspaceId, WorkspaceInterface};
use crate::tasks::api::AgentLaunch;
use crate::tasks::control::TaskCaller;
use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/workspaces",
            get(list_workspaces).post(create_workspace),
        )
        .route("/api/workspaces/{workspace_id}", get(get_workspace))
        .route(
            "/api/workspaces/{workspace_id}/action",
            post(workspace_action),
        )
        .route("/api/panes/{pane_id}/workspace", get(pane_workspace))
        .route("/api/panes/{pane_id}/workspace-agent", get(agent))
}

fn no_workspace(id: WorkspaceId) -> Response {
    (StatusCode::NOT_FOUND, format!("No workspace W{id}")).into_response()
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/workspaces",
    tag = "Workspaces",
    operation_id = "list-workspaces",
    summary = "List workspaces",
    description = "Every workspace, oldest first: standalone ones and tasks' (`owner`), cleaned-up ones included until deleted.",
    responses(
        (status = 200, description = "Every workspace", body = Vec<WorkspaceSummary>),
    ),
))]
pub(crate) async fn list_workspaces(State(state): State<AppState>) -> Response {
    let mgr = state.read().await;
    let list: Vec<WorkspaceSummary> = mgr
        .workspaces
        .list()
        .into_iter()
        .map(|ws| WorkspaceSummary::of(&mgr, ws))
        .collect();
    Json(list).into_response()
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/workspaces",
    tag = "Workspaces",
    operation_id = "create-a-workspace",
    summary = "Create a workspace",
    description = "Creates a worktree on a new branch (`ws-N` by default, or `branch`), an existing branch, or a detached checkout of `ref`, with a window in the repository's session, and starts its first agent with `prompt`. Setup runs after the reply: follow `phase` with the workspace's route. Refused from the panes of an unfinished task.",
    request_body = NewWorkspace,
    responses(
        (status = 200, description = "The new workspace, setting up", body = WorkspaceSummary),
        (status = 400, description = "An invalid workspace", body = String, content_type = "text/plain"),
        (status = 409, description = "The caller is in a task's pane", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn create_workspace(
    State(state): State<AppState>,
    peer: Option<axum::Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    Json(new): Json<NewWorkspace>,
) -> Response {
    let caller = TaskCaller::from_request(
        &headers,
        peer.map(|axum::Extension(ConnectInfo(addr))| addr),
    );
    match control::create(&state, caller, new).await {
        Ok(ws) => Json(ws).into_response(),
        Err(CreateError::TaskPane(error)) => (StatusCode::CONFLICT, error).into_response(),
        Err(CreateError::Invalid(error)) => (StatusCode::BAD_REQUEST, error).into_response(),
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/workspaces/{workspace_id}",
    tag = "Workspaces",
    operation_id = "get-a-workspace",
    summary = "Get a workspace",
    params(
        ("workspace_id" = u64, Path, description = "Workspace number"),
    ),
    responses(
        (status = 200, description = "The workspace", body = WorkspaceSummary),
        (status = 404, description = "No such workspace", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn get_workspace(
    State(state): State<AppState>,
    Path(id): Path<WorkspaceId>,
) -> Response {
    let mgr = state.read().await;
    match mgr.workspaces.get(id) {
        Some(ws) => Json(WorkspaceSummary::of(&mgr, ws)).into_response(),
        None => no_workspace(id),
    }
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/workspaces/{workspace_id}/action",
    tag = "Workspaces",
    operation_id = "act-on-a-workspace",
    summary = "Act on a workspace",
    description = "Opens its window again, retries its setup or agent, checks its Git state, cleans it up, deletes a cleaned-up one, or promotes it to a task (`promote`), which then owns it: its `owner` in the reply. A cleanup is refused while it has uncommitted changes, commits no other branch, tag, or remote branch has on the branch it would delete (none with `keep_branch`) or on a detached HEAD, programs running in its panes (but the CLI that asks), or Git can't check, unless `force`: the refusal lists them. A promotion is refused for a detached checkout until its worktree is on a branch, and from the panes of an unfinished task. A task's workspace takes only `open` and `refresh`.",
    params(
        ("workspace_id" = u64, Path, description = "Workspace number"),
    ),
    request_body = WorkspaceAction,
    responses(
        (status = 200, description = "The workspace after it", body = WorkspaceSummary),
        (status = 204, description = "Deleted"),
        (status = 404, description = "No such workspace", body = String, content_type = "text/plain"),
        (status = 409, description = "Refused, with what a cleanup would lose, or Git failed, or an invalid task", body = WorkspaceError),
    ),
))]
pub(crate) async fn workspace_action(
    State(state): State<AppState>,
    Path(id): Path<WorkspaceId>,
    peer: Option<axum::Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    Json(action): Json<WorkspaceAction>,
) -> Response {
    let caller = control::Caller::from_request(
        &headers,
        peer.map(|axum::Extension(ConnectInfo(addr))| addr),
    );
    match control::act(&state, id, action, caller).await {
        Ok(Some(ws)) => Json(ws).into_response(),
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Err(ActError::Missing(id)) => no_workspace(id),
        Err(ActError::Refused(error)) => (StatusCode::CONFLICT, Json(error)).into_response(),
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/panes/{pane_id}/workspace",
    tag = "Workspaces",
    operation_id = "get-a-panes-workspace",
    summary = "Get a pane's workspace",
    description = "The workspace whose window the pane is in, else the one whose worktree holds its directory.",
    params(
        ("pane_id" = Uuid, Path, description = "Pane ID"),
    ),
    responses(
        (status = 200, description = "The workspace", body = WorkspaceSummary),
        (status = 404, description = "The pane is in no workspace", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn pane_workspace(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
) -> Response {
    let mgr = state.read().await;
    match control::of_pane(&mgr, pane_id) {
        Some(ws) => Json(WorkspaceSummary::of(&mgr, ws)).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            "The pane is in no workspace".to_string(),
        )
            .into_response(),
    }
}

/// The terminal agent a workspace starts in its shell's pane. An epic's
/// planner gets its job and the epic's context as its prompt, and the
/// epic's folder.
async fn agent(State(state): State<AppState>, Path(pane_id): Path<Uuid>) -> Response {
    let (found, permissions) = {
        let mgr = state.read().await;
        let found = mgr.workspaces.list().into_iter().find_map(|ws| {
            let epic = ws.owner.and_then(super::Owner::epic);
            ws.agent
                .filter(|a| {
                    a.pane_id == Some(pane_id) && a.interface == WorkspaceInterface::Terminal
                })
                .map(|agent| (agent, epic))
        });
        (found, mgr.file_config().chat.permissions)
    };
    let Some((mut agent, epic)) = found else {
        return (
            StatusCode::NOT_FOUND,
            "No workspace agent starts in this pane".to_string(),
        )
            .into_response();
    };
    let mut add_dirs = Vec::new();
    if let Some(epic) = epic {
        let mut prompt = match crate::epics::planner::prompt(&state, epic, "").await {
            Ok(prompt) => prompt,
            Err(error) => return (StatusCode::CONFLICT, error).into_response(),
        };
        add_dirs = crate::epics::planner::add_dirs(&*state.read().await, epic);
        // Past what one argument may hold, through a file in the epic's folder.
        let dir = add_dirs.first().map(std::path::PathBuf::from);
        if let Some(dir) =
            dir.filter(|_| !crate::epics::context::fits_argument(&prompt, cfg!(windows)))
        {
            let name = format!("planner-{}", crate::tasks::now());
            let who = format!("the planner of btmux epic E{epic}");
            match crate::epics::context::prompt_file(&dir, &name, &who, &prompt).await {
                Ok(short) => prompt = short,
                Err(error) => return (StatusCode::CONFLICT, error).into_response(),
            }
        }
        agent.prompt = Some(prompt);
    }
    match terminal_args(&agent, permissions, &add_dirs) {
        Ok(args) => Json(AgentLaunch {
            cli: agent.cli,
            args,
            chat: None,
        })
        .into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}

/// A terminal agent's arguments: the approval mode chats take (`[chat]
/// permissions`), the model and effort, and the prompt, if any.
fn terminal_args(
    agent: &super::WorkspaceAgent,
    permissions: crate::tasks::Permissions,
    add_dirs: &[String],
) -> Result<Vec<String>, String> {
    let spec = crate::tasks::AgentSpec {
        cli: agent.cli,
        model: agent.model.clone(),
        effort: agent.effort.clone(),
    };
    let prompt = agent.prompt.clone().unwrap_or_default();
    let mut args = crate::tasks::api::launch_args(
        &crate::config::TasksConfig::default(),
        &spec,
        permissions,
        prompt,
        None,
        add_dirs,
    )?;
    // The separator, or agy's flag, and an empty prompt.
    if agent.prompt.is_none() {
        args.truncate(args.len() - 2);
    }
    Ok(args)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::{AgentCli, Permissions};

    #[test]
    fn terminal_agents_take_the_prompt_only_if_given() {
        let mut agent = super::super::WorkspaceAgent {
            interface: WorkspaceInterface::Terminal,
            cli: AgentCli::Claude,
            model: Some("m".into()),
            effort: None,
            prompt: Some("Why?".into()),
            pane_id: None,
            chat_id: None,
            error: None,
            launched_at: None,
        };
        assert_eq!(
            terminal_args(&agent, Permissions::Auto, &[]).unwrap(),
            ["--permission-mode", "auto", "--model", "m", "--", "Why?"]
        );
        agent.prompt = None;
        assert_eq!(
            terminal_args(&agent, Permissions::Auto, &[]).unwrap(),
            ["--permission-mode", "auto", "--model", "m"]
        );
        agent.cli = AgentCli::Agy;
        assert_eq!(
            terminal_args(&agent, Permissions::Auto, &[]).unwrap(),
            ["--mode", "auto", "--model", "m"]
        );
    }
}
