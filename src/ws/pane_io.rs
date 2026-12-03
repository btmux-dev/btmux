use axum::{
    extract::{
        ws::{Message, WebSocket},
        Path, Query, State, WebSocketUpgrade,
    },
    response::IntoResponse,
    Extension,
};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use std::sync::atomic::Ordering;
use uuid::Uuid;

use crate::pty::{validate_size, PtyHandle};
use crate::{config, AppState};

#[derive(Deserialize)]
pub struct PaneParams {
    cols: Option<u16>,
    rows: Option<u16>,
    /// Read-only mirror attach for window-grid thumbnails. A mirror subscribes to
    /// the pane's output and scrollback but never resizes the PTY and ignores all
    /// input — so it can attach alongside the real viewer without reflowing the
    /// live shell or clearing its scrollback. The PTY's size is pushed first as a
    /// `{"type":"current_size",...}` frame, then in stream order as `{"type":"size",...}`
    /// frames: replayed ones are history, those after `ready` are live.
    ///
    /// Parsed as a string (not `bool`) so `?mirror=1` works too — `serde_urlencoded`
    /// only accepts `true`/`false` for `bool`, and a parse failure would reject the
    /// whole query and fail the WebSocket upgrade. `is_truthy` treats `1`/`true` as set.
    mirror: Option<String>,
    /// On a mirror: may claim the PTY's size (the Tasks preview), still read-only.
    preview: Option<String>,
}

/// How a socket takes part in the PTY's size.
#[derive(Debug, PartialEq)]
enum Sizing {
    Viewer,
    Mirror,
    /// Not a viewer until it first claims, since the first viewer owns the size.
    Preview {
        size: Option<(u16, u16)>,
        registered: bool,
    },
}

impl Sizing {
    fn new(mirror: bool, preview: bool) -> Self {
        match (mirror, preview) {
            (false, _) => Self::Viewer,
            (true, false) => Self::Mirror,
            (true, true) => Self::Preview {
                size: None,
                registered: false,
            },
        }
    }

    fn attach(&self, pty: &mut PtyHandle, id: Uuid, cols: u16, rows: u16) {
        if *self == Self::Viewer {
            pty.attach_viewer(id, cols, rows);
        }
    }

    fn resize(&mut self, pty: &mut PtyHandle, id: Uuid, cols: u16, rows: u16) {
        match self {
            Self::Viewer => pty.resize_viewer(id, cols, rows),
            Self::Mirror => {}
            Self::Preview { size, registered } => {
                if validate_size(cols, rows).is_err() {
                    return;
                }
                *size = Some((cols, rows));
                if *registered {
                    pty.resize_viewer(id, cols, rows);
                }
            }
        }
    }

    fn claim(&mut self, pty: &mut PtyHandle, id: Uuid) {
        match self {
            Self::Viewer => pty.claim_viewer(id),
            Self::Mirror | Self::Preview { size: None, .. } => {}
            Self::Preview {
                size: Some((cols, rows)),
                registered,
            } => {
                if !*registered {
                    pty.attach_viewer(id, *cols, *rows);
                    *registered = true;
                }
                pty.claim_viewer(id);
            }
        }
    }

    fn detach(&self, pty: &mut PtyHandle, id: Uuid) {
        if let Self::Viewer
        | Self::Preview {
            registered: true, ..
        } = self
        {
            pty.detach_viewer(id);
        }
    }
}

/// Whether a query flag string means "enabled" (`1` or `true`, case-insensitive).
fn is_truthy(v: &Option<String>) -> bool {
    matches!(
        v.as_deref(),
        Some("1") | Some("true") | Some("TRUE") | Some("True")
    )
}

pub async fn handle(
    Path(pane_id): Path<Uuid>,
    Query(params): Query<PaneParams>,
    State(state): State<AppState>,
    tunneled: Option<Extension<crate::connect::Tunneled>>,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    let cols = params.cols.unwrap_or(config::DEFAULT_PTY_COLS);
    let rows = params.rows.unwrap_or(config::DEFAULT_PTY_ROWS);
    let sizing = Sizing::new(is_truthy(&params.mirror), is_truthy(&params.preview));
    // Relay bandwidth is what compression saves; locally it would only cost CPU.
    let deflater = tunneled.map(|_| crate::connect::PaneDeflater::new());

    ws.max_message_size(64 * 1024).on_upgrade(move |socket| {
        handle_socket(socket, pane_id, cols, rows, sizing, deflater, state)
    })
}

/// Serialize a size update for a mirror socket.
fn size_frame(cols: u16, rows: u16) -> String {
    format!(r#"{{"type":"size","cols":{cols},"rows":{rows}}}"#)
}

/// The PTY's size now, ahead of a mirror's replay of older sizes.
fn current_size_frame((cols, rows): (u16, u16)) -> Message {
    Message::Text(format!(r#"{{"type":"current_size","cols":{cols},"rows":{rows}}}"#).into())
}

/// Whether the terminal hides input, for a viewer that asked (`watch_input`),
/// with how many of its input frames came before the check.
fn input_mode_frame(hidden: Option<bool>, inputs: u64) -> Message {
    Message::Text(
        serde_json::json!({"type": "input_mode", "hidden": hidden, "inputs": inputs})
            .to_string()
            .into(),
    )
}

/// Tell a viewer whether its size drives the PTY.
fn owner_frame(owner: bool) -> Message {
    Message::Text(format!(r#"{{"type":"owner","owner":{owner}}}"#).into())
}

async fn handle_socket(
    socket: WebSocket,
    pane_id: Uuid,
    cols: u16,
    rows: u16,
    mut sizing: Sizing,
    mut deflater: Option<crate::connect::PaneDeflater>,
    state: AppState,
) {
    use crate::pty::replay::Output;
    let viewer_id = Uuid::new_v4();
    // Mirrors and previews never write to the PTY.
    let mirror = sizing != Sizing::Viewer;
    let sends_owner = sizing != Sizing::Mirror;
    let (mut ws_tx, mut ws_rx) = socket.split();
    let attachment = {
        let mut mgr = state.write().await;
        let attachment = mgr.find_pty_mut(pane_id).map(|pty| {
            // A preview can set a size only by claiming it.
            let spawn_size = if matches!(sizing, Sizing::Preview { .. }) {
                (config::DEFAULT_PTY_COLS, config::DEFAULT_PTY_ROWS)
            } else {
                (cols, rows)
            };
            pty.ensure_spawned(spawn_size.0, spawn_size.1)?;
            sizing.attach(pty, viewer_id, cols, rows);
            let (rx, replay) = pty.subscribe_replay();
            // After subscribing, so a later resize arrives as a live frame.
            let size = pty.size();
            Ok::<_, String>((
                pty.input_tx.clone(),
                rx,
                replay,
                pty.subscribe_owner(),
                size,
                pty.hidden_input(),
                pty.alive_probe(),
            ))
        });
        // A popup whose program can't start ends; one that started wakes its request.
        if mgr.popups.contains(pane_id) {
            match &attachment {
                Some(Err(error)) => {
                    if mgr.popups.failed(pane_id, error.clone()) {
                        crate::popup::broadcast(&mgr);
                    }
                }
                _ => mgr.popups.touch(),
            }
        }
        attachment
    };
    let (input_tx, mut output_rx, replay, mut owner_rx, size, hidden_input, alive) =
        match attachment {
            Some(Ok(attachment)) => attachment,
            failure => {
                let error = failure
                    .and_then(Result::err)
                    .unwrap_or_else(|| "Pane no longer exists".into());
                tracing::warn!(%pane_id, %error, "pane attach failed");
                let frame = Message::Text(
                    serde_json::json!({"type": "error", "message": error})
                        .to_string()
                        .into(),
                );
                let _ = tokio::time::timeout(std::time::Duration::from_secs(2), ws_tx.send(frame))
                    .await;
                return;
            }
        };
    let is_owner = |owner: &Option<Uuid>| *owner == Some(viewer_id);
    // The key overlay asks whether the terminal hides input, as of each input
    // frame and before the output of a prompt that hides it.
    let watching = std::sync::atomic::AtomicBool::new(false);
    let inputs = std::sync::atomic::AtomicU64::new(0);
    let input_checked = tokio::sync::Notify::new();
    // Any check since the last report hid input: a report covers several
    // inputs, and a password's Enter can turn echo back on.
    let checked = std::sync::Mutex::new(Some(false));
    let check = || {
        let now = hidden_input.check();
        let mut checked = checked.lock().unwrap();
        *checked = any_hidden(*checked, now);
    };
    // What a report says: the checks since the last one, and the mode now.
    let report = |now: Option<bool>| {
        let hidden = any_hidden(checked.lock().unwrap().replace(false), now);
        input_mode_frame(hidden, inputs.load(Ordering::Relaxed))
    };
    let mut mode_rx = hidden_input.subscribe();
    let keepalive = super::keepalive::Keepalive::new();
    let pong = tokio::sync::Notify::new();
    let send = async {
        let mut ping = super::keepalive::ticker();
        let mut pending = replay;
        let mut replaying = true;
        // If a preview claims before this loop starts, deliver that change
        // after the mirror's initial size frame and replay.
        let mut owner = !mirror && is_owner(&owner_rx.borrow_and_update());
        let mut first = vec![if mirror {
            current_size_frame(size)
        } else {
            owner_frame(owner)
        }];
        if deflater.is_some() {
            first.insert(
                0,
                Message::Text(crate::connect::PANE_COMPRESSION_FRAME.into()),
            );
        }
        for frame in first {
            if !send_frame(&mut ws_tx, frame).await {
                return;
            }
        }
        loop {
            // The reader publishes a change before the output it found it with.
            if mode_rx.has_changed().unwrap_or(false) {
                let hidden = *mode_rx.borrow_and_update();
                if watching.load(Ordering::Relaxed) {
                    let frame = report(hidden);
                    if !send_frame(&mut ws_tx, frame).await {
                        return;
                    }
                }
            }
            for event in coalesce(std::mem::take(&mut pending)) {
                let frame = match event {
                    Output::Data(bytes) => match deflater.as_mut() {
                        Some(deflater) => Message::Binary(deflater.frame(&bytes).into()),
                        None => Message::Binary(bytes),
                    },
                    Output::Size(cols, rows) => Message::Text(size_frame(cols, rows).into()),
                };
                if !send_frame(&mut ws_tx, frame).await {
                    return;
                }
            }
            if replaying {
                let ready = Message::Text(
                    serde_json::json!({"type": "ready", "pane_id": pane_id})
                        .to_string()
                        .into(),
                );
                if !send_frame(&mut ws_tx, ready).await {
                    return;
                }
                replaying = false;
            }
            tokio::select! {
                event = output_rx.recv() => match event {
                    Ok(event) => pending.push(event),
                    // Output is stateful: disconnect instead of silently continuing
                    // past missing bytes. The client reconnects to a fresh snapshot.
                    Err(_) => return,
                },
                _ = input_checked.notified() => {
                    let hidden = *mode_rx.borrow_and_update();
                    let frame = report(hidden);
                    if !send_frame(&mut ws_tx, frame).await {
                        return;
                    }
                }
                // A change without output, as from `stty -echo`.
                changed = mode_rx.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let hidden = *mode_rx.borrow_and_update();
                    if watching.load(Ordering::Relaxed) {
                        let frame = report(hidden);
                        if !send_frame(&mut ws_tx, frame).await {
                            return;
                        }
                    }
                }
                _ = pong.notified() => {
                    if !send_frame(&mut ws_tx, Message::Text(r#"{"type":"pong"}"#.into())).await {
                        return;
                    }
                }
                _ = ping.tick() => {
                    if keepalive.expired() || !send_frame(&mut ws_tx, super::keepalive::ping()).await {
                        return;
                    }
                }
                changed = owner_rx.changed(), if sends_owner => {
                    if changed.is_err() {
                        return;
                    }
                    let next = is_owner(&owner_rx.borrow_and_update());
                    if next != owner {
                        owner = next;
                        if !send_frame(&mut ws_tx, owner_frame(owner)).await {
                            return;
                        }
                    }
                }
            }
        }
    };
    let receive = async {
        let mut _watch = None;
        while let Some(Ok(msg)) = ws_rx.next().await {
            keepalive.seen();
            if matches!(msg, Message::Close(_)) {
                break;
            }
            if let Message::Text(text) = &msg {
                if matches!(serde_json::from_str(text), Ok(ControlMsg::Ping)) {
                    pong.notify_one();
                    continue;
                }
            }
            match msg {
                Message::Binary(data) if !mirror => {
                    // Checked around queueing it: a program can turn echo off
                    // without output, or back on as it reads the input.
                    let watched = watching.load(Ordering::Relaxed);
                    if watched {
                        check();
                    }
                    // A kept pane's program exited: nothing reads input, but
                    // it is still counted for the key overlay.
                    // A program not reading input stops this reader.
                    input_tx.note_typed(&data);
                    let result = keepalive
                        .busy(input_tx.send_wait(data.to_vec()), || pong.notify_one())
                        .await;
                    if result.is_err() && alive() {
                        break;
                    }
                    if watched {
                        check();
                    }
                    inputs.fetch_add(1, Ordering::Relaxed);
                    if watched {
                        input_checked.notify_one();
                    }
                }
                Message::Text(text) if sends_owner => {
                    // Input is binary, so other text never reaches the shell.
                    let Ok(control) = serde_json::from_str::<ControlMsg>(&text) else {
                        tracing::debug!(%pane_id, "ignored invalid pane control frame");
                        continue;
                    };
                    if let ControlMsg::WatchInput { on } = control {
                        if mirror {
                            continue;
                        }
                        watching.store(on, Ordering::Relaxed);
                        // Before checking, so the reader keeps the mode current.
                        _watch = on.then(|| hidden_input.watch());
                        if on {
                            check();
                            input_checked.notify_one();
                        }
                        continue;
                    }
                    let mut mgr = state.write().await;
                    if let Some(pty) = mgr.find_pty_mut(pane_id) {
                        match control {
                            ControlMsg::Resize { cols, rows } => {
                                sizing.resize(pty, viewer_id, cols, rows)
                            }
                            ControlMsg::Claim => sizing.claim(pty, viewer_id),
                            ControlMsg::WatchInput { .. } | ControlMsg::Ping => {}
                        }
                    }
                }
                _ => {}
            }
        }
    };
    tokio::select! { _ = send => {}, _ = receive => {} }
    if sends_owner {
        let mut mgr = state.write().await;
        if let Some(pty) = mgr.find_pty_mut(pane_id) {
            sizing.detach(pty, viewer_id);
        }
    }
}

/// Largest frame `coalesce` builds.
const MAX_FRAME: usize = 1 << 20;

/// Merges runs of output into frames of up to `MAX_FRAME`. A replay is
/// thousands of small reads, and each frame costs a message, plus a deflate
/// flush and an inflate step when relayed. Sizes stay between the bytes they
/// separate.
fn coalesce(events: Vec<crate::pty::replay::Output>) -> Vec<crate::pty::replay::Output> {
    use crate::pty::replay::Output;
    fn flush(out: &mut Vec<Output>, run: &mut Vec<axum::body::Bytes>, len: &mut usize) {
        match run.len() {
            0 => {}
            1 => out.extend(run.pop().map(Output::Data)),
            _ => {
                let mut merged = Vec::with_capacity(*len);
                for bytes in run.drain(..) {
                    merged.extend_from_slice(&bytes);
                }
                out.push(Output::Data(merged.into()));
            }
        }
        *len = 0;
    }
    let mut out = Vec::with_capacity(events.len());
    let (mut run, mut len) = (Vec::new(), 0);
    for event in events {
        match event {
            Output::Data(bytes) => {
                if len + bytes.len() > MAX_FRAME {
                    flush(&mut out, &mut run, &mut len);
                }
                len += bytes.len();
                run.push(bytes);
            }
            size => {
                flush(&mut out, &mut run, &mut len);
                out.push(size);
            }
        }
    }
    flush(&mut out, &mut run, &mut len);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pty::replay::Output;
    use axum::body::Bytes;

    fn pane() -> PtyHandle {
        let env = crate::pty::PtyEnv {
            exit_tx: tokio::sync::mpsc::unbounded_channel().0,
            meta_tx: tokio::sync::mpsc::unbounded_channel().0,
            port: 8044,
            palette: Default::default(),
            reap_gate: Default::default(),
        };
        PtyHandle::new_with_cwd("/bin/sh", Uuid::new_v4(), &env, None, 100)
    }

    #[tokio::test]
    async fn preview_sizes_the_pty_only_while_it_claims() {
        let mut pane = pane();
        let (viewer, id) = (Uuid::new_v4(), Uuid::new_v4());
        let owner = pane.subscribe_owner();
        let initial = pane.size();
        let mut preview = Sizing::new(true, true);
        // Alone, it owns nothing before it claims.
        preview.attach(&mut pane, id, 120, 40);
        preview.claim(&mut pane, id);
        preview.resize(&mut pane, id, 120, 40);
        assert_eq!(pane.size(), initial);
        assert_eq!(*owner.borrow(), None);

        Sizing::Viewer.attach(&mut pane, viewer, 60, 20);
        preview.claim(&mut pane, id);
        assert_eq!((pane.size(), *owner.borrow()), ((120, 40), Some(id)));
        preview.resize(&mut pane, id, 130, 50);
        assert_eq!(pane.size(), (130, 50));
        // The viewer's size applies once the preview goes.
        Sizing::Viewer.resize(&mut pane, viewer, 70, 25);
        assert_eq!(pane.size(), (130, 50));
        preview.detach(&mut pane, id);
        assert_eq!((pane.size(), *owner.borrow()), ((70, 25), Some(viewer)));

        // One that loses the size to a claim leaves it there.
        let mut preview = Sizing::new(true, true);
        preview.resize(&mut pane, id, 120, 40);
        preview.claim(&mut pane, id);
        Sizing::Viewer.claim(&mut pane, viewer);
        preview.resize(&mut pane, id, 140, 45);
        assert_eq!((pane.size(), *owner.borrow()), ((70, 25), Some(viewer)));
        preview.detach(&mut pane, id);
        assert_eq!((pane.size(), *owner.borrow()), ((70, 25), Some(viewer)));

        // With no other viewer, its size stays.
        Sizing::Viewer.detach(&mut pane, viewer);
        let mut preview = Sizing::new(true, true);
        preview.resize(&mut pane, id, 120, 40);
        preview.claim(&mut pane, id);
        preview.detach(&mut pane, id);
        assert_eq!((pane.size(), *owner.borrow()), ((120, 40), None));
    }

    #[tokio::test]
    async fn preview_refuses_invalid_sizes() {
        let mut pane = pane();
        let id = Uuid::new_v4();
        let owner = pane.subscribe_owner();
        let initial = pane.size();
        let mut preview = Sizing::new(true, true);
        for (cols, rows) in [(0, 24), (80, 0), (501, 24), (80, 201)] {
            preview.resize(&mut pane, id, cols, rows);
            preview.claim(&mut pane, id);
        }
        assert_eq!((pane.size(), *owner.borrow()), (initial, None));
        // An invalid size doesn't replace a valid one.
        preview.resize(&mut pane, id, 100, 30);
        preview.resize(&mut pane, id, 0, 0);
        preview.claim(&mut pane, id);
        preview.resize(&mut pane, id, 501, 30);
        assert_eq!((pane.size(), *owner.borrow()), ((100, 30), Some(id)));
    }

    #[tokio::test]
    async fn mirrors_never_size_the_pty() {
        let mut pane = pane();
        let id = Uuid::new_v4();
        let owner = pane.subscribe_owner();
        let initial = pane.size();
        let mut mirror = Sizing::new(true, false);
        mirror.attach(&mut pane, id, 100, 30);
        mirror.resize(&mut pane, id, 100, 30);
        mirror.claim(&mut pane, id);
        assert_eq!((pane.size(), *owner.borrow()), (initial, None));
        // `preview` alone changes nothing.
        assert_eq!(Sizing::new(false, true), Sizing::Viewer);
    }

    #[test]
    fn coalesce_merges_output_runs_around_sizes() {
        let data = |s: &'static [u8]| Output::Data(Bytes::from_static(s));
        let big = Bytes::from(vec![b'x'; MAX_FRAME - 1]);
        let merged = coalesce(vec![
            data(b"a"),
            data(b"b"),
            Output::Size(80, 24),
            data(b"c"),
            Output::Data(big.clone()),
            data(b"de"),
        ]);
        let shape: Vec<String> = merged
            .iter()
            .map(|event| match event {
                Output::Data(bytes) => format!("data {}", bytes.len()),
                Output::Size(cols, rows) => format!("size {cols}x{rows}"),
            })
            .collect();
        assert_eq!(
            shape,
            [
                "data 2",
                "size 80x24",
                format!("data {MAX_FRAME}").as_str(),
                "data 2"
            ]
        );
        let Output::Data(first) = &merged[0] else {
            unreachable!()
        };
        assert_eq!(&first[..], b"ab");
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ControlMsg {
    Resize {
        cols: u16,
        rows: u16,
    },
    /// User input in this viewer, or a preview being shown: make its size drive the PTY.
    Claim,
    /// Report whether the terminal hides input (`input_mode` frames).
    WatchInput {
        on: bool,
    },
    /// Answered with `pong`, so the tab knows the socket still works.
    Ping,
}

/// Hidden if either hid input, unknown if either can't tell.
fn any_hidden(a: Option<bool>, b: Option<bool>) -> Option<bool> {
    match (a, b) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

async fn send_frame(
    tx: &mut futures_util::stream::SplitSink<WebSocket, Message>,
    frame: Message,
) -> bool {
    matches!(
        tokio::time::timeout(std::time::Duration::from_secs(10), tx.send(frame)).await,
        Ok(Ok(()))
    )
}
