//! The server's copy of each pane's chat: its events (bounded as the host's
//! are), the host's socket, browsers following it, and its file under
//! `<state dir>/chats`.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use super::event::{AgentCli, ChatEvent, HostCommand, SeqEvent, ServerToHost, TurnEnd};
use super::transcript::{request_id_of, ChatState, BUDGET};
use crate::session::{AgentState, AgentStatus};

/// One event from a host; bigger ones become an error.
pub const MAX_EVENT: usize = 2 * 1024 * 1024;
/// Chat files unchanged this long are removed.
const PRUNE_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// A file grown past this is rewritten from the transcript.
const COMPACT_BYTES: u64 = 2 * BUDGET as u64;

/// The chat a pane shows, saved with the pane.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct PaneChat {
    pub id: Uuid,
    pub agent: AgentCli,
    /// The agent's own session, which `--resume` continues.
    #[serde(default)]
    pub session_id: Option<String>,
}

/// A chat as a browser first sees it.
#[derive(Serialize, Clone, Debug)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct ChatSnapshot {
    #[serde(flatten)]
    pub chat: PaneChat,
    /// A host runs the agent; otherwise the chat is read-only until resumed.
    pub live: bool,
    #[cfg_attr(test, ts(type = "number"))]
    pub last_seq: u64,
    pub state: ChatState,
    /// Events after `since`, when the request named the chat and its events
    /// still reach back that far; otherwise all.
    pub events: Vec<SeqEvent>,
    /// `events` continue from `since`.
    pub partial: bool,
}

/// The state a chat gives its pane's agent.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub state: AgentState,
    pub message: Option<String>,
    pub failure: Option<String>,
}

impl Shown {
    pub fn of(state: &ChatState) -> Self {
        if let Some(pending) = state.pending.first() {
            let message = match &pending.event {
                ChatEvent::Permission { title, .. } => Some(title.clone()),
                ChatEvent::Question { questions, .. } => {
                    questions.first().map(|q| q.question.clone())
                }
                _ => None,
            };
            return Self {
                state: AgentState::Blocked,
                message: message.map(|m| super::drivers::headline(&m)),
                failure: None,
            };
        }
        if state.running {
            return Self {
                state: AgentState::Working,
                message: None,
                failure: None,
            };
        }
        match &state.last_turn {
            Some(turn) if matches!(turn.reason, TurnEnd::Error | TurnEnd::Limit) => Self {
                state: AgentState::Done,
                message: None,
                failure: Some(
                    turn.message
                        .clone()
                        .unwrap_or_else(|| "The turn failed".into()),
                ),
            },
            Some(turn) if turn.reason == TurnEnd::Done => Self {
                state: AgentState::Done,
                message: None,
                failure: None,
            },
            _ => Self {
                state: AgentState::Idle,
                message: None,
                failure: None,
            },
        }
    }

    pub fn status(&self, agent: AgentCli) -> AgentStatus {
        AgentStatus {
            state: self.state.clone(),
            agent: Some(agent.program().into()),
            source: Some("chat".into()),
            message: self.message.clone(),
            background: None,
        }
    }
}

struct Host {
    conn: u64,
    tx: mpsc::UnboundedSender<ServerToHost>,
}

struct Chat {
    info: PaneChat,
    transcript: super::transcript::Transcript,
    host: Option<Host>,
    viewers: broadcast::Sender<Arc<str>>,
    /// Requests answered here, until the host says so.
    answered: HashSet<String>,
    /// The state last given to the pane's agent.
    shown: Option<Shown>,
    /// Prompts sent by automation not yet seen as user messages.
    automated: u64,
    /// When someone last prompted it themselves (a browser or the pane), in
    /// Unix milliseconds.
    typed_at: Option<u64>,
    saved_seq: u64,
    saved_bytes: u64,
    /// The next save rewrites the file.
    rewrite: bool,
}

impl Chat {
    fn new(info: PaneChat) -> Self {
        Self {
            info,
            transcript: super::transcript::Transcript::new(BUDGET),
            host: None,
            viewers: broadcast::channel(256).0,
            answered: HashSet::new(),
            shown: None,
            automated: 0,
            typed_at: None,
            saved_seq: 0,
            saved_bytes: 0,
            rewrite: true,
        }
    }

    fn snapshot(&self, since: Option<u64>) -> ChatSnapshot {
        let first = self.transcript.since(0).next().map(|e| e.seq);
        let partial = since.filter(|since| first.is_none_or(|first| first <= since + 1));
        ChatSnapshot {
            chat: self.info.clone(),
            live: self.host.is_some(),
            last_seq: self.transcript.last_seq(),
            state: self.transcript.state().clone(),
            events: self
                .transcript
                .since(partial.unwrap_or(0))
                .cloned()
                .collect(),
            partial: partial.is_some(),
        }
    }

    fn send_viewers(&self, message: &ChatServerMessage) {
        if self.viewers.receiver_count() > 0 {
            if let Ok(text) = serde_json::to_string(message) {
                let _ = self.viewers.send(text.into());
            }
        }
    }
}

/// Server to browser, on `/ws/chat/{pane_id}`.
#[derive(Serialize, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ChatServerMessage {
    /// The pane's chat, or none.
    Snapshot {
        chat: Option<Box<ChatSnapshot>>,
    },
    Events {
        events: Vec<SeqEvent>,
    },
    /// The host connected or went away.
    Live {
        live: bool,
    },
    /// The request was already answered, by another tab or the pane.
    RequestDone {
        request_id: String,
    },
    /// What this tab sent failed.
    Error {
        message: String,
    },
    Pong,
}

/// What a host's events changed on the pane.
#[derive(Default)]
pub struct Changes {
    pub shown: Option<Shown>,
    pub session_id: Option<Option<String>>,
}

/// A launch waiting for its `btmux agent-host` to ask for it.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Launch {
    pub agent: AgentCli,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub resume: Option<String>,
    pub chat: Option<Uuid>,
    #[serde(default)]
    pub prompt: Option<String>,
}

/// The file a chat is saved in.
pub fn chat_file(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(format!("{id}.jsonl"))
}

#[derive(Default)]
pub struct Chats {
    chats: Mutex<HashMap<Uuid, Chat>>,
    launches: Mutex<HashMap<Uuid, Launch>>,
    dir: Mutex<Option<PathBuf>>,
    next_conn: AtomicU64,
}

/// A chat file's first line.
#[derive(Serialize, Deserialize)]
struct Header {
    chat: PaneChat,
}

pub struct Save {
    path: PathBuf,
    /// The whole file, else lines to append.
    rewrite: bool,
    text: String,
}

impl Chats {
    /// Chats are saved in `dir`; files nothing changed for 30 days go.
    pub fn set_dir(&self, dir: PathBuf) {
        *self.dir.lock().unwrap() = Some(dir.clone());
        std::thread::spawn(move || prune(&dir, PRUNE_AFTER));
    }

    pub fn dir(&self) -> Option<PathBuf> {
        self.dir.lock().unwrap().clone()
    }

    pub fn live(&self, pane: Uuid) -> bool {
        self.chats
            .lock()
            .unwrap()
            .get(&pane)
            .is_some_and(|chat| chat.host.is_some())
    }

    pub fn loaded(&self, pane: Uuid, id: Uuid) -> bool {
        self.chats
            .lock()
            .unwrap()
            .get(&pane)
            .is_some_and(|chat| chat.info.id == id)
    }

    /// Keeps a chat read from its file, unless another took the pane.
    pub fn insert_loaded(&self, pane: Uuid, info: PaneChat, events: Vec<SeqEvent>) {
        let mut chats = self.chats.lock().unwrap();
        if chats.get(&pane).is_some_and(|chat| chat.info.id == info.id) {
            return;
        }
        let mut chat = Chat::new(info);
        for event in events {
            chat.transcript.push(event);
        }
        chat.saved_seq = chat.transcript.last_seq();
        chat.rewrite = false;
        chat.shown = Some(Shown::of(chat.transcript.state()));
        if let Some(old) = chats.insert(pane, chat) {
            old.send_viewers(&ChatServerMessage::Snapshot { chat: None });
        }
    }

    /// A host says hello. Returns where the server's copy ends, and the
    /// chat it replaced in the pane, if any.
    pub fn attach(
        &self,
        pane: Uuid,
        info: PaneChat,
        tx: mpsc::UnboundedSender<ServerToHost>,
    ) -> (u64, u64, Option<Uuid>) {
        let conn = self.next_conn.fetch_add(1, Ordering::Relaxed) + 1;
        let mut chats = self.chats.lock().unwrap();
        let mut replaced = None;
        if chats.get(&pane).is_some_and(|chat| chat.info.id != info.id) {
            // Dropped, so its browsers follow the new one.
            let old = chats.remove(&pane).expect("checked");
            replaced = Some(old.info.id);
        }
        let chat = chats.entry(pane).or_insert_with(|| Chat::new(info.clone()));
        chat.info.agent = info.agent;
        if info.session_id.is_some() {
            chat.info.session_id = info.session_id;
        }
        chat.host = Some(Host { conn, tx });
        // Given again in full, whatever it was.
        chat.shown = None;
        chat.send_viewers(&ChatServerMessage::Live { live: true });
        (chat.transcript.last_seq(), conn, replaced)
    }

    /// The host's socket closed. True if it was the pane's host.
    pub fn detach(&self, pane: Uuid, conn: u64) -> bool {
        let mut chats = self.chats.lock().unwrap();
        let Some(chat) = chats.get_mut(&pane) else {
            return false;
        };
        if chat.host.as_ref().is_none_or(|host| host.conn != conn) {
            return false;
        }
        chat.host = None;
        chat.answered.clear();
        chat.send_viewers(&ChatServerMessage::Live { live: false });
        true
    }

    /// Whether `conn` (or any host, for `None`) runs the pane's chat now.
    pub fn hosted_by(&self, pane: Uuid, conn: Option<u64>) -> bool {
        self.chats
            .lock()
            .unwrap()
            .get(&pane)
            .and_then(|chat| chat.host.as_ref())
            .is_some_and(|host| conn.is_none_or(|conn| host.conn == conn))
    }

    /// Takes a host's events: keeps them, passes them to browsers, and says
    /// what changed for the pane.
    pub fn host_events(&self, pane: Uuid, conn: u64, events: Vec<SeqEvent>) -> Option<Changes> {
        let mut chats = self.chats.lock().unwrap();
        let chat = chats.get_mut(&pane)?;
        if chat.host.as_ref().is_none_or(|host| host.conn != conn) {
            return None;
        }
        let mut kept = Vec::with_capacity(events.len());
        let mut changes = Changes::default();
        for mut event in events {
            if serde_json::to_string(&event.event).map_or(true, |text| text.len() > MAX_EVENT) {
                event.event = ChatEvent::Error {
                    message: "An event too big to show was left out.".into(),
                };
            }
            match &event.event {
                ChatEvent::RequestDone { request_id, .. } => {
                    chat.answered.remove(request_id);
                }
                ChatEvent::UserMessage {
                    automated: true, ..
                } => {}
                ChatEvent::UserMessage { .. } => {
                    if chat.automated > 0 {
                        chat.automated -= 1;
                    } else {
                        chat.typed_at = Some(super::event::now_millis());
                    }
                }
                ChatEvent::SessionInfo { info }
                    if info.session_id.is_some() && info.session_id != chat.info.session_id =>
                {
                    chat.info.session_id = info.session_id.clone();
                    changes.session_id = Some(info.session_id.clone());
                }
                _ => {}
            }
            if chat.transcript.push(event.clone()) {
                kept.push(event);
            }
        }
        if kept.is_empty() {
            return Some(changes);
        }
        chat.send_viewers(&ChatServerMessage::Events { events: kept });
        let shown = Shown::of(chat.transcript.state());
        if chat.shown.as_ref() != Some(&shown) {
            chat.shown = Some(shown.clone());
            changes.shown = Some(shown);
        }
        Some(changes)
    }

    /// The state the pane's agent should show now, for a host that just
    /// connected.
    pub fn shown(&self, pane: Uuid) -> Option<(AgentCli, Shown)> {
        let mut chats = self.chats.lock().unwrap();
        let chat = chats.get_mut(&pane)?;
        let shown = Shown::of(chat.transcript.state());
        chat.shown = Some(shown.clone());
        Some((chat.info.agent, shown))
    }

    /// Sends `command` to the pane's host.
    pub fn send(&self, pane: Uuid, command: HostCommand, automated: bool) -> Result<(), String> {
        let mut chats = self.chats.lock().unwrap();
        let chat = chats.get_mut(&pane).ok_or("this pane has no chat")?;
        let host = chat
            .host
            .as_ref()
            .ok_or("the chat's agent isn't running; resume it first")?;
        let prompt = matches!(command, HostCommand::Prompt { .. });
        host.tx
            .send(ServerToHost::Command { command })
            .map_err(|_| "the chat's agent isn't running")?;
        if prompt {
            if automated {
                chat.automated += 1;
            } else {
                chat.typed_at = Some(super::event::now_millis());
            }
        }
        Ok(())
    }

    /// Claims the answer to `request_id`: false if it isn't pending, or was
    /// already answered here.
    pub fn claim_answer(&self, pane: Uuid, request_id: &str) -> bool {
        let mut chats = self.chats.lock().unwrap();
        let Some(chat) = chats.get_mut(&pane) else {
            return false;
        };
        let pending = chat
            .transcript
            .state()
            .pending
            .iter()
            .any(|event| request_id_of(event).is_some_and(|id| id == request_id));
        pending && chat.answered.insert(request_id.to_string())
    }

    /// A snapshot, and the stream of what follows it.
    pub fn follow(
        &self,
        pane: Uuid,
        since: Option<(Uuid, u64)>,
    ) -> Option<(ChatSnapshot, broadcast::Receiver<Arc<str>>)> {
        let chats = self.chats.lock().unwrap();
        let chat = chats.get(&pane)?;
        let since = since
            .filter(|(id, _)| *id == chat.info.id)
            .map(|(_, seq)| seq);
        Some((chat.snapshot(since), chat.viewers.subscribe()))
    }

    pub fn snapshot(&self, pane: Uuid, since: Option<u64>) -> Option<ChatSnapshot> {
        let chats = self.chats.lock().unwrap();
        let chat = chats.get(&pane)?;
        let mut snapshot = chat.snapshot(None);
        if let Some(since) = since {
            snapshot.events.retain(|event| event.seq > since);
        }
        Some(snapshot)
    }

    pub fn info(&self, pane: Uuid) -> Option<PaneChat> {
        self.chats
            .lock()
            .unwrap()
            .get(&pane)
            .map(|chat| chat.info.clone())
    }

    /// When someone last prompted the pane's chat themselves, in Unix ms.
    pub fn last_seq(&self, pane: Uuid) -> Option<u64> {
        let chats = self.chats.lock().unwrap();
        chats.get(&pane).map(|chat| chat.transcript.last_seq())
    }

    pub fn typed_at(&self, pane: Uuid) -> Option<u64> {
        self.chats.lock().unwrap().get(&pane)?.typed_at
    }

    /// The state of the pane's chat, if loaded.
    pub fn state(&self, pane: Uuid) -> Option<ChatState> {
        self.chats
            .lock()
            .unwrap()
            .get(&pane)
            .map(|chat| chat.transcript.state().clone())
    }

    /// The host ended the chat on purpose: the pane no longer shows it.
    pub fn end(&self, pane: Uuid, conn: u64) -> Option<Uuid> {
        let mut chats = self.chats.lock().unwrap();
        if chats
            .get(&pane)
            .and_then(|chat| chat.host.as_ref())
            .is_none_or(|host| host.conn != conn)
        {
            return None;
        }
        let chat = chats.remove(&pane)?;
        chat.send_viewers(&ChatServerMessage::Snapshot { chat: None });
        Some(chat.info.id)
    }

    /// The pane closed: its chat goes, and its file unless `keep`.
    pub fn pane_closed(&self, pane: Uuid, keep: impl Fn(Uuid) -> bool) {
        self.launches.lock().unwrap().remove(&pane);
        let chat = self.chats.lock().unwrap().remove(&pane);
        if let Some(chat) = chat {
            chat.send_viewers(&ChatServerMessage::Snapshot { chat: None });
            if !keep(chat.info.id) {
                self.forget(chat.info.id);
            }
        }
    }

    /// Removes a chat's file.
    pub fn forget(&self, id: Uuid) {
        if let Some(dir) = self.dir() {
            let _ = std::fs::remove_file(chat_file(&dir, id));
        }
    }

    pub fn set_launch(&self, pane: Uuid, launch: Launch) {
        self.launches.lock().unwrap().insert(pane, launch);
    }

    pub fn take_launch(&self, pane: Uuid) -> Option<Launch> {
        self.launches.lock().unwrap().remove(&pane)
    }

    /// What to write since the last save.
    pub fn saves(&self) -> Vec<Save> {
        let Some(dir) = self.dir() else {
            return Vec::new();
        };
        let mut saves = Vec::new();
        for chat in self.chats.lock().unwrap().values_mut() {
            let last = chat.transcript.last_seq();
            let compact = chat.saved_bytes > COMPACT_BYTES;
            if last == chat.saved_seq && !compact && !(chat.rewrite && last > 0) {
                continue;
            }
            let rewrite = chat.rewrite || compact;
            let mut text = String::new();
            if rewrite {
                if let Ok(header) = serde_json::to_string(&Header {
                    chat: chat.info.clone(),
                }) {
                    text.push_str(&header);
                    text.push('\n');
                }
            }
            let from = if rewrite { 0 } else { chat.saved_seq };
            for event in chat.transcript.since(from) {
                if matches!(
                    event.event,
                    ChatEvent::AssistantDelta { .. } | ChatEvent::ThinkingDelta { .. }
                ) {
                    continue;
                }
                if let Ok(line) = serde_json::to_string(event) {
                    text.push_str(&line);
                    text.push('\n');
                }
            }
            // Deltas wait for their final text.
            chat.saved_seq = last;
            chat.saved_bytes = if rewrite {
                text.len() as u64
            } else {
                chat.saved_bytes + text.len() as u64
            };
            chat.rewrite = false;
            saves.push(Save {
                path: chat_file(&dir, chat.info.id),
                rewrite,
                text,
            });
        }
        saves
    }
}

impl Save {
    pub fn write(&self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent() {
            create_private_dir(dir)?;
        }
        if self.rewrite {
            let tmp = self.path.with_extension("tmp");
            let mut file = private_file(&tmp, true)?;
            file.write_all(self.text.as_bytes())?;
            drop(file);
            return std::fs::rename(&tmp, &self.path);
        }
        if self.text.is_empty() {
            return Ok(());
        }
        let mut file = private_file(&self.path, false)?;
        file.write_all(self.text.as_bytes())
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

fn private_file(path: &Path, truncate: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true);
    if truncate {
        options.write(true).truncate(true);
    } else {
        options.append(true);
    }
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Saves chats' new events every 2 s.
pub fn spawn_saver(state: crate::AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(2));
        loop {
            tick.tick().await;
            let saves = state.read().await.chats.saves();
            if saves.is_empty() {
                continue;
            }
            let _ = tokio::task::spawn_blocking(move || {
                for save in saves {
                    if let Err(error) = save.write() {
                        tracing::warn!("cannot save {}: {error}", save.path.display());
                    }
                }
            })
            .await;
        }
    });
}

/// Reads a saved chat: its header and events, bounded as a transcript.
pub fn load(dir: &Path, id: Uuid) -> Option<(PaneChat, Vec<SeqEvent>)> {
    let text = std::fs::read_to_string(chat_file(dir, id)).ok()?;
    let mut lines = text.lines();
    let header: Header = serde_json::from_str(lines.next()?).ok()?;
    let mut transcript = super::transcript::Transcript::new(BUDGET);
    for line in lines {
        if let Ok(event) = serde_json::from_str::<SeqEvent>(line) {
            transcript.push(event);
        }
    }
    let events = transcript.since(0).cloned().collect();
    Some((header.chat, events))
}

fn prune(dir: &Path, age: Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|elapsed| elapsed > age);
        let ours = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.ends_with(".jsonl") || name.ends_with(".tmp"));
        if old && ours {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::event::PermissionOption;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("btmux-chats-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn at(seq: u64, event: ChatEvent) -> SeqEvent {
        SeqEvent { seq, at: 0, event }
    }

    fn info() -> PaneChat {
        PaneChat {
            id: Uuid::new_v4(),
            agent: AgentCli::Claude,
            session_id: None,
        }
    }

    #[test]
    fn host_events_set_the_panes_state_on_transitions() {
        let chats = Chats::default();
        let pane = Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (last, conn, replaced) = chats.attach(pane, info(), tx);
        assert_eq!((last, replaced), (0, None));
        let shown = |events| chats.host_events(pane, conn, events).unwrap().shown;
        assert_eq!(
            shown(vec![at(1, ChatEvent::TurnStarted)]).unwrap().state,
            AgentState::Working
        );
        let permission = ChatEvent::Permission {
            request_id: "r".into(),
            title: "Run ls".into(),
            detail: None,
            tool_call_id: None,
            options: vec![PermissionOption {
                id: "allow".into(),
                label: "Allow".into(),
                kind: crate::chat::event::OptionKind::AllowOnce,
            }],
        };
        let blocked = shown(vec![at(2, permission)]).unwrap();
        assert_eq!(blocked.state, AgentState::Blocked);
        assert_eq!(blocked.message.as_deref(), Some("Run ls"));
        // Repeats change nothing; old seqs are ignored.
        assert!(shown(vec![at(2, ChatEvent::TurnStarted)]).is_none());
        // The first answer wins.
        assert!(chats.claim_answer(pane, "r"));
        assert!(!chats.claim_answer(pane, "r"));
        assert!(!chats.claim_answer(pane, "other"));
        let done = ChatEvent::RequestDone {
            request_id: "r".into(),
            outcome: None,
        };
        assert_eq!(shown(vec![at(3, done)]).unwrap().state, AgentState::Working);
        let ended = shown(vec![at(
            4,
            ChatEvent::TurnEnded {
                reason: TurnEnd::Error,
                usage: None,
                message: Some("overloaded".into()),
            },
        )])
        .unwrap();
        assert_eq!(ended.state, AgentState::Done);
        assert_eq!(ended.failure.as_deref(), Some("overloaded"));
        chats.send(pane, HostCommand::Interrupt, false).unwrap();
        assert!(matches!(
            rx.try_recv(),
            Ok(ServerToHost::Command {
                command: HostCommand::Interrupt
            })
        ));
        // Another connection's events don't count; after a detach none do.
        assert!(chats.host_events(pane, conn + 1, vec![]).is_none());
        assert!(chats.detach(pane, conn));
        assert!(chats.send(pane, HostCommand::Interrupt, false).is_err());
    }

    #[test]
    fn prompts_count_as_typed_unless_automated() {
        let chats = Chats::default();
        let pane = Uuid::new_v4();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, info(), tx);
        let prompt = || HostCommand::Prompt {
            text: "x".into(),
            images: vec![],
        };
        let message = |seq, automated| {
            at(
                seq,
                ChatEvent::UserMessage {
                    text: "x".into(),
                    images: 0,
                    queued: false,
                    automated,
                },
            )
        };
        let user = |seq| message(seq, false);
        // The launch prompt.
        chats.host_events(pane, conn, vec![message(1, true)]);
        assert_eq!(chats.typed_at(pane), None);
        chats.send(pane, prompt(), true).unwrap();
        chats.host_events(pane, conn, vec![user(2)]);
        assert_eq!(chats.typed_at(pane), None);
        // Typed in the pane.
        chats.host_events(pane, conn, vec![user(3)]);
        assert!(chats.typed_at(pane).is_some());
    }

    #[test]
    fn saves_append_finals_and_load_back() {
        let dir = TempDir::new();
        let chats = Chats::default();
        *chats.dir.lock().unwrap() = Some(dir.0.clone());
        let pane = Uuid::new_v4();
        let chat = info();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, chat.clone(), tx);
        let delta = ChatEvent::AssistantDelta {
            id: "a".into(),
            text: "he".into(),
        };
        chats.host_events(
            pane,
            conn,
            vec![at(1, ChatEvent::TurnStarted), at(2, delta)],
        );
        for save in chats.saves() {
            save.write().unwrap();
        }
        let message = ChatEvent::AssistantMessage {
            id: "a".into(),
            text: "hello".into(),
        };
        chats.host_events(pane, conn, vec![at(3, message.clone())]);
        let saves = chats.saves();
        assert!(!saves[0].rewrite);
        for save in saves {
            save.write().unwrap();
        }
        let (loaded, events) = load(dir.0.as_path(), chat.id).unwrap();
        assert_eq!(loaded, chat);
        let kinds: Vec<_> = events.iter().map(|e| (e.seq, e.event.clone())).collect();
        assert_eq!(kinds, [(1, ChatEvent::TurnStarted), (3, message)]);
        // Closing the pane removes it unless kept.
        chats.pane_closed(pane, |_| true);
        assert!(chat_file(dir.0.as_path(), chat.id).exists());
        chats.insert_loaded(pane, chat.clone(), events);
        chats.pane_closed(pane, |_| false);
        assert!(!chat_file(dir.0.as_path(), chat.id).exists());
    }

    #[test]
    fn snapshots_continue_from_since_when_they_can() {
        let chats = Chats::default();
        let pane = Uuid::new_v4();
        let chat = info();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, chat.clone(), tx);
        chats.host_events(
            pane,
            conn,
            (1..=3).map(|seq| at(seq, ChatEvent::TurnStarted)).collect(),
        );
        let (snapshot, _) = chats.follow(pane, Some((chat.id, 2))).unwrap();
        assert!(snapshot.partial && snapshot.live);
        assert_eq!(snapshot.events.len(), 1);
        let (snapshot, _) = chats.follow(pane, Some((Uuid::new_v4(), 2))).unwrap();
        assert!(!snapshot.partial);
        assert_eq!(snapshot.events.len(), 3);
    }
}
