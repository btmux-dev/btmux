//! Chats for automation: `POST /api/chats` starts one, `GET
//! /api/panes/{id}/chat` reads one; MCP's `create_chat` and `read_chat` and
//! `btmux chat --split/--window` share them.

use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::event::{AgentCli, ChatEvent};
use super::store::{ChatSnapshot, Launch};
use crate::automation::Error;
use crate::ws::control::broadcast_state;
use crate::AppState;

/// Events `read_chat` returns at most, the newest.
const MAX_READ_EVENTS: usize = 500;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/chats", axum::routing::post(api_create_chat))
        .route(
            "/api/panes/{pane_id}/chat",
            axum::routing::get(api_read_chat),
        )
}

#[derive(Deserialize, Serialize, Debug, Default, schemars::JsonSchema)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct NewChat {
    /// claude, codex, agy, or grok; default `[chat] default-agent`.
    #[serde(default)]
    pub agent: Option<AgentCli>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// The agent's session to continue.
    #[serde(default)]
    pub resume: Option<String>,
    /// The first message.
    #[serde(default)]
    pub prompt: Option<String>,
    /// Split this pane, or with `window`, open a window in its session.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub pane_id: Option<Uuid>,
    /// Open a window in this session.
    #[serde(default)]
    #[schemars(with = "Option<String>")]
    pub session_id: Option<Uuid>,
    /// A new window rather than a split.
    #[serde(default)]
    pub window: bool,
    /// The split's side: right (default) or down.
    #[serde(default)]
    pub direction: Option<String>,
    /// The working directory; default the pane's.
    #[serde(default)]
    pub cwd: Option<String>,
}

#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct CreatedChat {
    pub pane_id: Uuid,
    pub chat_id: Uuid,
}

fn valid_name(name: &Option<String>) -> bool {
    name.as_ref().is_none_or(|name| {
        !name.is_empty() && name.len() <= 128 && !name.chars().any(char::is_control)
    })
}

/// Opens a pane running a chat.
pub async fn create(state: &AppState, chat: NewChat) -> Result<CreatedChat, Error> {
    if !valid_name(&chat.model) || !valid_name(&chat.effort) || !valid_name(&chat.resume) {
        return Err(Error::Invalid("invalid model, effort, or session".into()));
    }
    if chat.prompt.as_ref().is_some_and(|p| p.len() > 256 * 1024) {
        return Err(Error::Invalid("the prompt exceeds 256 KiB".into()));
    }
    let direction = chat.direction.as_deref().unwrap_or("right");
    if !matches!(direction, "right" | "down" | "left" | "up") {
        return Err(Error::Invalid(
            "direction must be left, right, up, or down".into(),
        ));
    }
    let cwd = chat.cwd.map(std::path::PathBuf::from);
    let (pane_id, agent) = {
        let mut mgr = state.write().await;
        let agent = chat.agent.unwrap_or(mgr.file_config().chat.default_agent);
        let session = match (chat.pane_id, chat.session_id) {
            (_, Some(session)) => Some(session),
            (Some(pane), None) if chat.window => {
                Some(mgr.session_of_pane(pane).ok_or(Error::PaneNotFound(pane))?)
            }
            _ => None,
        };
        let pane_id = match (session, chat.pane_id) {
            (Some(session), _) => {
                let cwd = cwd.or_else(|| {
                    chat.pane_id
                        .and_then(|pane| mgr.find_pane(pane))
                        .and_then(|pane| pane.pty.effective_cwd())
                        .map(std::path::PathBuf::from)
                });
                mgr.create_window_with(
                    session,
                    None,
                    cwd,
                    true,
                    crate::pane_exit::Launch::default(),
                )
                .await?
                .ok_or_else(|| Error::Invalid(format!("session {session} not found")))?
            }
            (None, Some(pane)) => mgr
                .split_pane_with(
                    pane,
                    direction,
                    cwd,
                    true,
                    crate::pane_exit::Launch::default(),
                )
                .await?
                .ok_or(Error::PaneNotFound(pane))?,
            (None, None) => return Err(Error::Invalid("name a pane_id or session_id".into())),
        };
        broadcast_state(&mgr);
        (pane_id, agent)
    };
    let chat_id = Uuid::new_v4();
    let launch = Launch {
        agent,
        model: chat.model,
        effort: chat.effort,
        resume: chat.resume,
        chat: Some(chat_id),
        prompt: chat.prompt.filter(|p| !p.trim().is_empty()),
        add_dirs: Vec::new(),
    };
    super::sockets::start(state, pane_id, launch).await?;
    Ok(CreatedChat { pane_id, chat_id })
}

/// The pane's chat, without streaming deltas: events after `since`, at most
/// the newest 500.
pub async fn read(
    state: &AppState,
    pane_id: Uuid,
    since: Option<u64>,
) -> Result<ChatSnapshot, Error> {
    let info = {
        let mgr = state.read().await;
        let pane = mgr.find_pane(pane_id).ok_or(Error::PaneNotFound(pane_id))?;
        pane.chat
            .clone()
            .ok_or_else(|| Error::Conflict("this pane has no chat".into()))?
    };
    super::sockets::load(state, pane_id, &info).await;
    let mut snapshot = state
        .read()
        .await
        .chats
        .snapshot(pane_id, since)
        .ok_or_else(|| Error::Conflict("this pane has no chat".into()))?;
    snapshot.events.retain(|event| {
        !matches!(
            event.event,
            ChatEvent::AssistantDelta { .. } | ChatEvent::ThinkingDelta { .. }
        )
    });
    let extra = snapshot.events.len().saturating_sub(MAX_READ_EVENTS);
    snapshot.events.drain(..extra);
    snapshot.partial = since.is_some() || extra > 0;
    Ok(snapshot)
}

fn error_response(error: Error) -> Response {
    match error {
        Error::PaneNotFound(_) => StatusCode::NOT_FOUND.into_response(),
        Error::Invalid(message) => (StatusCode::BAD_REQUEST, message).into_response(),
        Error::Conflict(message) => (StatusCode::CONFLICT, message).into_response(),
        Error::Failed(message) => (StatusCode::UNPROCESSABLE_ENTITY, message).into_response(),
    }
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/chats",
    tag = "Agents",
    operation_id = "create-chat",
    summary = "Start a chat",
    description = "Opens a pane, splitting `pane_id` or as a window in `session_id` (or, with `window`, in `pane_id`'s session), and runs an agent there headless, shown as a chat. Follow it with `GET /api/panes/{pane_id}/chat`; send it messages with the prompt route.",
    request_body = NewChat,
    responses(
        (status = 200, description = "The chat's pane", body = CreatedChat),
        (status = 400, description = "Invalid fields, or neither pane_id nor session_id", body = String, content_type = "text/plain"),
        (status = 404, description = "No such pane"),
        (status = 409, description = "The new pane runs another program", body = String, content_type = "text/plain"),
        (status = 422, description = "The pane couldn't start", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn api_create_chat(
    State(state): State<AppState>,
    Json(chat): Json<NewChat>,
) -> Response {
    match create(&state, chat).await {
        Ok(created) => Json(created).into_response(),
        Err(error) => error_response(error),
    }
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::IntoParams))]
pub(crate) struct ReadChatQuery {
    /// Only events after this seq.
    since: Option<u64>,
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/panes/{pane_id}/chat",
    tag = "Agents",
    operation_id = "read-chat",
    summary = "Read a chat",
    description = "The pane's chat: whether its agent runs (`live`), its state (running, pending permissions and questions, how the last turn ended), and its events after `since`, at most the newest 500, without streaming deltas.",
    params(
        ("pane_id", description = "Pane ID"),
        ReadChatQuery,
    ),
    responses(
        (status = 200, description = "The chat", body = ChatSnapshot),
        (status = 404, description = "No such pane"),
        (status = 409, description = "The pane has no chat", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn api_read_chat(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    Query(query): Query<ReadChatQuery>,
) -> Response {
    match read(&state, pane_id, query.since).await {
        Ok(chat) => Json(chat).into_response(),
        Err(error) => error_response(error),
    }
}
