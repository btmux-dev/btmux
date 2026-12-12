use std::sync::Arc;
use std::time::Instant;

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use rust_embed::Embed;
use serde::{Deserialize, Serialize};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use uuid::Uuid;

use crate::file_search::FileIndex;
use crate::session::{
    agent::{AgentEvent, AgentProcess, AgentReport, ToolCall, ToolInput},
    AgentState, AgentStatus, PaneAlert,
};
use crate::ws;
use crate::AppState;

#[derive(Embed)]
#[folder = "frontend/dist"]
struct Assets;

#[derive(Clone, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct ServerInfo {
    pub version: String,
    pub profile: Option<String>,
    pub config_file: Option<String>,
    pub state_file: Option<String>,
    pub token_file: Option<String>,
    pub token_source: String,
    pub listen_address: String,
    pub executable: Option<String>,
    /// Daily log files; `None` when file logging is off.
    pub log_files: Option<String>,
    /// Changes on every start, including an in-place upgrade.
    pub instance: String,
    /// Kept by an in-place upgrade.
    pub pid: u32,
}

/// `GET /api/info`: the fixed `ServerInfo` and what changes while it runs.
#[derive(Serialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct InfoReply {
    #[serde(flatten)]
    info: ServerInfo,
    /// Why the last `oodi upgrade` failed, if it did.
    upgrade_error: Option<String>,
    /// With `--tailscale`, whether the tailnet URL is served yet.
    tailscale: Option<crate::tailscale::TailscaleStatus>,
}

pub fn info_routes(info: ServerInfo) -> Router {
    Router::new()
        .route("/api/info", get(api_info))
        .with_state(Arc::new(info))
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/info",
    tag = "Server",
    operation_id = "server-info",
    summary = "Describe the server",
    responses(
        (status = 200, description = "Version, files, and listening address", body = InfoReply),
    ),
))]
pub(crate) async fn api_info(State(info): State<Arc<ServerInfo>>) -> Json<InfoReply> {
    Json(InfoReply {
        info: (*info).clone(),
        upgrade_error: crate::handoff::last_error(),
        tailscale: crate::tailscale::status(),
    })
}

/// `docs/public/openapi.json`, which `just protocol` regenerates, without
/// its `servers`, so clients resolve paths against the server they asked.
static OPENAPI: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let mut document: serde_json::Value =
        serde_json::from_str(include_str!("../docs/public/openapi.json")).unwrap();
    document.as_object_mut().unwrap().remove("servers");
    document.to_string()
});

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/openapi.json",
    tag = "Server",
    operation_id = "openapi",
    summary = "This API's OpenAPI document",
    responses(
        (status = 200, description = "The OpenAPI document for this server's version", body = Object),
    ),
))]
pub(crate) async fn api_openapi() -> Response {
    (
        [(header::CONTENT_TYPE, "application/json")],
        OPENAPI.as_str(),
    )
        .into_response()
}

pub fn create_app(state: AppState) -> Router {
    let files_state = Arc::new(ws::files::FilesState {
        file_index: Arc::new(FileIndex::new()),
        app: state.clone(),
    });

    Router::new()
        .route("/ws/pane/{pane_id}", get(ws::pane_io::handle))
        .route("/ws/control", get(ws::control::handle))
        .route("/ws/processes", get(ws::processes::handle))
        .route("/ws/sysstat", get(ws::sysstat::handle))
        .route("/ws/nvim", get(ws::nvim::handle))
        .route("/ws/editor", get(ws::editor::handle))
        .route("/ws/browser", get(crate::browser::handle))
        .route("/ws/files", get(ws::files::handle).with_state(files_state))
        .route("/ws/forward/{pane_id}", get(ws::forward::handle))
        .route(
            "/ws/panes/{pane_id}/agent-host",
            get(crate::chat::sockets::host),
        )
        .route("/ws/chat/{pane_id}", get(crate::chat::sockets::browser))
        .route(
            "/api/panes/{pane_id}/chat-launch",
            get(crate::chat::sockets::api_launch),
        )
        .route(
            "/api/sessions",
            axum::routing::get(api_list_sessions)
                .post(api_create_session)
                .delete(api_clear_sessions),
        )
        .route(
            "/api/sessions/{session_id}/windows",
            axum::routing::post(api_create_window),
        )
        .route("/api/notify", axum::routing::post(api_notify))
        .route("/api/events", get(crate::events::api_events))
        .route(
            "/api/multipass/bridge",
            axum::routing::post(crate::multipass::api_bridge),
        )
        .route("/api/server/upgrade", axum::routing::post(api_upgrade))
        .route("/api/server/shutdown", axum::routing::post(api_shutdown))
        .route("/api/openapi.json", get(api_openapi))
        .route(
            "/api/panes/{pane_id}/notify",
            axum::routing::post(api_pane_notify)
                .delete(api_pane_notify_clear)
                .layer(DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/api/panes/{pane_id}/paste-image",
            axum::routing::post(crate::paste_image::api_paste_image)
                .layer(DefaultBodyLimit::max(crate::paste_image::MAX_BYTES)),
        )
        .route(
            "/api/panes/{pane_id}/widget",
            axum::routing::post(crate::widget::api_widget)
                .layer(DefaultBodyLimit::max(crate::widget::MAX_BYTES)),
        )
        .route("/api/widgets/{id}", get(crate::widget::api_widget_request))
        .route(
            "/api/panes/{pane_id}/popup",
            axum::routing::post(crate::popup::api_popup)
                .layer(DefaultBodyLimit::max(crate::popup::MAX_BYTES)),
        )
        .route(
            "/api/panes/{pane_id}/popup/{id}",
            get(crate::popup::api_wait),
        )
        .route(
            "/api/panes/{pane_id}/open-file-browser",
            axum::routing::post(api_open_file_browser),
        )
        .route(
            "/api/panes/{pane_id}/focus",
            axum::routing::post(api_focus_pane),
        )
        .route(
            "/api/panes/{pane_id}/open-editor",
            axum::routing::post(api_open_editor),
        )
        .route("/api/nvim/file", axum::routing::get(api_nvim_file))
        .route("/api/editors", get(api_editors))
        .route("/api/vscode", get(crate::vscode::status))
        .route("/api/multipass", get(crate::multipass::api_status))
        .route(
            "/api/multipass/{action}",
            axum::routing::post(crate::multipass::api_action),
        )
        .route("/api/update", get(crate::update_check::api_status))
        .route("/api/system", get(crate::system_info::handle))
        .route("/api/health", get(crate::health::handle))
        .route("/api/health/stream", get(crate::health::stream))
        .route("/api/wallpaper/check", get(api_wallpaper_check))
        .route(
            "/api/config/preview",
            axum::routing::post(api_config_preview),
        )
        .route(
            "/api/vscode/license",
            axum::routing::post(crate::vscode::accept),
        )
        .route(
            "/api/panes/{pane_id}/editor-file",
            axum::routing::get(api_pane_editor_file),
        )
        .route(
            "/api/panes/{pane_id}/agent-status",
            axum::routing::get(api_pane_agent_diagnostics)
                .post(api_pane_agent_status)
                .delete(api_pane_agent_status_clear),
        )
        .route("/api/file", get(serve_raw_file))
        .route("/api/preview/{*path}", get(serve_preview_file))
        .route("/wallpaper", get(serve_wallpaper))
        .route(
            crate::vscode::BASE_PATH,
            axum::routing::any(crate::vscode::proxy),
        )
        .route("/vscode/", axum::routing::any(crate::vscode::proxy))
        .route("/vscode/{*path}", axum::routing::any(crate::vscode::proxy))
        .merge(crate::api::router())
        .merge(crate::telemetry::routes())
        .merge(crate::agent_limits::routes())
        .merge(crate::agent_models::routes())
        .merge(crate::tasks::api::routes())
        .merge(crate::workspaces::api::routes())
        .merge(crate::epics::api::routes())
        .merge(crate::chat::api::routes())
        .nest_service("/mcp", crate::mcp::mcp_service(state.clone()))
        .route(
            "/",
            get(|headers: HeaderMap| async move { serve("index.html", &headers) })
                .layer(asset_compression()),
        )
        .route(
            "/{*path}",
            get(|Path(path): Path<String>, headers: HeaderMap| async move {
                serve(&path, &headers)
            })
            .layer(asset_compression()),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            guest_scope,
        ))
        .with_state(state)
}

/// Guest-token requests reach only the panes of sandboxed sessions, and
/// telemetry also those recently closed, whose last exports may be late.
async fn guest_scope(
    State(state): State<AppState>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if let Some(crate::auth::GuestRequest(Some(pane))) = request.extensions().get().copied() {
        // `guest_route` limited the path to the pane's own routes.
        let telemetry = request.uri().path().contains("/telemetry/v1/");
        let mgr = state.read().await;
        if !mgr.is_guest_pane(pane) && !(telemetry && mgr.telemetry.closed_guest(pane)) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    next.run(request).await
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct UpgradeRequest {
    /// The oodi binary to run, an absolute path on the server.
    #[cfg_attr(test, schema(value_type = String))]
    executable: std::path::PathBuf,
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/server/upgrade",
    tag = "Server",
    operation_id = "upgrade",
    summary = "Upgrade in place",
    description = "Re-executes the server as another oodi binary, as `oodi upgrade` does, keeping sessions, shells, and scrollback. `GET /api/info` then reports the new version, or `upgrade_error` if the exec failed.",
    responses(
        (status = 202, description = "Upgrading; clients reconnect to the new binary"),
        (status = 403, description = "In team mode, only admins may upgrade", body = String, content_type = "text/plain"),
        (status = 409, description = "This server can't hand off to that binary; only a restart can", body = String, content_type = "text/plain"),
        (status = 423, description = "An upgrade is in progress, or the built-in Neovim has unsaved changes", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn api_upgrade(
    State(state): State<AppState>,
    principal: Option<axum::Extension<crate::auth::Principal>>,
    Json(request): Json<UpgradeRequest>,
) -> impl IntoResponse {
    use crate::handoff::Refusal;
    if let Some(refused) = crate::auth::refuse_non_admin(principal.as_deref()) {
        return refused;
    }
    match crate::handoff::upgrade(state, request.executable).await {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(Refusal::Incompatible(error)) => (StatusCode::CONFLICT, error).into_response(),
        Err(Refusal::Busy(error)) => (StatusCode::LOCKED, error).into_response(),
    }
}

static SHUTDOWN: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

/// Resolves once a client asks the server to stop.
pub async fn shutdown_requested() {
    SHUTDOWN.notified().await;
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/server/shutdown",
    tag = "Server",
    operation_id = "shut-down",
    summary = "Shut down the server",
    responses(
        (status = 202, description = "Stopping; every shell closes"),
        (status = 403, description = "In team mode, only admins may shut the server down", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn api_shutdown(
    principal: Option<axum::Extension<crate::auth::Principal>>,
) -> Response {
    if let Some(refused) = crate::auth::refuse_non_admin(principal.as_deref()) {
        return refused;
    }
    tracing::info!("shutdown requested over the API");
    SHUTDOWN.notify_one();
    StatusCode::ACCEPTED.into_response()
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct CreateSessionRequest {
    name: Option<String>,
    cwd: Option<String>,
    window_name: Option<String>,
    #[serde(default)]
    runtime: crate::session::Runtime,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct CreateSessionResponse {
    id: Uuid,
    name: String,
    pane_id: Uuid,
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/sessions",
    tag = "Sessions",
    operation_id = "list-sessions",
    summary = "List sessions",
    responses(
        (status = 200, description = "Every session", body = Vec<crate::session::SessionSummary>),
    ),
))]
pub(crate) async fn api_list_sessions(State(state): State<AppState>) -> impl IntoResponse {
    let mgr = state.read().await;
    Json(mgr.session_summaries())
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/sessions",
    tag = "Sessions",
    operation_id = "create-a-session",
    summary = "Create a session",
    responses(
        (status = 200, description = "The new session and its first pane", body = CreateSessionResponse),
        (status = 400, description = "Invalid runtime", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn api_create_session(
    State(state): State<AppState>,
    Json(body): Json<CreateSessionRequest>,
) -> impl IntoResponse {
    let cwd = body.cwd.map(std::path::PathBuf::from);
    let runtime = match body.runtime.validated().await {
        Ok(runtime) => runtime,
        Err(error) => return (StatusCode::BAD_REQUEST, error).into_response(),
    };
    let mut mgr = state.write().await;
    let id = mgr
        .create_session_in(body.name, cwd, body.window_name, runtime)
        .await;
    let session = mgr.sessions.iter().find(|s| s.id == id).unwrap();
    let name = session.name.clone();
    let pane_id = session.windows[0].panes[0].id;

    ws::control::broadcast_state(&mgr);

    Json(CreateSessionResponse { id, name, pane_id }).into_response()
}

/// Kill every session and reset to a single fresh default session. Destructive;
/// driven by the `clear-sessions` subcommand. Broadcasts the new state so every
/// connected tab re-renders, and the debounced state-saver persists the reset.
#[cfg_attr(test, utoipa::path(
    delete,
    path = "/api/sessions",
    tag = "Sessions",
    operation_id = "clear-sessions",
    summary = "Clear sessions",
    description = "Kills every session and starts one fresh default session, as `oodi clear-sessions` does.",
    responses(
        (status = 200, description = "The single fresh session left", body = Vec<crate::session::SessionSummary>),
    ),
))]
pub(crate) async fn api_clear_sessions(State(state): State<AppState>) -> impl IntoResponse {
    let mut mgr = state.write().await;
    mgr.clear_sessions().await;

    ws::control::broadcast_state(&mgr);

    Json(mgr.session_summaries())
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct CreateWindowRequest {
    name: Option<String>,
    cwd: Option<String>,
    /// Make it the active window.
    #[cfg_attr(test, schema(default = true))]
    select: Option<bool>,
    /// Run this instead of the shell, starting now rather than once a client
    /// shows the pane. The pane closes when it exits, unless `keep_open`.
    #[serde(default)]
    command: Option<crate::popup::PopupCommand>,
    /// With `command`: replaces the server's environment.
    #[serde(default)]
    #[cfg_attr(test, schema(value_type = crate::popup::Environment, inline))]
    env: Option<Vec<(String, String)>>,
    /// Keep the pane, with its output, after its program exits.
    #[serde(default)]
    keep_open: bool,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct CreateWindowResponse {
    session_id: Uuid,
    pane_id: Uuid,
    /// The new pane as `GET /api/panes` lists it, as it was created.
    pane: Option<crate::session::PaneInfo>,
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/sessions/{session_id}/windows",
    tag = "Windows",
    operation_id = "create-a-window",
    summary = "Create a window",
    params(
        ("session_id", description = "Session ID"),
    ),
    responses(
        (status = 200, description = "The new window's first pane", body = CreateWindowResponse),
        (status = 400, description = "An empty command, `env` without one, or with a command a `cwd` that isn't a directory", body = String, content_type = "text/plain"),
        (status = 404, description = "No such session"),
        (status = 422, description = "The command can't start", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn api_create_window(
    State(state): State<AppState>,
    Path(session_id): Path<Uuid>,
    Json(body): Json<CreateWindowRequest>,
) -> Response {
    let launch = match crate::pane_exit::launch_of(body.command, body.env, body.keep_open) {
        Ok(launch) => launch,
        Err(error) => return (StatusCode::BAD_REQUEST, error).into_response(),
    };
    let cwd = body.cwd.map(std::path::PathBuf::from);
    let mut mgr = state.write().await;
    let created = mgr
        .create_window_with(
            session_id,
            body.name,
            cwd,
            body.select.unwrap_or(true),
            launch,
        )
        .await;
    let pane_id = match created {
        Ok(Some(pane_id)) => pane_id,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return crate::pane_exit::launch_error(error),
    };
    ws::control::broadcast_state(&mgr);

    Json(CreateWindowResponse {
        session_id,
        pane_id,
        pane: mgr.pane_info(pane_id),
    })
    .into_response()
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct PaneNotifyRequest {
    /// Agent harness hook event name (e.g. "Stop", "AfterAgent").
    hook_event_name: Option<String>,
    /// Antigravity's event name. Grok Build sends both, this one in snake
    /// case, so `hook_event_name` wins.
    #[serde(rename = "hookEventName")]
    hook_event_name_camel: Option<String>,
    /// Harness identity; shared by every event in one agent session.
    #[serde(alias = "conversationId")]
    session_id: Option<String>,
    /// Turn identity, when the harness provides one.
    turn_id: Option<String>,
    /// Claude Code: shared by every event of one turn.
    prompt_id: Option<String>,
    tool_use_id: Option<String>,
    /// Explicit event field (custom callers).
    event: Option<String>,
    /// Severity level for UI treatment.
    level: Option<ws::control::NotificationLevel>,
    /// Explicit title (custom callers or Notification event).
    title: Option<String>,
    /// Explicit body (custom callers).
    body: Option<String>,
    /// Claude Code/Codex Stop and SubagentStop: last assistant message.
    last_assistant_message: Option<String>,
    /// Gemini CLI AfterAgent: final response.
    prompt_response: Option<String>,
    /// Notification event message.
    message: Option<String>,
    /// Gemini CLI Notification category.
    notification_type: Option<String>,
    /// CC TaskCompleted: task subject line.
    task_subject: Option<String>,
    /// CC TaskCompleted: task description.
    task_description: Option<String>,
    /// CC PermissionRequest: tool name.
    tool_name: Option<String>,
    /// CC PermissionRequest: tool input object.
    tool_input: Option<serde_json::Value>,
    /// Antigravity PreToolUse and PostToolUse: the tool call.
    #[serde(rename = "toolCall")]
    tool_call: Option<AgyToolCall>,
    /// Antigravity Stop: why the loop ended, e.g. `NO_TOOL_CALL` or `USER_CANCELED`.
    #[serde(rename = "terminationReason")]
    termination_reason: Option<String>,
    /// Antigravity Stop: false while background tasks still run.
    #[serde(rename = "fullyIdle")]
    fully_idle: Option<bool>,
    /// CC StopFailure: error category.
    error: Option<String>,
    /// CC SubagentStop: agent type.
    agent_type: Option<String>,
    /// Optional agent name for semantic status reporting.
    agent: Option<String>,
    /// Optional reporter identity for semantic status reporting. SessionStart
    /// hooks may use this field for their start reason instead.
    source: Option<String>,
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct AgyToolCall {
    id: Option<String>,
    name: Option<String>,
    args: Option<serde_json::Value>,
}

impl PaneNotifyRequest {
    fn reported_event(&self) -> &str {
        self.hook_event_name
            .as_deref()
            .or(self.hook_event_name_camel.as_deref())
            .or(self.event.as_deref())
            .unwrap_or("unknown")
    }

    fn resolve_event(&self) -> String {
        let event = self.reported_event();
        // Antigravity has one Stop event, with a reason. Its docs spell
        // reasons in lowercase; 1.5.14 sends them in uppercase.
        let reason = self
            .termination_reason
            .as_deref()
            .map(str::to_ascii_uppercase);
        match (event, reason.as_deref()) {
            ("Stop", Some("USER_CANCELED" | "USER_CANCELLED")) => "Interrupt".into(),
            // Grok Build's interrupted turn.
            ("StopCancelled", _) => "Interrupt".into(),
            // Step, invocation, and token limits end the turn unfinished.
            ("Stop", Some(reason)) if reason == "ERROR" || reason.starts_with("MAX_") => {
                "StopFailure".into()
            }
            _ => event.into(),
        }
    }

    /// An Antigravity turn that ended with background tasks still running:
    /// they resume it, and its last Stop finishes it.
    fn awaits_background_work(&self) -> bool {
        self.reported_event() == "Stop" && self.fully_idle == Some(false)
    }

    /// What a StopFailure failed with: its error, else Antigravity's reason.
    fn failure(&self) -> String {
        self.error
            .as_deref()
            .filter(|err| !err.trim().is_empty())
            .map(str::to_owned)
            .or_else(|| {
                self.termination_reason
                    .as_deref()
                    .filter(|reason| !reason.eq_ignore_ascii_case("error"))
                    .map(|reason| reason.to_ascii_lowercase().replace('_', " "))
            })
            .unwrap_or_else(|| "error".into())
    }

    /// Explicit `title`/`body` override the event's defaults field by field.
    fn resolve_title_body(&self, event: &str) -> (Option<String>, Option<String>) {
        let (title, body) = self.event_title_body(event);
        (
            cap_text(self.title.clone().or(title), 200),
            cap_text(self.body.clone().or(body), 1000),
        )
    }

    fn event_title_body(&self, event: &str) -> (Option<String>, Option<String>) {
        match event {
            "Stop" => (
                Some("Done".to_string()),
                self.last_assistant_message
                    .as_ref()
                    .map(|m| truncate_msg(m, 200)),
            ),
            "AfterAgent" => (
                Some("Done".to_string()),
                self.prompt_response.as_ref().map(|m| truncate_msg(m, 200)),
            ),
            "SubagentStop" => {
                let agent = self.agent_type.as_deref().unwrap_or("agent");
                (
                    Some(format!("{agent} done")),
                    self.last_assistant_message
                        .as_ref()
                        .map(|m| truncate_msg(m, 200)),
                )
            }
            "StopFailure" => {
                let err = self.failure();
                (
                    Some(format!("Failed: {err}")),
                    self.last_assistant_message
                        .as_ref()
                        .map(|m| truncate_msg(m, 200)),
                )
            }
            "TaskCompleted" => (
                self.task_subject
                    .clone()
                    .or_else(|| Some("Task done".to_string())),
                self.task_description.clone(),
            ),
            "PermissionRequest" => {
                let tool = self.tool_name.as_deref().unwrap_or("tool");
                let desc = self
                    .tool_input
                    .as_ref()
                    .and_then(|v| v.get("description").and_then(|d| d.as_str()))
                    .or_else(|| {
                        self.tool_input
                            .as_ref()
                            .and_then(|v| v.get("command").and_then(|c| c.as_str()))
                    })
                    .map(|s| truncate_msg(s, 200));
                (Some(format!("Permission: {tool}")), desc)
            }
            "Notification" => (
                self.notification_type
                    .clone()
                    .or_else(|| Some("Notification".to_string())),
                self.message.clone(),
            ),
            _ => (None, None),
        }
    }

    fn agent_report(
        &self,
        event: &str,
        body: Option<&str>,
        lineage: Vec<AgentProcess>,
    ) -> Option<AgentReport> {
        Some(AgentReport {
            event: infer_agent_event(event, self.notification_type.as_deref())?,
            session_id: clean_status_field(self.session_id.clone(), 128),
            turn_id: clean_status_field(self.turn_id.clone().or(self.prompt_id.clone()), 128),
            tool: self.tool(),
            process: lineage.first().copied(),
            ancestors: lineage.into_iter().skip(1).collect(),
            agent: clean_status_field(self.agent.clone(), 48),
            source: clean_status_field(
                self.source
                    .clone()
                    .filter(|source| {
                        event != "SessionStart"
                            || !matches!(
                                source.as_str(),
                                // Grok Build's are `new` and `load`.
                                "startup" | "resume" | "clear" | "compact" | "new" | "load"
                            )
                    })
                    .or_else(|| Some("hook".to_string())),
                64,
            ),
            message: body.and_then(|value| clean_status_field(Some(value.to_string()), 200)),
            failure: (event == "StopFailure").then(|| truncate_msg(&self.failure(), 200)),
        })
    }
}

impl PaneNotifyRequest {
    /// Identifies a tool call across its permission and completion hooks.
    fn tool(&self) -> Option<ToolCall> {
        let call = self.tool_call.as_ref();
        let input = self
            .tool_name
            .as_ref()
            .zip(self.tool_input.as_ref())
            .or_else(|| call.and_then(|call| call.name.as_ref().zip(call.args.as_ref())))
            .map(|(name, input)| ToolInput::new(truncate_msg(name, 64), input));
        let id = clean_status_field(
            self.tool_use_id
                .clone()
                .or_else(|| call.and_then(|call| call.id.clone())),
            128,
        );
        (id.is_some() || input.is_some()).then_some(ToolCall { id, input })
    }

    /// Whether an earlier hook already announced this prompt. Claude Code sends
    /// both PermissionRequest and a permission Notification for one dialog, and
    /// an idle reminder after Stop.
    fn repeats_hook_state(
        &self,
        event: &str,
        before: Option<(AgentState, Option<ToolCall>)>,
    ) -> bool {
        let Some((state, blocked_tool)) = before else {
            return false;
        };
        match state {
            AgentState::Blocked => match event {
                "PermissionRequest" => match (self.tool(), blocked_tool) {
                    (Some(tool), Some(blocked)) => blocked.matches(&tool),
                    _ => true,
                },
                _ => {
                    infer_agent_event(event, self.notification_type.as_deref())
                        == Some(AgentEvent::PermissionRequest)
                }
            },
            AgentState::Done | AgentState::Idle => {
                event == "Notification"
                    && self
                        .notification_type
                        .as_deref()
                        .is_some_and(|kind| kind.eq_ignore_ascii_case("idle_prompt"))
            }
            _ => false,
        }
    }
}

/// Trims and caps caller text at `max` characters, keeping line breaks.
fn cap_text(value: Option<String>, max: usize) -> Option<String> {
    let value = value?;
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    Some(match value.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_string(),
    })
}

fn truncate_msg(s: &str, max: usize) -> String {
    let first_line = s.lines().next().unwrap_or(s);
    if first_line.len() <= max {
        first_line.to_string()
    } else {
        let end = first_line
            .char_indices()
            .map(|(i, _)| i)
            .take_while(|i| *i <= max)
            .last()
            .unwrap_or(0);
        format!("{}…", &first_line[..end])
    }
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/panes/{pane_id}/notify",
    tag = "Notifications",
    operation_id = "notify-pane",
    summary = "Report an agent event",
    description = "Takes an agent hook's JSON payload as is (Claude Code, Codex, Gemini CLI, Antigravity CLI, Grok Build), or `event`, `title`, and `body` from other callers. Updates the pane's agent status and, for events worth attention, marks the pane and notifies every client.",
    params(
        ("pane_id", description = "Pane ID"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 404, description = "No such pane"),
    ),
))]
pub(crate) async fn api_pane_notify(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    headers: HeaderMap,
    Json(body): Json<PaneNotifyRequest>,
) -> Response {
    if body.awaits_background_work() {
        return StatusCode::NO_CONTENT.into_response();
    }
    let event = body.resolve_event();
    let level = body.level.unwrap_or_else(|| infer_level(&event));
    let (title, notif_body) = body.resolve_title_body(&event);
    let lineage = if matches!(
        event.as_str(),
        "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" | "AfterTool" | "SessionEnd"
    ) {
        Vec::new()
    } else {
        hook_lineage(&headers)
    };
    let report = body.agent_report(&event, notif_body.as_deref(), lineage);
    let agent_alert =
        body.hook_event_name.is_some() || body.hook_event_name_camel.is_some() || report.is_some();
    let mut mgr = state.write().await;
    if mgr.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let repeated = body.repeats_hook_state(&event, mgr.hook_agent_state(pane_id));
    if let Some(report) = report {
        match mgr.apply_agent_report(pane_id, report, Instant::now()) {
            None => return StatusCode::NO_CONTENT.into_response(),
            Some(true) => ws::control::broadcast_state(&mgr),
            Some(false) => {}
        }
    }
    if infer_agent_event(&event, body.notification_type.as_deref()) == Some(AgentEvent::TurnStart) {
        mgr.drop_held_alert(pane_id);
    }
    // Waiting on background work isn't waiting for input.
    let idle_prompt = body
        .notification_type
        .as_deref()
        .is_some_and(|kind| kind.eq_ignore_ascii_case("idle_prompt"));
    let waiting = mgr
        .agent_status(pane_id)
        .is_some_and(|status| status.state == AgentState::Waiting);
    if matches!(
        event.as_str(),
        "SessionStart"
            | "SessionEnd"
            | "UserPromptSubmit"
            | "BeforeAgent"
            | "BeforeModel"
            | "PreInvocation"
            | "PostToolUse"
            | "PostToolUseFailure"
            | "PermissionDenied"
            | "AfterTool"
            | "Interrupt"
    ) || repeated
        || (idle_prompt && waiting)
    {
        if repeated {
            tracing::debug!(pane_id = %pane_id, event = %event, "hook notification repeats an announced state");
        }
        return StatusCode::NO_CONTENT.into_response();
    }

    tracing::debug!(pane_id = %pane_id, body = notif_body.as_deref().unwrap_or("-"), "hook notification body");

    // Bodies can quote agent output, so they stay out of info-level logs.
    let title_log = title.clone().unwrap_or_else(|| "-".into());
    // Not held either, so it can't go out once the step has moved on.
    if agent_alert && mgr.tasks.handles_agent_alerts(pane_id) {
        mgr.drop_held_alert(pane_id);
        tracing::info!(pane_id = %pane_id, event = %event, title = %title_log, "hook notification left to the task runner");
        return StatusCode::NO_CONTENT.into_response();
    }
    let alert = PaneAlert {
        level,
        title,
        body: notif_body,
    };
    let finished = matches!(event.as_str(), "Stop" | "AfterAgent");
    let alert = if finished {
        let held_event = event.clone();
        let alert = mgr.hold_alert(pane_id, event, alert, Instant::now());
        if alert.is_none() {
            tracing::info!(pane_id = %pane_id, event = %held_event, title = %title_log, "hook notification held for background work");
        }
        alert
    } else {
        Some((event, alert))
    };
    if let Some((event, alert)) = alert {
        tracing::info!(pane_id = %pane_id, event = %event, title = %title_log, "hook notification delivered");
        alert_pane(&mut mgr, pane_id, event, alert, None);
    }
    StatusCode::NO_CONTENT.into_response()
}

/// Delivers a deferred alert if the runner hasn't taken over the pane's alerts.
pub(crate) fn deliver_pane_alert(
    mgr: &mut crate::session::manager::SessionManager,
    pane_id: Uuid,
    event: String,
    alert: PaneAlert,
) {
    if mgr.tasks.handles_agent_alerts(pane_id) {
        tracing::info!(pane_id = %pane_id, event = %event, title = alert.title.as_deref().unwrap_or("-"), "held notification left to the task runner");
        return;
    }
    tracing::info!(pane_id = %pane_id, event = %event, title = alert.title.as_deref().unwrap_or("-"), "held notification delivered");
    alert_pane(mgr, pane_id, event, alert, None);
}

/// Marks the pane and notifies every client, of `task_id` if it's a task's.
/// Returns whether the pane exists.
pub(crate) fn alert_pane(
    mgr: &mut crate::session::manager::SessionManager,
    pane_id: Uuid,
    event: String,
    alert: PaneAlert,
    task_id: Option<crate::tasks::TaskId>,
) -> bool {
    let Some(pane) = mgr.find_pane_mut(pane_id) else {
        return false;
    };
    pane.notify(alert.clone());
    ws::control::broadcast_state(mgr);
    let msg = ws::control::ServerMessage::PaneNotification {
        pane_id,
        event,
        level: alert.level,
        title: alert.title,
        body: alert.body,
        os_client: mgr.alert_client(),
        task_id,
    };
    let _ = mgr.events().send(serde_json::to_string(&msg).unwrap());
    true
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct NotifyRequest {
    level: Option<ws::control::NotificationLevel>,
    title: String,
    body: Option<String>,
}

/// Show a notification, not tied to a pane, in every client.
#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/notify",
    tag = "Notifications",
    operation_id = "notify",
    summary = "Show a notification",
    description = "Shows a notification, not tied to a pane, in every client.",
    responses(
        (status = 204, description = "Done"),
        (status = 422, description = "Empty title", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn api_notify(
    State(state): State<AppState>,
    Json(body): Json<NotifyRequest>,
) -> Response {
    let Some(title) = cap_text(Some(body.title), 200) else {
        return (StatusCode::UNPROCESSABLE_ENTITY, "title is empty").into_response();
    };
    let level = body.level.unwrap_or(ws::control::NotificationLevel::Info);
    tracing::info!(title = %title, "notification");
    let mgr = state.read().await;
    let msg = ws::control::ServerMessage::Notification {
        level,
        title,
        body: cap_text(body.body, 1000),
        os_client: mgr.alert_client(),
        task_id: None,
    };
    let _ = mgr.events().send(serde_json::to_string(&msg).unwrap());
    StatusCode::NO_CONTENT.into_response()
}

/// The process that ran a hook, then its ancestors.
fn hook_lineage(headers: &HeaderMap) -> Vec<AgentProcess> {
    let pid = headers
        .get("x-oodi-agent-pid")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|pid| *pid > 1);
    pid.map_or_else(Vec::new, process_lineage)
}

/// Hooks report their parent, which for Grok Build is a helper of the agent
/// (`grok` runs a supervisor, then a node daemon, which runs hooks), so the
/// lineage starts at the nearest agent this close if it is Grok. Others
/// report themselves, and an agent above a headless one is its parent.
const HOOK_HELPER_DEPTH: usize = 4;

fn process_lineage(pid: u32) -> Vec<AgentProcess> {
    let Ok(mut system) = System::new() else {
        return Vec::new();
    };
    let mut lineage = Vec::new();
    let mut agent_at = None;
    let mut current = pid;
    for depth in 0..64 {
        let id = Pid::from_u32(current);
        let refresh = if depth < HOOK_HELPER_DEPTH && agent_at.is_none() {
            ProcessRefreshKind::nothing().with_cmd(sysinfo::UpdateKind::Always)
        } else {
            ProcessRefreshKind::nothing()
        };
        system.refresh_processes_specifics(ProcessesToUpdate::Some(&[id]), true, refresh);
        let process = system.process(id);
        if depth < HOOK_HELPER_DEPTH && agent_at.is_none() {
            agent_at = process
                .and_then(|process| agent_of(current, process))
                .map(|agent| (depth, agent));
        }
        lineage.push(AgentProcess {
            pid: current,
            start_time: process.map_or(0, |process| process.start_time()),
        });
        match process.and_then(|process| process.parent()) {
            Some(parent) if parent.as_u32() > 1 => current = parent.as_u32(),
            _ => break,
        }
    }
    if let Some((depth, "grok")) = agent_at {
        lineage.drain(..depth);
    }
    lineage
}

fn agent_of(pid: u32, process: &sysinfo::Process) -> Option<&'static str> {
    let process = crate::session::agent::PaneProcess {
        pid,
        parent: None,
        start_time: process.start_time(),
        name: process.name().to_string_lossy().into_owned(),
        command: process
            .cmd()
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect(),
        process_group: None,
    };
    crate::session::agent::agent_name(&process)
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct OpenFileBrowserRequest {
    path: String,
    mode: Option<ws::control::FileBrowserMode>,
    focus_file: Option<String>,
}

/// Current file of the pane's foreground Neovim, or `{"path": null}`.
async fn api_pane_editor_file(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
) -> Response {
    if state.read().await.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let path = ws::control::pane_neovim_file(pane_id, &state).await;
    Json(serde_json::json!({ "path": path })).into_response()
}

/// Current file of the built-in Neovim, or `{"path": null}`.
async fn api_nvim_file() -> Response {
    Json(serde_json::json!({ "path": ws::nvim::current_file().await })).into_response()
}

/// For `GET /api/editors`: the built-in editors with a running server.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct EditorsStatus {
    pub running: Vec<crate::config::Editor>,
}

async fn api_editors() -> Json<EditorsStatus> {
    let mut running = Vec::new();
    if ws::nvim::running().await {
        running.push(crate::config::Editor::Neovim);
    }
    if crate::vscode::running().await {
        running.push(crate::config::Editor::Vscode);
    }
    Json(EditorsStatus { running })
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/panes/{pane_id}/open-file-browser",
    tag = "Panes",
    operation_id = "open-the-file-browser",
    summary = "Open the file browser",
    description = "Switches every client to the pane, then opens the file browser, Git mode, or the process viewer there.",
    params(
        ("pane_id", description = "Pane ID"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 404, description = "No such pane"),
    ),
))]
pub(crate) async fn api_open_file_browser(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    Json(body): Json<OpenFileBrowserRequest>,
) -> Response {
    let mgr = state.read().await;
    if mgr.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }

    let msg = ws::control::ServerMessage::OpenFileBrowser {
        pane_id,
        path: body.path,
        mode: body.mode.unwrap_or(ws::control::FileBrowserMode::Files),
        focus_file: body.focus_file,
    };
    let _ = mgr.events().send(serde_json::to_string(&msg).unwrap());

    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct OpenEditorRequest {
    /// The file to open; without one, the editor is just shown.
    path: Option<String>,
    #[cfg_attr(test, schema(format = Int64, maximum = 4294967295_u64))]
    line: Option<u32>,
    /// Overrides the `editor` setting.
    editor: Option<crate::config::Editor>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct OpenEditorReply {
    /// False when the caller should run `$EDITOR` itself.
    opened: bool,
}

/// `oodi open-editor`: open `path` (if any) in `editor` (the request's, else
/// the setting) and show it over the pane in every tab.
/// Replies `{"opened": false}` when the caller should run `$EDITOR` instead.
#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/panes/{pane_id}/open-editor",
    tag = "Panes",
    operation_id = "open-an-editor",
    summary = "Open an editor",
    description = "Opens `path`, if given, in `editor` (else the `editor` setting) and shows that editor over the pane in every client.",
    params(
        ("pane_id", description = "Pane ID"),
    ),
    responses(
        (status = 200, description = "Whether it opened; with the `pane` editor it doesn't, and the caller runs `$EDITOR` itself, as `oodi open-editor` does", body = OpenEditorReply),
        (status = 404, description = "No such pane, or the native editor can't open the file", body = String, content_type = "text/plain"),
        (status = 502, description = "The built-in Neovim couldn't open the file", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn api_open_editor(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    Json(body): Json<OpenEditorRequest>,
) -> Response {
    let explicit = body.editor.is_some();
    let (editor, folder) = {
        let mgr = state.read().await;
        let Some(pane) = mgr.find_pane(pane_id) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        (
            body.editor.unwrap_or(mgr.config().editor),
            mgr.editor_folder(pane),
        )
    };
    let msg = match editor {
        crate::config::Editor::Pane => {
            return Json(OpenEditorReply { opened: false }).into_response();
        }
        crate::config::Editor::Native => {
            let op = match body.path {
                Some(path) => crate::session::EditorViewOp::Open {
                    path,
                    line: body.line,
                },
                None => crate::session::EditorViewOp::Show,
            };
            if let Err(error) = crate::native_editor::view(&state, pane_id, op).await {
                return (StatusCode::NOT_FOUND, error).into_response();
            }
            ws::control::ServerMessage::FocusPane { pane_id }
        }
        crate::config::Editor::Neovim => {
            if let Some(path) = &body.path {
                if let Err(error) = ws::nvim::open(path, body.line).await {
                    return (StatusCode::BAD_GATEWAY, error).into_response();
                }
            }
            ws::control::ServerMessage::OpenNvim { pane_id }
        }
        crate::config::Editor::Vscode => {
            if let Some(path) = &body.path {
                crate::vscode::open(path, body.line, folder.as_deref());
            }
            ws::control::ServerMessage::OpenVscode {
                pane_id,
                path: body.path,
                line: body.line,
                explicit,
            }
        }
    };
    let _ = state
        .read()
        .await
        .events()
        .send(serde_json::to_string(&msg).unwrap());

    Json(OpenEditorReply { opened: true }).into_response()
}

/// Switch every connected browser tab to the pane's window and session.
#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/panes/{pane_id}/focus",
    tag = "Panes",
    operation_id = "focus-a-pane",
    summary = "Focus a pane",
    description = "Switches every client to the pane's window and session.",
    params(
        ("pane_id", description = "Pane ID"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 404, description = "No such pane"),
    ),
))]
pub(crate) async fn api_focus_pane(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
) -> Response {
    let mgr = state.read().await;
    if mgr.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }

    let msg = ws::control::ServerMessage::FocusPane { pane_id };
    let _ = mgr.events().send(serde_json::to_string(&msg).unwrap());

    StatusCode::NO_CONTENT.into_response()
}

#[cfg_attr(test, utoipa::path(
    delete,
    path = "/api/panes/{pane_id}/notify",
    tag = "Notifications",
    operation_id = "clear-pane-notification",
    summary = "Clear a pane's notification",
    params(
        ("pane_id", description = "Pane ID"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 404, description = "No such pane"),
    ),
))]
pub(crate) async fn api_pane_notify_clear(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
) -> Response {
    let mut mgr = state.write().await;
    let Some(pane) = mgr.find_pane_mut(pane_id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if pane.unread.take().is_some() {
        ws::control::broadcast_state(&mgr);
    }

    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub(crate) struct PaneAgentStatusRequest {
    state: AgentState,
    agent: Option<String>,
    source: Option<String>,
    message: Option<String>,
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/panes/{pane_id}/agent-status",
    tag = "Agents",
    operation_id = "explain-agent-status",
    summary = "Explain an agent's status",
    params(
        ("pane_id", description = "Pane ID"),
    ),
    responses(
        (status = 200, description = "The pane's agent status and what it was derived from", body = Object),
        (status = 404, description = "No such pane"),
    ),
))]
pub(crate) async fn api_pane_agent_diagnostics(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
) -> Response {
    let mgr = state.read().await;
    if mgr.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    Json(mgr.agent_diagnostics(pane_id)).into_response()
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/panes/{pane_id}/agent-status",
    tag = "Agents",
    operation_id = "set-agent-status",
    summary = "Set an agent's status",
    description = "Sets the pane's agent status explicitly, above what hooks and the screen report.",
    params(
        ("pane_id", description = "Pane ID"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 404, description = "No such pane"),
    ),
))]
pub(crate) async fn api_pane_agent_status(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    Json(body): Json<PaneAgentStatusRequest>,
) -> Response {
    let mut mgr = state.write().await;
    if mgr.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }

    mgr.set_agent_status(
        pane_id,
        AgentStatus {
            state: body.state,
            agent: clean_status_field(body.agent, 48),
            source: clean_status_field(body.source, 64),
            message: clean_status_field(body.message, 200),
            background: None,
        },
    );
    ws::control::broadcast_state(&mgr);

    StatusCode::NO_CONTENT.into_response()
}

#[cfg_attr(test, utoipa::path(
    delete,
    path = "/api/panes/{pane_id}/agent-status",
    tag = "Agents",
    operation_id = "clear-agent-status",
    summary = "Clear an agent's status",
    params(
        ("pane_id", description = "Pane ID"),
    ),
    responses(
        (status = 204, description = "Done"),
        (status = 404, description = "No such pane"),
    ),
))]
pub(crate) async fn api_pane_agent_status_clear(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
) -> Response {
    let mut mgr = state.write().await;
    if mgr.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }

    mgr.set_agent_status(pane_id, AgentStatus::default());
    ws::control::broadcast_state(&mgr);

    StatusCode::NO_CONTENT.into_response()
}

fn clean_status_field(value: Option<String>, max: usize) -> Option<String> {
    let value = value?;
    let value = value.trim();
    (!value.is_empty()).then(|| truncate_msg(value, max))
}

fn infer_agent_event(event: &str, notification_type: Option<&str>) -> Option<AgentEvent> {
    match event {
        "SessionStart" => Some(AgentEvent::SessionStart),
        "SessionEnd" => Some(AgentEvent::SessionEnd),
        "UserPromptSubmit" | "BeforeAgent" | "BeforeModel" | "PreInvocation" => {
            Some(AgentEvent::TurnStart)
        }
        "PermissionRequest" => Some(AgentEvent::PermissionRequest),
        "PostToolUse" | "PostToolUseFailure" | "PermissionDenied" | "AfterTool" => {
            Some(AgentEvent::ToolFinished)
        }
        "Stop" | "AfterAgent" | "StopFailure" => Some(AgentEvent::TurnFinished),
        "Interrupt" => Some(AgentEvent::Interrupt),
        "Notification"
            if notification_type.is_some_and(|value| {
                let value = value.to_ascii_lowercase();
                matches!(
                    value.as_str(),
                    "toolpermission"
                        | "permission_prompt"
                        | "approval_request"
                        | "approval_required"
                )
            }) =>
        {
            Some(AgentEvent::PermissionRequest)
        }
        _ => None,
    }
}

/// Map well-known agent-harness hook events to notification severity.
fn infer_level(event: &str) -> ws::control::NotificationLevel {
    match event {
        "Stop" | "AfterAgent" => ws::control::NotificationLevel::Attention,
        // SubagentStop is intermediate progress during a working run (agent
        // harnesses may spawn many subagents) — not a "come back" signal. It
        // updates the StatusBar dot but no longer pops an OS/toast notification.
        "SubagentStop" => ws::control::NotificationLevel::Info,
        "PermissionRequest" | "Notification" => ws::control::NotificationLevel::Attention,
        "StopFailure" => ws::control::NotificationLevel::Error,
        "TaskCompleted" => ws::control::NotificationLevel::Success,
        _ => ws::control::NotificationLevel::Info,
    }
}

#[cfg(test)]
mod pane_notification_tests {
    use super::*;

    #[tokio::test]
    async fn runtime_info_requires_authentication() {
        use axum::http::Request;
        use tower::ServiceExt;

        let token = "a".repeat(64);
        let auth = Arc::new(crate::auth::Auth::new(token.clone(), "127.0.0.1", 8004, &[]).unwrap());
        let app = info_routes(ServerInfo {
            version: crate::config::VERSION.into(),
            profile: Some("dev".into()),
            config_file: Some("/config/oodi/config.toml".into()),
            state_file: Some("/state/oodi/dev/state.json".into()),
            token_file: Some("/state/oodi/dev/state.token".into()),
            token_source: "token file".into(),
            listen_address: "127.0.0.1:8004".into(),
            executable: None,
            log_files: None,
            instance: "test".into(),
            pid: 0,
        })
        .layer(axum::middleware::from_fn_with_state(
            auth,
            crate::auth::protect,
        ));

        for authenticated in [false, true] {
            let mut request = Request::builder()
                .uri("/api/info")
                .header(header::HOST, "localhost:8004");
            if authenticated {
                request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            if !authenticated {
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                continue;
            }
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let info: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(info["profile"], "dev");
            assert_eq!(info["token_file"], "/state/oodi/dev/state.token");
            assert_eq!(info["version"], crate::config::VERSION);
            assert!(!String::from_utf8_lossy(&body).contains(&token));
        }
    }

    #[tokio::test]
    async fn is_utf8_reads_only_the_head() {
        let dir = std::env::temp_dir().join(format!("oodi-charset-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let limit = CHARSET_SNIFF_BYTES as usize;
        let split_char = [vec![b'a'; limit - 1], "ü".as_bytes().to_vec()].concat();
        let late_latin1 = [vec![b'a'; limit], vec![0xfc]].concat();
        let cases: [(&[u8], bool); 5] = [
            (b"", true),
            ("Grüße".as_bytes(), true),
            (b"Gr\xfc\xdfe", false),
            // A short file may not end inside a character.
            (b"a\xc3", false),
            (&split_char, true),
        ];
        let file = dir.join("a.html");
        for (bytes, expected) in cases {
            std::fs::write(&file, bytes).unwrap();
            assert_eq!(is_utf8(file.to_str().unwrap()).await, expected);
        }
        std::fs::write(&file, late_latin1).unwrap();
        assert!(is_utf8(file.to_str().unwrap()).await);
        assert!(!is_utf8(dir.join("missing").to_str().unwrap()).await);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn preview_route_decodes_a_unc_root_and_keeps_ranges_and_policy() {
        use axum::http::Request;
        use tower::ServiceExt;
        let dir = std::env::temp_dir().join(format!("oodi-preview-{}", Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("a.html"), "<p>Grüße</p>").unwrap();
        let app = Router::new().route("/api/preview/{*path}", get(serve_preview_file));
        let path = dir.to_str().unwrap().trim_start_matches('/');

        // On Unix the extra slashes are harmless, so this checks the decoding.
        // On Windows they would make the drive a server, and a real UNC root
        // needs a share, so this serves the drive path.
        let root = if cfg!(windows) { "" } else { "%2F%2F" };
        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/api/preview/{root}{path}/a.html"))
                    .header(header::RANGE, "bytes=0-0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(response.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "text/html; charset=utf-8"
        );
        let policy = response.headers()[header::CONTENT_SECURITY_POLICY]
            .to_str()
            .unwrap();
        assert!(policy.contains("connect-src 'none'"));
        let body = axum::body::to_bytes(response.into_body(), 16)
            .await
            .unwrap();
        assert_eq!(&body[..], b"<");
    }

    #[tokio::test]
    async fn agent_diagnostics_are_authenticated_and_keep_unknown_agents_present() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        manager.update_detected_agents(
            &[(
                pane,
                AgentProcess {
                    pid: 42,
                    start_time: 1,
                },
                "codex".into(),
            )],
            |_| true,
        );
        assert_eq!(manager.running_agent_panes(), vec![pane]);
        let state = Arc::new(tokio::sync::RwLock::new(manager));
        let token = "a".repeat(64);
        let auth = Arc::new(crate::auth::Auth::new(token.clone(), "127.0.0.1", 8004, &[]).unwrap());
        let app = create_app(state).layer(axum::middleware::from_fn_with_state(
            auth,
            crate::auth::protect,
        ));
        for authenticated in [false, true] {
            let mut request = Request::builder()
                .uri(format!("/api/panes/{pane}/agent-status"))
                .header(header::HOST, "localhost:8004");
            if authenticated {
                request = request.header(header::AUTHORIZATION, format!("Bearer {token}"));
            }
            let response = app
                .clone()
                .oneshot(request.body(Body::empty()).unwrap())
                .await
                .unwrap();
            if !authenticated {
                assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
                continue;
            }
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .unwrap();
            let diagnostics: serde_json::Value = serde_json::from_slice(&body).unwrap();
            assert_eq!(diagnostics["status"]["state"], "unknown");
            assert_eq!(diagnostics["process"]["pid"], 42);
            assert!(diagnostics["detection"].is_null());
        }
    }

    #[tokio::test]
    async fn mcp_host_check_is_the_auth_boundary() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let token = "a".repeat(64);
        let auth = Arc::new(
            crate::auth::Auth::new(
                token.clone(),
                "127.0.0.1",
                8004,
                &["http://192.168.252.2:8004".to_string()],
            )
            .unwrap(),
        );
        // As Tailscale does, once it reports its origin.
        auth.allow("https://oodi.tailnet.ts.net").unwrap();
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager))).layer(
            axum::middleware::from_fn_with_state(auth, crate::auth::protect),
        );
        for (host, status) in [
            ("localhost:8004", StatusCode::OK),
            ("192.168.252.2:8004", StatusCode::OK),
            ("oodi.tailnet.ts.net", StatusCode::OK),
            ("evil.example", StatusCode::FORBIDDEN),
        ] {
            let request = Request::post("/mcp")
                .header(header::HOST, host)
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .header(header::CONTENT_TYPE, "application/json")
                .header(header::ACCEPT, "application/json, text/event-stream")
                .body(Body::from(
                    r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"0"}}}"#,
                ))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), status, "{host}");
        }
    }

    #[tokio::test]
    async fn split_routes_reject_invalid_directions() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let state = Arc::new(tokio::sync::RwLock::new(manager));
        let app = create_app(state.clone());
        let split = |uri: &str, direction: &str| {
            Request::post(uri)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(format!(r#"{{"direction":"{direction}"}}"#)))
                .unwrap()
        };
        let by_session = format!("/api/sessions/{session}/panes/{pane}/split");
        let by_id = format!("/api/panes/{pane}/split");
        let panes = || async {
            state.read().await.snapshot_by_id(session).unwrap().windows[0]
                .panes
                .len()
        };
        for uri in [&by_session, &by_id] {
            let before = panes().await;
            for direction in ["invalid", "", "h", "v", "vertical"] {
                let response = app.clone().oneshot(split(uri, direction)).await.unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::BAD_REQUEST,
                    "{uri} {direction}"
                );
            }
            assert_eq!(panes().await, before);
            let response = app.clone().oneshot(split(uri, "right")).await.unwrap();
            assert!(response.status().is_success());
            assert_eq!(panes().await, before + 1);
        }
    }

    #[tokio::test]
    async fn renaming_a_system_session_is_refused() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let user = manager.create_session(None).await;
        let owner = crate::session::SessionOwner::Epic { id: 3 };
        manager
            .open_owned_window(owner, "w".into(), None)
            .await
            .unwrap();
        let system = manager.owned_session(owner).unwrap();
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        let rename = |id: Uuid| {
            Request::post(format!("/api/sessions/{id}/rename"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"name":"mine"}"#))
                .unwrap()
        };
        let response = app.clone().oneshot(rename(system)).await.unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&body).contains("system session"));
        let response = app.clone().oneshot(rename(user)).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        // Listings report the owner.
        let response = app
            .oneshot(Request::get("/api/sessions").body(Body::empty()).unwrap())
            .await
            .unwrap();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let sessions: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let owners: Vec<_> = sessions
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["owner"].clone())
            .collect();
        assert_eq!(
            owners,
            [
                serde_json::Value::Null,
                serde_json::json!({"type": "epic", "id": 3})
            ]
        );
    }

    #[tokio::test]
    async fn focus_pane_broadcasts_and_rejects_unknown_panes() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let mut events = manager.events().subscribe();
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        let post = |id: Uuid| {
            Request::builder()
                .method("POST")
                .uri(format!("/api/panes/{id}/focus"))
                .body(Body::empty())
                .unwrap()
        };

        let response = app.clone().oneshot(post(Uuid::new_v4())).await.unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(events.try_recv().is_err());

        let response = app.oneshot(post(pane)).await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let event: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event["type"], "focus_pane");
        assert_eq!(event["pane_id"], pane.to_string());
    }

    #[tokio::test]
    async fn assets_are_cached_and_compressed() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        let get = |uri: &str, headers: &[(header::HeaderName, &str)]| {
            let mut request = Request::get(uri);
            for (name, value) in headers {
                request = request.header(name, *value);
            }
            request.body(Body::empty()).unwrap()
        };

        let asset = Assets::iter()
            .find(|p| p.starts_with("assets/") && p.ends_with(".js"))
            .unwrap();
        let response = app
            .clone()
            .oneshot(get(
                &format!("/{asset}"),
                &[(header::ACCEPT_ENCODING, "gzip")],
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.headers()[header::CACHE_CONTROL], IMMUTABLE);
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");

        let response = app.clone().oneshot(get("/", &[])).await.unwrap();
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
        assert!(response.headers().get(header::CONTENT_ENCODING).is_none());
        let etag = response.headers()[header::ETAG]
            .to_str()
            .unwrap()
            .to_owned();
        assert!(etag.starts_with("W/\""));
        let response = app
            .clone()
            .oneshot(get("/", &[(header::IF_NONE_MATCH, &etag)]))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);

        // A 304 carries the same Vary as the 200 it revalidates (RFC 9110 15.4.5).
        let gzip = (header::ACCEPT_ENCODING, "gzip");
        let response = app
            .clone()
            .oneshot(get("/", std::slice::from_ref(&gzip)))
            .await
            .unwrap();
        assert_eq!(response.headers()[header::CONTENT_ENCODING], "gzip");
        let vary: Vec<_> = response.headers().get_all(header::VARY).iter().collect();
        assert_eq!(vary, ["accept-encoding"]);
        let response = app
            .clone()
            .oneshot(get("/", &[gzip, (header::IF_NONE_MATCH, &etag)]))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        let vary_304: Vec<_> = response.headers().get_all(header::VARY).iter().collect();
        assert_eq!(vary_304, vary);

        // A client-side route, or an asset an older index named, gets index.html.
        let response = app
            .oneshot(get(
                "/assets/gone-1234.js",
                &[(header::IF_NONE_MATCH, &etag)],
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-cache");
    }

    /// Relayed tabs have no VS Code, so they need the file, the line, and
    /// whether VS Code was asked for by name to open it elsewhere.
    #[tokio::test]
    async fn open_editor_tells_tabs_what_vscode_was_asked_to_open() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig {
                editor: Some(crate::config::Editor::Vscode),
                ..Default::default()
            },
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let mut events = manager.events().subscribe();
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        for (body, path, line, explicit) in [
            (
                r#"{}"#,
                serde_json::Value::Null,
                serde_json::Value::Null,
                false,
            ),
            (
                r#"{"path":"/src/main.rs","line":7}"#,
                "/src/main.rs".into(),
                7.into(),
                false,
            ),
            (
                r#"{"editor":"vscode"}"#,
                serde_json::Value::Null,
                serde_json::Value::Null,
                true,
            ),
        ] {
            let request = Request::post(format!("/api/panes/{pane}/open-editor"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap();
            let response = app.clone().oneshot(request).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK, "{body}");
            let event: serde_json::Value =
                serde_json::from_str(&events.try_recv().unwrap()).unwrap();
            assert_eq!(event["type"], "open_vscode", "{body}");
            assert_eq!(event["pane_id"], pane.to_string());
            assert_eq!(event["path"], path, "{body}");
            assert_eq!(event["line"], line, "{body}");
            assert_eq!(event["explicit"], explicit, "{body}");
        }
    }

    #[tokio::test]
    async fn paste_image_saves_a_private_file() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        let post = |id: Uuid, content_type: &str| {
            Request::post(format!("/api/panes/{id}/paste-image"))
                .header(header::CONTENT_TYPE, content_type)
                .body(Body::from("PNG"))
                .unwrap()
        };

        let response = app
            .clone()
            .oneshot(post(Uuid::new_v4(), "image/png"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        let response = app
            .clone()
            .oneshot(post(pane, "image/svg+xml"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

        let response = app.oneshot(post(pane, "image/png")).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let reply: serde_json::Value = serde_json::from_slice(&body).unwrap();
        // `/bin/sh` quotes Windows paths.
        let path = std::path::PathBuf::from(reply["path"].as_str().unwrap().trim_matches('\''));
        assert_eq!(path.extension().unwrap(), "png");
        assert_eq!(std::fs::read(&path).unwrap(), b"PNG");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode();
            assert_eq!(mode(&path) & 0o777, 0o600);
            assert_eq!(mode(path.parent().unwrap()) & 0o777, 0o700);
        }
    }

    #[tokio::test]
    async fn shutdown_request_signals_the_server() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        let response = app
            .oneshot(
                Request::post("/api/server/shutdown")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        tokio::time::timeout(std::time::Duration::from_secs(1), shutdown_requested())
            .await
            .unwrap();
    }

    #[test]
    fn hook_lineage_walks_up_from_the_reporter() {
        // The child is this test binary, so no platform's `sleep` is needed.
        const CHILD: &str = "OODI_TEST_LINEAGE_CHILD";
        if std::env::var_os(CHILD).is_some() {
            std::thread::sleep(std::time::Duration::from_secs(30));
            return;
        }
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("hook_lineage_walks_up_from_the_reporter")
            .env(CHILD, "1")
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut headers = HeaderMap::new();
        headers.insert("x-oodi-agent-pid", child.id().to_string().parse().unwrap());
        let lineage = hook_lineage(&headers);
        assert!(child.try_wait().unwrap().is_none(), "child exited early");
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(lineage[0].pid, child.id());
        assert!(lineage[1..]
            .iter()
            .any(|process| process.pid == std::process::id()));
    }

    #[tokio::test]
    async fn session_start_broadcasts_the_new_agent() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let mut events = manager.events().subscribe();
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        let post = || {
            Request::post(format!("/api/panes/{pane}/notify"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    serde_json::json!({"hook_event_name": "SessionStart", "session_id": "s"})
                        .to_string(),
                ))
                .unwrap()
        };
        let mut announced = || {
            std::iter::from_fn(|| events.try_recv().ok()).any(|text| {
                let event: serde_json::Value = serde_json::from_str(&text).unwrap();
                event["type"] == "state"
                    && event["agent_panes"] == serde_json::json!([pane.to_string()])
            })
        };

        let response = app.clone().oneshot(post()).await.unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert!(announced());

        // A repeat changes nothing, so it stays quiet.
        app.oneshot(post()).await.unwrap();
        assert!(!announced());
    }

    #[tokio::test]
    async fn notify_broadcasts_to_every_client() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let mut events = manager.events().subscribe();
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        let post = |body: serde_json::Value| {
            Request::post("/api/notify")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };

        let response = app
            .clone()
            .oneshot(post(serde_json::json!({"title": "  "})))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
        assert!(events.try_recv().is_err());

        let response = app
            .oneshot(post(
                serde_json::json!({"level": "attention", "title": "Build done", "body": "ok"}),
            ))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        let event: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event["type"], "notification");
        assert_eq!(event["level"], "attention");
        assert_eq!(event["title"], "Build done");
        assert_eq!(event["body"], "ok");
    }

    #[tokio::test]
    async fn repeated_permission_and_idle_hooks_notify_once() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let mut events = manager.events().subscribe();
        let app = create_app(Arc::new(tokio::sync::RwLock::new(manager)));
        let hooks = [
            (serde_json::json!({"hook_event_name": "SessionStart"}), None),
            (
                serde_json::json!({"hook_event_name": "UserPromptSubmit"}),
                None,
            ),
            (
                serde_json::json!({"hook_event_name": "PermissionRequest", "tool_use_id": "t1", "tool_name": "Bash"}),
                Some("Permission: Bash"),
            ),
            (
                serde_json::json!({"hook_event_name": "Notification", "notification_type": "permission_prompt", "message": "Claude needs your permission"}),
                None,
            ),
            (
                serde_json::json!({"hook_event_name": "PostToolUse", "tool_use_id": "t1"}),
                None,
            ),
            (
                serde_json::json!({"hook_event_name": "Notification", "notification_type": "permission_prompt", "message": "Claude needs your permission"}),
                Some("permission_prompt"),
            ),
            (
                serde_json::json!({"hook_event_name": "PermissionRequest", "tool_use_id": "t2", "tool_name": "Edit"}),
                None,
            ),
            (serde_json::json!({"hook_event_name": "Stop"}), Some("Done")),
            (
                serde_json::json!({"hook_event_name": "Notification", "notification_type": "idle_prompt", "message": "Claude is waiting for your input"}),
                None,
            ),
        ];
        for (mut hook, expected) in hooks {
            hook["session_id"] = "s".into();
            let response = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/panes/{pane}/notify"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(hook.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
            let mut titles = Vec::new();
            while let Ok(event) = events.try_recv() {
                let event: serde_json::Value = serde_json::from_str(&event).unwrap();
                if event["type"] == "pane_notification" {
                    titles.push(event["title"].as_str().unwrap().to_string());
                }
            }
            assert_eq!(titles, expected.into_iter().collect::<Vec<_>>(), "{hook}");
        }
    }

    #[tokio::test]
    async fn chat_steps_launch_chats_and_resume_interrupted_ones() {
        use axum::http::Request;
        use tower::ServiceExt;
        let mut manager = crate::tasks::tests::manager();
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let id = crate::tasks::create(&manager, crate::tasks::tests::spec()).unwrap();
        manager.tasks.update(id, |task| {
            task.phase = crate::tasks::Phase::Running;
            task.interface = crate::tasks::Interface::Chat;
            let mut step = crate::tasks::Step::new(
                crate::tasks::StepKind::Implement,
                None,
                task.implementer.clone(),
            );
            step.pane_id = Some(pane);
            task.steps.push(step);
        });
        let state = Arc::new(tokio::sync::RwLock::new(manager));
        let app = create_app(state.clone());
        let launch = async || {
            let response = app
                .clone()
                .oneshot(
                    Request::get(format!("/api/panes/{pane}/task-agent"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            serde_json::from_slice::<crate::tasks::api::AgentLaunch>(&body)
                .unwrap()
                .chat
                .unwrap()
        };
        let first = launch().await;
        assert!(first.resume.is_none());
        assert!(first.prompt.unwrap().contains("oodi task report"));

        // Its chat, as the host reported it, resumes after an interruption.
        let chat = crate::chat::store::PaneChat {
            id: first.chat.unwrap(),
            agent: crate::tasks::AgentCli::Claude,
            session_id: Some("session-1".into()),
        };
        state.read().await.tasks.record_chat(pane, &chat);
        assert!(launch().await.resume.is_none(), "not interrupted");
        state.read().await.tasks.update(id, |task| {
            task.steps[0].restarted = true;
        });
        let resumed = launch().await;
        assert_eq!(resumed.resume.as_deref(), Some("session-1"));
        assert_eq!(resumed.chat, Some(chat.id));
    }

    #[tokio::test]
    async fn repeated_hooks_notify_once_while_program_records_own_the_state() {
        use crate::pty::program_status::{State, Summary};
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let mut events = manager.events().subscribe();
        let state = Arc::new(tokio::sync::RwLock::new(manager));
        let app = create_app(state.clone());
        let program = async |program: State| {
            let summary = Summary {
                state: program,
                kind: None,
                app: Some("claude".into()),
                text: None,
            };
            state.write().await.observe_program(pane, &summary);
        };
        let hook = async |mut hook: serde_json::Value| {
            hook["session_id"] = "s".into();
            let response = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/panes/{pane}/notify"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(hook.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
        };
        let mut titles = || {
            let mut titles = Vec::new();
            while let Ok(event) = events.try_recv() {
                let event: serde_json::Value = serde_json::from_str(&event).unwrap();
                if event["type"] == "pane_notification" {
                    titles.push(event["title"].as_str().unwrap().to_string());
                }
            }
            titles
        };
        let permission = serde_json::json!({"hook_event_name": "Notification", "notification_type": "permission_prompt", "message": "Claude needs your permission"});
        let idle = serde_json::json!({"hook_event_name": "Notification", "notification_type": "idle_prompt", "message": "Claude is waiting for your input"});

        program(State::Idle).await;
        hook(serde_json::json!({"hook_event_name": "SessionStart"})).await;
        program(State::Working).await;
        hook(serde_json::json!({"hook_event_name": "UserPromptSubmit"})).await;
        assert_eq!(
            state
                .read()
                .await
                .agent_status(pane)
                .unwrap()
                .source
                .as_deref(),
            Some("osc7501")
        );

        // The hook can arrive before the records are synced.
        hook(serde_json::json!({"hook_event_name": "PermissionRequest", "tool_use_id": "t1", "tool_name": "Bash"})).await;
        assert_eq!(titles(), ["Permission: Bash"]);
        program(State::Blocked).await;
        hook(permission.clone()).await;
        assert_eq!(titles(), Vec::<String>::new());
        // A parallel tool finishing doesn't answer the dialog, and a dialog
        // for another tool is news.
        hook(serde_json::json!({"hook_event_name": "PostToolUse", "tool_use_id": "t9", "tool_name": "Read"})).await;
        hook(permission.clone()).await;
        assert_eq!(titles(), Vec::<String>::new());
        hook(serde_json::json!({"hook_event_name": "PermissionRequest", "tool_use_id": "t2", "tool_name": "Edit"})).await;
        assert_eq!(titles(), ["Permission: Edit"]);
        program(State::Working).await;
        hook(serde_json::json!({"hook_event_name": "PostToolUse", "tool_use_id": "t2"})).await;

        // A denied dialog (no PostToolUse) doesn't swallow the next.
        program(State::Blocked).await;
        hook(serde_json::json!({"hook_event_name": "PermissionRequest", "tool_use_id": "t3", "tool_name": "Bash"})).await;
        assert_eq!(titles(), ["Permission: Bash"]);
        program(State::Working).await;
        program(State::Blocked).await;
        hook(permission.clone()).await;
        assert_eq!(titles(), ["permission_prompt"]);
        program(State::Working).await;

        // A new dialog, announced by its notification first.
        program(State::Blocked).await;
        hook(permission.clone()).await;
        assert_eq!(titles(), ["permission_prompt"]);
        hook(serde_json::json!({"hook_event_name": "PermissionRequest", "tool_use_id": "t4", "tool_name": "Edit"})).await;
        assert_eq!(titles(), Vec::<String>::new());
        program(State::Working).await;
        hook(serde_json::json!({"hook_event_name": "PostToolUse", "tool_use_id": "t4"})).await;

        program(State::Done).await;
        hook(serde_json::json!({"hook_event_name": "Stop"})).await;
        assert_eq!(titles(), ["Done"]);
        hook(idle.clone()).await;
        assert_eq!(titles(), Vec::<String>::new());

        // A later turn the hooks didn't report.
        program(State::Working).await;
        program(State::Done).await;
        hook(idle.clone()).await;
        assert_eq!(titles(), ["idle_prompt"]);

        // A state the hooks didn't announce swallows nothing: this turn ended
        // without a Stop hook.
        program(State::Working).await;
        hook(serde_json::json!({"hook_event_name": "UserPromptSubmit"})).await;
        program(State::Blocked).await;
        hook(permission).await;
        assert_eq!(titles(), ["permission_prompt"]);
        program(State::Done).await;
        hook(idle).await;
        assert_eq!(titles(), ["idle_prompt"]);
    }

    #[tokio::test]
    async fn task_agents_leave_notifications_to_the_runner() {
        use axum::http::Request;
        use tower::ServiceExt;
        let mut manager = crate::tasks::tests::manager();
        let session = manager.create_session(None).await;
        let window = &manager.snapshot_by_id(session).unwrap().windows[0];
        let (agent, window_id) = (window.panes[0].id, window.id);
        let other = manager.split_pane(agent, "v", None, false).await.unwrap();
        let id = crate::tasks::create(&manager, crate::tasks::tests::spec()).unwrap();
        manager
            .tasks
            .set_workspace(id, |w| w.window_id = Some(window_id));
        manager.tasks.update(id, |task| {
            task.phase = crate::tasks::Phase::Running;
            let mut step = crate::tasks::Step::new(
                crate::tasks::StepKind::Implement,
                None,
                task.implementer.clone(),
            );
            step.pane_id = Some(agent);
            task.steps.push(step);
        });
        let mut events = manager.events().subscribe();
        let state = Arc::new(tokio::sync::RwLock::new(manager));
        let app = create_app(state.clone());
        let notify = async |pane: Uuid, body: serde_json::Value| {
            let response = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/panes/{pane}/notify"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(body.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
        };
        let hook = async |pane: Uuid, event: &str| {
            notify(pane, serde_json::json!({"hook_event_name": event, "session_id": "s", "tool_name": "Bash"})).await;
        };
        let mut notified = || {
            let mut panes = Vec::new();
            while let Ok(event) = events.try_recv() {
                let event: serde_json::Value = serde_json::from_str(&event).unwrap();
                if event["type"] == "pane_notification" {
                    panes.push(event["pane_id"].as_str().unwrap().parse::<Uuid>().unwrap());
                }
            }
            panes
        };
        let unread = async |pane: Uuid| state.read().await.find_pane(pane).unwrap().unread.clone();
        let agent_state = async |pane: Uuid| state.read().await.agent_status(pane).unwrap().state;

        for (event, expected) in [
            ("SessionStart", AgentState::Idle),
            ("UserPromptSubmit", AgentState::Working),
            ("PermissionRequest", AgentState::Blocked),
            ("PostToolUse", AgentState::Working),
            ("Stop", AgentState::Done),
        ] {
            hook(agent, event).await;
            assert_eq!(agent_state(agent).await, expected, "{event}");
        }
        hook(agent, "UserPromptSubmit").await;
        hook(agent, "StopFailure").await;
        assert_eq!(notified(), Vec::<Uuid>::new());
        assert!(unread(agent).await.is_none());
        assert_eq!(
            state.read().await.agent_failure(agent).as_deref(),
            Some("error")
        );

        notify(
            agent,
            serde_json::json!({"event": "deploy", "title": "Deployed"}),
        )
        .await;
        assert_eq!(notified(), vec![agent]);
        assert_eq!(
            unread(agent).await.unwrap().title.as_deref(),
            Some("Deployed")
        );

        // Not the task's agent, though in its window.
        for event in ["SessionStart", "UserPromptSubmit", "Stop"] {
            hook(other, event).await;
        }
        assert_eq!(notified(), vec![other]);
        assert!(unread(other).await.is_some());

        // Nor does an agent kept for later steps: its idle reminder comes a
        // minute after its turn, when the next step is current.
        state.write().await.find_pane_mut(agent).unwrap().unread = None;
        state.read().await.tasks.update(id, |task| {
            let mut step = crate::tasks::Step::new(
                crate::tasks::StepKind::Review,
                Some(0),
                task.implementer.clone(),
            );
            step.pane_id = Some(other);
            task.steps.push(step);
        });
        for pane in [agent, other] {
            for event in ["UserPromptSubmit", "Stop"] {
                hook(pane, event).await;
            }
        }
        hook(agent, "UserPromptSubmit").await;
        notify(
            agent,
            serde_json::json!({"hook_event_name": "Notification", "notification_type": "permission_prompt", "session_id": "s"}),
        )
        .await;
        assert_eq!(notified(), Vec::<Uuid>::new());
        assert!(unread(agent).await.is_none());

        // The task runner isn't watching while the task is held for retry.
        state.read().await.tasks.update(id, |task| {
            task.attention = Some(crate::tasks::Attention {
                reason: crate::tasks::AttentionReason::Error,
                message: None,
                pane_id: None,
                since: 0,
            });
        });
        for event in ["UserPromptSubmit", "Stop"] {
            hook(other, event).await;
        }
        assert_eq!(notified(), vec![other]);

        // The implementer also notifies while the pull request waits.
        state.read().await.tasks.update(id, |task| {
            task.attention = None;
            task.phase = crate::tasks::Phase::Ready;
        });
        for event in ["UserPromptSubmit", "Stop"] {
            hook(agent, event).await;
        }
        assert_eq!(notified(), vec![agent]);
    }

    #[tokio::test]
    async fn claude_hooks_pair_turns_by_prompt_id_and_tools_by_input() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let state = Arc::new(tokio::sync::RwLock::new(manager));
        let app = create_app(state.clone());
        let bash = serde_json::json!({"command": "ls"});
        let read = serde_json::json!({"file_path": "a.txt"});
        let question = |text: &str| {
            serde_json::json!([{"question": text, "header": "Pick", "multiSelect": false,
                "options": [{"label": "A", "description": "a"}, {"label": "B", "description": "b"}]}])
        };
        let (questions, other_questions) = (question("Pick one?"), question("Pick two?"));
        let answers = serde_json::json!({"Pick one?": "A"});
        // Payload shapes from Claude Code 2.1.312: PermissionRequest has no tool_use_id.
        let hooks = [
            (
                serde_json::json!({"hook_event_name": "SessionStart"}),
                AgentState::Idle,
            ),
            (
                serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt_id": "p1"}),
                AgentState::Working,
            ),
            (
                serde_json::json!({"hook_event_name": "PermissionRequest", "prompt_id": "p1", "tool_name": "Bash", "tool_input": bash}),
                AgentState::Blocked,
            ),
            (
                serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt_id": "p1"}),
                AgentState::Blocked,
            ),
            (
                serde_json::json!({"hook_event_name": "PostToolUse", "prompt_id": "p1", "tool_name": "Read", "tool_input": read, "tool_use_id": "t1"}),
                AgentState::Blocked,
            ),
            (
                serde_json::json!({"hook_event_name": "PostToolUse", "prompt_id": "p1", "tool_name": "Bash", "tool_input": bash, "tool_use_id": "t2"}),
                AgentState::Working,
            ),
            (
                serde_json::json!({"hook_event_name": "Stop", "prompt_id": "p1"}),
                AgentState::Done,
            ),
            (
                serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt_id": "p1"}),
                AgentState::Done,
            ),
            (
                serde_json::json!({"hook_event_name": "PermissionRequest", "prompt_id": "p1", "tool_name": "Bash", "tool_input": bash}),
                AgentState::Done,
            ),
            (
                serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt_id": "p2"}),
                AgentState::Working,
            ),
            // Answering AskUserQuestion adds answers and annotations to its input.
            (
                serde_json::json!({"hook_event_name": "PermissionRequest", "prompt_id": "p2", "tool_name": "AskUserQuestion", "tool_input": {"questions": questions}}),
                AgentState::Blocked,
            ),
            (
                serde_json::json!({"hook_event_name": "PostToolUse", "prompt_id": "p2", "tool_name": "AskUserQuestion", "tool_input": {"questions": other_questions, "answers": answers}, "tool_use_id": "t3"}),
                AgentState::Blocked,
            ),
            (
                serde_json::json!({"hook_event_name": "PostToolUse", "prompt_id": "p2", "tool_name": "AskUserQuestion", "tool_input": {"questions": questions, "answers": answers, "annotations": {"Pick one?": {"notes": "n"}}}, "tool_use_id": "t4"}),
                AgentState::Working,
            ),
        ];
        for (mut hook, expected) in hooks {
            hook["session_id"] = "s".into();
            let response = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/panes/{pane}/notify"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(hook.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
            let mgr = state.read().await;
            assert_eq!(mgr.agent_status(pane).unwrap().state, expected, "{hook}");
        }
    }

    #[tokio::test]
    async fn antigravity_turns_finish_once_background_work_ends() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let mut events = manager.events().subscribe();
        let state = Arc::new(tokio::sync::RwLock::new(manager));
        let app = create_app(state.clone());
        let stop = |reason: &str, idle: bool, error: &str| {
            serde_json::json!({"hookEventName": "Stop", "terminationReason": reason,
                "fullyIdle": idle, "error": error, "continuationActive": false})
        };
        let start = serde_json::json!({"hookEventName": "PreInvocation", "invocationNum": 0});
        // Payload shapes from agy 1.5.14 (uppercase reasons) and its docs (lowercase).
        let hooks = [
            (
                serde_json::json!({"hookEventName": "SessionStart"}),
                AgentState::Idle,
                None,
            ),
            (start.clone(), AgentState::Working, None),
            (stop("NO_TOOL_CALL", false, ""), AgentState::Working, None),
            (stop("ERROR", false, "boom"), AgentState::Working, None),
            (stop("MAX_STEPS", false, ""), AgentState::Working, None),
            (start.clone(), AgentState::Working, None),
            (
                stop("NO_TOOL_CALL", true, ""),
                AgentState::Done,
                Some(("Done", "attention")),
            ),
            (start.clone(), AgentState::Working, None),
            (
                stop("error", true, "boom"),
                AgentState::Done,
                Some(("Failed: boom", "error")),
            ),
            (start.clone(), AgentState::Working, None),
            (
                stop("max_steps_exceeded", true, ""),
                AgentState::Done,
                Some(("Failed: max steps exceeded", "error")),
            ),
            (start, AgentState::Working, None),
            (stop("USER_CANCELED", true, ""), AgentState::Idle, None),
        ];
        for (mut hook, expected, alert) in hooks {
            hook["conversationId"] = "c1".into();
            let response = app
                .clone()
                .oneshot(
                    Request::post(format!("/api/panes/{pane}/notify"))
                        .header(header::CONTENT_TYPE, "application/json")
                        .body(Body::from(hook.to_string()))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::NO_CONTENT);
            let mut alerts = Vec::new();
            while let Ok(event) = events.try_recv() {
                let event: serde_json::Value = serde_json::from_str(&event).unwrap();
                if event["type"] == "pane_notification" {
                    alerts.push((
                        event["title"].as_str().unwrap().to_string(),
                        event["level"].as_str().unwrap().to_string(),
                    ));
                }
            }
            let alert = alert.map(|(title, level)| (title.to_string(), level.to_string()));
            assert_eq!(alerts, alert.into_iter().collect::<Vec<_>>(), "{hook}");
            let mut mgr = state.write().await;
            assert_eq!(mgr.agent_status(pane).unwrap().state, expected, "{hook}");
            // Seen, as a focused client would, so the next turn starts from idle.
            if expected == AgentState::Done {
                mgr.acknowledge_pane(pane);
            }
        }
    }

    #[tokio::test]
    async fn unread_notifications_keep_the_most_severe_until_viewed() {
        use axum::http::Request;
        use tower::ServiceExt;
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut manager = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let state = Arc::new(tokio::sync::RwLock::new(manager));
        let app = create_app(state.clone());
        let send = |method: &str, body: serde_json::Value| {
            Request::builder()
                .method(method)
                .uri(format!("/api/panes/{pane}/notify"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()))
                .unwrap()
        };
        let unread = || async {
            state.read().await.snapshot_by_id(session).unwrap().windows[0].panes[0]
                .unread
                .clone()
        };
        let notify = |level: &str, title: &str| {
            send(
                "POST",
                serde_json::json!({"event": "custom", "level": level, "title": title, "body": "details"}),
            )
        };

        app.clone()
            .oneshot(notify("attention", "Done"))
            .await
            .unwrap();
        app.clone()
            .oneshot(notify("info", "helper done"))
            .await
            .unwrap();
        assert_eq!(
            unread().await,
            Some(PaneAlert {
                level: ws::control::NotificationLevel::Attention,
                title: Some("Done".into()),
                body: Some("details".into()),
            })
        );
        app.clone()
            .oneshot(notify("error", "Failed"))
            .await
            .unwrap();
        assert_eq!(unread().await.unwrap().title.as_deref(), Some("Failed"));

        assert!(state.write().await.acknowledge_pane(pane));
        assert_eq!(unread().await, None);

        app.clone()
            .oneshot(notify("attention", "Done"))
            .await
            .unwrap();
        assert!(unread().await.is_some());
        let response = app
            .clone()
            .oneshot(send("DELETE", serde_json::json!({})))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NO_CONTENT);
        assert_eq!(unread().await, None);
    }

    #[test]
    fn explicit_title_keeps_the_event_body() {
        let request: PaneNotifyRequest = serde_json::from_value(serde_json::json!({
            "hook_event_name": "Notification",
            "title": "Claude Code",
            "notification_type": "permission_prompt",
            "message": "Claude needs your permission to use Bash"
        }))
        .unwrap();
        assert_eq!(
            request.resolve_title_body("Notification"),
            (
                Some("Claude Code".to_string()),
                Some("Claude needs your permission to use Bash".to_string())
            )
        );

        let request: PaneNotifyRequest = serde_json::from_value(serde_json::json!({
            "hook_event_name": "Stop",
            "body": "custom body",
            "last_assistant_message": "ignored"
        }))
        .unwrap();
        assert_eq!(
            request.resolve_title_body("Stop"),
            (Some("Done".to_string()), Some("custom body".to_string()))
        );
    }

    #[test]
    fn caps_explicit_title_and_body() {
        let request: PaneNotifyRequest = serde_json::from_value(serde_json::json!({
            "event": "custom",
            "title": "t".repeat(500),
            "body": format!("first line\n{}", "b".repeat(2000)),
        }))
        .unwrap();
        let (title, body) = request.resolve_title_body("custom");
        assert_eq!(title, Some(format!("{}…", "t".repeat(200))));
        let body = body.unwrap();
        assert!(body.starts_with("first line\nbbb"));
        assert_eq!(body.chars().count(), 1001);
        assert_eq!(cap_text(Some("  ".into()), 10), None);
        assert_eq!(cap_text(Some("🙂🙂🙂".into()), 2), Some("🙂🙂…".into()));
    }

    #[test]
    fn truncates_unicode_at_a_character_boundary() {
        let text = format!("{}🙂more", "a".repeat(199));
        assert_eq!(truncate_msg(&text, 200), format!("{}…", "a".repeat(199)));
        assert_eq!(truncate_msg("你好世界", 5), "你…");
        assert_eq!(truncate_msg("🙂", 4), "🙂");
    }

    #[test]
    fn resolves_gemini_after_agent_payload() {
        let request: PaneNotifyRequest = serde_json::from_value(serde_json::json!({
            "hook_event_name": "AfterAgent",
            "prompt_response": "Finished the requested refactor.\nMore detail"
        }))
        .unwrap();

        assert_eq!(
            request.resolve_title_body("AfterAgent"),
            (
                Some("Done".to_string()),
                Some("Finished the requested refactor.".to_string())
            )
        );
        assert!(matches!(
            infer_level("AfterAgent"),
            ws::control::NotificationLevel::Attention
        ));
    }

    #[test]
    fn resolves_grok_payloads() {
        // Grok Build sends each name twice; the camel-case one in snake case.
        let start: PaneNotifyRequest = serde_json::from_value(serde_json::json!({
            "hookEventName": "session_start", "hook_event_name": "SessionStart",
            "sessionId": "g1", "session_id": "g1", "source": "new",
            "permissionMode": "default", "cwd": "/tmp",
        }))
        .unwrap();
        assert_eq!(start.resolve_event(), "SessionStart");
        let report = start
            .agent_report("SessionStart", None, Vec::new())
            .unwrap();
        assert_eq!(report.session_id.as_deref(), Some("g1"));
        assert_eq!(report.source.as_deref(), Some("hook"));
        let cancelled: PaneNotifyRequest = serde_json::from_value(serde_json::json!({
            "hookEventName": "stop_cancelled", "hook_event_name": "StopCancelled",
            "session_id": "g1", "reason": "user_interrupt",
        }))
        .unwrap();
        assert_eq!(cancelled.resolve_event(), "Interrupt");
    }

    #[test]
    fn resolves_antigravity_payloads() {
        let request = |payload: serde_json::Value| -> PaneNotifyRequest {
            serde_json::from_value(payload).unwrap()
        };
        let stop = |reason: &str| {
            request(serde_json::json!({
                "hookEventName": "Stop",
                "conversationId": "c1",
                "terminationReason": reason,
                "error": "",
                "fullyIdle": true,
                "cwd": "/tmp",
            }))
        };
        let done = stop("NO_TOOL_CALL");
        assert_eq!(done.resolve_event(), "Stop");
        assert_eq!(done.session_id.as_deref(), Some("c1"));
        assert_eq!(stop("USER_CANCELED").resolve_event(), "Interrupt");
        let failed = stop("ERROR");
        assert_eq!(failed.resolve_event(), "StopFailure");
        assert_eq!(
            failed.resolve_title_body("StopFailure").0.as_deref(),
            Some("Failed: error")
        );
        let failure = |payload: &PaneNotifyRequest| {
            let event = payload.resolve_event();
            payload
                .agent_report(&event, None, Vec::new())
                .unwrap()
                .failure
        };
        assert_eq!(failure(&failed).as_deref(), Some("error"));
        assert_eq!(failure(&stop("MAX_STEPS")).as_deref(), Some("max steps"));
        assert_eq!(failure(&done), None);

        let start =
            request(serde_json::json!({ "hookEventName": "PreInvocation", "invocationNum": 0 }));
        assert_eq!(
            infer_agent_event(&start.resolve_event(), None),
            Some(AgentEvent::TurnStart)
        );

        let tool = request(serde_json::json!({
            "hookEventName": "PostToolUse",
            "toolCall": { "id": "t1", "name": "run_command", "args": { "CommandLine": "ls" } },
        }));
        let call = tool.tool().unwrap();
        assert_eq!(call.id.as_deref(), Some("t1"));
        assert!(call.input.is_some());
    }

    #[test]
    fn resolves_gemini_notification_payload() {
        let request: PaneNotifyRequest = serde_json::from_value(serde_json::json!({
            "hook_event_name": "Notification",
            "notification_type": "ToolPermission",
            "message": "Approval required"
        }))
        .unwrap();

        assert_eq!(
            request.resolve_title_body("Notification"),
            (
                Some("ToolPermission".to_string()),
                Some("Approval required".to_string())
            )
        );
    }

    #[test]
    fn infers_agent_lifecycle_events_from_hooks() {
        assert_eq!(
            infer_agent_event("UserPromptSubmit", None),
            Some(AgentEvent::TurnStart)
        );
        assert_eq!(
            infer_agent_event("PermissionRequest", None),
            Some(AgentEvent::PermissionRequest)
        );
        assert_eq!(
            infer_agent_event("Stop", None),
            Some(AgentEvent::TurnFinished)
        );
        assert_eq!(
            infer_agent_event("Notification", Some("ToolPermission")),
            Some(AgentEvent::PermissionRequest)
        );
        assert_eq!(infer_agent_event("Notification", Some("Progress")), None);
        assert_eq!(infer_agent_event("TaskCompleted", None), None);
        assert_eq!(
            infer_agent_event("PostToolUse", None),
            Some(AgentEvent::ToolFinished)
        );
    }
}

#[derive(Deserialize)]
struct RawFileQuery {
    path: String,
}

// Local HTML/SVG must not acquire the terminal application's origin and
// credentials when opened directly.
const RAW_FILE_POLICY: &str = "sandbox; default-src 'none'; style-src 'unsafe-inline'";
// Keeps the origin so a page's own assets get the auth cookie, which is safe
// only because nothing in it can run or send: no scripts or forms, no requests
// elsewhere, and no <a ping>, which would POST to the API with that cookie.
const PREVIEW_POLICY: &str = "sandbox allow-same-origin; default-src 'self' data:; \
    connect-src 'none'; style-src 'self' data: 'unsafe-inline'; script-src 'none'; object-src 'none'; \
    frame-ancestors 'self'";

const CHARSET_SNIFF_BYTES: u64 = 1024 * 1024;

async fn serve_raw_file(
    Query(query): Query<RawFileQuery>,
    request: axum::extract::Request,
) -> Response {
    serve_file(&query.path, RAW_FILE_POLICY, request).await
}

/// An HTML page and its assets for the file browser's preview.
async fn serve_preview_file(Path(path): Path<String>, request: axum::extract::Request) -> Response {
    let path = if cfg!(windows) {
        path
    } else {
        format!("/{path}")
    };
    // A page's `..` links can climb past a Windows root.
    if !std::path::Path::new(&path).is_absolute() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let mut response = serve_file(&path, PREVIEW_POLICY, request).await;
    // Undeclared, browsers assume a legacy encoding, and this header beats a
    // <meta charset>, so only claim UTF-8 for a file that is.
    let is_html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|content_type| content_type == "text/html");
    if is_html && is_utf8(&path).await {
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            "text/html; charset=utf-8".parse().unwrap(),
        );
    }
    response
}

/// Whether a file is UTF-8, judging a large one by its head, so that no request
/// buffers it.
async fn is_utf8(path: &str) -> bool {
    use tokio::io::AsyncReadExt;
    let Ok(file) = tokio::fs::File::open(path).await else {
        return false;
    };
    let mut head = Vec::new();
    if file
        .take(CHARSET_SNIFF_BYTES)
        .read_to_end(&mut head)
        .await
        .is_err()
    {
        return false;
    }
    match std::str::from_utf8(&head) {
        Ok(_) => true,
        // The head may end inside a character.
        Err(e) => e.error_len().is_none() && head.len() as u64 == CHARSET_SNIFF_BYTES,
    }
}

/// Streams a file, with Range support, under a content security policy.
async fn serve_file(path: &str, policy: &'static str, request: axum::extract::Request) -> Response {
    let Ok(canonical) = tokio::fs::canonicalize(path).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(metadata) = tokio::fs::metadata(&canonical).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !metadata.is_file() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(response) = tower_http::services::ServeFile::new(&canonical)
        .try_call(request)
        .await
    else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mut response = response.into_response();
    response
        .headers_mut()
        .insert(header::CONTENT_SECURITY_POLICY, policy.parse().unwrap());
    response
        .headers_mut()
        .insert(header::X_CONTENT_TYPE_OPTIONS, "nosniff".parse().unwrap());
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, "no-store".parse().unwrap());
    response
}

#[derive(Deserialize)]
struct WallpaperQuery {
    source: String,
}

async fn api_wallpaper_check(
    Query(query): Query<WallpaperQuery>,
) -> Json<crate::wallpaper::WallpaperCheck> {
    Json(crate::wallpaper::check(&query.source).await)
}

/// Settings' Config file tab: config.toml as saving the overrides plus the body
/// would write it, and as Nix. Errors are plain text.
async fn api_config_preview(
    State(state): State<AppState>,
    Json(mut update): Json<crate::config::ConfigUpdate>,
) -> Response {
    let unprocessable = |e: String| (StatusCode::UNPROCESSABLE_ENTITY, e).into_response();
    if let Some(prefix) = update.prefix.as_mut().filter(|p| !p.trim().is_empty()) {
        match crate::config::parse_prefix(prefix) {
            Ok(parsed) => *prefix = parsed,
            Err(e) => return unprocessable(e),
        }
    }
    let Some(path) = crate::config::config_path() else {
        return unprocessable("No config directory: HOME is unset".into());
    };
    let overrides = state.read().await.overrides_with(&update);
    match tokio::task::spawn_blocking(move || crate::config::preview_config(&path, &overrides))
        .await
    {
        Ok(Ok(preview)) => Json(preview).into_response(),
        Ok(Err(e)) => unprocessable(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

async fn serve_wallpaper(Query(query): Query<WallpaperQuery>) -> Response {
    crate::wallpaper::serve(&query.source).await
}

/// Compression for embedded assets only: applied app-wide it would also hold
/// back streamed responses (MCP, widget long polls) in encoder buffers.
fn asset_compression() -> tower_http::compression::CompressionLayer<
    tower_http::compression::predicate::And<
        tower_http::compression::predicate::DefaultPredicate,
        tower_http::compression::predicate::NotForContentType,
    >,
> {
    use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};
    // woff2 is already compressed.
    tower_http::compression::CompressionLayer::new()
        .compress_when(DefaultPredicate::new().and(NotForContentType::const_new("font/woff2")))
}

/// Vite content-hashes everything under `assets/`. Behind auth, so `private`.
const IMMUTABLE: &str = "private, max-age=31536000, immutable";

fn serve(path: &str, headers: &HeaderMap) -> Response {
    let (path, file) = match Assets::get(path) {
        Some(file) => (path, file),
        // Fall back to index.html for client-side routing
        None => match Assets::get("index.html") {
            Some(file) => ("index.html", file),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    let mime = mime_guess::from_path(path).first_or_octet_stream();
    // Set here, not left to the compression layer, which skips empty 304s.
    let vary = (header::VARY, "accept-encoding");
    if path.starts_with("assets/") {
        return (
            [
                (header::CONTENT_TYPE, mime.as_ref()),
                (header::CACHE_CONTROL, IMMUTABLE),
                vary,
            ],
            Body::from(file.data),
        )
            .into_response();
    }
    // Other files keep their names across versions, so they revalidate.
    // Weak, since compression changes the bytes.
    let hash: String = file.metadata.sha256_hash()[..16]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let opaque = format!("\"{hash}\"");
    let etag = format!("W/{opaque}");
    let fresh = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .map(str::trim)
                .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == opaque)
        });
    let cache = [
        (header::CACHE_CONTROL, "no-cache"),
        (header::ETAG, etag.as_str()),
        vary,
    ];
    if fresh {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    (
        cache,
        [(header::CONTENT_TYPE, mime.as_ref())],
        Body::from(file.data),
    )
        .into_response()
}
