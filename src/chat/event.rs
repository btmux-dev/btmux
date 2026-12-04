//! The normalized, ACP-shaped events every agent driver produces, and the
//! messages between `btmux agent-host`, the server, and browsers.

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
        /// Sent while a turn ran: queued, or steering it (Codex).
        #[serde(default)]
        queued: bool,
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
    },
    Interrupt,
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
    Stop,
    ContinueInTui,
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
        /// `[chat]` settings, which flags given to the host override.
        #[serde(default)]
        settings: Option<HostSettings>,
    },
    Command {
        command: HostCommand,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
pub struct HostSettings {
    pub permissions: crate::chat::drivers::Permissions,
    /// The agent's `[chat] *-args`.
    #[serde(default)]
    pub extra_args: Vec<String>,
}

impl ChatEvent {
    /// Text bytes, which the transcript budget counts.
    pub fn weight(&self) -> usize {
        match self {
            Self::UserMessage { text, .. }
            | Self::AssistantDelta { text, .. }
            | Self::AssistantMessage { text, .. }
            | Self::ThinkingDelta { text, .. }
            | Self::Thinking { text, .. } => text.len() + 32,
            Self::ToolCall {
                title,
                input,
                edits,
                ..
            } => title.len() + input.to_string().len() + edits_weight(edits) + 64,
            Self::ToolUpdate { output, edits, .. } => {
                output.as_ref().map_or(0, String::len) + edits_weight(edits) + 64
            }
            Self::Plan { entries } => entries.iter().map(|e| e.content.len() + 16).sum(),
            Self::Permission { title, detail, .. } => {
                title.len() + detail.as_ref().map_or(0, String::len) + 128
            }
            Self::Question { questions, .. } => questions
                .iter()
                .map(|q| {
                    q.question.len() + q.options.iter().map(|o| o.label.len() + 32).sum::<usize>()
                })
                .sum(),
            Self::SessionInfo { info } => {
                info.commands
                    .iter()
                    .map(|c| c.name.len() + c.description.as_ref().map_or(0, String::len))
                    .sum::<usize>()
                    + 128
            }
            Self::Error { message } => message.len() + 32,
            Self::RequestDone { .. } | Self::TurnStarted | Self::TurnEnded { .. } => 64,
        }
    }
}

fn edits_weight(edits: &[FileEdit]) -> usize {
    edits
        .iter()
        .map(|e| {
            e.path.len()
                + e.old_text.as_ref().map_or(0, String::len)
                + e.new_text.as_ref().map_or(0, String::len)
                + e.diff.as_ref().map_or(0, String::len)
        })
        .sum()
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
