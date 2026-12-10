//! The server's copy of each pane's chat: its events (bounded as the host's
//! are), the host's socket, browsers following it, and its file under
//! `<state dir>/chats`.

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use super::event::{
    AgentCli, Answer, ChatEvent, ContextUsage, HostCommand, SeqEvent, ServerToHost, TurnEnd,
};
use super::transcript::{request_id_of, ChatState, BUDGET};
use crate::session::{AgentState, AgentStatus};

/// Chat files unchanged this long are removed.
const PRUNE_AFTER: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// A file grown past this is rewritten from the transcript.
const COMPACT_BYTES: u64 = 2 * BUDGET as u64;
const LAUNCH_TIMEOUT: Duration = Duration::from_secs(10);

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

/// How full a pane's chat's context window is, for tabs not following the
/// chat (the Agents view's tiles).
#[derive(Serialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PaneContext {
    pub pane_id: Uuid,
    pub chat_id: Uuid,
    pub context: ContextUsage,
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
    /// The agent's background work, summed up.
    pub background: Option<String>,
}

impl Shown {
    pub fn of(state: &ChatState) -> Self {
        let background = super::event::background_summary(&state.background);
        Self {
            background: background.clone(),
            ..Self::without_background(state, background.is_some())
        }
    }

    fn without_background(state: &ChatState, background: bool) -> Self {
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
                background: None,
            };
        }
        if state.running {
            return Self {
                state: AgentState::Working,
                message: None,
                failure: None,
                background: None,
            };
        }
        // The agent may resume by itself once the work ends.
        if background {
            return Self {
                state: AgentState::Waiting,
                message: None,
                failure: None,
                background: None,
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
                background: None,
            },
            Some(turn) if turn.reason == TurnEnd::Done => Self {
                state: AgentState::Done,
                message: None,
                failure: None,
                background: None,
            },
            _ => Self {
                state: AgentState::Idle,
                message: None,
                failure: None,
                background: None,
            },
        }
    }

    pub fn status(&self, agent: AgentCli) -> AgentStatus {
        AgentStatus {
            state: self.state.clone(),
            agent: Some(agent.program().into()),
            source: Some("chat".into()),
            message: self.message.clone(),
            background: self.background.clone(),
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
    /// Changes when someone prompts the chat themselves.
    typed: u64,
    /// The context last sent to control sockets.
    sent_context: Option<ContextUsage>,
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
            typed: 0,
            sent_context: None,
            saved_seq: 0,
            saved_bytes: 0,
            rewrite: true,
        }
    }

    fn snapshot(&self, since: Option<u64>) -> ChatSnapshot {
        let first = self.transcript.since(0).next().map(|e| e.seq);
        let partial = since.filter(|since| {
            *since <= self.transcript.last_seq() && first.is_none_or(|first| first <= since + 1)
        });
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

    /// The context, if it changed since control sockets last got it.
    fn context_change(&mut self, pane: Uuid) -> Option<PaneContext> {
        let context = self.transcript.state().context;
        if context == self.sent_context {
            return None;
        }
        self.sent_context = context;
        Some(PaneContext {
            pane_id: pane,
            chat_id: self.info.id,
            context: context?,
        })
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
        /// The request's, when it named one.
        request_id: Option<String>,
    },
    Pong,
}

/// What a host's events changed on the pane.
#[derive(Default)]
pub struct Changes {
    pub shown: Option<Shown>,
    pub session_id: Option<Option<String>>,
    pub context: Option<PaneContext>,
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
    /// Directories outside the pane's the agent may work in, such as a
    /// task's epic's folder.
    #[serde(default)]
    pub add_dirs: Vec<String>,
}

/// The file a chat is saved in.
pub fn chat_file(dir: &Path, id: Uuid) -> PathBuf {
    dir.join(format!("{id}.jsonl"))
}

#[derive(Default)]
pub struct Chats {
    chats: Mutex<HashMap<Uuid, Chat>>,
    launches: Mutex<HashMap<Uuid, (Instant, Launch)>>,
    dir: Mutex<Option<PathBuf>>,
    next_conn: AtomicU64,
}

/// A chat file's first line.
#[derive(Serialize, Deserialize)]
struct Header {
    chat: PaneChat,
}

pub struct Save {
    id: Uuid,
    path: PathBuf,
    /// The whole file, else lines to append.
    rewrite: bool,
    text: String,
}

impl Chat {
    fn save(&mut self, dir: &Path, force: bool) -> Option<Save> {
        let last = self.transcript.last_seq();
        let compact = self.saved_bytes > COMPACT_BYTES;
        if !force && !compact && last == self.saved_seq && !(self.rewrite && last > 0) {
            return None;
        }
        let rewrite = force || self.rewrite || compact;
        let id = self.info.id;
        let mut text = String::new();
        if rewrite {
            if let Ok(header) = serde_json::to_string(&Header {
                chat: self.info.clone(),
            }) {
                text.push_str(&header);
                text.push('\n');
            }
        }
        let from = if rewrite { 0 } else { self.saved_seq };
        for event in self.transcript.since(from) {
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
        self.saved_seq = last;
        self.saved_bytes = if rewrite {
            text.len() as u64
        } else {
            self.saved_bytes + text.len() as u64
        };
        self.rewrite = false;
        Some(Save {
            id,
            path: chat_file(dir, id),
            rewrite,
            text,
        })
    }
}

impl Chats {
    /// Chats are saved in `dir`; files nothing changed for 30 days go,
    /// unless a pane or task still has the chat (`keep`).
    pub fn set_dir(&self, dir: PathBuf, keep: HashSet<Uuid>) {
        *self.dir.lock().unwrap() = Some(dir.clone());
        std::thread::spawn(move || prune(&dir, PRUNE_AFTER, &keep));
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
        // No host takes it up.
        chat.transcript.drop_suggestion();
        // The file may be missing or be an event-only file from an upgrade.
        // Write the header before any append.
        chat.rewrite = true;
        chat.shown = Some(Shown::of(chat.transcript.state()));
        if let Some(old) = chats.insert(pane, chat) {
            old.send_viewers(&ChatServerMessage::Snapshot { chat: None });
        }
    }

    /// A host says hello: `fresh` for one that sent no events yet, whose
    /// agent was just started. Returns where the server's copy ends, and the
    /// chat it replaced in the pane, if any.
    pub fn attach(
        &self,
        pane: Uuid,
        info: PaneChat,
        fresh: bool,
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
        // A host reconnecting (after an upgrade) keeps its agent's work.
        if fresh {
            chat.transcript.drop_background();
        }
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
        chat.transcript.drop_suggestion();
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
            if event.seq <= chat.transcript.last_seq() || event.seq > (1_u64 << 53) - 1 {
                continue;
            }
            event.event = chat.transcript.prepare(event.event);
            if let ChatEvent::SessionInfo { info } = &mut event.event {
                info.session_id = info
                    .session_id
                    .take()
                    .filter(|id| super::sockets::valid_session(id));
            }
            match &event.event {
                ChatEvent::RequestDone { request_id, .. } => {
                    chat.answered.remove(request_id);
                }
                ChatEvent::TurnEnded { .. } => chat.answered.clear(),
                ChatEvent::UserMessage {
                    automated: true, ..
                } => {}
                ChatEvent::UserMessage { .. } => {
                    chat.typed += 1;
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
        changes.context = chat.context_change(pane);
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
            .send(ServerToHost::Command { command, automated })
            .map_err(|_| "the chat's agent isn't running")?;
        if prompt && !automated {
            chat.typed += 1;
        }
        Ok(())
    }

    /// Forwards the first answer. A failed send leaves the request pending.
    pub fn answer(&self, pane: Uuid, request_id: String, answer: Answer) -> Result<bool, String> {
        let mut chats = self.chats.lock().unwrap();
        let chat = chats.get_mut(&pane).ok_or("this pane has no chat")?;
        let Some(pending) = chat
            .transcript
            .state()
            .pending
            .iter()
            .find(|event| request_id_of(event) == Some(&request_id))
        else {
            return Ok(false);
        };
        if chat.answered.contains(&request_id) {
            return Ok(false);
        }
        if let ChatEvent::Permission { options, .. } = &pending.event {
            if !options
                .iter()
                .any(|option| Some(&option.id) == answer.option_id.as_ref())
            {
                return Err("choose one of the request's permission options".into());
            }
        }
        let host = chat.host.as_ref().ok_or("the chat's agent isn't running")?;
        host.tx
            .send(ServerToHost::Command {
                command: HostCommand::Answer {
                    request_id: request_id.clone(),
                    answer,
                },
                automated: false,
            })
            .map_err(|_| "the chat's agent isn't running")?;
        chat.answered.insert(request_id);
        Ok(true)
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

    pub fn last_seq(&self, pane: Uuid) -> Option<u64> {
        let chats = self.chats.lock().unwrap();
        chats.get(&pane).map(|chat| chat.transcript.last_seq())
    }

    pub fn typed(&self, pane: Uuid) -> u64 {
        self.chats
            .lock()
            .unwrap()
            .get(&pane)
            .map_or(0, |chat| chat.typed)
    }

    /// Every loaded chat's context, for a control socket connecting.
    pub fn contexts(&self) -> Vec<PaneContext> {
        self.chats
            .lock()
            .unwrap()
            .iter()
            .filter_map(|(pane, chat)| {
                Some(PaneContext {
                    pane_id: *pane,
                    chat_id: chat.info.id,
                    context: chat.transcript.state().context?,
                })
            })
            .collect()
    }

    /// The pane's context, if it changed since control sockets last got it.
    pub fn context_change(&self, pane: Uuid) -> Option<PaneContext> {
        self.chats
            .lock()
            .unwrap()
            .get_mut(&pane)?
            .context_change(pane)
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
    pub fn end(&self, pane: Uuid, conn: u64, keep: impl Fn(Uuid) -> bool) -> bool {
        let mut chats = self.chats.lock().unwrap();
        if chats
            .get(&pane)
            .and_then(|chat| chat.host.as_ref())
            .is_none_or(|host| host.conn != conn)
        {
            return false;
        }
        let chat = chats.remove(&pane).expect("host checked above");
        drop(chats);
        self.retire(chat, keep);
        true
    }

    /// The pane closed: its chat goes, and its file unless `keep`.
    pub fn pane_closed(&self, pane: Uuid, id: Option<Uuid>, keep: impl Fn(Uuid) -> bool) {
        self.launches.lock().unwrap().remove(&pane);
        let chat = self.chats.lock().unwrap().remove(&pane);
        if let Some(chat) = chat {
            self.retire(chat, keep);
        } else if let Some(id) = id.filter(|id| !keep(*id)) {
            self.forget(id);
        }
    }

    fn retire(&self, mut chat: Chat, keep: impl Fn(Uuid) -> bool) {
        chat.send_viewers(&ChatServerMessage::Snapshot { chat: None });
        if !keep(chat.info.id) {
            self.forget(chat.info.id);
        } else if let Some(save) = self.dir().and_then(|dir| chat.save(&dir, true)) {
            if let Err(error) = save.write() {
                tracing::warn!("cannot save {}: {error}", save.path.display());
            }
        }
    }

    /// Removes a chat's file.
    pub fn forget(&self, id: Uuid) {
        if let Some(dir) = self.dir() {
            let _ = std::fs::remove_file(chat_file(&dir, id));
        }
    }

    pub fn set_launch(&self, pane: Uuid, launch: Launch) -> bool {
        let mut launches = self.launches.lock().unwrap();
        if launches
            .get(&pane)
            .is_some_and(|(when, _)| when.elapsed() < LAUNCH_TIMEOUT)
        {
            return false;
        }
        launches.insert(pane, (Instant::now(), launch));
        true
    }

    pub fn take_launch(&self, pane: Uuid) -> Option<Launch> {
        let (when, launch) = self.launches.lock().unwrap().remove(&pane)?;
        (when.elapsed() < LAUNCH_TIMEOUT).then_some(launch)
    }

    /// What to write since the last save.
    pub fn saves(&self) -> Vec<Save> {
        let Some(dir) = self.dir() else {
            return Vec::new();
        };
        self.chats
            .lock()
            .unwrap()
            .values_mut()
            .filter_map(|chat| chat.save(&dir, false))
            .collect()
    }

    fn retry_save(&self, id: Uuid) {
        if let Some(chat) = self
            .chats
            .lock()
            .unwrap()
            .values_mut()
            .find(|chat| chat.info.id == id)
        {
            chat.rewrite = true;
        }
    }

    pub fn save_all(&self) {
        for save in self.saves() {
            if let Err(error) = save.write() {
                tracing::warn!("cannot save {}: {error}", save.path.display());
                self.retry_save(save.id);
            }
        }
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
            // On disk before it replaces the file, which a crash would empty.
            file.sync_all()?;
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
            let state = state.clone();
            let _ = tokio::task::spawn_blocking(move || {
                // Pane removal holds the write lock. A save cannot recreate
                // a file after removal or overwrite a closing task's final save.
                state.blocking_read().chats.save_all();
            })
            .await;
        }
    });
}

/// Reads a saved chat: its header and events, bounded as a transcript.
pub fn load(dir: &Path, expected: &PaneChat) -> Option<(PaneChat, Vec<SeqEvent>)> {
    // Lossy, so a line cut short in a character loses only itself.
    let bytes = std::fs::read(chat_file(dir, expected.id)).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines().peekable();
    let chat = match serde_json::from_str::<Header>(lines.peek()?) {
        Ok(header) if header.chat.id == expected.id && header.chat.agent == expected.agent => {
            lines.next();
            header.chat
        }
        Ok(_) => return None,
        Err(_) => expected.clone(),
    };
    let mut transcript = super::transcript::Transcript::new(BUDGET);
    for line in lines {
        if let Ok(event) = serde_json::from_str::<SeqEvent>(line) {
            transcript.push(event);
        }
    }
    let events = transcript.since(0).cloned().collect();
    Some((chat, events))
}

fn prune(dir: &Path, age: Duration, keep: &HashSet<Uuid>) {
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
        let name = entry.file_name();
        let name = name.to_str().unwrap_or_default();
        let kept = name
            .strip_suffix(".jsonl")
            .and_then(|id| Uuid::parse_str(id).ok())
            .is_some_and(|id| keep.contains(&id));
        let ours = !kept && (name.ends_with(".jsonl") || name.ends_with(".tmp"));
        if old && ours {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::event::{PermissionOption, ResetKind};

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
        let (last, conn, replaced) = chats.attach(pane, info(), true, tx);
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
        assert!(chats.answer(pane, "r".into(), Answer::default()).is_err());
        let answer = || Answer {
            option_id: Some("allow".into()),
            ..Answer::default()
        };
        assert!(chats.answer(pane, "r".into(), answer()).unwrap());
        assert!(!chats.answer(pane, "r".into(), answer()).unwrap());
        assert!(!chats.answer(pane, "other".into(), answer()).unwrap());
        assert!(matches!(
            rx.try_recv(),
            Ok(ServerToHost::Command {
                command: HostCommand::Answer { .. },
                ..
            })
        ));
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
                command: HostCommand::Interrupt,
                ..
            })
        ));
        // Another connection's events don't count; after a detach none do.
        assert!(chats.host_events(pane, conn + 1, vec![]).is_none());
        assert!(chats.detach(pane, conn));
        assert!(chats.send(pane, HostCommand::Interrupt, false).is_err());
    }

    #[test]
    fn background_work_waits_until_a_new_host_starts() {
        use crate::chat::event::{BackgroundKind, BackgroundTask};
        let chats = Chats::default();
        let pane = Uuid::new_v4();
        let chat = info();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, chat.clone(), true, tx);
        let shell = |id: &str| BackgroundTask {
            id: id.into(),
            kind: BackgroundKind::Shell,
            description: "make".into(),
        };
        let done = ChatEvent::TurnEnded {
            reason: TurnEnd::Done,
            usage: None,
            message: None,
        };
        let events = vec![
            at(1, ChatEvent::TurnStarted),
            at(
                2,
                ChatEvent::Background {
                    tasks: vec![shell("a"), shell("b")],
                },
            ),
            at(3, done),
        ];
        let shown = chats
            .host_events(pane, conn, events)
            .unwrap()
            .shown
            .unwrap();
        assert_eq!(shown.state, AgentState::Waiting);
        let status = shown.status(AgentCli::Claude);
        assert_eq!(status.background.as_deref(), Some("2 shells"));
        // The same host back after an upgrade still runs it.
        assert!(chats.detach(pane, conn));
        let (tx, _rx) = mpsc::unbounded_channel();
        chats.attach(pane, chat.clone(), false, tx);
        assert_eq!(chats.shown(pane).unwrap().1.state, AgentState::Waiting);
        // A new host (a resumed chat) runs a new agent.
        let (tx, _rx) = mpsc::unbounded_channel();
        chats.attach(pane, chat, true, tx);
        let (_, shown) = chats.shown(pane).unwrap();
        assert_eq!((shown.state, shown.background), (AgentState::Done, None));
        assert!(chats.state(pane).unwrap().background.is_empty());
    }

    #[test]
    fn context_changes_reach_control_sockets_once() {
        let chats = Chats::default();
        let pane = Uuid::new_v4();
        let (tx, _rx) = mpsc::unbounded_channel();
        let chat = info();
        let (_, conn, _) = chats.attach(pane, chat.clone(), true, tx);
        let context = |seq, used| {
            let event = ChatEvent::Context {
                used,
                size: Some(1_000),
            };
            chats
                .host_events(pane, conn, vec![at(seq, event)])
                .unwrap()
                .context
        };
        let sent = context(1, 100).unwrap();
        assert_eq!((sent.pane_id, sent.chat_id), (pane, chat.id));
        assert_eq!(sent.context.used, 100);
        // Other events and an unchanged context send nothing.
        assert!(chats
            .host_events(pane, conn, vec![at(2, ChatEvent::TurnStarted)])
            .unwrap()
            .context
            .is_none());
        assert!(context(3, 100).is_none());
        assert_eq!(context(4, 200).unwrap().context.used, 200);
        assert!(chats.context_change(pane).is_none());
        // A connecting socket gets the latest.
        let all = chats.contexts();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].context.used, 200);
        // A chat read from its file is sent once loaded.
        let loaded = Uuid::new_v4();
        let event = ChatEvent::Context {
            used: 7,
            size: None,
        };
        chats.insert_loaded(loaded, info(), vec![at(1, event)]);
        assert_eq!(chats.context_change(loaded).unwrap().context.used, 7);
        assert!(chats.context_change(loaded).is_none());
    }

    #[test]
    fn prompts_count_as_typed_unless_automated() {
        let chats = Chats::default();
        let pane = Uuid::new_v4();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, info(), true, tx);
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
        assert_eq!(chats.typed(pane), 0);
        chats.send(pane, prompt(), true).unwrap();
        chats.host_events(pane, conn, vec![message(2, true)]);
        assert_eq!(chats.typed(pane), 0);
        // Typed in the pane.
        chats.host_events(pane, conn, vec![user(3)]);
        assert_eq!(chats.typed(pane), 1);
        // Explicit messages are counted as soon as they're submitted.
        chats.send(pane, prompt(), false).unwrap();
        assert_eq!(chats.typed(pane), 2);
    }

    #[test]
    fn pruning_keeps_chats_panes_and_tasks_have() {
        let dir = TempDir::new();
        let (kept, old) = (Uuid::new_v4(), Uuid::new_v4());
        for id in [kept, old] {
            std::fs::write(chat_file(dir.0.as_path(), id), "{}\n").unwrap();
        }
        prune(&dir.0, Duration::ZERO, &HashSet::from([kept]));
        assert!(chat_file(dir.0.as_path(), kept).exists());
        assert!(!chat_file(dir.0.as_path(), old).exists());
    }

    #[test]
    fn saves_append_finals_and_load_back() {
        let dir = TempDir::new();
        let chats = Chats::default();
        *chats.dir.lock().unwrap() = Some(dir.0.clone());
        let pane = Uuid::new_v4();
        let chat = info();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, chat.clone(), true, tx);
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
        let (loaded, events) = load(dir.0.as_path(), &chat).unwrap();
        assert_eq!(loaded, chat);
        let kinds: Vec<_> = events.iter().map(|e| (e.seq, e.event.clone())).collect();
        assert_eq!(kinds, [(1, ChatEvent::TurnStarted), (3, message.clone())]);
        // An append cut short in a character costs only its own line.
        let path = chat_file(dir.0.as_path(), chat.id);
        let whole = std::fs::read(&path).unwrap();
        let mut torn = whole.clone();
        torn.extend_from_slice(b"{\"seq\":4,\"text\":\"\xe2\x80");
        std::fs::write(&path, &torn).unwrap();
        assert_eq!(load(dir.0.as_path(), &chat).unwrap().1.len(), 2);
        std::fs::write(&path, &whole).unwrap();
        // Closing the pane removes it unless kept.
        chats.host_events(
            pane,
            conn,
            vec![at(
                4,
                ChatEvent::Error {
                    message: "last event".into(),
                },
            )],
        );
        chats.pane_closed(pane, Some(chat.id), |_| true);
        assert!(chat_file(dir.0.as_path(), chat.id).exists());
        assert_eq!(load(&dir.0, &chat).unwrap().1.last().unwrap().seq, 4);
        chats.insert_loaded(pane, chat.clone(), events);
        chats.pane_closed(pane, Some(chat.id), |_| false);
        assert!(!chat_file(dir.0.as_path(), chat.id).exists());
    }

    #[test]
    fn replay_into_a_missing_file_writes_the_header() {
        let dir = TempDir::new();
        let chats = Chats::default();
        *chats.dir.lock().unwrap() = Some(dir.0.clone());
        let pane = Uuid::new_v4();
        let chat = info();
        chats.insert_loaded(pane, chat.clone(), vec![]);
        let (tx, _) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, chat.clone(), true, tx);
        let event = at(1, ChatEvent::TurnStarted);
        chats.host_events(pane, conn, vec![event.clone()]);
        chats.save_all();
        let file = chat_file(&dir.0, chat.id);
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(
            serde_json::from_str::<Header>(text.lines().next().unwrap())
                .unwrap()
                .chat,
            chat
        );
        // Recover existing files written by an upgrade before the first save.
        std::fs::write(file, text.split_once('\n').unwrap().1).unwrap();
        assert_eq!(load(&dir.0, &chat).unwrap().1, [event]);
    }

    #[test]
    fn snapshots_continue_from_since_when_they_can() {
        let chats = Chats::default();
        let pane = Uuid::new_v4();
        let chat = info();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, chat.clone(), true, tx);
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

    #[test]
    fn context_resets_are_saved_and_replayed() {
        let dir = TempDir::new();
        let chats = Chats::default();
        *chats.dir.lock().unwrap() = Some(dir.0.clone());
        let pane = Uuid::new_v4();
        let chat = info();
        let (tx, _rx) = mpsc::unbounded_channel();
        let (_, conn, _) = chats.attach(pane, chat.clone(), true, tx);
        let reset = at(
            1,
            ChatEvent::ContextReset {
                kind: ResetKind::Cleared,
                trigger: Some("clear".into()),
            },
        );
        let json = serde_json::to_value(&reset).unwrap();
        assert_eq!(
            (&json["type"], &json["kind"], &json["trigger"]),
            (&"context_reset".into(), &"cleared".into(), &"clear".into())
        );
        chats.host_events(pane, conn, vec![reset.clone()]);
        chats.save_all();
        assert_eq!(load(&dir.0, &chat).unwrap().1, std::slice::from_ref(&reset));
        let (snapshot, _) = chats.follow(pane, None).unwrap();
        assert_eq!(snapshot.events, [reset]);
    }
}
