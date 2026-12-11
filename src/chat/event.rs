//! The normalized, ACP-shaped events every agent driver produces, and the
//! messages between `oodi agent-host`, the server, and browsers.

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use crate::tasks::AgentCli;

/// What a tool call does, as ACP names it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum ToolKind {
    Read,
    Edit,
    Execute,
    Search,
    Fetch,
    #[default]
    Other,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum ToolStatus {
    #[default]
    Pending,
    Running,
    Completed,
    Failed,
}

impl ToolStatus {
    pub fn ended(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }
}

/// A file a tool call touches, with the line it is about.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Location {
    pub path: String,
    #[serde(default)]
    pub line: Option<u32>,
}

/// One file's change: its text before and after, or a unified diff.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct FileEdit {
    pub path: String,
    /// None for a new file.
    #[serde(default)]
    pub old_text: Option<String>,
    #[serde(default)]
    pub new_text: Option<String>,
    /// When the agent reports a patch instead of texts.
    #[serde(default)]
    pub diff: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum PlanStatus {
    Pending,
    InProgress,
    Completed,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct PlanEntry {
    pub content: String,
    pub status: PlanStatus,
}

/// What a choice on a permission card does, as ACP names it.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum OptionKind {
    AllowOnce,
    AllowAlways,
    RejectOnce,
    RejectAlways,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct PermissionOption {
    pub id: String,
    pub label: String,
    pub kind: OptionKind,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct QuestionOption {
    pub label: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Question {
    /// What the answer is keyed by.
    pub id: String,
    #[serde(default)]
    pub header: Option<String>,
    pub question: String,
    #[serde(default)]
    pub options: Vec<QuestionOption>,
    #[serde(default)]
    pub multi_select: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum TurnEnd {
    Done,
    Interrupted,
    Error,
    /// A turn, token, or usage limit stopped it.
    Limit,
    /// Stopped for a message sent with `Delivery::Now`, which the next
    /// turn answers.
    Superseded,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Default)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct TurnUsage {
    #[serde(default)]
    #[cfg_attr(test, ts(type = "number | null"))]
    pub input_tokens: Option<u64>,
    #[serde(default)]
    #[cfg_attr(test, ts(type = "number | null"))]
    pub output_tokens: Option<u64>,
    #[serde(default)]
    #[cfg_attr(test, ts(type = "number | null"))]
    pub cached_tokens: Option<u64>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
}

/// How full the agent's context window is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct ContextUsage {
    /// Tokens in context as of the last request.
    #[cfg_attr(test, ts(type = "number"))]
    pub used: u64,
    /// The window's size, when known.
    #[serde(default)]
    #[cfg_attr(test, ts(type = "number | null"))]
    pub size: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct ModeInfo {
    pub id: String,
    pub name: String,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct SlashCommand {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

/// How an agent's context was reset.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum ResetKind {
    /// Emptied (Claude's `/clear`).
    Cleared,
    /// Replaced with a summary.
    Compacted,
}

/// What a piece of background work is.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum BackgroundKind {
    Shell,
    /// A command whose output lines each resume the agent (Claude's Monitor).
    Monitor,
    /// A subagent.
    Agent,
    Other,
}

impl BackgroundKind {
    fn noun(self, count: usize) -> &'static str {
        match (self, count) {
            (Self::Shell, 1) => "shell",
            (Self::Shell, _) => "shells",
            (Self::Monitor, 1) => "monitor",
            (Self::Monitor, _) => "monitors",
            (Self::Agent, 1) => "agent",
            (Self::Agent, _) => "agents",
            (Self::Other, 1) => "task",
            (Self::Other, _) => "tasks",
        }
    }
}

/// Work the agent started that runs past its turn. Claude Code and Grok
/// Build resume once it ends (or, for a monitor, on each event); Codex
/// doesn't.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct BackgroundTask {
    pub id: String,
    pub kind: BackgroundKind,
    #[serde(default)]
    pub description: String,
}

/// Counts by kind, as Claude Code's footer shows them: "2 shells, 1 monitor".
pub fn background_summary(tasks: &[BackgroundTask]) -> Option<String> {
    let parts: Vec<String> = [
        BackgroundKind::Shell,
        BackgroundKind::Monitor,
        BackgroundKind::Agent,
        BackgroundKind::Other,
    ]
    .into_iter()
    .filter_map(|kind| {
        let count = tasks.iter().filter(|task| task.kind == kind).count();
        (count > 0).then(|| format!("{count} {}", kind.noun(count)))
    })
    .collect();
    (!parts.is_empty()).then(|| parts.join(", "))
}

/// What the agent says about its session, whole each time.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct SessionInfo {
    #[serde(default)]
    pub session_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub modes: Vec<ModeInfo>,
    /// The reasoning effort, when the agent says.
    #[serde(default)]
    pub effort: Option<String>,
    /// The efforts the model takes, when the agent says (empty: none).
    #[serde(default)]
    pub efforts: Option<Vec<String>>,
    #[serde(default)]
    pub commands: Vec<SlashCommand>,
}

/// One thing that happened in a chat.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum ChatEvent {
    UserMessage {
        text: String,
        /// Images sent with it; their data stays with the agent.
        #[serde(default)]
        images: u32,
        /// Sent while a turn ran: queued, or steering it (Claude, Codex).
        #[serde(default)]
        queued: bool,
        /// Sent while a turn ran, stopping it to be answered at once.
        #[serde(default)]
        now: bool,
        /// Not typed: the prompt the chat was started with.
        #[serde(default)]
        automated: bool,
    },
    /// Assistant text as it streams; `AssistantMessage` with the same id ends it.
    AssistantDelta {
        id: String,
        text: String,
    },
    AssistantMessage {
        id: String,
        text: String,
    },
    ThinkingDelta {
        id: String,
        text: String,
    },
    Thinking {
        id: String,
        text: String,
    },
    ToolCall {
        id: String,
        kind: ToolKind,
        title: String,
        #[serde(default)]
        #[cfg_attr(test, ts(type = "unknown"))]
        #[cfg_attr(test, schema(value_type = Object))]
        input: Value,
        #[serde(default)]
        locations: Vec<Location>,
        #[serde(default)]
        edits: Vec<FileEdit>,
    },
    /// Changes to a tool call; `status` completed or failed ends it.
    ToolUpdate {
        id: String,
        status: ToolStatus,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        output: Option<String>,
        #[serde(default)]
        edits: Vec<FileEdit>,
    },
    Plan {
        entries: Vec<PlanEntry>,
    },
    Permission {
        request_id: String,
        title: String,
        #[serde(default)]
        detail: Option<String>,
        #[serde(default)]
        tool_call_id: Option<String>,
        options: Vec<PermissionOption>,
    },
    Question {
        request_id: String,
        questions: Vec<Question>,
    },
    /// A permission or question was answered, here or elsewhere, or withdrawn.
    RequestDone {
        request_id: String,
        #[serde(default)]
        outcome: Option<String>,
    },
    TurnStarted,
    TurnEnded {
        reason: TurnEnd,
        #[serde(default)]
        usage: Option<TurnUsage>,
        #[serde(default)]
        message: Option<String>,
    },
    SessionInfo {
        info: SessionInfo,
    },
    /// How full the context window is; sent when it changes.
    Context {
        #[cfg_attr(test, ts(type = "number"))]
        used: u64,
        #[serde(default)]
        #[cfg_attr(test, ts(type = "number | null"))]
        size: Option<u64>,
    },
    /// The agent's context was reset: it no longer sees earlier events.
    ContextReset {
        kind: ResetKind,
        /// What started it, as the agent says (Claude: `clear`, `manual`, `auto`).
        #[serde(default)]
        trigger: Option<String>,
    },
    /// The agent's background work, whole each time it changes. Between
    /// turns, work in it means the agent is waiting, not done.
    Background {
        tasks: Vec<BackgroundTask>,
    },
    /// The agent's guess at the user's next prompt, replacing the last.
    /// User messages, turn starts, and context resets clear it.
    PromptSuggestion {
        text: String,
    },
    Error {
        message: String,
    },
}

/// An event with its place in the chat.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct SeqEvent {
    #[cfg_attr(test, ts(type = "number"))]
    pub seq: u64,
    /// Unix milliseconds.
    #[cfg_attr(test, ts(type = "number"))]
    pub at: u64,
    #[serde(flatten)]
    pub event: ChatEvent,
}

impl SeqEvent {
    pub(super) fn weight(&self) -> usize {
        serde_json::to_vec(self).map_or(0, |bytes| bytes.len())
    }
}

/// Keep any single event small enough for replay and browser snapshots.
pub(super) fn bound_event(event: ChatEvent) -> ChatEvent {
    const MAX_EVENT: usize = 2 * 1024 * 1024;
    const MAX_REQUEST: usize = 64 * 1024;
    let limit = if matches!(
        event,
        ChatEvent::Permission { .. } | ChatEvent::Question { .. }
    ) {
        MAX_REQUEST
    } else {
        MAX_EVENT
    };
    if serde_json::to_vec(&event).is_ok_and(|bytes| bytes.len() <= limit) {
        event
    } else {
        ChatEvent::Error {
            message: "An event too big to show was left out.".into(),
        }
    }
}

/// An image sent with a prompt.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct ChatImage {
    pub mime: String,
    /// Base64.
    pub data: String,
}

/// What a permission or question gets back.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq, Default)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Answer {
    /// The chosen permission option.
    #[serde(default)]
    pub option_id: Option<String>,
    /// A denial's message, or free text for a single question.
    #[serde(default)]
    pub text: Option<String>,
    /// Answers keyed by question id.
    #[serde(default)]
    pub answers: std::collections::BTreeMap<String, String>,
}

/// What the server asks of a host.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum HostCommand {
    Prompt {
        text: String,
        #[serde(default)]
        images: Vec<ChatImage>,
        /// What a prompt sent during a turn does to it.
        #[serde(default)]
        delivery: Delivery,
    },
    Interrupt,
    /// Ends the running turn, if any, and drops queued prompts, as when a
    /// task that borrowed the agent ends.
    Halt,
    Answer {
        request_id: String,
        #[serde(flatten)]
        answer: Answer,
    },
    SetModel {
        model: String,
    },
    SetMode {
        mode: String,
    },
    SetEffort {
        effort: String,
    },
    Stop,
    ContinueInTui,
}

/// What a prompt sent while a turn runs does. With no turn running, both
/// start one.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Delivery {
    /// Reaches the agent at its next tool boundary (Claude, Codex), else
    /// waits for the turn to end (ACP).
    #[default]
    Steer,
    /// Stops the turn; the agent answers it at once.
    Now,
}

impl HostCommand {
    /// A prompt without images, steering a running turn.
    pub fn prompt(text: impl Into<String>) -> Self {
        Self::Prompt {
            text: text.into(),
            images: Vec::new(),
            delivery: Delivery::Steer,
        }
    }
}

/// Host to server.
#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HostMessage {
    Hello {
        chat_id: uuid::Uuid,
        agent: AgentCli,
        #[serde(default)]
        session_id: Option<String>,
        last_seq: u64,
    },
    Events {
        events: Vec<SeqEvent>,
    },
    /// The agent ended; the host exits.
    Bye {
        #[serde(default)]
        tui: bool,
    },
}

/// Server to host.
#[derive(Serialize, Deserialize, Debug)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerToHost {
    /// The last event the server holds; the host sends those after it.
    Welcome {
        last_seq: u64,
        #[serde(default)]
        interrupted: bool,
        /// `[chat]` settings, which flags given to the host override.
        #[serde(default)]
        settings: Option<HostSettings>,
    },
    Command {
        command: HostCommand,
        #[serde(default)]
        automated: bool,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct HostSettings {
    pub permissions: crate::chat::drivers::Permissions,
    /// The agent's `[chat] *-args`.
    #[serde(default)]
    pub extra_args: Vec<String>,
    /// `[chat] prompt-suggestions`.
    #[serde(default = "yes")]
    pub prompt_suggestions: bool,
}

fn yes() -> bool {
    true
}

impl Default for HostSettings {
    fn default() -> Self {
        Self {
            permissions: Default::default(),
            extra_args: Vec::new(),
            prompt_suggestions: true,
        }
    }
}

/// Cuts `text` to at most `max` bytes at a character boundary, saying so.
pub fn truncate(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n… (truncated)");
}

pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}
