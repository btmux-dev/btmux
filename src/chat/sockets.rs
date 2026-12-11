//! `/ws/panes/{pane_id}/agent-host`, a host's socket, and `/ws/chat/{pane_id}`,
//! a browser's, plus starting hosts in panes.

use std::time::Duration;

use axum::extract::ws::{Message, WebSocket};
use axum::extract::{Path, Query, State, WebSocketUpgrade};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use super::event::{HostCommand, HostMessage, HostSettings, ServerToHost};
use super::store::{ChatServerMessage, Launch, PaneChat, Shown};
use crate::ws::control::broadcast_state;
use crate::ws::control::ServerMessage;
use crate::ws::keepalive::{self, Keepalive};
use crate::AppState;

/// A host's frames: batches of events.
const MAX_HOST_MESSAGE: usize = 16 * 1024 * 1024;
/// A browser's: a prompt with its images.
pub(super) const MAX_CLIENT_MESSAGE: usize = 48 * 1024 * 1024;
const MAX_PROMPT: usize = 256 * 1024;
const MAX_IMAGES: usize = 4;
/// Base64 bytes of one image.
const MAX_IMAGE: usize = 10 * 1024 * 1024;
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a host may be gone (an upgrade, a dropped socket) before its
/// agent counts as ended.
pub const HOST_GRACE: Duration = Duration::from_secs(3);

pub async fn host(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
) -> Response {
    if state.read().await.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    ws.max_message_size(MAX_HOST_MESSAGE)
        .on_upgrade(move |socket| host_socket(state, pane_id, socket))
}

async fn host_socket(state: AppState, pane_id: Uuid, socket: WebSocket) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let hello = tokio::time::timeout(HELLO_TIMEOUT, async {
        while let Some(Ok(message)) = ws_rx.next().await {
            if let Message::Text(text) = message {
                return serde_json::from_str::<HostMessage>(&text).ok();
            }
        }
        None
    })
    .await;
    let Ok(Some(HostMessage::Hello {
        chat_id,
        agent,
        session_id,
        last_seq: host_seq,
    })) = hello
    else {
        return;
    };
    let info = PaneChat {
        id: chat_id,
        agent,
        session_id: session_id.filter(|id| valid_session(id)),
    };
    let restore = {
        let mgr = state.read().await;
        let Some(restore) = can_attach(&mgr, pane_id, &info) else {
            return;
        };
        restore
    };
    let loaded = if restore {
        read_saved(&state, pane_id, &info).await
    } else {
        None
    };
    let (tx, mut commands) = mpsc::unbounded_channel();
    let (last_seq, conn, settings, interrupted) = {
        let mut mgr = state.write().await;
        let Some(restore) = can_attach(&mgr, pane_id, &info) else {
            return;
        };
        let previous = mgr
            .find_pane(pane_id)
            .and_then(|pane| pane.chat.as_ref())
            .map(|chat| chat.id);
        if let Some((saved, events)) = loaded.filter(|_| restore) {
            mgr.chats.insert_loaded(pane_id, saved, events);
            if let Some(context) = mgr.chats.context_change(pane_id) {
                send_context(&mgr, context);
            }
        }
        let (last_seq, conn, replaced) = mgr.chats.attach(pane_id, info.clone(), host_seq == 0, tx);
        if let Some(old) = replaced
            .or(previous)
            .filter(|old| *old != info.id && !mgr.tasks.references_chat(*old))
        {
            mgr.chats.forget(old);
        }
        if let Some((agent, shown)) = mgr.chats.shown(pane_id) {
            mgr.set_host_status(pane_id, shown.status(agent), shown.failure);
        }
        let merged = mgr.chats.info(pane_id);
        if let Some(chat) = &merged {
            mgr.tasks.record_chat(pane_id, chat);
        }
        if let Some(pane) = mgr.find_pane_mut(pane_id) {
            pane.chat = merged;
        }
        broadcast_state(&mgr);
        let config = &mgr.file_config().chat;
        // Settings' unsaved overrides count, as the resolved config has them.
        let resolved = mgr.config();
        // A task's agent asks as tasks say.
        let permissions = match mgr.tasks.step_of_pane(pane_id) {
            Some((task, _)) => task.permissions,
            // A compaction runs unattended, as tasks' agents do.
            None if mgr.epics.compacting_pane(pane_id).is_some() => {
                mgr.file_config().tasks.permissions
            }
            None => resolved.chat_permissions,
        };
        // A resumed chat goes on in the mode it was last in.
        let permissions = mgr
            .chats
            .state(pane_id)
            .and_then(|chat| chat.info.mode)
            .and_then(|mode| crate::chat::drivers::permissions_of(agent, &mode))
            .unwrap_or(permissions);
        let settings = HostSettings {
            permissions,
            extra_args: config.args(agent).to_vec(),
            prompt_suggestions: resolved.chat_prompt_suggestions,
        };
        let interrupted = host_seq == 0
            && mgr
                .chats
                .state(pane_id)
                .is_some_and(|chat| chat.running || !chat.pending.is_empty());
        (last_seq, conn, settings, interrupted)
    };
    let welcome = ServerToHost::Welcome {
        last_seq,
        interrupted,
        settings: Some(settings),
    };
    if send_json(&mut ws_tx, &welcome).await.is_err() {
        detached(&state, pane_id, conn).await;
        return;
    }
    let keepalive = Keepalive::new();
    let mut ping = keepalive::ticker();
    let mut bye = None;
    loop {
        tokio::select! {
            message = ws_rx.next() => {
                let Some(Ok(message)) = message else { break };
                keepalive.seen();
                let Message::Text(text) = message else { continue };
                match serde_json::from_str::<HostMessage>(&text) {
                    Ok(HostMessage::Events { events }) => host_events(&state, pane_id, conn, events).await,
                    Ok(HostMessage::Bye { tui }) => {
                        bye = Some(tui);
                        break;
                    }
                    Ok(HostMessage::Hello { .. }) => {}
                    Err(error) => tracing::debug!("invalid agent-host message: {error}"),
                }
            }
            command = commands.recv() => {
                let Some(command) = command else { break };
                if send_json(&mut ws_tx, &command).await.is_err() {
                    break;
                }
            }
            _ = ping.tick() => {
                if keepalive.expired() || ws_tx.send(keepalive::ping()).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), ws_tx.close()).await;
    match bye {
        Some(tui) => ended(&state, pane_id, conn, tui).await,
        None => detached(&state, pane_id, conn).await,
    }
}

async fn send_json<S>(sink: &mut S, value: &impl serde::Serialize) -> Result<(), ()>
where
    S: futures_util::Sink<Message> + Unpin,
{
    let text = serde_json::to_string(value).map_err(|_| ())?;
    let sent = tokio::time::timeout(
        Duration::from_secs(10),
        sink.send(Message::Text(text.into())),
    );
    match sent.await {
        Ok(Ok(())) => Ok(()),
        _ => Err(()),
    }
}

/// Agents' session ids are UUIDs or similar; anything else isn't kept.
pub(super) fn valid_session(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Transcript IDs from a host are untrusted, including on guest sockets.
/// Only the pane or its interrupted task step can authorize loading history.
fn can_attach(
    mgr: &crate::session::manager::SessionManager,
    pane_id: Uuid,
    info: &PaneChat,
) -> Option<bool> {
    let pane = mgr.find_pane(pane_id)?;
    let in_other_pane = mgr
        .sessions
        .iter()
        .flat_map(|session| &session.windows)
        .flat_map(|window| &window.panes)
        .any(|pane| {
            pane.id != pane_id && pane.chat.as_ref().is_some_and(|chat| chat.id == info.id)
        });
    if in_other_pane {
        return None;
    }
    let step = mgr.tasks.step_of_pane(pane_id);
    let authorized = pane
        .chat
        .as_ref()
        .filter(|chat| chat.id == info.id)
        .or_else(|| {
            let (task, index) = step.as_ref()?;
            let step = &task.steps[*index];
            step.chat
                .as_ref()
                .filter(|chat| step.restarted && chat.id == info.id)
        });
    if let Some(chat) = authorized {
        return (chat.agent == info.agent).then_some(true);
    }
    let exists = mgr.chats.dir().is_some_and(|dir| {
        super::store::chat_file(&dir, info.id)
            .try_exists()
            .unwrap_or(true)
    });
    (!mgr.chats.live(pane_id) && !mgr.tasks.references_chat(info.id) && !exists).then_some(false)
}

async fn host_events(
    state: &AppState,
    pane_id: Uuid,
    conn: u64,
    events: Vec<super::event::SeqEvent>,
) {
    let changes = {
        let mgr = state.read().await;
        let mut changes = mgr.chats.host_events(pane_id, conn, events);
        if let Some(context) = changes.as_mut().and_then(|c| c.context.take()) {
            send_context(&mgr, context);
        }
        changes
    };
    let Some(changes) = changes else { return };
    if changes.shown.is_none() && changes.session_id.is_none() {
        return;
    }
    let mut mgr = state.write().await;
    if !mgr.chats.hosted_by(pane_id, Some(conn)) {
        return;
    }
    if let Some(shown) = changes.shown {
        set_shown(&mut mgr, pane_id, shown);
    }
    if let Some(session_id) = changes.session_id {
        if let Some(chat) = mgr.find_pane_mut(pane_id).and_then(|p| p.chat.as_mut()) {
            chat.session_id = session_id.filter(|id| valid_session(id));
            let chat = chat.clone();
            mgr.tasks.record_chat(pane_id, &chat);
        }
    }
    broadcast_state(&mgr);
}

/// Tells control sockets the context of a chat they don't follow.
fn send_context(mgr: &crate::session::manager::SessionManager, context: super::store::PaneContext) {
    let message = ServerMessage::ChatContexts {
        contexts: vec![context],
        replace: false,
    };
    let _ = mgr.events().send(serde_json::to_string(&message).unwrap());
}

fn set_shown(mgr: &mut crate::session::manager::SessionManager, pane_id: Uuid, shown: Shown) {
    let Some(agent) = mgr.chats.info(pane_id).map(|chat| chat.agent) else {
        return;
    };
    mgr.set_host_status(pane_id, shown.status(agent), shown.failure);
}

/// The host closed without saying bye: its agent ends unless it comes back
/// soon, as it does after an upgrade.
async fn detached(state: &AppState, pane_id: Uuid, conn: u64) {
    if !state.read().await.chats.detach(pane_id, conn) {
        return;
    }
    let state = state.clone();
    tokio::spawn(async move {
        tokio::time::sleep(HOST_GRACE).await;
        let mut mgr = state.write().await;
        if !mgr.chats.hosted_by(pane_id, None) && mgr.end_host(pane_id) {
            broadcast_state(&mgr);
        }
    });
}

/// The host ended the chat (stop, or continuing in the TUI).
async fn ended(state: &AppState, pane_id: Uuid, conn: u64, tui: bool) {
    let mut mgr = state.write().await;
    if !mgr
        .chats
        .end(pane_id, conn, |id| mgr.tasks.references_chat(id))
    {
        return;
    }
    if let Some(pane) = mgr.find_pane_mut(pane_id) {
        pane.chat = None;
    }
    // The TUI's own hooks and screen take over.
    if tui {
        mgr.reset_agent(pane_id);
    } else {
        mgr.end_host(pane_id);
    }
    broadcast_state(&mgr);
}

/// Reads the pane's saved chat `info` into memory, unless it is there.
pub(crate) async fn load(state: &AppState, pane_id: Uuid, info: &PaneChat) {
    let Some((saved, events)) = read_saved(state, pane_id, info).await else {
        return;
    };
    let mgr = state.read().await;
    if mgr
        .find_pane(pane_id)
        .and_then(|pane| pane.chat.as_ref())
        .is_some_and(|chat| chat.id == info.id)
    {
        mgr.chats.insert_loaded(pane_id, saved, events);
        if let Some(context) = mgr.chats.context_change(pane_id) {
            send_context(&mgr, context);
        }
    }
}

async fn read_saved(
    state: &AppState,
    pane_id: Uuid,
    info: &PaneChat,
) -> Option<(PaneChat, Vec<super::event::SeqEvent>)> {
    let dir = {
        let mgr = state.read().await;
        if mgr.chats.loaded(pane_id, info.id) {
            return None;
        }
        mgr.chats.dir()
    };
    let dir = dir?;
    let expected = info.clone();
    let loaded = tokio::task::spawn_blocking(move || super::store::load(&dir, &expected))
        .await
        .ok()
        .flatten();
    let (saved, events) = loaded.unwrap_or_else(|| (info.clone(), Vec::new()));
    let info = PaneChat {
        session_id: info.session_id.clone().or(saved.session_id),
        ..info.clone()
    };
    Some((info, events))
}

#[derive(Deserialize)]
pub struct FollowQuery {
    /// The chat the browser has, and its last event.
    chat: Option<Uuid>,
    since: Option<u64>,
}

/// Browser to server.
#[derive(Deserialize, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ClientMessage {
    /// Starts a host for a chat whose agent isn't running.
    Resume,
    /// Ends the chat and closes its pane; a failure's error names `request_id`.
    Close {
        #[serde(default)]
        request_id: Option<String>,
    },
    Ping,
    #[serde(untagged)]
    Command(HostCommand),
}

pub async fn browser(
    ws: WebSocketUpgrade,
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    Query(query): Query<FollowQuery>,
) -> Response {
    if state.read().await.find_pane(pane_id).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let since = query.chat.zip(query.since);
    ws.max_message_size(MAX_CLIENT_MESSAGE)
        .max_frame_size(MAX_CLIENT_MESSAGE)
        .on_upgrade(move |socket| browser_socket(state, pane_id, since, socket))
}

/// The pane's chat, loaded from its file if need be, and what follows it.
async fn follow(
    state: &AppState,
    pane_id: Uuid,
    since: Option<(Uuid, u64)>,
) -> (
    ChatServerMessage,
    Option<broadcast::Receiver<std::sync::Arc<str>>>,
) {
    let info = state
        .read()
        .await
        .find_pane(pane_id)
        .and_then(|pane| pane.chat.clone());
    let Some(info) = info else {
        return (ChatServerMessage::Snapshot { chat: None }, None);
    };
    load(state, pane_id, &info).await;
    match state.read().await.chats.follow(pane_id, since) {
        Some((snapshot, rx)) => (
            ChatServerMessage::Snapshot {
                chat: Some(Box::new(snapshot)),
            },
            Some(rx),
        ),
        None => (ChatServerMessage::Snapshot { chat: None }, None),
    }
}

async fn browser_socket(
    state: AppState,
    pane_id: Uuid,
    since: Option<(Uuid, u64)>,
    socket: WebSocket,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (snapshot, mut rx) = follow(&state, pane_id, since).await;
    if send_json(&mut ws_tx, &snapshot).await.is_err() {
        return;
    }
    let keepalive = Keepalive::new();
    let mut ping = keepalive::ticker();
    let (replies_tx, mut replies) = mpsc::unbounded_channel::<ChatServerMessage>();
    loop {
        tokio::select! {
            frame = async {
                match rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => {
                let message = match frame {
                    Ok(text) => Message::Text(text.to_string().into()),
                    // Lagged, or the chat was replaced: start over.
                    Err(_) => {
                        let (snapshot, next) = follow(&state, pane_id, None).await;
                        rx = next;
                        if send_json(&mut ws_tx, &snapshot).await.is_err() {
                            break;
                        }
                        continue;
                    }
                };
                let sent = tokio::time::timeout(Duration::from_secs(10), ws_tx.send(message));
                if !matches!(sent.await, Ok(Ok(()))) {
                    break;
                }
            }
            reply = replies.recv() => {
                let Some(reply) = reply else { break };
                if send_json(&mut ws_tx, &reply).await.is_err() {
                    break;
                }
            }
            message = ws_rx.next() => {
                let Some(Ok(message)) = message else { break };
                keepalive.seen();
                let Message::Text(text) = message else { continue };
                let message = match serde_json::from_str::<ClientMessage>(&text) {
                    Ok(message) => message,
                    Err(error) => {
                        let _ = replies_tx.send(ChatServerMessage::Error { message: format!("invalid message: {error}"), request_id: None });
                        continue;
                    }
                };
                if let Some(reply) = client_message(&state, pane_id, message).await {
                    let _ = replies_tx.send(reply);
                }
            }
            _ = ping.tick() => {
                if keepalive.expired() || ws_tx.send(keepalive::ping()).await.is_err() {
                    break;
                }
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), ws_tx.close()).await;
}

async fn client_message(
    state: &AppState,
    pane_id: Uuid,
    message: ClientMessage,
) -> Option<ChatServerMessage> {
    let error = |message: String| {
        Some(ChatServerMessage::Error {
            message,
            request_id: None,
        })
    };
    let command = match message {
        ClientMessage::Ping => return Some(ChatServerMessage::Pong),
        ClientMessage::Resume => {
            return resume(state, pane_id).await.err().and_then(error);
        }
        ClientMessage::Close { request_id } => {
            return close(state, pane_id)
                .await
                .err()
                .map(|message| ChatServerMessage::Error {
                    message,
                    request_id,
                });
        }
        ClientMessage::Command(command) => command,
    };
    if let Err(message) = check_command(&command) {
        return error(message);
    }
    let mgr = state.read().await;
    // The task prompts its agents as chats.
    if matches!(command, HostCommand::ContinueInTui) && mgr.tasks.agent_pane(pane_id) {
        return error("A task's agent stays a chat until the task ends.".into());
    }
    if let HostCommand::Answer { request_id, answer } = command {
        return match mgr.chats.answer(pane_id, request_id.clone(), answer) {
            Ok(true) => None,
            Ok(false) => Some(ChatServerMessage::RequestDone { request_id }),
            Err(message) => error(message),
        };
    }
    mgr.chats
        .send(pane_id, command, false)
        .err()
        .and_then(error)
}

/// Ends the pane's chat and closes the pane, refusing a pane that can't close
/// before the chat ends.
pub async fn close(state: &AppState, pane_id: Uuid) -> Result<(), String> {
    let stopping = {
        let mgr = state.read().await;
        mgr.pane_closable(pane_id)
            .map_err(|e| format!("The pane can't close: {e}"))?;
        crate::tasks::stop_chat(&mgr, pane_id)
    };
    if stopping {
        crate::tasks::wait_for_chats_to_stop(state, &[pane_id]).await;
    }
    // The layout may have changed while the host stopped.
    let mut mgr = state.write().await;
    mgr.kill_pane_by_id(pane_id)
        .map_err(|e| format!("The chat ended, but its pane couldn't close: {e}"))?;
    crate::ws::control::broadcast_state(&mgr);
    Ok(())
}

/// Refuses commands too big to pass on.
pub fn check_command(command: &HostCommand) -> Result<(), String> {
    match command {
        HostCommand::Prompt { text, images, .. } => {
            if text.len() > MAX_PROMPT {
                return Err("the message exceeds 256 KiB".into());
            }
            if images.len() > MAX_IMAGES {
                return Err(format!("at most {MAX_IMAGES} images per message"));
            }
            for image in images {
                if image.data.len() > MAX_IMAGE {
                    return Err("an image exceeds 7 MiB".into());
                }
                if !matches!(
                    image.mime.as_str(),
                    "image/png" | "image/jpeg" | "image/gif" | "image/webp"
                ) {
                    return Err("images must be PNG, JPEG, GIF, or WebP".into());
                }
            }
            if text.trim().is_empty() && images.is_empty() {
                return Err("the message is empty".into());
            }
        }
        HostCommand::Answer { answer, .. } => {
            let size = answer.text.as_ref().map_or(0, String::len)
                + answer
                    .answers
                    .iter()
                    .map(|(k, v)| k.len() + v.len())
                    .sum::<usize>();
            if size > MAX_PROMPT {
                return Err("the answer exceeds 256 KiB".into());
            }
        }
        HostCommand::SetModel { model: name }
        | HostCommand::SetMode { mode: name }
        | HostCommand::SetEffort { effort: name }
            if name.is_empty() || name.len() > 128 || name.chars().any(char::is_control) =>
        {
            return Err("invalid name".into());
        }
        _ => {}
    }
    Ok(())
}

/// Starts a host for the pane's chat, resuming its agent's session.
pub async fn resume(state: &AppState, pane_id: Uuid) -> Result<(), String> {
    let launch = {
        let mgr = state.read().await;
        let pane = mgr.find_pane(pane_id).ok_or("the pane is gone")?;
        let chat = pane.chat.clone().ok_or("this pane has no chat")?;
        if mgr.chats.live(pane_id) {
            return Err("the chat's agent is already running".into());
        }
        Launch {
            agent: chat.agent,
            resume: chat.session_id.clone(),
            chat: Some(chat.id),
            add_dirs: crate::epics::context::agent_dirs(&mgr, pane_id),
            ..Launch::default()
        }
    };
    start(state, pane_id, launch).await
}

/// Types `oodi agent-host` into the pane's shell, which asks for `launch`,
/// so the agent gets the user's environment.
pub async fn start(state: &AppState, pane_id: Uuid, launch: Launch) -> Result<(), String> {
    let command = {
        let mgr = state.read().await;
        let pane = mgr.find_pane(pane_id).ok_or("the pane is gone")?;
        if let (Some(shell), Some(foreground)) = (pane.pty.shell_pid(), pane.pty.foreground_pgrp())
        {
            if crate::process::group(shell as crate::process::Pid) != Some(foreground) {
                return Err("the pane runs another program; end it first".into());
            }
        }
        if pane.pty.input_tx.draft() {
            return Err("the shell may hold a draft; clear it before resuming the chat".into());
        }
        if !mgr.chats.set_launch(pane_id, launch) {
            return Err("a chat is already starting in this pane".into());
        }
        // Leading space: kept out of shell history.
        format!(" {} agent-host", pane.pty.shell_bin())
    };
    if let Err(error) = crate::automation::send_keys(
        state,
        pane_id,
        &command,
        &["Enter"],
        Some((
            crate::config::DEFAULT_PTY_COLS,
            crate::config::DEFAULT_PTY_ROWS,
        )),
    )
    .await
    {
        state.read().await.chats.take_launch(pane_id);
        return Err(error.to_string());
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct LaunchQuery {
    #[serde(default)]
    default_agent: bool,
}

/// A host asks how to start (`oodi agent-host` without `--agent`).
pub async fn api_launch(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    Query(query): Query<LaunchQuery>,
) -> Response {
    let mgr = state.read().await;
    if query.default_agent && mgr.find_pane(pane_id).is_some() {
        return axum::Json(mgr.file_config().chat.default_agent).into_response();
    }
    match mgr.chats.take_launch(pane_id) {
        Some(launch) => axum::Json(launch).into_response(),
        None => (StatusCode::NOT_FOUND, "no chat is starting in this pane").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_saved_chat_can_only_attach_to_its_pane() {
        let mut mgr = crate::tasks::tests::manager();
        let original = mgr.create_session(None).await;
        let other = mgr.create_session(None).await;
        let pane = |id| mgr.snapshot_by_id(id).unwrap().windows[0].panes[0].id;
        let (original, other) = (pane(original), pane(other));
        let info = PaneChat {
            id: Uuid::new_v4(),
            agent: crate::tasks::AgentCli::Claude,
            session_id: None,
        };
        mgr.find_pane_mut(original).unwrap().chat = Some(info.clone());
        assert_eq!(can_attach(&mgr, original, &info), Some(true));
        assert_eq!(can_attach(&mgr, other, &info), None);
        assert_eq!(
            can_attach(
                &mgr,
                other,
                &PaneChat {
                    id: Uuid::new_v4(),
                    ..info
                }
            ),
            Some(false)
        );
    }

    #[test]
    fn browser_messages_parse_commands_and_their_own() {
        let parse = |text: &str| serde_json::from_str::<ClientMessage>(text).unwrap();
        assert!(matches!(
            parse(r#"{"type":"resume"}"#),
            ClientMessage::Resume
        ));
        assert!(matches!(
            parse(r#"{"type":"answer","request_id":"r","option_id":"allow"}"#),
            ClientMessage::Command(HostCommand::Answer { .. })
        ));
        assert!(matches!(
            parse(r#"{"type":"close"}"#),
            ClientMessage::Close { request_id: None }
        ));
        assert!(matches!(
            parse(r#"{"type":"close","request_id":"7"}"#),
            ClientMessage::Close { request_id: Some(id) } if id == "7"
        ));
        assert!(serde_json::from_str::<ClientMessage>(r#"{"type":"nope"}"#).is_err());
    }

    #[test]
    fn commands_are_bounded() {
        let prompt = |text: String, images| HostCommand::Prompt {
            text,
            images,
            delivery: Default::default(),
        };
        assert!(check_command(&prompt("hi".into(), vec![])).is_ok());
        assert!(check_command(&prompt(" ".into(), vec![])).is_err());
        assert!(check_command(&prompt("x".repeat(MAX_PROMPT + 1), vec![])).is_err());
        let image = |mime: &str| super::super::event::ChatImage {
            mime: mime.into(),
            data: "AA==".into(),
        };
        assert!(check_command(&prompt("x".into(), vec![image("image/png")])).is_ok());
        assert!(check_command(&prompt("x".into(), vec![image("text/html")])).is_err());
        assert!(check_command(&HostCommand::SetModel {
            model: "a\x1bb".into()
        })
        .is_err());
        assert!(valid_session("0e3f-1_a.b") && !valid_session("a b") && !valid_session(""));
    }
}

#[cfg(test)]
mod link_tests {
    use super::super::event::{ChatEvent, SeqEvent};
    use super::super::host::{link, LinkIn, LinkOut};
    use super::*;
    use crate::session::manager::SessionManager;
    use crate::session::AgentState;
    use std::sync::Arc;

    async fn server() -> (AppState, String, Uuid) {
        let (exit_tx, _) = mpsc::unbounded_channel();
        let (meta_tx, _) = mpsc::unbounded_channel();
        let mut manager = SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8004,
            None,
        );
        let session = manager.create_session(None).await;
        let pane = manager.snapshot_by_id(session).unwrap().windows[0].panes[0].id;
        let state: AppState = Arc::new(tokio::sync::RwLock::new(manager));
        let app = crate::server::create_app(state.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (state, url, pane)
    }

    fn at(seq: u64, event: ChatEvent) -> SeqEvent {
        SeqEvent { seq, at: 0, event }
    }

    async fn next(rx: &mut mpsc::UnboundedReceiver<LinkIn>) -> LinkIn {
        tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await
            .expect("link message")
            .expect("link open")
    }

    async fn until(state: &AppState, check: impl Fn(&SessionManager) -> bool) {
        for _ in 0..200 {
            if check(&*state.read().await) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("condition never held");
    }

    #[tokio::test]
    async fn hosts_drive_the_pane_reconnect_and_resend() {
        let (state, url, pane) = server().await;
        let chat_id = Uuid::new_v4();
        let (_hello_tx, hello_rx) = tokio::sync::watch::channel(HostMessage::Hello {
            chat_id,
            agent: crate::tasks::AgentCli::Codex,
            session_id: Some("thread-1".into()),
            last_seq: 0,
        });
        let (in_tx, mut from_link) = mpsc::unbounded_channel();
        let (to_link, out_rx) = mpsc::unbounded_channel();
        tokio::spawn(link(url, "token".into(), pane, hello_rx, in_tx, out_rx));
        let LinkIn::Welcome {
            last_seq,
            settings,
            replay,
            ..
        } = next(&mut from_link).await
        else {
            panic!("no welcome")
        };
        replay.send(Vec::new()).unwrap();
        assert_eq!(last_seq, 0);
        let settings = settings.unwrap();
        assert_eq!(
            settings.permissions,
            crate::chat::drivers::Permissions::Auto
        );
        assert!(settings.prompt_suggestions);
        // Settings' unsaved overrides apply to hosts welcomed after them.
        state
            .write()
            .await
            .apply_config_override(&crate::config::ConfigUpdate {
                chat_prompt_suggestions: Some(false),
                chat_permissions: Some(crate::chat::drivers::Permissions::AcceptEdits),
                ..Default::default()
            });
        {
            let mgr = state.read().await;
            let chat = mgr.find_pane(pane).unwrap().chat.clone().unwrap();
            assert_eq!(chat.id, chat_id);
            assert_eq!(chat.session_id.as_deref(), Some("thread-1"));
            assert_eq!(mgr.agent_status(pane).unwrap().state, AgentState::Idle);
        }

        let permission = ChatEvent::Permission {
            request_id: "1".into(),
            title: "Run ls".into(),
            detail: None,
            tool_call_id: None,
            options: vec![],
        };
        to_link
            .send(LinkOut::Events(vec![
                at(
                    1,
                    ChatEvent::SessionInfo {
                        info: crate::chat::event::SessionInfo {
                            mode: Some("ask".into()),
                            ..Default::default()
                        },
                    },
                ),
                at(2, ChatEvent::TurnStarted),
                at(3, permission),
            ]))
            .unwrap();
        until(&state, |mgr| {
            mgr.agent_status(pane)
                .is_some_and(|s| s.state == AgentState::Blocked)
        })
        .await;
        // Hooks the agent still runs don't override its host.
        assert_eq!(mgr_authority(&state, pane).await, serde_json::json!("host"));

        // send_prompt goes to the host as a message, whatever the screen.
        crate::automation::send_prompt(&state, pane, "go on", false, Duration::from_secs(5))
            .await
            .unwrap();
        let LinkIn::Command {
            command: HostCommand::Prompt { text, .. },
            automated: false,
        } = next(&mut from_link).await
        else {
            panic!("no prompt")
        };
        assert_eq!(text, "go on");

        // Another connection takes over, so this one drops and reconnects,
        // learning where the server's copy ends.
        let (other, _keep) = mpsc::unbounded_channel();
        state.read().await.chats.attach(
            pane,
            PaneChat {
                id: chat_id,
                agent: crate::tasks::AgentCli::Codex,
                session_id: None,
            },
            true,
            other,
        );
        let LinkIn::Welcome {
            last_seq,
            replay,
            settings,
            ..
        } = next(&mut from_link).await
        else {
            panic!("no second welcome")
        };
        assert_eq!(last_seq, 3);
        let settings = settings.unwrap();
        // A host taking over goes on in the mode the chat was last in.
        assert_eq!(settings.permissions, crate::chat::drivers::Permissions::Ask);
        assert!(!settings.prompt_suggestions);
        let done = ChatEvent::TurnEnded {
            reason: crate::chat::event::TurnEnd::Done,
            usage: None,
            message: None,
        };
        to_link.send(LinkOut::Events(vec![at(5, done)])).unwrap();
        replay
            .send(vec![at(
                4,
                ChatEvent::AssistantMessage {
                    id: "reply".into(),
                    text: "Buffered while disconnected".into(),
                },
            )])
            .unwrap();
        until(&state, |mgr| {
            mgr.agent_status(pane)
                .is_some_and(|s| s.state == AgentState::Done)
        })
        .await;
        let read = crate::chat::api::read(&state, pane, Some(1)).await.unwrap();
        assert_eq!(read.last_seq, 5);
        assert_eq!(
            read.events
                .iter()
                .map(|event| event.seq)
                .collect::<Vec<_>>(),
            [2, 3, 4, 5]
        );

        // Bye ends the chat in the pane.
        let (sent, bye) = tokio::sync::oneshot::channel();
        to_link.send(LinkOut::Bye(false, sent)).unwrap();
        bye.await.unwrap();
        until(&state, |mgr| {
            mgr.find_pane(pane).unwrap().chat.is_none() && mgr.agent_status(pane).is_none()
        })
        .await;
    }

    #[tokio::test]
    async fn closing_a_chat_pane_refuses_the_last_pane_before_ending_the_chat() {
        let (state, url, pane) = server().await;
        let (_hello_tx, hello_rx) = tokio::sync::watch::channel(HostMessage::Hello {
            chat_id: Uuid::new_v4(),
            agent: crate::tasks::AgentCli::Claude,
            session_id: None,
            last_seq: 0,
        });
        let (in_tx, mut from_link) = mpsc::unbounded_channel();
        let (to_link, out_rx) = mpsc::unbounded_channel();
        tokio::spawn(link(url, "token".into(), pane, hello_rx, in_tx, out_rx));
        let LinkIn::Welcome { replay, .. } = next(&mut from_link).await else {
            panic!("no welcome")
        };
        replay.send(Vec::new()).unwrap();
        until(&state, |mgr| mgr.chats.live(pane)).await;

        // The server's last pane: the chat keeps running.
        let error = close(&state, pane).await.unwrap_err();
        assert!(error.contains("last pane"), "{error}");
        // A browser's close gets its error by request id.
        let reply = client_message(
            &state,
            pane,
            ClientMessage::Close {
                request_id: Some("7".into()),
            },
        )
        .await;
        assert!(
            matches!(&reply, Some(ChatServerMessage::Error { message, request_id: Some(id) })
                if id == "7" && message.contains("last pane")),
            "{reply:?}"
        );
        assert!(state.read().await.chats.live(pane));
        assert!(from_link.try_recv().is_err(), "no stop was sent");

        // With another window, the host is told to stop, then the pane goes.
        let session = state.read().await.sessions[0].id;
        state.write().await.create_window(session).await;
        let closing = tokio::spawn({
            let state = state.clone();
            async move { close(&state, pane).await }
        });
        let LinkIn::Command {
            command: HostCommand::Stop,
            ..
        } = next(&mut from_link).await
        else {
            panic!("no stop")
        };
        let (sent, bye) = tokio::sync::oneshot::channel();
        to_link.send(LinkOut::Bye(false, sent)).unwrap();
        bye.await.unwrap();
        closing.await.unwrap().unwrap();
        assert!(state.read().await.find_pane(pane).is_none());
    }

    #[tokio::test]
    async fn a_host_gone_past_its_grace_ends_the_agent() {
        let (state, url, pane) = server().await;
        let (_hello_tx, hello_rx) = tokio::sync::watch::channel(HostMessage::Hello {
            chat_id: Uuid::new_v4(),
            agent: crate::tasks::AgentCli::Claude,
            session_id: None,
            last_seq: 0,
        });
        let (in_tx, mut from_link) = mpsc::unbounded_channel();
        let (to_link, out_rx) = mpsc::unbounded_channel();
        let task = tokio::spawn(link(url, "token".into(), pane, hello_rx, in_tx, out_rx));
        let LinkIn::Welcome { replay, .. } = next(&mut from_link).await else {
            panic!("no welcome")
        };
        replay.send(Vec::new()).unwrap();
        to_link
            .send(LinkOut::Events(vec![at(1, ChatEvent::TurnStarted)]))
            .unwrap();
        until(&state, |mgr| {
            mgr.agent_status(pane)
                .is_some_and(|s| s.state == AgentState::Working)
        })
        .await;
        drop(to_link);
        task.await.unwrap();
        tokio::time::sleep(HOST_GRACE + Duration::from_millis(500)).await;
        let mgr = state.read().await;
        assert!(mgr.agent_status(pane).is_none());
        // Kept, so it can be resumed.
        assert!(mgr.find_pane(pane).unwrap().chat.is_some());
    }

    async fn mgr_authority(state: &AppState, pane: Uuid) -> serde_json::Value {
        state.read().await.agent_diagnostics(pane)["authority"].clone()
    }
}
