use axum::{
    extract::{
        ws::{Message, WebSocket},
        ConnectInfo, Query, State, WebSocketUpgrade,
    },
    http::HeaderMap,
    response::IntoResponse,
    Extension,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
use uuid::Uuid;

use crate::config::{ClientConfig, ColorMode, Editor};
use crate::git;
use crate::session::layout::LayoutPreset;
use crate::session::manager::SessionSnapshot;
use crate::session::SessionSummary;
use crate::tasks::control::TaskCaller;
use crate::AppState;

#[derive(Deserialize)]
pub struct ControlQuery {
    /// The browser's system color mode, so the first config already matches it.
    color_mode: Option<ColorMode>,
}

pub async fn handle(
    State(state): State<AppState>,
    Query(query): Query<ControlQuery>,
    tunneled: Option<Extension<crate::connect::Tunneled>>,
    peer: Option<Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let relayed = tunneled.is_some();
    let caller = TaskCaller::from_request(&headers, peer.map(|Extension(ConnectInfo(addr))| addr));
    ws.on_upgrade(move |socket| handle_socket(socket, state, query.color_mode, relayed, caller))
}

/// Record a browser's system color mode and broadcast the config if the shown
/// color scheme changed.
fn set_system_color_mode(mgr: &mut crate::session::manager::SessionManager, mode: ColorMode) {
    if let Some(config) = mgr.set_system_color_mode(mode) {
        let json = serde_json::to_string(&ServerMessage::Config {
            config: Box::new(config.clone()),
        })
        .unwrap();
        let _ = mgr.events().send(json);
    }
}

/// Build a `ServerMessage::State` snapshot from `mgr` and broadcast it to every
/// connected `/ws/control` socket. Every structural mutation — whether it came
/// in over the control socket or a REST endpoint — ends with this call so all
/// tabs re-render. Takes `&SessionManager` so it works under either a read or
/// write lock guard.
pub(crate) fn broadcast_state(mgr: &crate::session::manager::SessionManager) {
    let msg = ServerMessage::State {
        sessions: mgr.session_summaries(),
        all_sessions: mgr.all_snapshots(),
        agent_panes: mgr.running_agent_panes(),
    };
    let _ = mgr.events().send(serde_json::to_string(&msg).unwrap());
    mgr.workspaces.forget_closed(mgr);
    crate::epics::planner::sync_running(mgr);
    // Language servers for sandboxed files run in the guest.
    crate::native_editor::lsp::config::set_sandboxes(mgr.sandbox_mounts());
    if mgr.statuses().receiver_count() > 0 {
        let _ = mgr.statuses().send(mgr.pane_statuses());
    }
}

fn initial_messages(mgr: &crate::session::manager::SessionManager) -> Vec<String> {
    let mut messages = vec![
        serde_json::to_string(&ServerMessage::Config {
            config: Box::new(mgr.config().clone()),
        })
        .unwrap(),
        serde_json::to_string(&ServerMessage::State {
            sessions: mgr.session_summaries(),
            all_sessions: mgr.all_snapshots(),
            agent_panes: mgr.running_agent_panes(),
        })
        .unwrap(),
    ];
    let panes = crate::telemetry::snapshots(mgr);
    if !panes.is_empty() {
        messages.push(
            serde_json::to_string(&ServerMessage::AgentTelemetry {
                panes,
                removed_panes: Vec::new(),
                replace: true,
            })
            .unwrap(),
        );
    }
    if let Some(id) = crate::vscode::last_shutdown() {
        messages.push(
            serde_json::to_string(&ServerMessage::EditorShutDown {
                editor: Editor::Vscode,
                id: Some(id),
                replay: true,
            })
            .unwrap(),
        );
    }
    if let Some(status) = crate::tailscale::status() {
        messages.push(serde_json::to_string(&ServerMessage::Tailscale { status }).unwrap());
    }
    if let Some(status) = crate::connect::status() {
        messages.push(serde_json::to_string(&ServerMessage::Connect { status }).unwrap());
    }
    // Sent when unknown too, so a restarted server drops what tabs kept.
    let status = crate::update_check::status(mgr);
    messages.push(serde_json::to_string(&ServerMessage::Update { status }).unwrap());
    // Sent when empty too, replacing what a tab kept from before.
    let health = crate::multipass::health();
    messages.push(serde_json::to_string(&ServerMessage::Sandbox { health }).unwrap());
    // Sent when empty too, replacing what a tab kept from before.
    let statuses = crate::forge::status::statuses();
    messages.push(serde_json::to_string(&ServerMessage::Forge { statuses }).unwrap());
    // Sent when empty too, replacing what a tab kept from before.
    messages.push(
        serde_json::to_string(&ServerMessage::Popups {
            popups: mgr.popups.summaries(),
        })
        .unwrap(),
    );
    // Sent when empty too, to close widgets a previous server had open.
    messages.push(
        serde_json::to_string(&ServerMessage::Widgets {
            widgets: mgr.widgets.summaries(),
        })
        .unwrap(),
    );
    // Sent when empty too, replacing what a tab kept from before.
    messages.push(
        serde_json::to_string(&ServerMessage::ChatContexts {
            contexts: mgr.chats.contexts(),
            replace: true,
        })
        .unwrap(),
    );
    messages.push(mgr.tasks.message());
    messages.push(mgr.workspaces.message());
    messages.push(mgr.epics.message());
    messages.push(mgr.tasks.profiles.message());
    messages
}

async fn resynchronize(
    events: &mut tokio::sync::broadcast::Receiver<String>,
    state: &AppState,
) -> Vec<String> {
    let mgr = state.read().await;
    *events = mgr.events().subscribe();
    initial_messages(&mgr)
}

/// Moves events already broadcast into `pending`; false if the receiver lagged.
fn drain_events(
    events: &mut tokio::sync::broadcast::Receiver<String>,
    pending: &mut Vec<String>,
) -> bool {
    use tokio::sync::broadcast::error::TryRecvError;
    loop {
        match events.try_recv() {
            Ok(json) => pending.push(json),
            Err(TryRecvError::Lagged(_)) => return false,
            Err(TryRecvError::Empty | TryRecvError::Closed) => return true,
        }
    }
}

async fn handle_socket(
    socket: WebSocket,
    state: AppState,
    color_mode: Option<ColorMode>,
    relayed: bool,
    caller: TaskCaller,
) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    // Subscribe and snapshot under one guard; never hold it during socket I/O.
    let (client, mut events, initial) = {
        let mut mgr = state.write().await;
        if let Some(mode) = color_mode {
            set_system_color_mode(&mut mgr, mode);
        }
        let client = mgr.register_client();
        (client, mgr.events().subscribe(), initial_messages(&mgr))
    };
    let (reply_tx, mut replies) = tokio::sync::mpsc::channel::<String>(32);
    let keepalive = super::keepalive::Keepalive::new();
    let send = async {
        let mut ping = super::keepalive::ticker();
        let mut pending =
            vec![serde_json::to_string(&ServerMessage::Client { id: client }).unwrap()];
        pending.extend(initial);
        loop {
            for json in pending.drain(..) {
                let json = if relayed {
                    crate::connect::relay_event(json)
                } else {
                    json
                };
                if !matches!(
                    tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        ws_tx.send(Message::Text(json.into()))
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    return;
                }
            }
            let event = tokio::select! {
                reply = replies.recv() => {
                    let Some(reply) = reply else { return };
                    // Broadcasts the command made go first, so a result means its state arrived.
                    if !drain_events(&mut events, &mut pending) {
                        pending.extend(resynchronize(&mut events, &state).await);
                    }
                    pending.push(reply);
                    continue;
                },
                event = events.recv() => event,
                _ = ping.tick() => {
                    let sent = tokio::time::timeout(
                        std::time::Duration::from_secs(10),
                        ws_tx.send(super::keepalive::ping()),
                    );
                    if keepalive.expired() || !matches!(sent.await, Ok(Ok(()))) {
                        return;
                    }
                    continue;
                }
            };
            match event {
                Ok(json) => pending.push(json),
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                    pending.extend(resynchronize(&mut events, &state).await);
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
            }
        }
    };
    let receive = async {
        while let Some(Ok(msg)) = ws_rx.next().await {
            keepalive.seen();
            if matches!(msg, Message::Close(_)) {
                break;
            }
            let Message::Text(text) = msg else { continue };
            let value = serde_json::from_str::<serde_json::Value>(&text);
            let request_id = value
                .as_ref()
                .ok()
                .and_then(|v| v.get("request_id"))
                .and_then(|v| v.as_str())
                .map(str::to_owned);
            let result = match value.and_then(serde_json::from_value::<ClientMessage>) {
                // Answered by the reply, which tells the tab the socket is alive.
                Ok(ClientMessage::Ping) => Ok(()),
                Ok(ClientMessage::FocusClient) => {
                    state.write().await.focus_client(client);
                    Ok(())
                }
                Ok(ClientMessage::SystemColorMode { mode }) => {
                    set_system_color_mode(&mut *state.write().await, mode);
                    Ok(())
                }
                Ok(ClientMessage::WidgetShown { id }) => {
                    state.read().await.widgets.shown(id);
                    Ok(())
                }
                Ok(ClientMessage::WidgetAnswer { id, answer }) => {
                    state.read().await.widgets.answer(id, answer);
                    Ok(())
                }
                // Slow commands (worktrees, palette commands) hold up the reader.
                Ok(cmd) => {
                    let idle = serde_json::to_string(&ServerMessage::CommandResult {
                        request_id: None,
                        error: None,
                    })
                    .unwrap();
                    keepalive
                        .busy(handle_command(cmd, &state, caller), || {
                            let _ = reply_tx.try_send(idle.clone());
                        })
                        .await
                }
                Err(error) => Err(format!("Invalid command: {error}")),
            };
            let reply = ServerMessage::CommandResult {
                request_id,
                error: result.err(),
            };
            if reply_tx
                .send(serde_json::to_string(&reply).unwrap())
                .await
                .is_err()
            {
                break;
            }
        }
    };
    // Cancelling either half drops the other, so failures cannot leave a socket
    // that still accepts commands but has stopped delivering state.
    tokio::select! { _ = send => {}, _ = receive => {} }
    state.write().await.release_client(client);
}

async fn handle_command(
    cmd: ClientMessage,
    state: &AppState,
    caller: TaskCaller,
) -> Result<(), String> {
    // Command-palette entries do their own locking (some need to release the
    // write lock to run blocking work), so they're handled before the generic
    // single-write-lock path below and broadcast their own state.
    if let ClientMessage::RunCommand {
        command,
        session_id,
    } = &cmd
    {
        return run_palette_command(command, *session_id, state).await;
    }

    if let ClientMessage::CreateTask {
        task,
        draft,
        dependencies,
        epic,
    } = cmd
    {
        return crate::tasks::control::create(state, caller, *task, &dependencies, draft, epic)
            .await
            .map(|_| ())
            .map_err(|error| error.message());
    }
    if let ClientMessage::TaskAction { id, action } = cmd {
        return crate::tasks::control::act(state, caller, id, action)
            .await
            .map(|_| ());
    }
    if let ClientMessage::CreateEpic { epic } = cmd {
        return crate::epics::control::create(state, caller, *epic)
            .await
            .map(drop)
            .map_err(String::from);
    }
    if let ClientMessage::EpicAction { id, action } = cmd {
        return crate::epics::control::act(state, caller, id, action)
            .await
            .map(drop);
    }
    if let ClientMessage::CreateWorkspace { workspace } = cmd {
        return crate::workspaces::control::create(state, caller, *workspace)
            .await
            .map(|_| ())
            .map_err(|error| error.message());
    }
    if let ClientMessage::WorkspaceAction { id, action } = cmd {
        let caller = crate::workspaces::control::Caller::of_task_caller(caller);
        return crate::workspaces::control::act(state, id, action, caller)
            .await
            .map(|_| ())
            .map_err(|error| error.message());
    }
    if let ClientMessage::SaveTaskProfile { profile } = &cmd {
        let mgr = state.read().await;
        return mgr
            .tasks
            .profiles
            .save(profile)
            .map(|_| ())
            .map_err(|e| e.to_string());
    }
    if let ClientMessage::DeleteTaskProfile { name } = &cmd {
        let mgr = state.read().await;
        return mgr.tasks.profiles.delete(name).map_err(|e| e.to_string());
    }

    // Worktree commands run git off the lock and broadcast their own state.
    if let ClientMessage::CreateWorktree { pane_id, branch } = &cmd {
        return crate::worktree::create(state, *pane_id, branch, true)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string());
    }
    if let ClientMessage::RemoveWorktree { pane_id } = &cmd {
        return crate::worktree::remove(state, *pane_id)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string());
    }

    // Saving the file and opening an editor run off the lock.
    if let ClientMessage::CapturePane {
        pane_id,
        content,
        editor,
        folder,
    } = cmd
    {
        if state.read().await.find_pane(pane_id).is_none() {
            return Err("Pane no longer exists".into());
        }
        return crate::capture::open(state, pane_id, content, editor, folder).await;
    }

    if let ClientMessage::KillAgent { pane_id, agent_id } = &cmd {
        return crate::automation::kill_agent(state, *pane_id, *agent_id)
            .await
            .map_err(|e| e.to_string());
    }

    // Validation reads the filesystem, so not under the lock.
    if let ClientMessage::CreateSession { name, runtime } = cmd {
        let runtime = runtime.unwrap_or_default().validated().await?;
        let mut mgr = state.write().await;
        mgr.create_session_in(name, None, None, runtime).await;
        broadcast_state(&mgr);
        return Ok(());
    }

    if let ClientMessage::OpenPopup {
        pane_id,
        command,
        title,
    } = &cmd
    {
        let mut mgr = state.write().await;
        let spawn = crate::popup::Spawn {
            command: crate::popup::PopupCommand::Shell(command.clone()),
            env: None,
        };
        return crate::popup::open(
            &mut mgr,
            *pane_id,
            Uuid::new_v4(),
            spawn,
            None,
            title.clone(),
        )
        .map(|_| ())
        .map_err(|error| error.to_string());
    }
    if let ClientMessage::ClosePopup { id } = &cmd {
        crate::popup::close(state, *id).await;
        return Ok(());
    }

    if let ClientMessage::WritePaneInput { pane_id, text, .. } = &cmd {
        let mgr = state.read().await;
        let result = if let Some(pty) = mgr.find_pty(*pane_id) {
            pty.input_tx.note_typed(text.as_bytes());
            pty.input_tx.send(text.as_bytes().to_vec())
        } else {
            return Err("Pane no longer exists".into());
        };
        return result;
    }

    if let ClientMessage::NvimOpen { path, line } = &cmd {
        return crate::ws::nvim::open(path, *line).await;
    }

    if let ClientMessage::VscodeOpen { path, line, folder } = &cmd {
        crate::vscode::open(path, *line, folder.as_deref());
        return Ok(());
    }

    if let ClientMessage::EditorView { pane_id, op } = cmd {
        return crate::native_editor::view(state, pane_id, op).await;
    }

    if let ClientMessage::ShutDownEditor { editor } = cmd {
        let id = match editor {
            Editor::Neovim if crate::ws::nvim::running().await => {
                crate::ws::nvim::quit().await?;
                None
            }
            Editor::Neovim => return Err("Neovim isn't running".into()),
            Editor::Vscode => match crate::vscode::stop().await {
                Some(id) => Some(id),
                None => return Err("VS Code isn't running".into()),
            },
            Editor::Pane | Editor::Native => {
                return Err("Only Neovim and VS Code can be shut down".into())
            }
        };
        let msg = ServerMessage::EditorShutDown {
            editor,
            id,
            replay: false,
        };
        let _ = state
            .read()
            .await
            .events()
            .send(serde_json::to_string(&msg).unwrap());
        return Ok(());
    }

    if let ClientMessage::OpenFile {
        pane_id,
        path,
        line,
    } = &cmd
    {
        let mgr = state.read().await;
        let Some(pane) = mgr.find_pane(*pane_id) else {
            return Err("Pane no longer exists".into());
        };
        let foreground = pane.pty.foreground_pgrp();
        drop(mgr);

        if let Some(pgrp) = foreground {
            let neovim_pids = foreground_neovim_pids(pgrp).await;
            if !neovim_pids.is_empty() {
                // Already in the editor.
                let Some(path) = path else {
                    return Ok(());
                };
                for pid in neovim_pids {
                    for addr in neovim_socket_paths(pid).await {
                        if neovim_server_pid(&addr).await == Some(pid)
                            && remote_open_in_editor(&addr, path, *line).await.is_ok()
                        {
                            return Ok(());
                        }
                    }
                }
                return Err("Cannot open file: Neovim RPC server is unavailable".into());
            }
        }
        let mgr = state.read().await;
        let Some(pane) = mgr.find_pane(*pane_id) else {
            return Err("Pane no longer exists".into());
        };
        // A guest's token can't ask the server to open its editors.
        let text = pane.pty.dialect().open_editor(
            &pane.pty.shell_bin(),
            pane.pty.is_guest(),
            path.as_deref(),
            *line,
        );
        return pane.pty.send_shell_command(text.into_bytes()).await;
    }

    if let ClientMessage::ChangeDirectory { pane_id, path } = &cmd {
        let mgr = state.read().await;
        let Some(pane) = mgr.find_pane(*pane_id) else {
            return Err("Pane no longer exists".into());
        };
        // Typed even when the pane's shell isn't in the foreground, so a
        // shell nested in it (`nix develop`, `sudo -s`) changes directory.
        let text = pane.pty.dialect().change_directory(path);
        pane.pty.input_tx.note_typed(text.as_bytes());
        return pane.pty.input_tx.send(text.into_bytes());
    }

    // Browser settings (color scheme, font, general settings, shader) are session-only:
    // they're layered over the on-disk config in memory and broadcast to every
    // tab, but config.toml is left untouched, so they last until oodi restarts
    // or the config file is reloaded.
    if let ClientMessage::UpdateConfig { update } = &cmd {
        let mut update = update.clone();
        if let Some(prefix) = update.prefix.as_mut().filter(|p| !p.trim().is_empty()) {
            *prefix = crate::config::parse_prefix(prefix)?;
        }
        for (colors, resolved) in [
            (&update.colors_dark, &mut update.resolved_colors_dark),
            (&update.colors_light, &mut update.resolved_colors_light),
        ] {
            let Some(url) = colors
                .as_deref()
                .filter(|c| crate::config::is_color_scheme_url(c))
            else {
                continue;
            };
            match crate::config::load_remote_color_scheme(url).await {
                Ok(theme) => *resolved = Some(Box::new(theme)),
                Err(error) => {
                    tracing::warn!("color scheme override failed: {error}");
                    return Err(format!("Color scheme error: {error}"));
                }
            }
        }
        let mut mgr = state.write().await;
        let config = mgr.apply_config_override(&update).clone();
        let json = serde_json::to_string(&ServerMessage::Config {
            config: Box::new(config),
        })
        .unwrap();
        let _ = mgr.events().send(json);
        return Ok(());
    }

    // A read-only file (Nix, Home Manager) is reported and changes nothing.
    if let ClientMessage::SaveConfig { update } = &cmd {
        let mut update = update.clone();
        if let Some(prefix) = update.prefix.as_mut().filter(|p| !p.trim().is_empty()) {
            *prefix = crate::config::parse_prefix(prefix)?;
        }
        let path = crate::config::config_path().ok_or("No config directory: HOME is unset")?;
        return crate::save_config(&path, &update, state).await;
    }

    if let ClientMessage::ResetConfig = &cmd {
        let mut mgr = state.write().await;
        let config = mgr.reset_config_overrides().clone();
        let json = serde_json::to_string(&ServerMessage::Config {
            config: Box::new(config),
        })
        .unwrap();
        let _ = mgr.events().send(json);
        return Ok(());
    }

    let mut mgr = state.write().await;
    validate_command(&cmd, &mgr)?;
    match cmd {
        ClientMessage::Split {
            pane_id, direction, ..
        } => {
            mgr.split_pane(pane_id, &direction, None, true).await;
        }
        ClientMessage::KillPane {
            session_id,
            pane_id,
        } => mgr.kill_pane_cascading(session_id, pane_id),
        ClientMessage::Navigate {
            session_id,
            direction,
        } => mgr.navigate(session_id, direction),
        ClientMessage::CreateWindow { session_id } => mgr.create_window(session_id).await,
        ClientMessage::SwitchWindow { session_id, index } => mgr.switch_window(session_id, index),
        ClientMessage::RenameWindow { session_id, name } => mgr.rename_window(session_id, name),
        ClientMessage::CloseWindow { session_id } => mgr.close_window_cascading(session_id),
        ClientMessage::KillWindow { window_id } => mgr.kill_window(window_id),
        ClientMessage::ZoomPane {
            session_id,
            pane_id,
        } => mgr.zoom_pane(session_id, pane_id),
        ClientMessage::LastWindow { session_id } => mgr.last_window(session_id),
        ClientMessage::LastPane { session_id } => mgr.last_pane(session_id),
        ClientMessage::SelectPane {
            session_id,
            pane_id,
        } => mgr.select_pane(session_id, pane_id),
        // A closed pane (one racing its acknowledgement) has nothing left.
        ClientMessage::AcknowledgePane { pane_id } => {
            if !mgr.acknowledge_pane(pane_id) {
                return Ok(());
            }
        }
        ClientMessage::ResetAgent { pane_id } => {
            if !mgr.reset_agent(pane_id) {
                return Ok(());
            }
        }
        ClientMessage::CyclePane { session_id, delta } => mgr.cycle_pane(session_id, delta),
        ClientMessage::SwapPane { session_id, delta } => mgr.swap_pane(session_id, delta),
        ClientMessage::NextLayout { session_id } => mgr.next_layout(session_id),
        ClientMessage::RenameSession { session_id, name } => {
            mgr.rename_session(session_id, name)?
        }
        ClientMessage::KillSession { id } => mgr.kill_session(id),
        ClientMessage::ResizeSplit {
            session_id,
            split_id,
            ratio,
        } => mgr.resize_split(session_id, split_id, ratio),
        // Handled (and returned) above, before this write lock.
        ClientMessage::RunCommand { .. }
        | ClientMessage::CreateWorktree { .. }
        | ClientMessage::RemoveWorktree { .. }
        | ClientMessage::CreateTask { .. }
        | ClientMessage::TaskAction { .. }
        | ClientMessage::CreateEpic { .. }
        | ClientMessage::EpicAction { .. }
        | ClientMessage::CreateWorkspace { .. }
        | ClientMessage::WorkspaceAction { .. }
        | ClientMessage::SaveTaskProfile { .. }
        | ClientMessage::DeleteTaskProfile { .. }
        | ClientMessage::UpdateConfig { .. }
        | ClientMessage::SaveConfig { .. }
        | ClientMessage::ResetConfig
        | ClientMessage::WritePaneInput { .. }
        | ClientMessage::CapturePane { .. }
        | ClientMessage::OpenPopup { .. }
        | ClientMessage::ClosePopup { .. }
        | ClientMessage::KillAgent { .. }
        | ClientMessage::OpenFile { .. }
        | ClientMessage::ChangeDirectory { .. }
        | ClientMessage::NvimOpen { .. }
        | ClientMessage::VscodeOpen { .. }
        | ClientMessage::ShutDownEditor { .. }
        | ClientMessage::EditorView { .. }
        | ClientMessage::Ping
        | ClientMessage::FocusClient
        | ClientMessage::SystemColorMode { .. }
        | ClientMessage::WidgetShown { .. }
        | ClientMessage::WidgetAnswer { .. }
        | ClientMessage::CreateSession { .. } => unreachable!(),
    }

    broadcast_state(&mgr);
    Ok(())
}

fn validate_command(
    cmd: &ClientMessage,
    mgr: &crate::session::manager::SessionManager,
) -> Result<(), String> {
    use ClientMessage::*;
    let session_id = match cmd {
        Split { session_id, .. }
        | KillPane { session_id, .. }
        | Navigate { session_id, .. }
        | CreateWindow { session_id }
        | SwitchWindow { session_id, .. }
        | RenameWindow { session_id, .. }
        | CloseWindow { session_id }
        | ZoomPane { session_id, .. }
        | LastWindow { session_id }
        | LastPane { session_id }
        | SelectPane { session_id, .. }
        | CyclePane { session_id, .. }
        | SwapPane { session_id, .. }
        | NextLayout { session_id }
        | RenameSession { session_id, .. }
        | ResizeSplit { session_id, .. } => Some(*session_id),
        KillSession { id } => Some(*id),
        _ => None,
    };
    let session = session_id
        .map(|id| {
            mgr.sessions
                .iter()
                .find(|s| s.id == id)
                .ok_or("Session no longer exists")
        })
        .transpose()?;
    let window = session.and_then(|s| s.windows.get(s.active_window));
    match cmd {
        KillSession { .. } if mgr.sessions.len() <= 1 => {
            return Err("Cannot kill the last session".into())
        }
        CloseWindow { .. }
            if mgr.sessions.len() <= 1 && session.is_some_and(|s| s.windows.len() <= 1) =>
        {
            return Err("Cannot kill the last session".into())
        }
        Split { pane_id, .. }
        | KillPane { pane_id, .. }
        | ZoomPane { pane_id, .. }
        | SelectPane { pane_id, .. } => {
            if !window.is_some_and(|w| w.panes.iter().any(|p| p.id == *pane_id)) {
                return Err("Pane is no longer in the active window".into());
            }
            if matches!(cmd, KillPane { .. })
                && mgr.sessions.len() <= 1
                && session.is_some_and(|s| s.windows.len() <= 1)
                && window.is_some_and(|w| w.panes.len() <= 1)
            {
                return Err("Cannot kill the last session".into());
            }
        }
        KillWindow { window_id }
            if !mgr
                .sessions
                .iter()
                .any(|s| s.windows.iter().any(|w| w.id == *window_id)) =>
        {
            return Err("Window no longer exists".into())
        }
        SwitchWindow { index, .. }
            if *index < -2
                || (*index >= 0
                    && !session.is_some_and(|s| (*index as usize) < s.windows.len())) =>
        {
            return Err("Window index is out of range".into())
        }
        RenameSession { name, .. } | RenameWindow { name, .. } if name.trim().is_empty() => {
            return Err("Name cannot be empty".into())
        }
        RenameSession { session_id, .. } => mgr.check_renamable(*session_id)?,
        ResizeSplit { ratio, .. } if !ratio.is_finite() || *ratio <= 0.0 || *ratio >= 1.0 => {
            return Err("Split ratio must be between 0 and 1".into())
        }
        _ => {}
    }
    if let Split { direction, .. } = cmd {
        if !matches!(direction.as_str(), "h" | "v") {
            return Err("Invalid split direction".into());
        }
    }
    if let Navigate { direction, .. } = cmd {
        if !matches!(direction.as_str(), "up" | "down" | "left" | "right") {
            return Err("Invalid navigation direction".into());
        }
    }
    Ok(())
}

/// Quote `s` as a single-quoted Vimscript string literal (`'` doubled).
fn vimscript_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    for ch in s.chars() {
        if ch == '\'' {
            out.push('\'');
        }
        out.push(ch);
    }
    out.push('\'');
    out
}

/// Ask the editor listening at `addr` (a Neovim `v:servername` address) to
/// open `path`, jumping to `line` when given. Shells out to the `nvim` binary
/// itself as an RPC client (`--remote-expr`) rather than linking an RPC
/// client crate — the editor doing the listening is already `nvim`.
/// `--headless` keeps it from starting a UI, which on Windows swallows the reply.
pub(crate) async fn remote_open_in_editor(
    addr: &str,
    path: &str,
    line: Option<u32>,
) -> Result<(), ()> {
    let expr = editor_open_expr(path, line);
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::process::Command::new("nvim")
            .args(["--headless", "--server", addr, "--remote-expr", &expr])
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status(),
    )
    .await;
    match status {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(Ok(status)) => {
            tracing::warn!(%addr, %status, "nvim --remote-expr exited with an error");
            Err(())
        }
        Ok(Err(error)) => {
            tracing::warn!(%addr, %error, "failed to run nvim --remote-expr");
            Err(())
        }
        Err(_) => Err(()),
    }
}

/// Absolute path of the current buffer's file in the Neovim listening at `addr`.
pub(crate) async fn neovim_current_file(addr: &str) -> Option<String> {
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::process::Command::new("nvim")
            .args([
                "--headless",
                "--server",
                addr,
                "--remote-expr",
                "expand('%:p')",
            ])
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let path = String::from_utf8_lossy(&output.stdout);
    let path = std::path::Path::new(path.trim());
    (output.status.success() && path.is_absolute()).then(|| crate::fs_ops::client_path(path))
}

/// Absolute path of the file in the current buffer of the pane's foreground
/// Neovim, if any. Non-file buffers (terminals, scratch) yield `None`.
pub async fn pane_neovim_file(pane_id: uuid::Uuid, state: &AppState) -> Option<String> {
    let pgrp = {
        let mgr = state.read().await;
        mgr.find_pane(pane_id)?.pty.foreground_pgrp()?
    };
    for pid in foreground_neovim_pids(pgrp).await {
        for addr in neovim_socket_paths(pid).await {
            if neovim_server_pid(&addr).await != Some(pid) {
                continue;
            }
            if let Some(path) = neovim_current_file(&addr).await {
                return Some(path);
            }
        }
    }
    None
}

fn editor_open_expr(path: &str, line: Option<u32>) -> String {
    let path_literal = vimscript_string(path);
    match line.filter(|&l| l >= 1) {
        Some(line) => {
            format!("execute(['edit '.fnameescape({path_literal}), 'normal! {line}Gzz'])")
        }
        None => format!("execute('edit '.fnameescape({path_literal}))"),
    }
}

fn is_nvim(process: &sysinfo::Process) -> bool {
    let name = process.name().to_string_lossy();
    name == "nvim" || (cfg!(windows) && name.eq_ignore_ascii_case("nvim.exe"))
}

async fn foreground_neovim_pids(pgrp: crate::process::Pid) -> Vec<u32> {
    tokio::task::spawn_blocking(move || {
        let Ok(mut system) = System::new() else {
            return Vec::new();
        };
        system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing().with_cmd(UpdateKind::OnlyIfNotSet),
        );
        let processes = system.processes();
        let mut editors = Vec::new();
        for tui in processes.values().filter(|process| {
            is_nvim(process)
                && crate::process::group(process.pid().as_u32() as crate::process::Pid)
                    == Some(pgrp)
        }) {
            // Current Neovim runs the editor as a child server of the TUI.
            for child in processes.values().filter(|process| {
                process.parent() == Some(tui.pid())
                    && is_nvim(process)
                    && process
                        .cmd()
                        .iter()
                        .any(|arg| arg.to_string_lossy() == "--embed")
            }) {
                editors.push(child.pid().as_u32());
            }
            editors.push(tui.pid().as_u32());
        }
        editors
    })
    .await
    .unwrap_or_default()
}

/// Neovim's default server address on Windows.
#[cfg(windows)]
async fn neovim_socket_paths(pid: u32) -> Vec<String> {
    vec![format!(r"\\.\pipe\nvim.{pid}.0")]
}

#[cfg(unix)]
async fn neovim_socket_paths(pid: u32) -> Vec<String> {
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::process::Command::new("lsof")
            .args(["-nP", "-a", "-p", &pid.to_string(), "-U", "-Fn"])
            .kill_on_drop(true)
            .output(),
    )
    .await;
    let paths = match result {
        Ok(Ok(output)) if output.status.success() => parse_lsof_socket_paths(&output.stdout),
        _ => Vec::new(),
    };
    #[cfg(target_os = "linux")]
    let paths = {
        let mut paths = paths;
        let linux_paths = tokio::task::spawn_blocking(move || linux_socket_paths(pid))
            .await
            .unwrap_or_default();
        for path in linux_paths {
            if !paths.contains(&path) {
                paths.push(path);
            }
        }
        paths
    };
    paths
}

#[cfg(target_os = "linux")]
fn linux_socket_paths(pid: u32) -> Vec<String> {
    use std::collections::HashSet;
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else {
        return Vec::new();
    };
    let inodes: HashSet<String> = fds
        .flatten()
        .filter_map(|fd| std::fs::read_link(fd.path()).ok())
        .filter_map(|link| {
            let link = link.to_string_lossy();
            link.strip_prefix("socket:[")?
                .strip_suffix(']')
                .map(str::to_owned)
        })
        .collect();
    let Ok(sockets) = std::fs::read_to_string("/proc/net/unix") else {
        return Vec::new();
    };
    sockets
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let inode = fields.nth(6)?;
            let path = fields.next()?;
            (inodes.contains(inode) && path.starts_with('/')).then(|| path.to_owned())
        })
        .collect()
}

#[cfg(unix)]
fn parse_lsof_socket_paths(output: &[u8]) -> Vec<String> {
    String::from_utf8_lossy(output)
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .filter(|name| name.starts_with('/') && !name.contains(" -> "))
        .map(str::to_owned)
        .collect()
}

async fn neovim_server_pid(addr: &str) -> Option<u32> {
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        tokio::process::Command::new("nvim")
            .args(["--headless", "--server", addr, "--remote-expr", "getpid()"])
            .kill_on_drop(true)
            .stdin(std::process::Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().parse().ok())
        .flatten()
}

/// Run a built-in command-palette entry (`prefix + :`). Unlike the structural
/// commands above, these may need to release the write lock mid-run, so each
/// manages its own locking and broadcasts the resulting state. Unknown ids are
/// returned as errors. The command registry the browser shows lives in `config::default_commands`.
async fn run_palette_command(
    command: &str,
    session_id: Uuid,
    state: &AppState,
) -> Result<(), String> {
    // `select-layout-<preset>` palette entries re-arrange the active window into
    // a named preset; the preset name is the part after the `select-layout-` prefix.
    if let Some(preset_name) = command.strip_prefix("select-layout-") {
        let Some(preset) = LayoutPreset::from_name(preset_name) else {
            tracing::warn!("unknown layout preset: {}", preset_name);
            return Err("Command could not be completed; check the server log".into());
        };
        let mut mgr = state.write().await;
        mgr.select_layout(session_id, preset);
        broadcast_state(&mgr);
        return Ok(());
    }

    match command {
        "clear-sessions" => {
            let mut mgr = state.write().await;
            mgr.clear_sessions().await;
        }
        "create-sessions-from-git-repos" => {
            // Resolve the base dir under the read lock, then drop it so the
            // blocking filesystem/`git` scan doesn't stall other tabs' control
            // channels. Re-acquire the write lock only to apply the result.
            let base_dir = {
                let mgr = state.read().await;
                mgr.active_pane_cwd(session_id)
            };
            let Some(base_dir) = base_dir else {
                return Err("Pane has no working directory".into());
            };
            let discovery =
                match tokio::task::spawn_blocking(move || git::discover(&base_dir)).await {
                    Ok(d) => d,
                    Err(e) => {
                        tracing::warn!("git repo discovery task failed: {}", e);
                        return Err("Command could not be completed; check the server log".into());
                    }
                };
            let mut mgr = state.write().await;
            match discovery {
                git::Discovery::InsideRepo(layout) => {
                    mgr.add_worktree_windows(session_id, layout).await;
                }
                git::Discovery::ChildRepos(layouts) => {
                    if layouts.is_empty() {
                        tracing::info!("no git repos found");
                        return Err("Command could not be completed; check the server log".into());
                    }
                    mgr.create_sessions_from_git_repos(layouts).await;
                }
            }
        }
        other => {
            tracing::warn!("unknown palette command: {}", other);
            return Err("Command could not be completed; check the server log".into());
        }
    }

    let mgr = state.read().await;
    broadcast_state(&mgr);
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub(crate) enum ClientMessage {
    Split {
        session_id: Uuid,
        pane_id: Uuid,
        direction: String,
    },
    KillPane {
        session_id: Uuid,
        pane_id: Uuid,
    },
    Navigate {
        session_id: Uuid,
        direction: String,
    },
    CreateWindow {
        session_id: Uuid,
    },
    SwitchWindow {
        session_id: Uuid,
        index: i32,
    },
    RenameWindow {
        session_id: Uuid,
        name: String,
    },
    CloseWindow {
        session_id: Uuid,
    },
    KillWindow {
        window_id: Uuid,
    },
    ZoomPane {
        session_id: Uuid,
        pane_id: Uuid,
    },
    LastWindow {
        session_id: Uuid,
    },
    LastPane {
        session_id: Uuid,
    },
    SelectPane {
        session_id: Uuid,
        pane_id: Uuid,
    },
    /// The user viewed this pane: clears its unread notification and a finished agent.
    AcknowledgePane {
        pane_id: Uuid,
    },
    /// Forgets the pane's agent state; a still-running agent is re-detected.
    ResetAgent {
        pane_id: Uuid,
    },
    /// Does nothing; its `command_result` shows the socket still works.
    Ping,
    /// This client's window gained focus, so it now shows OS notifications.
    FocusClient,
    /// The browser's system color mode, shown while `appearance` is `auto`.
    SystemColorMode {
        mode: ColorMode,
    },
    /// This tab is showing the widget, so its command should wait for the user.
    WidgetShown {
        id: Uuid,
    },
    /// The answer, or `None` to cancel.
    WidgetAnswer {
        id: Uuid,
        answer: Option<crate::widget::WidgetAnswer>,
    },
    CyclePane {
        session_id: Uuid,
        delta: i32,
    },
    SwapPane {
        session_id: Uuid,
        delta: i32,
    },
    NextLayout {
        session_id: Uuid,
    },
    CreateSession {
        name: Option<String>,
        /// Local when absent.
        #[serde(default)]
        runtime: Option<crate::session::Runtime>,
    },
    RenameSession {
        session_id: Uuid,
        name: String,
    },
    KillSession {
        id: Uuid,
    },
    ResizeSplit {
        session_id: Uuid,
        split_id: Uuid,
        ratio: f32,
    },
    /// Open a pane's text, read from the tab's emulator, over the pane in
    /// `editor`, the tab's (`pane`: a popup running `$EDITOR`).
    CapturePane {
        pane_id: Uuid,
        content: String,
        editor: Editor,
        /// The VS Code workspace to open it in, as for `vscode_open`.
        #[serde(default)]
        folder: Option<String>,
    },
    /// Exits the agent with two Ctrl-Cs, unless `agent_id` no longer runs in the pane.
    KillAgent {
        pane_id: Uuid,
        #[cfg_attr(test, ts(type = "number"))]
        agent_id: u64,
    },
    /// Also a popup's input, by its id.
    WritePaneInput {
        #[allow(dead_code)]
        session_id: Uuid,
        pane_id: Uuid,
        text: String,
    },
    /// Run a command line in a popup over the pane, in its directory.
    OpenPopup {
        pane_id: Uuid,
        command: String,
        title: Option<String>,
    },
    /// Hang up a popup's program.
    ClosePopup {
        id: Uuid,
    },
    /// Open a file (or, without `path`, just the editor) in the pane's
    /// foreground Neovim, or run `$EDITOR` when the shell is foreground.
    OpenFile {
        pane_id: Uuid,
        path: Option<String>,
        line: Option<u32>,
    },
    /// `cd` the pane's shell to `path` when it is at a prompt.
    ChangeDirectory {
        pane_id: Uuid,
        path: String,
    },
    /// Open a file in the built-in Neovim (`/ws/nvim`).
    NvimOpen {
        path: String,
        line: Option<u32>,
    },
    /// Open a file in VS Code (`/vscode/`).
    VscodeOpen {
        path: String,
        line: Option<u32>,
        /// The workspace of the window to open it in; all windows without one.
        #[serde(default)]
        folder: Option<String>,
    },
    /// Change the native editor over a pane.
    EditorView {
        pane_id: Uuid,
        op: crate::session::EditorViewOp,
    },
    /// Quit the built-in Neovim (refused with unsaved changes) or stop VS Code.
    ShutDownEditor {
        editor: Editor,
    },
    RunCommand {
        command: String,
        session_id: Uuid,
    },
    /// Create a worktree for `branch` in the pane's repo, with a window there.
    CreateWorktree {
        pane_id: Uuid,
        branch: String,
    },
    /// Remove the linked worktree the pane is in, closing its panes.
    RemoveWorktree {
        pane_id: Uuid,
    },
    /// Queue a task for agents to carry out, or save it as a draft.
    CreateTask {
        task: Box<crate::tasks::TaskRequest>,
        #[serde(default)]
        draft: bool,
        /// Tasks it waits for once started.
        #[serde(default)]
        #[cfg_attr(test, ts(as = "Option<Vec<crate::tasks::Dependency>>", optional))]
        dependencies: Vec<crate::tasks::Dependency>,
        /// The epic it joins.
        #[serde(default)]
        #[cfg_attr(test, ts(type = "number | null", optional))]
        epic: Option<crate::epics::EpicId>,
    },
    TaskAction {
        #[cfg_attr(test, ts(type = "number"))]
        id: u64,
        action: crate::tasks::TaskAction,
    },
    /// Create an epic and its docs folder.
    CreateEpic {
        epic: Box<crate::epics::control::NewEpic>,
    },
    EpicAction {
        #[cfg_attr(test, ts(type = "number"))]
        id: u64,
        action: crate::epics::control::EpicAction,
    },
    /// Create a standalone workspace and start setting it up.
    CreateWorkspace {
        workspace: Box<crate::workspaces::control::NewWorkspace>,
    },
    WorkspaceAction {
        #[cfg_attr(test, ts(type = "number"))]
        id: u64,
        action: crate::workspaces::control::WorkspaceAction,
    },
    /// Save a task profile, replacing one of the same name.
    SaveTaskProfile {
        profile: Box<crate::tasks::profiles::TaskProfile>,
    },
    DeleteTaskProfile {
        name: String,
    },
    UpdateConfig {
        update: Box<crate::config::ConfigUpdate>,
    },
    /// Write the overrides plus `update` to config.toml.
    SaveConfig {
        update: Box<crate::config::ConfigUpdate>,
    },
    ResetConfig,
}

#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ServerMessage {
    AgentTelemetry {
        panes: Vec<crate::telemetry::AgentTelemetry>,
        removed_panes: Vec<Uuid>,
        replace: bool,
    },
    CommandResult {
        request_id: Option<String>,
        error: Option<String>,
    },
    State {
        sessions: Vec<SessionSummary>,
        all_sessions: Vec<SessionSnapshot>,
        agent_panes: Vec<Uuid>,
    },
    Config {
        config: Box<ClientConfig>,
    },
    Toast {
        message: String,
        level: NotificationLevel,
        /// Stays until dismissed.
        persistent: bool,
    },
    PaneNotification {
        pane_id: Uuid,
        event: String,
        level: NotificationLevel,
        title: Option<String>,
        body: Option<String>,
        /// The client that should show an OS notification; `None` lets every client decide.
        os_client: Option<u32>,
        /// The task it is about, which a click shows.
        #[cfg_attr(test, ts(type = "number | null"))]
        task_id: Option<crate::tasks::TaskId>,
    },
    /// A notification for every client, not tied to a pane.
    Notification {
        level: NotificationLevel,
        title: String,
        body: Option<String>,
        /// The client that should show an OS notification; `None` lets every client decide.
        os_client: Option<u32>,
        /// The task it is about, which a click shows.
        #[cfg_attr(test, ts(type = "number | null"))]
        task_id: Option<crate::tasks::TaskId>,
    },
    /// Sent first on every control connection: this socket's client id.
    Client {
        id: u32,
    },
    OpenFileBrowser {
        pane_id: Uuid,
        path: String,
        mode: FileBrowserMode,
        focus_file: Option<String>,
    },
    FocusPane {
        pane_id: Uuid,
    },
    /// Put the cursor of the pane's native editor on `line` of `path`.
    EditorReveal {
        pane_id: Uuid,
        path: String,
        line: u32,
    },
    /// Show the built-in Neovim over the pane's session.
    OpenNvim {
        pane_id: Uuid,
    },
    /// Show VS Code over the pane's session. Relayed tabs, which have no VS
    /// Code, open `path` in their fallback editor unless VS Code was asked for
    /// by name (`explicit`).
    OpenVscode {
        pane_id: Uuid,
        path: Option<String>,
        line: Option<u32>,
        explicit: bool,
    },
    /// The built-in Neovim or VS Code was shut down; tabs close its surface.
    /// VS Code's last shutdown is resent on connect and lag (`replay`), and
    /// tabs that hadn't seen its `id` close the surface then.
    EditorShutDown {
        editor: Editor,
        id: Option<String>,
        replay: bool,
    },
    /// Sent on connect and on change while `--tailscale` is on.
    Tailscale {
        status: crate::tailscale::TailscaleStatus,
    },
    /// How this version compares to the latest release, `None` until
    /// fetched; sent on connect, after each fetch, and on config reload.
    Update {
        status: Option<crate::update_check::UpdateStatus>,
    },
    /// Sent on connect and on change while oodi connect is set up.
    Connect {
        status: crate::connect::status::ConnectStatus,
    },
    /// How full chats' context windows are: all on connect (`replace`),
    /// then each change.
    ChatContexts {
        contexts: Vec<crate::chat::store::PaneContext>,
        replace: bool,
    },
    /// All open pane widgets; sent on connect and on change.
    Widgets {
        widgets: Vec<crate::widget::WidgetSummary>,
    },
    /// All open popups; sent on connect and on change.
    Popups {
        popups: Vec<crate::popup::PopupSummary>,
    },
    /// The Multipass sandbox's heartbeat, while a session uses it; sent on
    /// connect and on change.
    Sandbox {
        health: Option<crate::multipass::SandboxHealth>,
    },
    /// Pull request and CI status of pane branches; sent on connect and on change.
    Forge {
        statuses: Vec<crate::forge::status::ForgeStatus>,
    },
    /// Every task; sent on connect and on change.
    Tasks {
        tasks: Vec<crate::tasks::TaskView>,
    },
    /// Every workspace; sent on connect and on change.
    Workspaces {
        workspaces: Vec<crate::workspaces::Workspace>,
    },
    /// Every epic, with its docs' token counts; sent on connect and on change.
    Epics {
        epics: Vec<crate::epics::EpicView>,
    },
    /// Every task profile; sent on connect and on change.
    TaskProfiles {
        profiles: Vec<crate::tasks::profiles::TaskProfile>,
    },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub enum FileBrowserMode {
    Files,
    Git,
    Process,
}

pub use crate::session::NotificationLevel;

#[cfg(test)]
mod tests {
    use super::*;
    use portable_pty::PtySystem;

    #[tokio::test]
    async fn opens_file_in_neovim_tui_child() {
        if std::process::Command::new("nvim")
            .arg("--version")
            .output()
            .is_err()
        {
            return;
        }
        let pair = portable_pty::NativePtySystem::default()
            .openpty(portable_pty::PtySize {
                rows: 24,
                cols: 80,
                pixel_width: 0,
                pixel_height: 0,
            })
            .unwrap();
        let mut command = portable_pty::CommandBuilder::new("nvim");
        command.arg("-u");
        command.arg("NONE");
        command.env("TERM", "xterm-256color");
        let mut tui = pair.slave.spawn_command(command).unwrap();
        // Drain output, and answer cursor queries: ConPTY waits for one at startup.
        let mut reader = pair.master.try_clone_reader().unwrap();
        let mut writer = pair.master.take_writer().unwrap();
        std::thread::spawn(move || {
            use std::io::{Read, Write};
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                if buf[..n].windows(4).any(|w| w == b"\x1b[6n") {
                    let _ = writer.write_all(b"\x1b[1;1R");
                }
            }
        });
        let tui_pid = tui.process_id().unwrap();
        let pgrp = crate::process::group(tui_pid as crate::process::Pid).unwrap();
        // A failure bound: detection waits on Neovim's server, however slow its start.
        let addr = tokio::time::timeout(std::time::Duration::from_secs(60), async {
            loop {
                for pid in foreground_neovim_pids(pgrp).await {
                    for addr in neovim_socket_paths(pid).await {
                        if neovim_server_pid(&addr).await == Some(pid) {
                            return addr;
                        }
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        })
        .await;
        let file = std::env::temp_dir().join(format!("oodi-{}' test.txt", Uuid::new_v4()));
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        let shown = match &addr {
            Ok(addr) => match remote_open_in_editor(addr, file.to_str().unwrap(), Some(3)).await {
                Ok(()) => tokio::process::Command::new("nvim")
                    .args([
                        "--headless",
                        "--server",
                        addr,
                        "--remote-expr",
                        "expand('%:p').'|'.line('.')",
                    ])
                    .output()
                    .await
                    .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
                    .map_err(|error| error.to_string()),
                Err(()) => Err("remote open failed".into()),
            },
            Err(_) => Err("no Neovim server found".into()),
        };
        let _ = tui.kill();
        let expected = format!("{}|3", std::fs::canonicalize(&file).unwrap().display());
        // An open that beats Neovim's startup is renamed to the resolved path
        // (`/private/var` on macOS) when startup shortens buffer names.
        let shown = shown.map(|shown| match shown.rsplit_once('|') {
            Some((path, line)) => match std::fs::canonicalize(path) {
                Ok(path) => format!("{}|{line}", path.display()),
                Err(_) => shown,
            },
            None => shown,
        });
        let _ = std::fs::remove_file(&file);
        assert_eq!(shown, Ok(expected));
    }

    #[test]
    #[cfg(unix)]
    fn lsof_socket_paths_only_include_local_socket_names() {
        let output = b"p123\nf4u\nn/var/folders/tmp/nvim/socket\nf5u\nn/other -> /target\nf6u\nn127.0.0.1:1234\n";
        assert_eq!(
            parse_lsof_socket_paths(output),
            vec!["/var/folders/tmp/nvim/socket"]
        );
    }

    #[test]
    fn draining_takes_broadcast_events_and_reports_lag() {
        let (tx, mut events) = tokio::sync::broadcast::channel::<String>(2);
        let mut pending = Vec::new();
        tx.send("a".into()).unwrap();
        tx.send("b".into()).unwrap();
        assert!(drain_events(&mut events, &mut pending));
        assert_eq!(pending, ["a", "b"]);
        for event in ["c", "d", "e"] {
            tx.send(event.into()).unwrap();
        }
        assert!(!drain_events(&mut events, &mut pending));
    }

    #[tokio::test]
    async fn lag_recovery_uses_current_state_then_continues_streaming() {
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut mgr = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8044,
            None,
        );
        let id = mgr.create_session(Some("before".into())).await;
        let mut events = mgr.events().subscribe();
        for _ in 0..100 {
            broadcast_state(&mgr);
        }
        mgr.rename_session(id, "latest".into()).unwrap();
        broadcast_state(&mgr);
        assert!(matches!(
            events.recv().await,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_))
        ));
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        let [config, snapshot, update, sandbox, github, popups, widgets, contexts, tasks, workspaces, epics, profiles] =
            &resynchronize(&mut events, &state).await[..]
        else {
            panic!("expected config, state, update, sandbox, github, popups, widgets, chat contexts, tasks, workspaces, epics, and task profiles");
        };
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(contexts).unwrap(),
            serde_json::json!({"type": "chat_contexts", "contexts": [], "replace": true})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(tasks).unwrap(),
            serde_json::json!({"type": "tasks", "tasks": []})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(workspaces).unwrap(),
            serde_json::json!({"type": "workspaces", "workspaces": []})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(epics).unwrap(),
            serde_json::json!({"type": "epics", "epics": []})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(profiles).unwrap(),
            serde_json::json!({"type": "task_profiles", "profiles": []})
        );
        // Sent unknown too, so tabs drop a status from before a restart.
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(update).unwrap(),
            serde_json::json!({"type": "update", "status": null})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(sandbox).unwrap(),
            serde_json::json!({"type": "sandbox", "health": null})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(popups).unwrap(),
            serde_json::json!({"type": "popups", "popups": []})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(github).unwrap(),
            serde_json::json!({"type": "forge", "statuses": []})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(widgets).unwrap()["type"],
            "widgets"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(config).unwrap()["type"],
            "config"
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(snapshot).unwrap()["sessions"][0]["name"],
            "latest"
        );
        let mgr = state.read().await;
        mgr.events().send("next".into()).unwrap();
        assert_eq!(events.recv().await.unwrap(), "next");
        assert!(validate_command(
            &ClientMessage::KillPane {
                session_id: id,
                pane_id: Uuid::new_v4()
            },
            &mgr
        )
        .is_err());
    }

    #[tokio::test]
    async fn acknowledging_a_closed_pane_succeeds_without_a_broadcast() {
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mgr = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8044,
            None,
        );
        let mut events = mgr.events().subscribe();
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        for cmd in [
            ClientMessage::AcknowledgePane {
                pane_id: Uuid::new_v4(),
            },
            ClientMessage::ResetAgent {
                pane_id: Uuid::new_v4(),
            },
        ] {
            let caller = TaskCaller::from_request(&axum::http::HeaderMap::new(), None);
            assert_eq!(handle_command(cmd, &state, caller).await, Ok(()));
        }
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn renaming_a_system_session_is_refused() {
        let (exit_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let (meta_tx, _) = tokio::sync::mpsc::unbounded_channel();
        let mut mgr = crate::session::manager::SessionManager::new(
            "/bin/sh".into(),
            crate::config::FileConfig::default(),
            exit_tx,
            meta_tx,
            8044,
            None,
        );
        let owner = crate::session::SessionOwner::Epic { id: 3 };
        mgr.open_owned_window(owner, "w".into(), None)
            .await
            .unwrap();
        let session_id = mgr.owned_session(owner).unwrap();
        let state = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        let caller = TaskCaller::from_request(&axum::http::HeaderMap::new(), None);
        let cmd = ClientMessage::RenameSession {
            session_id,
            name: "mine".into(),
        };
        let error = handle_command(cmd, &state, caller).await.unwrap_err();
        assert!(error.contains("system session"), "{error}");
        let mgr = state.read().await;
        let session = mgr.sessions.iter().find(|s| s.id == session_id).unwrap();
        assert_eq!(session.name, "Epic #3");
    }
}
