use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant};

use uuid::Uuid;

use super::detection::{Detection, DetectionInput, Detector};
use super::{AgentState, AgentStatus};
use crate::pty::program_status::{self, Kind, Summary};
use crate::pty::screen::ScreenSnapshot;

pub const UNVERIFIED_AGENT_TTL: Duration = Duration::from_secs(12 * 60 * 60);
const MAX_RETIRED: usize = 8;
const MAX_PARKED: usize = 4;

/// Numbers each agent instance a lifecycle tracks.
static NEXT_INCARNATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_incarnation() -> u64 {
    NEXT_INCARNATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Unknown and idle look alike to clients, so moving between them keeps an age.
fn same_age(a: &AgentState, b: &AgentState) -> bool {
    a == b
        || matches!(
            (a, b),
            (AgentState::Idle, AgentState::Unknown) | (AgentState::Unknown, AgentState::Idle)
        )
}

/// Wall-clock seconds, which clients compare with their own clocks.
fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

/// Names a tool call across its permission and completion hooks.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ToolCall {
    pub id: Option<String>,
    /// For hooks without an id (Claude Code's PermissionRequest).
    pub input: Option<ToolInput>,
}

impl ToolCall {
    /// Whether `later` is this call: by id when both have one, else by input.
    pub fn matches(&self, later: &ToolCall) -> bool {
        match (&self.id, &later.id) {
            (Some(id), Some(later)) => id == later,
            _ => self
                .input
                .as_ref()
                .zip(later.input.as_ref())
                .is_some_and(|(input, later)| input.covered_by(later)),
        }
    }
}

/// A tool name and a hash of each top-level input field.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolInput {
    name: String,
    fields: Vec<u64>,
}

impl ToolInput {
    pub fn new(name: String, input: &serde_json::Value) -> Self {
        use std::hash::{Hash, Hasher};
        let hash = |key: &str, value: &serde_json::Value| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (key, value.to_string()).hash(&mut hasher);
            hasher.finish()
        };
        let mut fields: Vec<u64> = match input {
            serde_json::Value::Object(map) => map.iter().map(|(k, v)| hash(k, v)).collect(),
            other => vec![hash("", other)],
        };
        fields.sort_unstable();
        fields.dedup();
        Self { name, fields }
    }

    /// Whether `later` has every field of this input. Approval can add fields
    /// (AskUserQuestion's answers) before the completion hook.
    fn covered_by(&self, later: &ToolInput) -> bool {
        self.name == later.name
            && self
                .fields
                .iter()
                .all(|field| later.fields.binary_search(field).is_ok())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AgentProcess {
    pub pid: u32,
    pub start_time: u64,
}

pub struct PaneProcess {
    pub pid: u32,
    pub parent: Option<u32>,
    pub start_time: u64,
    pub name: String,
    pub command: Vec<String>,
    pub process_group: Option<u32>,
}

pub fn detect_pane_agents(
    processes: &[PaneProcess],
    pane_shells: &[(Uuid, u32, Option<u32>)],
) -> Vec<(Uuid, AgentProcess, String)> {
    let parents: HashMap<_, _> = processes.iter().map(|p| (p.pid, p.parent)).collect();
    let shells: HashMap<_, _> = pane_shells
        .iter()
        .map(|(pane, pid, foreground)| (*pid, (*pane, *foreground)))
        .collect();
    let mut found = HashMap::new();
    for process in processes {
        let Some(agent) = agent_name(process) else {
            continue;
        };
        let mut current = Some(process.pid);
        for _ in 0..64 {
            let Some(pid) = current else { break };
            if let Some((pane_id, foreground)) = shells.get(&pid) {
                let identity = AgentProcess {
                    pid: process.pid,
                    start_time: process.start_time,
                };
                let in_foreground =
                    process.process_group.is_some() && process.process_group == *foreground;
                let entry = found
                    .entry(*pane_id)
                    .or_insert_with(|| (identity, agent.to_string(), in_foreground));
                if (in_foreground && !entry.2)
                    || (in_foreground == entry.2
                        && (identity.start_time, identity.pid) < (entry.0.start_time, entry.0.pid))
                {
                    *entry = (identity, agent.to_string(), in_foreground);
                }
                break;
            }
            current = parents.get(&pid).copied().flatten();
        }
    }
    found
        .into_iter()
        .map(|(pane_id, (process, name, _))| (pane_id, process, name))
        .collect()
}

/// `grok` subcommands, from `grok --help`.
const GROK_COMMANDS: &[&str] = &[
    "about",
    "agent",
    "agent-host",
    "ah",
    "automations",
    "bedrock",
    "clone",
    "cloud",
    "completions",
    "doctor",
    "du",
    "disk-usage",
    "env",
    "export",
    "generate-rule",
    "rule",
    "help",
    "inspect",
    "leader",
    "login",
    "logout",
    "mcp",
    "memory",
    "models",
    "persist",
    "plugin",
    "sessions",
    "setup",
    "team",
    "trace",
    "update",
    "usage",
    "version",
    "v",
    "whoami",
    "worker",
    "worktree",
    "wrap",
];

/// `grok` options before a subcommand that take a value, from `grok --help`.
const GROK_VALUE_OPTIONS: &[&str] = &[
    "--add-dir",
    "--agent",
    "--agents",
    "--allow",
    "--allowedTools",
    "--allowed-tools",
    "--cwd",
    "--debug-file",
    "--deny",
    "--disallowedTools",
    "--disallowed-tools",
    "--effort",
    "--json-schema",
    "--leader-socket",
    "-m",
    "--model",
    "--max-turns",
    "--output-format",
    "--permission-mode",
    "--reasoning-effort",
    "--ref",
    "--rules",
    "-s",
    "--session-id",
    "--sandbox",
    "--system-prompt",
    "--system-prompt-file",
    "--system-prompt-override",
    "--tools",
    "--worktree-ref",
];

/// Options whose value is optional: they take the next argument unless it
/// is an option.
const GROK_OPTIONAL_VALUE_OPTIONS: &[&str] = &["-r", "--resume", "-w", "--worktree"];

/// Whether `grok ARGS` runs the TUI: neither a subcommand, found after any
/// options, nor a headless run. After `--`, a word is a prompt.
fn grok_is_tui(args: &[String]) -> bool {
    let mut args = args.iter().map(String::as_str).peekable();
    while let Some(arg) = args.next() {
        let name = arg.split_once('=').map_or(arg, |(name, _)| name);
        if matches!(name, "-p" | "--single" | "--prompt-file" | "--prompt-json") {
            return false;
        }
        if arg == "--" {
            return true;
        }
        if !arg.starts_with('-') {
            return !GROK_COMMANDS.contains(&arg);
        }
        if arg.contains('=') {
            continue;
        }
        let takes_next = GROK_VALUE_OPTIONS.contains(&arg)
            || (GROK_OPTIONAL_VALUE_OPTIONS.contains(&arg)
                && args.peek().is_some_and(|next| !next.starts_with('-')));
        if takes_next {
            args.next();
        }
    }
    true
}

pub fn agent_name(process: &PaneProcess) -> Option<&'static str> {
    let executable = process
        .command
        .first()
        .map(String::as_str)
        .unwrap_or(&process.name);
    let basename = |path: &str| {
        Path::new(path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string()
    };
    let name = basename(executable);
    let (name, args) = if matches!(name.as_str(), "node" | "nodejs" | "bun") {
        let script = process.command.get(1)?;
        let script_name = basename(script);
        let agent = match script_name.as_str() {
            "codex" | "codex.js" => "codex",
            "claude" | "claude.js" => "claude",
            "gemini" | "gemini.js" => "gemini",
            "cli.js" | "index.js" if script.contains("/@anthropic-ai/claude-code/") => "claude",
            "cli.js" | "index.js" if script.contains("/@google/gemini-cli/") => "gemini",
            "cli.js" | "index.js" if script.contains("/@openai/codex/") => "codex",
            _ => return None,
        };
        (agent.to_string(), &process.command[2..])
    } else {
        (name, process.command.get(1..).unwrap_or_default())
    };
    match name.as_str() {
        "codex"
            if !args.first().is_some_and(|arg| {
                matches!(
                    arg.as_str(),
                    "app-server" | "mcp-server" | "completion" | "exec" | "e" | "review"
                )
            }) =>
        {
            Some("codex")
        }
        "claude"
            if !args
                .iter()
                .any(|arg| matches!(arg.as_str(), "--print" | "-p" | "mcp")) =>
        {
            Some("claude")
        }
        "opencode"
            if !args.first().is_some_and(|arg| {
                matches!(
                    arg.as_str(),
                    "run" | "serve" | "web" | "acp" | "mcp" | "models" | "auth" | "upgrade"
                )
            }) =>
        {
            Some("opencode")
        }
        "agy"
            if !args
                .iter()
                .any(|arg| matches!(arg.as_str(), "--print" | "--prompt" | "-p")) =>
        {
            Some("agy")
        }
        "gemini"
            if !args
                .iter()
                .any(|arg| matches!(arg.as_str(), "--prompt" | "-p")) =>
        {
            Some("gemini")
        }
        // Grok Build's TUI; its subcommands and headless runs aren't agents
        // in the pane (chats run `grok agent stdio`).
        "grok" if grok_is_tui(args) => Some("grok"),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AgentEvent {
    SessionStart,
    SessionEnd,
    TurnStart,
    PermissionRequest,
    ToolFinished,
    TurnFinished,
    Interrupt,
}

pub struct AgentReport {
    pub event: AgentEvent,
    pub session_id: Option<String>,
    pub turn_id: Option<String>,
    /// The tool call a permission or completion belongs to.
    pub tool: Option<ToolCall>,
    pub process: Option<AgentProcess>,
    /// The reporting process's ancestors.
    pub ancestors: Vec<AgentProcess>,
    pub agent: Option<String>,
    pub source: Option<String>,
    pub message: Option<String>,
    /// What a turn that ended on an error failed with.
    pub failure: Option<String>,
}

/// Evidence that set the current status. Later variants win conflicts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Authority {
    /// Process presence only; activity unknown.
    Process,
    /// Screen manifest rules.
    Screen,
    /// Structured lifecycle reports from the agent.
    Hook,
    /// OSC 7501 records the program writes with its output, which hooks
    /// reported over HTTP can trail.
    Program,
    /// `POST /agent-status`; screen detection never overrides it.
    Explicit,
    /// The pane's `btmux agent-host`, which runs the agent and sees every
    /// turn and request; nothing else changes its state.
    Host,
}

/// Screen-only flicker guard for working/blocked -> idle/unknown.
const SCREEN_SETTLE: Duration = Duration::from_millis(700);
/// How long positive screen evidence must contradict a hook before winning.
const HOOK_OVERRIDE_SETTLE: Duration = Duration::from_millis(1500);

pub struct AgentLifecycle {
    pub status: AgentStatus,
    authority: Authority,
    session_id: Option<String>,
    turn_id: Option<String>,
    turn_complete: bool,
    blocked_tool: Option<ToolCall>,
    /// The state hooks last announced, whatever owns the state.
    hook_state: Option<AgentState>,
    hook_failure: Option<String>,
    program_failure: Option<String>,
    host_failure: Option<String>,
    /// Changes whenever another agent instance takes over this lifecycle.
    incarnation: u64,
    /// When this instance entered its state, in Unix seconds.
    pub(super) since: u64,
    /// A state and its age from before an upgrade, taken if this agent's
    /// first known state matches it.
    handed: Option<(AgentState, u64)>,
    /// Identity reported by hooks (may be a wrapper's child).
    process: Option<AgentProcess>,
    /// Identity selected by the process scan; also keys the manifest.
    observed: Option<AgentProcess>,
    observed_name: Option<String>,
    named_by_report: bool,
    /// The name came from OSC 7501 records, which process and hook names outrank.
    named_by_program: bool,
    /// The program left the foreground while its records set the state;
    /// they set it again when it returns.
    program_suspended: bool,
    last_seen: Instant,
    ended: bool,
    ended_process: Option<AgentProcess>,
    retired_sessions: Vec<String>,
    /// Finished or replaced turns of this session.
    retired_turns: Vec<String>,
    /// Other live agents in the pane, outside the foreground.
    parked: Vec<AgentLifecycle>,
    pub detection: Option<Detection>,
    screen_revision: Option<u64>,
    signal_floor: u64,
    screen_floor: Option<u64>,
    pending_screen: Option<(AgentState, Instant)>,
    /// When the shown background work first went missing.
    background_gone: Option<Instant>,
    /// When the evidence for waiting first held.
    waiting_from: Option<Instant>,
    /// When the agent was first shown waiting, in Unix seconds.
    waiting_since: Option<u64>,
    /// When the screen alone stopped showing waiting.
    waiting_gone: Option<Instant>,
}

impl AgentLifecycle {
    pub fn detected(process: AgentProcess, name: String, now: Instant) -> Self {
        let mut lifecycle = Self::new(
            AgentStatus {
                state: AgentState::Unknown,
                agent: Some(name.clone()),
                source: Some("process".to_string()),
                message: None,
                background: None,
            },
            Authority::Process,
            now,
        );
        lifecycle.observed = Some(process);
        lifecycle.observed_name = Some(name);
        lifecycle
    }

    /// Keeps the observed agent of an active `previous` lifecycle, so its
    /// background work stays shown.
    pub fn explicit(mut status: AgentStatus, previous: Option<&Self>, now: Instant) -> Self {
        // A repeated report keeps the state's age, or one still handed off.
        let same = previous.filter(|previous| {
            !previous.ended
                && same_age(&previous.status.state, &status.state)
                && previous.status.agent == status.agent
        });
        let previous = previous.filter(|previous| previous.scans_screen());
        status.background = previous.and_then(|previous| previous.status.background.clone());
        let mut lifecycle = Self::new(status, Authority::Explicit, now);
        if let Some(same) = same {
            lifecycle.since = same.since;
            lifecycle.handed = same.handed.clone();
            lifecycle.settle_handed();
        }
        if let Some(previous) = previous {
            lifecycle.observed = previous.observed;
            lifecycle.observed_name = previous.observed_name.clone();
            lifecycle.signal_floor = previous.signal_floor;
            // The screen didn't change, so neither does waiting on it.
            lifecycle.detection = previous.detection.clone();
            lifecycle.screen_floor = previous.screen_floor;
            lifecycle.waiting_from = previous.waiting_from;
            lifecycle.waiting_since = previous.waiting_since;
            lifecycle.waiting_gone = previous.waiting_gone;
            lifecycle.settle_waiting(now);
        }
        lifecycle
    }

    /// A chat's state, from its host. `previous` keeps its age when the state
    /// didn't change.
    pub fn host(
        status: AgentStatus,
        failure: Option<String>,
        previous: Option<&Self>,
        now: Instant,
    ) -> Self {
        // The host reports background work itself.
        let background = status.background.clone();
        let mut lifecycle = Self::explicit(status, previous, now);
        lifecycle.status.background = background;
        if let Some(previous) = previous.filter(|p| p.authority == Authority::Host && !p.ended) {
            lifecycle.incarnation = previous.incarnation;
        }
        lifecycle.authority = Authority::Host;
        lifecycle.host_failure = failure;
        lifecycle
    }

    /// Explicit reports and hosts own the state outright.
    fn asserted(&self) -> bool {
        matches!(self.authority, Authority::Explicit | Authority::Host)
    }

    /// A program known only by its OSC 7501 records.
    pub fn program(summary: &Summary, now: Instant) -> Self {
        let (state, message) = program_state(summary);
        let failure = program_failure(summary);
        let mut lifecycle = Self::new(
            AgentStatus {
                state,
                agent: summary.app.clone(),
                source: Some(PROGRAM_SOURCE.into()),
                message,
                background: None,
            },
            Authority::Program,
            now,
        );
        lifecycle.named_by_program = true;
        lifecycle.program_failure = failure;
        lifecycle
    }

    pub fn reported(now: Instant) -> Self {
        Self::new(
            AgentStatus {
                state: AgentState::Idle,
                ..AgentStatus::default()
            },
            Authority::Hook,
            now,
        )
    }

    fn new(status: AgentStatus, authority: Authority, now: Instant) -> Self {
        Self {
            status,
            authority,
            session_id: None,
            turn_id: None,
            turn_complete: false,
            blocked_tool: None,
            hook_state: None,
            hook_failure: None,
            program_failure: None,
            host_failure: None,
            incarnation: next_incarnation(),
            since: unix_now(),
            handed: None,
            process: None,
            observed: None,
            observed_name: None,
            named_by_report: false,
            named_by_program: false,
            program_suspended: false,
            last_seen: now,
            ended: false,
            ended_process: None,
            retired_sessions: Vec::new(),
            retired_turns: Vec::new(),
            parked: Vec::new(),
            detection: None,
            screen_revision: None,
            signal_floor: 0,
            screen_floor: None,
            pending_screen: None,
            background_gone: None,
            waiting_from: None,
            waiting_since: None,
            waiting_gone: None,
        }
    }

    pub fn observe_process(
        &mut self,
        process: AgentProcess,
        name: &str,
        revision: u64,
        now: Instant,
        alive: impl Fn(AgentProcess) -> bool,
    ) -> bool {
        // Hooks may report a wrapper's child; only the scan's own choice
        // identifies a replacement.
        // The host's agent is its child; it stays the same chat.
        if self.authority == Authority::Host && !self.ended {
            self.observed = Some(process);
            self.observed_name = Some(name.to_string());
            return false;
        }
        let replaced = self.ended || self.observed.is_some_and(|current| current != process);
        if replaced {
            let mut previous = std::mem::replace(self, Self::detected(process, name.into(), now));
            let mut parked = std::mem::take(&mut previous.parked);
            let mut retired = std::mem::take(&mut previous.retired_sessions);
            parked.retain(|agent| agent.observed.is_some_and(&alive));
            // A live agent that left the foreground (e.g. suspended) keeps its
            // hook session until it returns.
            if !previous.ended && previous.observed.is_some_and(&alive) {
                parked.push(previous);
            } else if let Some(session) = previous.session_id {
                retired.push(session);
            }
            if let Some(index) = parked
                .iter()
                .position(|agent| agent.observed == Some(process))
            {
                *self = parked.remove(index);
            }
            parked.drain(..parked.len().saturating_sub(MAX_PARKED));
            retired.drain(..retired.len().saturating_sub(MAX_RETIRED));
            self.parked = parked;
            self.retired_sessions = retired;
            self.suppress_old_screen(revision);
            return true;
        }
        self.observed = Some(process);
        self.observed_name = Some(name.to_string());
        self.named_by_program = false;
        // A reported name outranks the process-derived one.
        if self.named_by_report || self.status.agent.as_deref() == Some(name) {
            return false;
        }
        self.status.agent = Some(name.to_string());
        true
    }

    pub fn process(&self) -> Option<AgentProcess> {
        self.observed.or(self.process)
    }

    pub fn observed_process(&self) -> Option<AgentProcess> {
        self.observed
    }

    /// The manifest that reads this agent's screen, if any does.
    pub fn screen_manifest(&self) -> Option<&str> {
        self.observed_name
            .as_deref()
            .filter(|_| self.reads_screen())
    }

    /// Starts a new age when the state changes.
    pub fn set_state(&mut self, state: AgentState) {
        if !same_age(&self.status.state, &state) {
            self.since = unix_now();
        }
        // Working again, or asking: the failure is past.
        if matches!(state, AgentState::Working | AgentState::Blocked) {
            self.hook_failure = None;
            self.program_failure = None;
        }
        // Whatever source moved on from what hooks announced, it's past.
        if self.status.state != state {
            let keeps = match self.hook_state {
                Some(AgentState::Blocked) => state == AgentState::Blocked,
                Some(AgentState::Done | AgentState::Idle) => {
                    matches!(state, AgentState::Done | AgentState::Idle)
                }
                _ => true,
            };
            if !keeps {
                self.hook_state = None;
                self.blocked_tool = None;
            }
        }
        self.status.state = state;
        self.settle_handed();
    }

    /// Takes the age an upgrade handed off for the pane, if its state matches.
    pub fn hand_off(&mut self, state: AgentState, since: u64) {
        self.handed = Some((state, since));
        self.settle_handed();
    }

    /// Agents found again by scanning are unknown until their state shows.
    fn settle_handed(&mut self) {
        let Some((state, since)) = &self.handed else {
            return;
        };
        // Left to `settle_waiting`, unless reported outright (a chat's host).
        if *state == AgentState::Waiting && self.status.state != AgentState::Waiting {
            return;
        }
        if same_age(state, &self.status.state) {
            self.since = *since;
            self.handed = None;
        } else if self.status.state != AgentState::Unknown {
            self.handed = None;
        }
    }

    /// The status clients see: the lifecycle's own, or waiting.
    pub fn shown(&self) -> AgentStatus {
        let mut status = self.status.clone();
        if self.waiting_since.is_some() {
            status.state = AgentState::Waiting;
        }
        status
    }

    /// When the shown state began, in Unix seconds.
    pub fn shown_since(&self) -> u64 {
        self.waiting_since.unwrap_or(self.since)
    }

    /// The last screen, newer than any turn start, shows the idle prompt and
    /// background work.
    fn waiting_evidence(&self) -> bool {
        self.screen_floor.is_none()
            && self.status.background.is_some()
            && self
                .detection
                .as_ref()
                .is_some_and(|detection| detection.visible_idle)
    }

    /// Working or idle with that evidence: the agent resumes by itself once
    /// the work ends. Claude Code reports these turns as working over OSC
    /// 7501, and its Stop hook as done.
    fn waits(&self) -> bool {
        matches!(self.status.state, AgentState::Working | AgentState::Idle)
            && self.waiting_evidence()
    }

    /// The result was seen. Waiting evidence shown with it predates this, so
    /// it waits at once rather than passing through idle.
    pub fn acknowledge(&mut self) {
        self.set_state(AgentState::Idle);
        self.status.message = None;
        if self.waits() && self.waiting_since.is_none() {
            self.waiting_since = Some(unix_now());
        }
    }

    /// Shows waiting once its evidence held for `SCREEN_SETTLE`, as screen
    /// transitions to idle do, and stops once a screen alone has stopped
    /// showing it for as long, since a redraw can catch it half drawn.
    /// Leaving it starts a new age.
    fn settle_waiting(&mut self, now: Instant) {
        if !self.waits() {
            self.waiting_from = None;
            let redraw = self.waiting_since.is_some()
                && matches!(self.status.state, AgentState::Working | AgentState::Idle)
                && self.screen_floor.is_none()
                && self.detection.is_some();
            if redraw && now.duration_since(*self.waiting_gone.get_or_insert(now)) < SCREEN_SETTLE {
                return;
            }
            self.waiting_gone = None;
            if self.waiting_since.take().is_some() {
                self.since = unix_now();
            }
            if matches!(self.handed, Some((AgentState::Waiting, _)))
                && self.detection.is_some()
                && self.status.state != AgentState::Unknown
            {
                self.handed = None;
            }
            return;
        }
        self.waiting_gone = None;
        let from = *self.waiting_from.get_or_insert(now);
        if self.waiting_since.is_none() && now.duration_since(from) >= SCREEN_SETTLE {
            self.waiting_since = Some(match self.handed.take() {
                Some((AgentState::Waiting, since)) => since,
                handed => {
                    self.handed = handed;
                    unix_now()
                }
            });
        }
    }

    /// The state the last hook announced and its blocked tool, while the
    /// agent still shows that state, from whatever source.
    pub fn hook_state(&self) -> Option<(AgentState, Option<ToolCall>)> {
        let announced = self.hook_state.clone()?;
        let shown = match announced {
            // Records may not have caught up with the hook yet.
            AgentState::Blocked => {
                matches!(self.status.state, AgentState::Blocked | AgentState::Working)
            }
            AgentState::Done | AgentState::Idle => {
                matches!(self.status.state, AgentState::Done | AgentState::Idle)
            }
            _ => false,
        };
        shown.then(|| (announced, self.blocked_tool.clone()))
    }

    /// What the agent's last turn failed with, while it is done or idle.
    pub fn failure(&self) -> Option<&str> {
        if matches!(self.status.state, AgentState::Done | AgentState::Idle) {
            self.host_failure
                .as_deref()
                .or(self.program_failure.as_deref())
                .or(self.hook_failure.as_deref())
        } else {
            None
        }
    }

    /// Stays the same while one agent instance runs, though its reported
    /// process may change from a hook's child to the scanned wrapper.
    pub fn incarnation(&self) -> u64 {
        self.incarnation
    }

    pub fn authority(&self) -> Authority {
        self.authority
    }

    /// Background work is read from the screen whatever owns the state.
    fn scans_screen(&self) -> bool {
        !self.ended && self.observed.is_some()
    }

    fn reads_screen(&self) -> bool {
        self.scans_screen() && !self.asserted()
    }

    /// Whether a screen at `revision` could change this lifecycle. A host's
    /// pane shows its rendering of a chat, not the agent's screen.
    pub fn wants_screen(&self, revision: u64) -> bool {
        self.scans_screen()
            && self.authority != Authority::Host
            && !self.screen_floor.is_some_and(|floor| revision <= floor)
            && (self.screen_revision != Some(revision)
                || self.pending_screen.is_some()
                || self.background_gone.is_some()
                || (self.waiting_from.is_some() && self.waiting_since.is_none())
                || self.waiting_gone.is_some())
    }

    /// A suspended or background agent's activity is unknown, and the screen
    /// belongs to another program. Not a host's agent: it runs outside the
    /// foreground group as the host's child, and the host reports its state.
    pub fn observe_background(&mut self, revision: u64) -> bool {
        if !self.scans_screen() || self.authority == Authority::Host {
            return false;
        }
        self.screen_revision = None;
        self.pending_screen = None;
        self.background_gone = None;
        self.signal_floor = revision;
        self.screen_floor = Some(revision);
        self.detection = None;
        let previous = self.shown();
        self.status.background = None;
        self.waiting_from = None;
        self.waiting_gone = None;
        if self.waiting_since.take().is_some() {
            self.since = unix_now();
        }
        self.program_suspended |= self.authority == Authority::Program;
        if !self.asserted() {
            self.set_state(AgentState::Unknown);
            self.status.source = Some("process".into());
            self.status.message = None;
            self.authority = Authority::Process;
        }
        self.shown() != previous
    }

    pub fn scan_screen(
        &mut self,
        detector: &Detector,
        screen: &ScreenSnapshot,
        now: Instant,
    ) -> bool {
        if !self.wants_screen(screen.revision) {
            return false;
        }
        self.screen_floor = None;
        self.screen_revision = Some(screen.revision);
        let Some(mut detection) = self.detect(detector, screen) else {
            return false;
        };
        detection.screen_revision = screen.revision;
        let previous = self.shown();
        if !detection.skip_state_update {
            self.observe_background_work(detection.background.clone(), now);
        }
        let verdict = self.screen_verdict(&detection);
        self.detection = Some(detection);
        if let Some((state, settle)) = verdict {
            self.take_screen_verdict(state, settle, now);
        } else {
            self.pending_screen = None;
        }
        self.settle_waiting(now);
        self.shown() != previous
    }

    fn take_screen_verdict(&mut self, state: AgentState, settle: Option<Duration>, now: Instant) {
        if let Some(settle) = settle {
            let started = match &self.pending_screen {
                Some((pending, started)) if *pending == state => *started,
                _ => {
                    self.pending_screen = Some((state, now));
                    return;
                }
            };
            if now.duration_since(started) < settle {
                return;
            }
        }
        self.pending_screen = None;
        self.set_state(state);
        self.status.source = Some("screen".into());
        self.status.message = None;
        self.authority = Authority::Screen;
    }

    /// Shows new background work at once; clears it only once it stays gone,
    /// since a redraw can catch the footer half drawn.
    fn observe_background_work(&mut self, background: Option<String>, now: Instant) {
        if background.is_some() || self.status.background.is_none() {
            self.background_gone = None;
            self.status.background = background;
            return;
        }
        let gone = *self.background_gone.get_or_insert(now);
        if now.duration_since(gone) >= SCREEN_SETTLE {
            self.background_gone = None;
            self.status.background = None;
        }
    }

    /// Detects `screen`, ignoring OSC signals a prior program left.
    pub fn detect(&self, detector: &Detector, screen: &ScreenSnapshot) -> Option<Detection> {
        let name = self
            .observed_name
            .as_deref()
            .filter(|_| self.scans_screen())?;
        detector.detect(
            name,
            DetectionInput {
                screen: &screen.text,
                osc_title: if screen.title_revision > self.signal_floor {
                    &screen.title
                } else {
                    ""
                },
                osc_progress: if screen.progress_revision > self.signal_floor {
                    &screen.progress
                } else {
                    ""
                },
            },
        )
    }

    /// The state a detection may impose, and how long it must persist first.
    /// Unmatched or unknown screens never override other evidence, and
    /// agreeing screens leave the reporter's source and message intact.
    fn screen_verdict(&self, detection: &Detection) -> Option<(AgentState, Option<Duration>)> {
        let current = &self.status.state;
        if detection.skip_state_update || detection.state == *current {
            return None;
        }
        // Idle screens do not acknowledge an unread completion.
        if *current == AgentState::Done && detection.state == AgentState::Idle {
            return None;
        }
        let positive = detection.rule.is_some() && detection.state != AgentState::Unknown;
        match self.authority {
            Authority::Explicit | Authority::Host | Authority::Program => None,
            Authority::Hook => {
                positive.then(|| (detection.state.clone(), Some(HOOK_OVERRIDE_SETTLE)))
            }
            Authority::Process if !positive => None,
            Authority::Process | Authority::Screen => {
                let settle = (matches!(current, AgentState::Working | AgentState::Blocked)
                    && matches!(detection.state, AgentState::Idle | AgentState::Unknown))
                .then_some(SCREEN_SETTLE);
                Some((detection.state.clone(), settle))
            }
        }
    }

    /// Takes the state the pane's OSC 7501 records now report. Without
    /// records, other evidence decides again.
    pub fn observe_program(&mut self, summary: Option<&Summary>, now: Instant) -> bool {
        if self.asserted() || self.program_suspended {
            return false;
        }
        let previous = self.shown();
        match summary {
            Some(summary) => {
                let (state, message) = program_state(summary);
                // Idle does not acknowledge an unread completion.
                if !(previous.state == AgentState::Done && state == AgentState::Idle) {
                    self.set_state(state);
                    self.status.message = message;
                    self.program_failure = program_failure(summary);
                }
                self.status.source = Some(PROGRAM_SOURCE.into());
                if self.status.agent.is_none() || self.named_by_program {
                    self.status.agent = summary.app.clone();
                    self.named_by_program = true;
                }
                self.authority = Authority::Program;
                self.pending_screen = None;
                self.last_seen = now;
            }
            None if self.authority == Authority::Program => {
                self.set_state(AgentState::Unknown);
                self.status.message = None;
                self.program_failure = None;
                self.status.source = self.observed.is_some().then(|| "process".into());
                self.authority = Authority::Process;
                self.invalidate_screen();
            }
            None => {}
        }
        self.settle_waiting(now);
        self.shown() != previous
    }

    pub fn program_suspended(&self) -> bool {
        self.program_suspended
    }

    /// Back in the foreground: the records' current `summary` applies again.
    pub fn resume_program(&mut self, summary: Option<&Summary>, now: Instant) -> bool {
        std::mem::take(&mut self.program_suspended) && self.observe_program(summary, now)
    }

    /// Ignores screen and OSC evidence produced before `revision`.
    pub fn suppress_old_screen(&mut self, revision: u64) {
        self.screen_floor = Some(revision);
        self.suppress_old_signals(revision);
    }

    /// Ignores OSC titles and progress produced before `revision`; a fresh
    /// agent repaints its screen but may leave a prior program's title.
    pub fn suppress_old_signals(&mut self, revision: u64) {
        self.signal_floor = revision;
        self.screen_revision = None;
        self.pending_screen = None;
    }

    pub fn ended_process(&self) -> Option<AgentProcess> {
        self.ended_process
    }

    pub fn invalidate_screen(&mut self) {
        self.screen_revision = None;
    }

    pub fn has_observed_process(&self) -> bool {
        self.observed.is_some() && !self.ended
    }

    /// Active only through hook reports, quiet for `grace`. Its reported PID
    /// may be a long-lived server that outlives the agent, so liveness alone
    /// cannot end it. OSC 7501 records end by their own lifetimes, such as a
    /// result kept until acknowledged; idle ones are left to the prompt.
    pub fn is_unobserved_for(&self, now: Instant, grace: Duration) -> bool {
        self.is_active()
            && self.observed.is_none()
            && !self.asserted()
            && !(self.authority == Authority::Program && self.status.state != AgentState::Idle)
            && now.duration_since(self.last_seen) >= grace
    }

    pub fn is_stale(&self, now: Instant, process_alive: impl Fn(AgentProcess) -> bool) -> bool {
        if self.ended {
            return now.duration_since(self.last_seen) >= UNVERIFIED_AGENT_TTL;
        }
        // Its host ends it.
        if self.authority == Authority::Host {
            return false;
        }
        match self.observed.or(self.process) {
            Some(process) => !process_alive(process),
            None => now.duration_since(self.last_seen) >= UNVERIFIED_AGENT_TTL,
        }
    }

    /// Returns None for a report belonging to an older session or turn.
    /// Otherwise returns whether the visible status changed.
    /// Accepted reports that assert a state ignore screens before `revision`.
    pub fn apply(&mut self, report: AgentReport, revision: u64, now: Instant) -> Option<bool> {
        // A chat's agent still runs its hooks; its host knows better.
        if self.authority == Authority::Host && !self.ended {
            return Some(false);
        }
        if report
            .session_id
            .as_ref()
            .is_some_and(|session| self.retired_sessions.contains(session))
        {
            // The reporter must be the current agent, or a child of it.
            let verified_restart = report.event == AgentEvent::SessionStart
                && report.process.is_some_and(|incoming| {
                    Some(incoming) == self.process
                        || self
                            .observed
                            .is_some_and(|observed| incoming.start_time >= observed.start_time)
                });
            if !verified_restart {
                return None;
            }
            self.retired_sessions
                .retain(|session| Some(session) != report.session_id.as_ref());
        }
        if self.session_id.is_some() && report.session_id.is_none() {
            return None;
        }
        if report.session_id.is_some()
            && self
                .parked
                .iter()
                .any(|agent| agent.session_id == report.session_id)
        {
            return None;
        }
        let different_session = self.session_id.is_some()
            && report.session_id.is_some()
            && self.session_id != report.session_id;
        let starts_session = matches!(
            report.event,
            AgentEvent::SessionStart | AgentEvent::TurnStart
        );
        if self.ended && (!starts_session || (!different_session && self.session_id.is_some())) {
            return None;
        }
        if different_session && !starts_session {
            return None;
        }
        // An agent's child inherits its pane but is a different agent.
        if different_session
            && self
                .process
                .or(self.observed)
                .is_some_and(|current| report.ancestors.contains(&current))
        {
            return None;
        }
        if different_session
            && self
                .process
                .or(self.observed)
                .zip(report.process)
                .is_some_and(|(current, incoming)| incoming.start_time < current.start_time)
        {
            return None;
        }
        let restarted = report.event == AgentEvent::SessionStart
            && !different_session
            && self
                .process
                .zip(report.process)
                .is_some_and(|(current, incoming)| incoming.start_time > current.start_time);

        let same_session = !different_session;
        let turn_sensitive = matches!(
            report.event,
            AgentEvent::PermissionRequest
                | AgentEvent::ToolFinished
                | AgentEvent::TurnFinished
                | AgentEvent::Interrupt
        );
        if turn_sensitive && self.turn_id.is_some() && self.turn_id != report.turn_id {
            return None;
        }
        // Late or repeated reports of a turn that already ended.
        if same_session
            && report
                .turn_id
                .as_ref()
                .is_some_and(|turn| self.retired_turns.contains(turn))
        {
            return None;
        }
        if same_session
            && self.turn_complete
            && matches!(
                report.event,
                AgentEvent::PermissionRequest
                    | AgentEvent::ToolFinished
                    | AgentEvent::TurnFinished
                    | AgentEvent::Interrupt
            )
        {
            return None;
        }

        let previous = self.shown();
        let incarnation = self.incarnation;
        self.last_seen = now;
        self.ended = false;
        if different_session || restarted {
            self.status = AgentStatus {
                agent: self.status.agent.take(),
                ..AgentStatus::default()
            };
            self.process = report.process;
            self.incarnation = next_incarnation();
            self.since = unix_now();
            self.handed = None;
            self.turn_id = None;
            self.turn_complete = false;
            self.blocked_tool = None;
            self.hook_state = None;
            self.hook_failure = None;
            self.program_failure = None;
            self.retired_turns.clear();
        }
        if let Some(process) = report.process {
            if self.process.is_none() {
                self.process = Some(process);
            }
        }
        if let Some(session_id) = report.session_id {
            self.session_id = Some(session_id);
        }
        if let Some(agent) = report.agent {
            self.status.agent = Some(agent);
            self.named_by_report = true;
            self.named_by_program = false;
        }

        let asserted = match report.event {
            AgentEvent::SessionStart
                if different_session || restarted || previous.state == AgentState::Unknown =>
            {
                Some((AgentState::Idle, None))
            }
            AgentEvent::SessionStart => {
                if self.hook_state.is_none() && self.status.state == AgentState::Idle {
                    self.hook_state = Some(AgentState::Idle);
                }
                None
            }
            // A repeated start, or input queued into the running turn.
            AgentEvent::TurnStart if report.turn_id.is_some() && report.turn_id == self.turn_id => {
                None
            }
            AgentEvent::TurnStart => {
                // Earlier screens can't show this turn waiting.
                self.screen_floor = Some(revision);
                self.retire_turn();
                self.turn_id = report.turn_id;
                self.turn_complete = false;
                self.blocked_tool = None;
                Some((AgentState::Working, None))
            }
            AgentEvent::PermissionRequest => {
                // A notification naming no tool repeats the dialog's request.
                if report.tool.is_some() || self.hook_state != Some(AgentState::Blocked) {
                    self.blocked_tool = report.tool;
                }
                Some((AgentState::Blocked, report.message))
            }
            AgentEvent::ToolFinished => {
                let matches_tool = self.blocked_tool.as_ref().is_none_or(|blocked| {
                    report
                        .tool
                        .as_ref()
                        .is_some_and(|tool| blocked.matches(tool))
                });
                // The dialog hooks announced was answered, though the
                // program's records own the state.
                if matches_tool
                    && self.hook_state == Some(AgentState::Blocked)
                    && self.authority != Authority::Hook
                {
                    self.blocked_tool = None;
                    self.hook_state = Some(AgentState::Working);
                }
                // A finished tool says nothing about a dialog only the screen saw.
                (self.status.state == AgentState::Blocked
                    && self.authority == Authority::Hook
                    && matches_tool)
                    .then(|| {
                        self.blocked_tool = None;
                        (AgentState::Working, None)
                    })
            }
            AgentEvent::TurnFinished => {
                self.retire_turn();
                self.turn_complete = true;
                self.blocked_tool = None;
                // Kept even where the program's records own the state.
                self.hook_failure = report.failure;
                Some((AgentState::Done, report.message))
            }
            AgentEvent::Interrupt => {
                self.retire_turn();
                self.turn_complete = true;
                self.blocked_tool = None;
                Some((AgentState::Idle, None))
            }
            AgentEvent::SessionEnd => unreachable!("session end is handled by the manager"),
        };
        if let Some((state, _)) = &asserted {
            self.hook_state = Some(state.clone());
        }
        // The program's own records outrank hooks, except from a new instance.
        let asserted = asserted
            .filter(|_| self.authority != Authority::Program || different_session || restarted);
        if let Some((state, message)) = asserted {
            self.set_state(state);
            self.status.message = message;
            self.status.source = report.source;
            self.authority = Authority::Hook;
            self.suppress_old_screen(revision);
            // A new instance takes over from a suspended program too.
            self.program_suspended &= !(different_session || restarted);
        }
        // A replacement is news even in the same state: it starts a new age.
        self.settle_waiting(now);
        Some(self.shown() != previous || self.incarnation != incarnation)
    }

    fn retire_turn(&mut self) {
        let Some(turn) = &self.turn_id else { return };
        if !self.retired_turns.contains(turn) {
            self.retired_turns.push(turn.clone());
            self.retired_turns
                .drain(..self.retired_turns.len().saturating_sub(MAX_RETIRED));
        }
    }

    pub fn matches_session(&self, session_id: Option<&str>) -> bool {
        if self.ended
            || session_id
                .is_some_and(|session| self.retired_sessions.iter().any(|old| old == session))
        {
            return false;
        }
        match (self.session_id.as_deref(), session_id) {
            (Some(current), Some(incoming)) => current == incoming,
            (Some(_), None) => false,
            _ => true,
        }
    }

    pub fn end(&mut self, now: Instant) {
        self.ended_process = self.observed.or(self.process);
        self.status = AgentStatus::default();
        self.since = unix_now();
        self.handed = None;
        self.authority = Authority::Process;
        self.named_by_report = false;
        self.named_by_program = false;
        self.program_suspended = false;
        self.turn_id = None;
        self.turn_complete = true;
        self.blocked_tool = None;
        self.hook_state = None;
        self.hook_failure = None;
        self.program_failure = None;
        self.host_failure = None;
        self.incarnation = next_incarnation();
        self.process = None;
        self.observed = None;
        self.observed_name = None;
        self.last_seen = now;
        self.ended = true;
        self.detection = None;
        self.pending_screen = None;
        self.background_gone = None;
        self.waiting_from = None;
        self.waiting_since = None;
        self.waiting_gone = None;
    }

    pub fn is_active(&self) -> bool {
        !self.ended
            && (self.observed.is_some()
                || self.process.is_some()
                || self.status.state != AgentState::Unknown)
    }
}

const PROGRAM_SOURCE: &str = "osc7501";

/// Errors are finished work that wants attention, like unread completions.
fn program_state(summary: &Summary) -> (AgentState, Option<String>) {
    let text = summary.text.clone();
    match summary.state {
        program_status::State::Idle => (AgentState::Idle, text),
        program_status::State::Working => (AgentState::Working, text),
        program_status::State::Done => (AgentState::Done, text),
        program_status::State::Error => (
            AgentState::Done,
            Some(text.map_or_else(|| "Error".into(), |text| format!("Error: {text}"))),
        ),
        program_status::State::Blocked => (
            AgentState::Blocked,
            text.or_else(|| {
                summary.kind.map(|kind| {
                    match kind {
                        Kind::Permission => "Waiting for permission",
                        Kind::Question => "Waiting for an answer",
                        Kind::Auth => "Waiting for sign-in",
                    }
                    .into()
                })
            }),
        ),
    }
}

/// What an error record failed with.
fn program_failure(summary: &Summary) -> Option<String> {
    (summary.state == program_status::State::Error)
        .then(|| summary.text.clone().unwrap_or_else(|| "error".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_agents_in_each_pane_and_skips_shared_codex_server() {
        let first = Uuid::new_v4();
        let second = Uuid::new_v4();
        let process = |pid, parent, name: &str, command: &[&str]| PaneProcess {
            pid,
            parent,
            start_time: pid as u64,
            name: name.to_string(),
            command: command.iter().map(|arg| arg.to_string()).collect(),
            process_group: None,
        };
        let processes = [
            process(10, Some(1), "fish", &["fish"]),
            process(11, Some(10), "codex", &["/bin/codex", "--yolo"]),
            process(12, Some(11), "codex", &["/bin/codex", "app-server"]),
            process(20, Some(1), "fish", &["fish"]),
            process(21, Some(20), "codex", &["/bin/codex", "--yolo"]),
        ];
        let detected = detect_pane_agents(&processes, &[(first, 10, None), (second, 20, None)]);
        assert_eq!(detected.len(), 2);
        assert!(detected
            .iter()
            .any(|(pane, agent, _)| *pane == first && agent.pid == 11));
        assert!(detected
            .iter()
            .any(|(pane, agent, _)| *pane == second && agent.pid == 21));
    }

    #[test]
    fn recognizes_runtime_wrappers_and_prefers_foreground_agent() {
        let pane = Uuid::new_v4();
        let make = |pid, command: &[&str], group| PaneProcess {
            pid,
            parent: Some(10),
            start_time: pid as u64,
            name: "node".into(),
            command: command.iter().map(|s| s.to_string()).collect(),
            process_group: Some(group),
        };
        let processes = [
            make(11, &["node", "/npm/@anthropic-ai/claude-code/cli.js"], 11),
            make(12, &["node", "/npm/@google/gemini-cli/dist/index.js"], 12),
            make(13, &["bun", "/bin/codex", "app-server"], 13),
            make(14, &["node", "/tmp/cli.js"], 14),
        ];
        assert_eq!(agent_name(&processes[0]), Some("claude"));
        assert_eq!(agent_name(&processes[1]), Some("gemini"));
        assert_eq!(agent_name(&processes[2]), None);
        assert_eq!(agent_name(&processes[3]), None);
        let detected = detect_pane_agents(&processes, &[(pane, 10, Some(12))]);
        assert_eq!(detected[0].1.pid, 12);
    }

    #[test]
    fn grok_tui_is_an_agent_but_not_its_commands() {
        let grok = |command: &[&str]| {
            agent_name(&PaneProcess {
                pid: 2,
                parent: Some(1),
                start_time: 2,
                name: "grok".into(),
                command: command.iter().map(|s| s.to_string()).collect(),
                process_group: None,
            })
        };
        assert_eq!(grok(&["grok"]), Some("grok"));
        assert_eq!(
            grok(&["/u/.local/bin/grok", "-m", "x", "--", "fix it"]),
            Some("grok")
        );
        assert_eq!(grok(&["grok", "agent", "stdio"]), None);
        assert_eq!(grok(&["grok", "usage", "--json"]), None);
        assert_eq!(grok(&["grok", "-p", "hi"]), None);
        assert_eq!(grok(&["grok", "--single=hi"]), None);
        // Subcommands after global options and their values.
        assert_eq!(grok(&["grok", "--debug", "usage", "--json"]), None);
        assert_eq!(grok(&["grok", "--debug", "agent", "stdio"]), None);
        assert_eq!(grok(&["grok", "-m", "grok-4.7", "models"]), None);
        assert_eq!(grok(&["grok", "--model=grok-4.7", "agent", "stdio"]), None);
        // An option's value or a prompt after `--` that names a subcommand.
        assert_eq!(grok(&["grok", "-m", "usage"]), Some("grok"));
        assert_eq!(grok(&["grok", "--resume", "usage"]), Some("grok"));
        assert_eq!(grok(&["grok", "--debug", "--", "usage"]), Some("grok"));
        assert_eq!(grok(&["grok", "fix", "the", "build"]), Some("grok"));
        // A prompt after `--` isn't a headless flag either.
        assert_eq!(grok(&["grok", "--", "-p"]), Some("grok"));
    }

    fn screen(text: &str, title: &str, revision: u64) -> ScreenSnapshot {
        ScreenSnapshot {
            text: text.into(),
            title: title.into(),
            revision,
            title_revision: revision,
            ..Default::default()
        }
    }

    #[test]
    fn screen_recovers_missed_hooks_without_flicker_or_acknowledging_done() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = AgentLifecycle::detected(
            AgentProcess {
                pid: 1,
                start_time: 1,
            },
            "claude".into(),
            now,
        );
        assert!(agent.is_active());
        assert_eq!(agent.status.state, AgentState::Unknown);
        assert!(agent.scan_screen(&detector, &screen("", "⠋ Claude", 1), now));
        assert_eq!(agent.status.state, AgentState::Working);
        let idle = screen("──────\n❯\n──────", "", 2);
        assert!(!agent.scan_screen(&detector, &idle, now));
        assert!(!agent.scan_screen(&detector, &idle, now + Duration::from_millis(300)));
        assert!(agent.scan_screen(&detector, &idle, now + Duration::from_millis(700)));
        assert_eq!(agent.status.state, AgentState::Idle);
        agent.apply(report(AgentEvent::TurnStart, "s", None), 0, now);
        agent.apply(report(AgentEvent::TurnFinished, "s", None), 0, now);
        assert!(!agent.scan_screen(&detector, &screen(&idle.text, "", 3), now));
        assert_eq!(agent.status.state, AgentState::Done);
    }

    #[test]
    fn background_work_annotates_hook_states_and_clears_once_gone() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "s", None), 0, now);
        agent.apply(report(AgentEvent::TurnFinished, "s", None), 0, now);
        let footer = format!("{CLAUDE_IDLE}\n  ⏵⏵ auto mode on · 1 shell, 1 monitor");
        assert!(agent.scan_screen(&detector, &screen(&footer, "", 1), now));
        assert_eq!(agent.status.state, AgentState::Done);
        assert_eq!(agent.status.source.as_deref(), Some("hook"));
        assert_eq!(
            agent.status.background.as_deref(),
            Some("1 shell, 1 monitor")
        );
        let gone = screen(CLAUDE_IDLE, "", 2);
        assert!(!agent.scan_screen(&detector, &gone, now));
        assert!(agent.wants_screen(2));
        assert!(!agent.scan_screen(&detector, &gone, now + Duration::from_millis(300)));
        assert!(agent.scan_screen(&detector, &gone, now + Duration::from_millis(700)));
        assert_eq!(agent.status.background, None);
        assert!(!agent.wants_screen(2));
        assert!(agent.scan_screen(&detector, &screen(&footer, "", 3), now));
        assert!(agent.observe_background(4));
        assert_eq!(agent.status.background, None);
    }

    #[test]
    fn background_work_at_an_idle_prompt_is_waiting() {
        use program_status::State;
        let now = Instant::now();
        let ms = |ms| now + Duration::from_millis(ms);
        let detector = Detector::new(None);
        let mut agent = claude(now);
        let waiting = format!("{CLAUDE_IDLE}\n  ⏵⏵ auto mode on · 1 shell");
        let busy = format!("{CLAUDE_IDLE}\n  ⏵⏵ auto mode on · esc to interrupt · 1 shell");
        // Claude Code reports turns waiting on background work as working.
        assert!(agent.observe_program(Some(&summary(State::Working)), now));
        agent.scan_screen(&detector, &screen(&busy, "", 1), now);
        assert_eq!(agent.shown().state, AgentState::Working);
        assert_eq!(agent.shown().background.as_deref(), Some("1 shell"));

        // At its prompt, it waits once that settles.
        let idle = screen(&waiting, "", 2);
        assert!(!agent.scan_screen(&detector, &idle, ms(100)));
        assert!(agent.wants_screen(2));
        assert!(!agent.scan_screen(&detector, &idle, ms(500)));
        assert!(agent.scan_screen(&detector, &idle, ms(800)));
        assert_eq!(agent.shown().state, AgentState::Waiting);
        assert_eq!(agent.status.state, AgentState::Working);
        assert_eq!(agent.shown_since(), agent.waiting_since.unwrap());
        assert!(!agent.wants_screen(2));

        // A redraw that drops it doesn't end it; resuming by itself does.
        assert!(!agent.scan_screen(&detector, &screen(&busy, "", 3), ms(900)));
        assert!(agent.wants_screen(3));
        assert!(!agent.scan_screen(&detector, &screen(&waiting, "", 4), ms(1000)));
        assert_eq!(agent.waiting_gone, None);
        let resumed = screen(&busy, "", 5);
        assert!(!agent.scan_screen(&detector, &resumed, ms(1100)));
        assert_eq!(agent.shown().state, AgentState::Waiting);
        assert!(agent.scan_screen(&detector, &resumed, ms(1800)));
        assert_eq!(agent.shown().state, AgentState::Working);
        assert_eq!(agent.waiting_from, None);

        // Idle waits too, and done stays unread.
        assert!(agent.observe_program(Some(&summary(State::Idle)), ms(2000)));
        agent.scan_screen(&detector, &screen(&waiting, "", 6), ms(2000));
        assert!(agent.scan_screen(&detector, &screen(&waiting, "", 6), ms(2700)));
        assert_eq!(agent.shown().state, AgentState::Waiting);
        assert!(agent.observe_program(Some(&summary(State::Done)), ms(2800)));
        assert_eq!(agent.shown().state, AgentState::Done);
        agent.scan_screen(&detector, &screen(&waiting, "", 7), ms(4000));
        assert_eq!(agent.shown().state, AgentState::Done);

        // Seen, and without background work, an idle prompt is idle.
        agent.set_state(AgentState::Idle);
        for (revision, at) in [(8, 4100), (8, 5000), (8, 6000)] {
            agent.scan_screen(&detector, &screen(CLAUDE_IDLE, "", revision), ms(at));
        }
        assert_eq!(agent.shown().state, AgentState::Idle);

        // Leaving the foreground while waiting starts a new age.
        agent.scan_screen(&detector, &screen(&waiting, "", 9), ms(7000));
        agent.scan_screen(&detector, &screen(&waiting, "", 9), ms(7700));
        assert_eq!(agent.shown().state, AgentState::Waiting);
        agent.since = 1;
        assert!(agent.observe_background(10));
        assert_eq!(agent.waiting_since, None);
        assert!(agent.shown_since() > 1);
    }

    #[test]
    fn seeing_a_result_with_background_work_waits_at_once() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "s", None), 0, now);
        agent.apply(report(AgentEvent::TurnFinished, "s", None), 0, now);
        let waiting = format!("{CLAUDE_IDLE}\n  ⏵⏵ auto mode on · 1 shell");
        agent.scan_screen(&detector, &screen(&waiting, "", 1), now);
        assert_eq!(agent.shown().state, AgentState::Done);
        agent.acknowledge();
        assert_eq!(agent.shown().state, AgentState::Waiting);
    }

    #[test]
    fn a_turn_start_ends_waiting_until_a_newer_screen_shows_it() {
        let now = Instant::now();
        let ms = |ms| now + Duration::from_millis(ms);
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("a")), 0, now);
        agent.apply(report(AgentEvent::Interrupt, "s", Some("a")), 0, now);
        let waiting = format!("{CLAUDE_IDLE}\n  ⏵⏵ auto mode on · 1 shell");
        agent.scan_screen(&detector, &screen(&waiting, "", 1), ms(100));
        agent.scan_screen(&detector, &screen(&waiting, "", 1), ms(900));
        assert_eq!(agent.shown().state, AgentState::Waiting);

        let started = agent.apply(report(AgentEvent::TurnStart, "s", Some("b")), 1, ms(1000));
        assert_eq!(started, Some(true));
        assert_eq!(agent.shown().state, AgentState::Working);
        assert!(!agent.wants_screen(1));

        // Only a newer screen can show this turn waiting.
        let newer = screen(&waiting, "", 2);
        agent.scan_screen(&detector, &newer, ms(1100));
        agent.scan_screen(&detector, &newer, ms(3000));
        assert_eq!(agent.shown().state, AgentState::Waiting);
    }

    #[test]
    fn a_repeated_explicit_report_keeps_waiting_and_its_age() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let status = AgentStatus {
            state: AgentState::Idle,
            source: Some("api".into()),
            ..AgentStatus::default()
        };
        let mut agent = AgentLifecycle::explicit(status.clone(), None, now);
        let process = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        agent.observe_process(process, "claude", 0, now, |_| true);
        let waiting = screen(
            &format!("{CLAUDE_IDLE}\n  ⏵⏵ auto mode on · 1 shell"),
            "",
            1,
        );
        agent.scan_screen(&detector, &waiting, now);
        agent.scan_screen(&detector, &waiting, now + SCREEN_SETTLE);
        assert_eq!(agent.shown().state, AgentState::Waiting);
        agent.waiting_since = Some(42);

        let agent = AgentLifecycle::explicit(status, Some(&agent), now + SCREEN_SETTLE);
        assert_eq!(agent.shown().state, AgentState::Waiting);
        assert_eq!(agent.shown_since(), 42);
    }

    #[test]
    fn waiting_keeps_its_handed_off_age() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.hand_off(AgentState::Waiting, 42);
        agent.set_state(AgentState::Idle);
        let waiting = screen(&format!("{CLAUDE_IDLE}\n  1 shell · ↓ to manage"), "", 1);
        agent.scan_screen(&detector, &waiting, now);
        assert!(agent.scan_screen(&detector, &waiting, now + SCREEN_SETTLE));
        assert_eq!(agent.shown().state, AgentState::Waiting);
        assert_eq!(agent.shown_since(), 42);
    }

    #[test]
    fn background_work_annotates_explicit_states() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let status = AgentStatus {
            state: AgentState::Idle,
            source: Some("api".into()),
            message: Some("ready".into()),
            ..AgentStatus::default()
        };
        let mut agent = AgentLifecycle::explicit(status.clone(), None, now);
        let process = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        agent.observe_process(process, "claude", 0, now, |_| true);
        assert!(agent.wants_screen(1));
        let footer = format!("{CLAUDE_IDLE}\n  ⏵⏵ auto mode on · 2 shells, 1 monitor");
        assert!(agent.scan_screen(&detector, &screen(&footer, "", 1), now));
        assert_eq!(agent.authority(), Authority::Explicit);
        assert_eq!(agent.status.state, AgentState::Idle);
        assert_eq!(agent.status.source.as_deref(), Some("api"));
        assert_eq!(agent.status.message.as_deref(), Some("ready"));
        assert_eq!(
            agent.status.background.as_deref(),
            Some("2 shells, 1 monitor")
        );

        // A new explicit status keeps the counts and the observed agent.
        let mut agent = AgentLifecycle::explicit(
            AgentStatus {
                state: AgentState::Working,
                ..status
            },
            Some(&agent),
            now,
        );
        assert_eq!(
            agent.status.background.as_deref(),
            Some("2 shells, 1 monitor")
        );
        assert_eq!(agent.observed_process(), Some(process));

        assert!(agent.observe_background(2));
        assert_eq!(agent.status.state, AgentState::Working);
        assert_eq!(agent.status.background, None);
    }

    #[test]
    fn stale_screens_hooks_and_titles_cannot_overwrite_replacement_process() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = AgentLifecycle::detected(
            AgentProcess {
                pid: 1,
                start_time: 1,
            },
            "codex".into(),
            now,
        );
        agent.apply(report(AgentEvent::TurnStart, "old", None), 0, now);
        let working = screen("", "⠋ Codex", 3);
        agent.suppress_old_screen(3);
        assert!(!agent.scan_screen(&detector, &working, now));
        assert!(agent.observe_process(
            AgentProcess {
                pid: 2,
                start_time: 2
            },
            "codex",
            3,
            now,
            |process| process.pid != 1
        ));
        assert_eq!(agent.status.state, AgentState::Unknown);
        assert!(!agent.scan_screen(&detector, &working, now));
        let new_screen = ScreenSnapshot {
            revision: 4,
            ..working
        };
        assert!(!agent.scan_screen(&detector, &new_screen, now));
        assert_eq!(agent.status.state, AgentState::Unknown);
        assert_eq!(
            agent.apply(report(AgentEvent::TurnFinished, "old", None), 0, now),
            None
        );
        agent.apply(report(AgentEvent::TurnStart, "new", None), 0, now);
        assert_eq!(
            agent.apply(report(AgentEvent::TurnFinished, "old", None), 0, now),
            None
        );
    }

    const CLAUDE_IDLE: &str = "──────\n❯\n──────";
    const CLAUDE_BLOCKED: &str = "Bash command\n  ls\nDo you want to proceed?\n❯ 1. Yes\n  2. No\n";

    fn claude(now: Instant) -> AgentLifecycle {
        AgentLifecycle::detected(
            AgentProcess {
                pid: 10,
                start_time: 5,
            },
            "claude".into(),
            now,
        )
    }

    #[test]
    fn unknown_and_idle_share_an_age() {
        let mut agent = claude(Instant::now());
        agent.set_state(AgentState::Idle);
        agent.since = 7;
        agent.set_state(AgentState::Unknown);
        agent.set_state(AgentState::Idle);
        assert_eq!(agent.since, 7);
        agent.set_state(AgentState::Working);
        assert!(agent.since > 7);
    }

    #[test]
    fn a_handed_off_age_waits_for_the_first_known_state() {
        let mut agent = claude(Instant::now());
        agent.hand_off(AgentState::Blocked, 5);
        assert!(agent.since > 5, "still unknown");
        agent.set_state(AgentState::Blocked);
        assert_eq!(agent.since, 5);

        let mut agent = claude(Instant::now());
        agent.hand_off(AgentState::Blocked, 5);
        agent.set_state(AgentState::Working);
        agent.set_state(AgentState::Blocked);
        assert!(agent.since > 5, "another state came first");
    }

    #[test]
    fn hooks_from_a_wrapped_child_process_stay_accepted() {
        let now = Instant::now();
        let wrapper = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        let mut agent = claude(now);
        let mut start = report(AgentEvent::SessionStart, "s", None);
        start.process = Some(AgentProcess {
            pid: 11,
            start_time: 6,
        });
        assert_eq!(agent.apply(start, 0, now), Some(true));
        assert!(!agent.observe_process(wrapper, "claude", 1, now, |_| true));
        assert_eq!(
            agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 1, now),
            Some(true)
        );
        assert_eq!(agent.status.state, AgentState::Working);
        assert_eq!(agent.process(), Some(wrapper));
    }

    #[test]
    fn a_nested_agents_hooks_leave_its_parent_alone() {
        let now = Instant::now();
        let parent = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        let child = AgentProcess {
            pid: 12,
            start_time: 7,
        };
        let mut agent = claude(now);
        let mut start = report(AgentEvent::SessionStart, "parent", None);
        start.process = Some(parent);
        agent.apply(start, 0, now);
        agent.apply(report(AgentEvent::TurnStart, "parent", Some("t")), 0, now);

        for event in [AgentEvent::SessionStart, AgentEvent::TurnStart] {
            let mut nested = report(event, "child", Some("c"));
            nested.process = Some(child);
            nested.ancestors = vec![parent];
            assert_eq!(agent.apply(nested, 1, now), None);
        }
        assert_eq!(agent.status.state, AgentState::Working);
        assert!(!agent.matches_session(Some("child")));
        assert_eq!(
            agent.apply(
                report(AgentEvent::TurnFinished, "parent", Some("t")),
                1,
                now
            ),
            Some(true)
        );

        // `/clear` starts a new session in the same process.
        let mut clear = report(AgentEvent::SessionStart, "cleared", None);
        clear.process = Some(parent);
        clear.ancestors = vec![AgentProcess {
            pid: 1,
            start_time: 0,
        }];
        assert_eq!(agent.apply(clear, 2, now), Some(true));
        assert!(agent.matches_session(Some("cleared")));
    }

    #[test]
    fn a_wrapped_agent_can_start_a_new_session() {
        let now = Instant::now();
        let wrapper = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        let wrapped = AgentProcess {
            pid: 11,
            start_time: 6,
        };
        let mut agent = claude(now);
        let mut start = report(AgentEvent::SessionStart, "s", None);
        start.process = Some(wrapped);
        start.ancestors = vec![wrapper];
        agent.apply(start, 0, now);
        agent.observe_process(wrapper, "claude", 1, now, |_| true);

        let mut clear = report(AgentEvent::SessionStart, "cleared", None);
        clear.process = Some(wrapped);
        clear.ancestors = vec![wrapper];
        // A new instance, so clients learn its id and age.
        assert_eq!(agent.apply(clear, 1, now), Some(true));
        assert!(agent.matches_session(Some("cleared")));
    }

    fn summary(state: program_status::State) -> Summary {
        Summary {
            state,
            kind: None,
            app: Some("claude-code".into()),
            text: None,
        }
    }

    #[test]
    fn program_status_outranks_hooks_and_screens() {
        use program_status::State;
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        let blocked = Summary {
            kind: Some(Kind::Permission),
            ..summary(State::Blocked)
        };
        assert!(agent.observe_program(Some(&blocked), now));
        assert_eq!(agent.authority(), Authority::Program);
        assert_eq!(agent.status.agent.as_deref(), Some("claude"));
        assert_eq!(agent.status.source.as_deref(), Some("osc7501"));
        assert_eq!(
            agent.status.message.as_deref(),
            Some("Waiting for permission")
        );
        // A trailing hook and a contradicting screen change nothing.
        assert_eq!(
            agent.apply(report(AgentEvent::TurnFinished, "s", Some("t")), 1, now),
            Some(false)
        );
        let idle = screen(CLAUDE_IDLE, "", 2);
        for ms in [0, 2000, 5000] {
            assert!(!agent.scan_screen(&detector, &idle, now + Duration::from_millis(ms)));
        }
        assert_eq!(agent.status.state, AgentState::Blocked);

        // Idle doesn't acknowledge a completion; errors finish with a message.
        assert!(agent.observe_program(Some(&summary(State::Done)), now));
        assert!(!agent.observe_program(Some(&summary(State::Idle)), now));
        assert_eq!(agent.status.state, AgentState::Done);
        let failed = Summary {
            text: Some("tests failed".into()),
            ..summary(State::Error)
        };
        assert!(agent.observe_program(Some(&failed), now));
        assert_eq!(agent.status.message.as_deref(), Some("Error: tests failed"));
        assert_eq!(agent.failure(), Some("tests failed"));

        // Without records, the screen decides again.
        assert!(agent.observe_program(None, now));
        assert_eq!(agent.status.state, AgentState::Unknown);
        assert_eq!(agent.authority(), Authority::Process);
        assert!(agent.scan_screen(&detector, &screen(CLAUDE_IDLE, "", 3), now));
        assert_eq!(agent.status.state, AgentState::Idle);

        // A new hook session takes over until the program reports again.
        assert!(agent.observe_program(Some(&summary(State::Working)), now));
        assert_eq!(agent.failure(), None);
        agent.apply(report(AgentEvent::SessionStart, "s2", None), 4, now);
        assert_eq!(agent.status.state, AgentState::Idle);
        assert_eq!(agent.authority(), Authority::Hook);
        assert!(agent.observe_program(Some(&summary(State::Working)), now));
        assert_eq!(agent.authority(), Authority::Program);
    }

    #[test]
    fn a_trailing_stop_hook_preserves_the_program_error() {
        use program_status::State;
        let now = Instant::now();
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        let failed = Summary {
            text: Some("tests failed".into()),
            ..summary(State::Error)
        };
        agent.observe_program(Some(&failed), now);
        agent.apply(report(AgentEvent::TurnFinished, "s", Some("t")), 0, now);
        assert_eq!(agent.failure(), Some("tests failed"));

        // The program can replace a failed result before the next scan.
        agent.observe_program(Some(&summary(State::Done)), now);
        assert_eq!(agent.failure(), None);
    }

    #[test]
    fn suspended_programs_get_their_status_back() {
        use program_status::State;
        let now = Instant::now();
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::SessionStart, "s", None), 0, now);
        let blocked = summary(State::Blocked);
        agent.observe_program(Some(&blocked), now);
        assert!(agent.observe_background(1));
        assert_eq!(agent.status.state, AgentState::Unknown);
        // Records changing meanwhile wait for the foreground.
        assert!(!agent.observe_program(Some(&summary(State::Working)), now));
        assert!(agent.program_suspended());
        assert!(agent.resume_program(Some(&blocked), now));
        assert_eq!(agent.status.state, AgentState::Blocked);
        assert_eq!(agent.authority(), Authority::Program);
        assert!(!agent.program_suspended());

        // A new hook session in between takes over.
        agent.observe_background(2);
        agent.apply(report(AgentEvent::SessionStart, "s2", None), 3, now);
        assert!(!agent.program_suspended());
        assert!(!agent.resume_program(Some(&blocked), now));
        assert_eq!(agent.authority(), Authority::Hook);
    }

    #[test]
    fn explicit_statuses_outrank_program_status_and_reporters_need_no_process() {
        use program_status::State;
        let now = Instant::now();
        let status = AgentStatus {
            state: AgentState::Working,
            ..AgentStatus::default()
        };
        let mut agent = AgentLifecycle::explicit(status, None, now);
        assert!(!agent.observe_program(Some(&summary(State::Blocked)), now));
        assert_eq!(agent.status.state, AgentState::Working);

        let mut agent = AgentLifecycle::program(&summary(State::Working), now);
        assert!(agent.is_active());
        assert_eq!(agent.status.agent.as_deref(), Some("claude-code"));
        assert!(agent.observe_program(None, now));
        assert!(!agent.is_active());
    }

    #[test]
    fn hosts_outrank_everything_and_keep_their_incarnation() {
        use program_status::State;
        let now = Instant::now();
        let status = |state| AgentStatus {
            state,
            agent: Some("claude".into()),
            source: Some("chat".into()),
            ..AgentStatus::default()
        };
        let mut agent = AgentLifecycle::host(status(AgentState::Working), None, None, now);
        assert_eq!(agent.authority(), Authority::Host);
        // The agent's own hooks, screens, and records don't move it.
        assert_eq!(
            agent.apply(report(AgentEvent::TurnFinished, "s", Some("t")), 0, now),
            Some(false)
        );
        assert!(!agent.observe_program(Some(&summary(State::Blocked)), now));
        let detector = Detector::new(None);
        let prompt = screen("Do you want to proceed?\n❯ 1. Yes", "", 1);
        assert!(!agent.scan_screen(&detector, &prompt, now + Duration::from_secs(5)));
        assert_eq!(agent.status.state, AgentState::Working);
        assert!(!agent.is_stale(now + Duration::from_secs(3600), |_| false));

        let incarnation = agent.incarnation;
        let done = AgentLifecycle::host(
            status(AgentState::Done),
            Some("rate limited".into()),
            Some(&agent),
            now,
        );
        assert_eq!(done.incarnation, incarnation);
        assert_eq!(done.failure(), Some("rate limited"));
    }

    #[test]
    fn hosts_report_their_background_work_and_waiting() {
        let now = Instant::now();
        let status = |state, background: Option<&str>| AgentStatus {
            state,
            agent: Some("claude".into()),
            source: Some("chat".into()),
            background: background.map(str::to_owned),
            ..AgentStatus::default()
        };
        let working = AgentLifecycle::host(status(AgentState::Working, None), None, None, now);
        let mut agent = AgentLifecycle::host(
            status(AgentState::Waiting, Some("1 shell")),
            None,
            Some(&working),
            now,
        );
        // The host's agent is its child, outside the pane's foreground group.
        let process = AgentProcess {
            pid: 1,
            start_time: 1,
        };
        agent.observe_process(process, "claude", 1, now, |_| true);
        assert!(!agent.observe_background(2));
        assert!(!agent.wants_screen(3));
        let shown = agent.shown();
        assert_eq!(shown.state, AgentState::Waiting);
        assert_eq!(shown.background.as_deref(), Some("1 shell"));
        // An upgrade hands off how long it has waited.
        agent.hand_off(AgentState::Waiting, 42);
        assert_eq!(agent.shown_since(), 42);
        let resumed =
            AgentLifecycle::host(status(AgentState::Working, None), None, Some(&agent), now);
        assert_eq!(resumed.shown().background, None);
    }

    #[test]
    fn program_names_follow_records_but_not_over_hooks_or_processes() {
        use program_status::State;
        let now = Instant::now();
        let named = |app: &str| Summary {
            app: Some(app.into()),
            ..summary(State::Working)
        };
        let mut agent = AgentLifecycle::program(&named("build"), now);
        assert!(agent.observe_program(Some(&named("deploy")), now));
        assert_eq!(agent.status.agent.as_deref(), Some("deploy"));

        // A hook's name stays.
        let start = AgentReport {
            agent: Some("claude".into()),
            ..report(AgentEvent::SessionStart, "s", None)
        };
        agent.apply(start, 0, now);
        agent.observe_program(Some(&named("lint")), now);
        assert_eq!(agent.status.agent.as_deref(), Some("claude"));

        // So does a process's.
        let mut agent = AgentLifecycle::program(&named("build"), now);
        let process = AgentProcess {
            pid: 1,
            start_time: 1,
        };
        assert!(agent.observe_process(process, "codex", 0, now, |_| true));
        agent.observe_program(Some(&named("deploy")), now);
        assert_eq!(agent.status.agent.as_deref(), Some("codex"));
    }

    #[test]
    fn ambiguous_screens_never_override_hooks() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        let unmatched = screen("some unrelated redraw", "", 1);
        for ms in [0, 800, 5000] {
            assert!(!agent.scan_screen(&detector, &unmatched, now + Duration::from_millis(ms)));
        }
        assert_eq!(agent.status.state, AgentState::Working);
        assert_eq!(agent.authority(), Authority::Hook);
    }

    #[test]
    fn agreeing_screens_keep_the_hook_source_and_message() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        let mut permission = report(AgentEvent::PermissionRequest, "s", Some("t"));
        permission.message = Some("needs Bash".into());
        agent.apply(permission, 0, now);
        assert!(!agent.scan_screen(&detector, &screen(CLAUDE_BLOCKED, "", 1), now));
        assert_eq!(agent.status.source.as_deref(), Some("hook"));
        assert_eq!(agent.status.message.as_deref(), Some("needs Bash"));
        assert_eq!(
            agent.detection.as_ref().and_then(|d| d.rule.as_deref()),
            Some("bash_permission_prompt")
        );
    }

    #[test]
    fn sustained_positive_screens_correct_missed_hooks() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        let idle = screen(CLAUDE_IDLE, "", 1);
        assert!(!agent.scan_screen(&detector, &idle, now));
        assert!(!agent.scan_screen(
            &detector,
            &idle,
            now + SCREEN_SETTLE + Duration::from_millis(100)
        ));
        assert_eq!(agent.status.state, AgentState::Working);
        assert!(agent.scan_screen(&detector, &idle, now + HOOK_OVERRIDE_SETTLE));
        assert_eq!(agent.status.state, AgentState::Idle);
        assert_eq!(agent.authority(), Authority::Screen);
        // A fresh hook outranks the screen again.
        agent.apply(report(AgentEvent::TurnStart, "s", Some("u")), 1, now);
        assert!(!agent.scan_screen(&detector, &idle, now + HOOK_OVERRIDE_SETTLE * 2));
        assert_eq!(agent.status.state, AgentState::Working);
    }

    #[test]
    fn hook_states_last_while_the_agent_shows_them() {
        let now = Instant::now();
        let detector = Detector::new(None);
        // Already idle, as a hook-created agent starts.
        let mut agent = AgentLifecycle::reported(now);
        assert_eq!(agent.hook_state(), None);
        agent.apply(report(AgentEvent::SessionStart, "s", None), 0, now);
        assert_eq!(agent.hook_state(), Some((AgentState::Idle, None)));
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::SessionStart, "s", None), 0, now);
        assert_eq!(agent.hook_state(), Some((AgentState::Idle, None)));
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        assert_eq!(agent.hook_state(), None);
        agent.apply(
            report(AgentEvent::PermissionRequest, "s", Some("t")),
            0,
            now,
        );
        assert_eq!(agent.hook_state(), Some((AgentState::Blocked, None)));
        // The screen overrides a dialog the hooks missed the end of.
        let working = screen("", "⠋ Claude", 1);
        agent.scan_screen(&detector, &working, now);
        agent.scan_screen(&detector, &working, now + HOOK_OVERRIDE_SETTLE);
        assert_eq!(agent.status.state, AgentState::Working);
        assert_eq!(agent.authority(), Authority::Screen);
        assert_eq!(agent.hook_state(), None);
    }

    #[test]
    fn screen_blockers_survive_unrelated_tool_completion() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        assert!(agent.scan_screen(&detector, &screen(CLAUDE_BLOCKED, "", 1), now));
        assert_eq!(agent.status.state, AgentState::Blocked);
        let finished = report(AgentEvent::ToolFinished, "s", None);
        assert_eq!(agent.apply(finished, 1, now), Some(false));
        assert_eq!(agent.status.state, AgentState::Blocked);
    }

    #[test]
    fn explicit_statuses_and_reported_names_outrank_detection() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = AgentLifecycle::explicit(
            AgentStatus {
                state: AgentState::Blocked,
                agent: Some("deploy-bot".into()),
                source: None,
                message: Some("awaiting approval".into()),
                background: None,
            },
            None,
            now,
        );
        let process = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        agent.observe_process(process, "claude", 0, now, |_| true);
        let idle = screen(CLAUDE_IDLE, "", 1);
        assert!(!agent.scan_screen(&detector, &idle, now));
        assert!(!agent.scan_screen(&detector, &idle, now + Duration::from_secs(5)));
        assert_eq!(agent.status.state, AgentState::Blocked);
        assert_eq!(agent.status.message.as_deref(), Some("awaiting approval"));

        let mut agent = claude(now);
        let mut start = report(AgentEvent::SessionStart, "s", None);
        start.agent = Some("claude-code".into());
        agent.apply(start, 0, now);
        assert!(!agent.observe_process(process, "claude", 0, now, |_| true));
        assert_eq!(agent.status.agent.as_deref(), Some("claude-code"));
        let working = screen("", "⠋ Claude", 1);
        assert!(!agent.scan_screen(&detector, &working, now));
        assert!(agent.scan_screen(&detector, &working, now + HOOK_OVERRIDE_SETTLE));
        assert_eq!(agent.status.state, AgentState::Working);
    }

    #[test]
    fn a_suspended_agent_keeps_its_hook_session() {
        let now = Instant::now();
        let first = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        let second = AgentProcess {
            pid: 20,
            start_time: 9,
        };
        let mut agent = claude(now);
        agent.apply(report(AgentEvent::TurnStart, "claude", Some("t")), 0, now);
        assert!(agent.observe_background(1));
        assert!(agent.observe_process(second, "codex", 2, now, |_| true));
        assert_eq!(agent.status.agent.as_deref(), Some("codex"));
        assert_eq!(
            agent.apply(
                report(AgentEvent::TurnFinished, "claude", Some("t")),
                2,
                now
            ),
            None
        );
        agent.apply(report(AgentEvent::TurnStart, "codex", None), 2, now);
        // `fg` restores the first agent and its session.
        assert!(agent.observe_process(first, "claude", 3, now, |_| true));
        assert_eq!(agent.status.agent.as_deref(), Some("claude"));
        assert_eq!(
            agent.apply(
                report(AgentEvent::TurnFinished, "claude", Some("t")),
                3,
                now
            ),
            Some(true)
        );
        assert_eq!(agent.status.state, AgentState::Done);
        assert_eq!(
            agent.apply(report(AgentEvent::TurnFinished, "codex", None), 3, now),
            None
        );
        // An agent that exits retires its session.
        assert!(agent.observe_process(second, "codex", 4, now, |p| p != first));
        assert_eq!(agent.status.agent.as_deref(), Some("codex"));
        assert_eq!(
            agent.apply(report(AgentEvent::TurnStart, "claude", Some("u")), 4, now),
            None
        );
    }

    #[test]
    fn fresh_detection_ignores_a_prior_programs_title() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let mut agent = claude(now);
        agent.suppress_old_signals(1);
        assert!(!agent.scan_screen(&detector, &screen("", "⠋ Claude", 1), now));
        assert_eq!(agent.status.state, AgentState::Unknown);
        assert!(agent.scan_screen(&detector, &screen(CLAUDE_IDLE, "", 2), now));
        assert_eq!(agent.status.state, AgentState::Idle);
    }

    #[test]
    fn prompt_checks_ignore_a_prior_programs_title() {
        let now = Instant::now();
        let detector = Detector::new(None);
        let process = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        let mut agent = AgentLifecycle::detected(process, "codex".into(), now);
        let blocked = |agent: &AgentLifecycle, revision| {
            agent
                .detect(&detector, &screen("", "Action Required", revision))
                .is_some_and(|detection| detection.state == AgentState::Blocked)
        };
        assert!(blocked(&agent, 1));
        agent.suppress_old_signals(1);
        assert!(!blocked(&agent, 1));
        assert!(blocked(&agent, 2));
    }

    #[test]
    fn incarnation_survives_the_scan_naming_a_hook_reported_agent() {
        let now = Instant::now();
        let mut agent = AgentLifecycle::reported(now);
        let child = AgentProcess {
            pid: 11,
            start_time: 6,
        };
        let mut start = report(AgentEvent::SessionStart, "s", None);
        start.process = Some(child);
        agent.apply(start, 0, now);
        let incarnation = agent.incarnation();
        let wrapper = AgentProcess {
            pid: 10,
            start_time: 5,
        };
        agent.observe_process(wrapper, "claude", 1, now, |_| true);
        assert_eq!(agent.process(), Some(wrapper));
        assert_eq!(agent.incarnation(), incarnation);
        let next = AgentProcess {
            pid: 12,
            start_time: 7,
        };
        agent.observe_process(next, "claude", 2, now, |_| true);
        assert_ne!(agent.incarnation(), incarnation);
    }

    /// Claude Code 2.1.312 recordings at 120x40, made with
    /// `scripts/record-agent-replay.py`: one `[seconds, kind, base64]` per
    /// line; kind is `out` (PTY output), `in`, or `note`. Each accepts the
    /// trust dialog, submits a prompt, and answers one dialog. A named session
    /// (`claude -n`) draws its name in a rule below the dialog's footer.
    const CLAUDE_DIALOGS: [&str; 3] = [
        include_str!("detection/fixtures/claude-2.1.312-bash-approval.jsonl"),
        include_str!("detection/fixtures/claude-2.1.312-ask-question.jsonl"),
        include_str!("detection/fixtures/claude-2.1.312-named-ask-question.jsonl"),
    ];

    struct Recording {
        output: Vec<(Duration, Vec<u8>)>,
        notes: HashMap<String, Duration>,
    }

    impl Recording {
        fn parse(text: &str) -> Self {
            use base64::Engine;
            let mut recording = Self {
                output: Vec::new(),
                notes: HashMap::new(),
            };
            for line in text.lines() {
                let (at, kind, data): (f64, String, String) = serde_json::from_str(line).unwrap();
                let at = Duration::from_secs_f64(at);
                let data = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap();
                match kind.as_str() {
                    "out" => recording.output.push((at, data)),
                    "note" => {
                        recording.notes.insert(String::from_utf8(data).unwrap(), at);
                    }
                    _ => {}
                }
            }
            recording
        }

        fn note(&self, name: &str) -> Duration {
            self.notes[name]
        }

        /// Samples the screen every 300 ms (the detector tick) from `offset`.
        fn replay(&self, offset: Duration, mut tick: impl FnMut(Duration, &ScreenSnapshot)) {
            let end = self.output.last().unwrap().0 + Duration::from_secs(2);
            let mut screen = crate::pty::screen::LiveScreen::new(120, 40);
            let mut pending = self.output.iter().enumerate().peekable();
            let mut at = offset;
            while at <= end {
                while let Some((index, (_, bytes))) = pending.next_if(|(_, (t, _))| *t <= at) {
                    let data = crate::pty::replay::Output::Data(bytes.clone().into());
                    screen.push(&data, index as u64 + 1);
                }
                tick(at, &screen.snapshot());
                at += Duration::from_millis(300);
            }
        }
    }

    #[test]
    fn recorded_claude_dialogs_block_with_and_without_hooks() {
        let detector = Detector::new(None);
        for text in CLAUDE_DIALOGS {
            let recording = Recording::parse(text);
            let dialog = recording.note("dialog wait: hit");
            let answered = recording.note("approve");
            // Claude fires PermissionRequest for every dialog, AskUserQuestion included.
            let hooks = [
                (recording.note("submit"), AgentEvent::TurnStart),
                (dialog, AgentEvent::PermissionRequest),
                (answered, AgentEvent::ToolFinished),
                (
                    answered + Duration::from_millis(1700),
                    AgentEvent::TurnFinished,
                ),
            ];
            for with_hooks in [false, true] {
                for offset in (0..300).step_by(50).map(Duration::from_millis) {
                    let start = Instant::now();
                    let mut agent = claude(start);
                    let mut events = hooks.iter().filter(|_| with_hooks).peekable();
                    let mut states: Vec<AgentState> = Vec::new();
                    recording.replay(offset, |at, screen| {
                        while let Some((_, event)) = events.next_if(|(t, _)| *t <= at) {
                            agent.apply(report(*event, "s", None), screen.revision, start + at);
                        }
                        agent.scan_screen(&detector, screen, start + at);
                        let state = agent.status.state.clone();
                        if at >= dialog + Duration::from_millis(300) && at < answered {
                            assert_eq!(state, AgentState::Blocked, "{offset:?} {at:?}");
                            // So `osc_title_working`, which outranks every blocker,
                            // cannot hide a dialog.
                            assert!(screen.title.starts_with('✳'), "{:?}", screen.title);
                        }
                        if states.last() != Some(&state) && state != AgentState::Unknown {
                            states.push(state);
                        }
                    });
                    let last = if with_hooks {
                        AgentState::Done
                    } else {
                        AgentState::Idle
                    };
                    // The trust dialog, its prompt, the turn, its dialog, and the end.
                    assert_eq!(
                        states,
                        [
                            AgentState::Blocked,
                            AgentState::Idle,
                            AgentState::Working,
                            AgentState::Blocked,
                            AgentState::Working,
                            last,
                        ],
                        "hooks: {with_hooks}, offset: {offset:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn recorded_agy_turns_settle_idle_and_block_on_approval() {
        let detector = Detector::new(None);
        let recording = Recording::parse(include_str!(
            "detection/fixtures/agy-1.4.10-command-approval.jsonl"
        ));
        let trusted = recording.note("trust: sent");
        let dialog = recording.note("requesting permission for:: hit");
        let answered = recording.note("approve: sent");
        for offset in (0..300).step_by(50).map(Duration::from_millis) {
            let start = Instant::now();
            let process = AgentProcess {
                pid: 10,
                start_time: 5,
            };
            let mut agent = AgentLifecycle::detected(process, "agy".into(), start);
            let mut states: Vec<AgentState> = Vec::new();
            recording.replay(offset, |at, screen| {
                agent.scan_screen(&detector, screen, start + at);
                let state = agent.status.state.clone();
                if at >= dialog + Duration::from_millis(300) && at < answered {
                    assert_eq!(state, AgentState::Blocked, "{offset:?} {at:?}");
                }
                if at > trusted && states.last() != Some(&state) && state != AgentState::Unknown {
                    states.push(state);
                }
            });
            // Two turns, the second with a command approval.
            assert_eq!(
                states,
                [
                    AgentState::Idle,
                    AgentState::Working,
                    AgentState::Idle,
                    AgentState::Working,
                    AgentState::Blocked,
                    AgentState::Working,
                    AgentState::Idle,
                ],
                "offset: {offset:?}"
            );
        }
    }

    fn tool_call(id: &str) -> ToolCall {
        ToolCall {
            id: Some(id.to_string()),
            input: None,
        }
    }

    fn report(event: AgentEvent, session: &str, turn: Option<&str>) -> AgentReport {
        AgentReport {
            event,
            session_id: Some(session.to_string()),
            turn_id: turn.map(str::to_string),
            tool: None,
            process: None,
            ancestors: Vec::new(),
            agent: None,
            source: Some("hook".to_string()),
            message: None,
            failure: None,
        }
    }

    #[test]
    fn compaction_start_preserves_working_turn() {
        let now = Instant::now();
        let mut agent = AgentLifecycle::explicit(AgentStatus::default(), None, now);
        agent.apply(report(AgentEvent::SessionStart, "s", None), 0, now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        agent.apply(report(AgentEvent::SessionStart, "s", None), 0, now);
        assert_eq!(agent.status.state, AgentState::Working);
    }

    #[test]
    fn a_new_process_resets_a_resumed_session() {
        let now = Instant::now();
        let mut agent = AgentLifecycle::explicit(AgentStatus::default(), None, now);
        let mut start = report(AgentEvent::SessionStart, "s", None);
        start.process = Some(AgentProcess {
            pid: 42,
            start_time: 7,
        });
        agent.apply(start, 0, now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        let mut resume = report(AgentEvent::SessionStart, "s", None);
        resume.process = Some(AgentProcess {
            pid: 43,
            start_time: 8,
        });
        agent.apply(resume, 0, now);
        assert_eq!(agent.status.state, AgentState::Idle);
        assert_eq!(agent.process.unwrap().pid, 43);
    }

    #[test]
    fn late_events_cannot_overwrite_a_new_turn_or_session() {
        let now = Instant::now();
        let mut agent = AgentLifecycle::explicit(AgentStatus::default(), None, now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("old")), 0, now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("new")), 0, now);
        assert_eq!(
            agent.apply(report(AgentEvent::TurnFinished, "s", Some("old")), 0, now),
            None
        );
        assert_eq!(agent.status.state, AgentState::Working);
        let mut unscoped = report(AgentEvent::TurnFinished, "s", None);
        assert_eq!(agent.apply(unscoped, 0, now), None);
        unscoped = report(AgentEvent::TurnFinished, "s", Some("new"));
        unscoped.session_id = None;
        assert_eq!(agent.apply(unscoped, 0, now), None);
        agent.apply(report(AgentEvent::SessionStart, "next", None), 0, now);
        assert_eq!(
            agent.apply(
                report(AgentEvent::PermissionRequest, "s", Some("old")),
                0,
                now
            ),
            None
        );
        assert!(!agent.matches_session(Some("s")));
        assert_eq!(agent.status.state, AgentState::Idle);
    }

    #[test]
    fn repeated_and_late_turn_starts_cannot_revive_a_turn() {
        let now = Instant::now();
        let mut agent = AgentLifecycle::explicit(AgentStatus::default(), None, now);
        let apply = |agent: &mut AgentLifecycle, event, turn| {
            agent.apply(report(event, "s", Some(turn)), 0, now)
        };
        apply(&mut agent, AgentEvent::TurnStart, "a");
        apply(&mut agent, AgentEvent::PermissionRequest, "a");
        // Claude reuses the turn's prompt_id for input queued into it.
        assert_eq!(apply(&mut agent, AgentEvent::TurnStart, "a"), Some(false));
        assert_eq!(agent.status.state, AgentState::Blocked);
        apply(&mut agent, AgentEvent::TurnFinished, "a");
        assert_eq!(apply(&mut agent, AgentEvent::TurnStart, "a"), None);
        assert_eq!(agent.status.state, AgentState::Done);

        apply(&mut agent, AgentEvent::TurnStart, "b");
        apply(&mut agent, AgentEvent::TurnStart, "c");
        for event in [
            AgentEvent::TurnStart,
            AgentEvent::PermissionRequest,
            AgentEvent::TurnFinished,
        ] {
            assert_eq!(apply(&mut agent, event, "b"), None, "{event:?}");
        }
        assert_eq!(agent.status.state, AgentState::Working);
    }

    #[test]
    fn retired_turns_stay_bounded_and_reset_with_the_session() {
        let now = Instant::now();
        let mut agent = AgentLifecycle::explicit(AgentStatus::default(), None, now);
        for turn in 0..20 {
            let turn = turn.to_string();
            agent.apply(report(AgentEvent::TurnStart, "s", Some(&turn)), 0, now);
            agent.apply(report(AgentEvent::TurnFinished, "s", Some(&turn)), 0, now);
        }
        assert_eq!(agent.retired_turns.len(), MAX_RETIRED);
        agent.apply(report(AgentEvent::SessionStart, "next", None), 0, now);
        assert!(agent.retired_turns.is_empty());
    }

    #[test]
    fn tool_ids_outrank_matching_inputs() {
        let call = |id: Option<&str>| ToolCall {
            id: id.map(str::to_string),
            input: Some(ToolInput::new(
                "Bash".into(),
                &serde_json::json!({"command": "ls"}),
            )),
        };
        let now = Instant::now();
        let mut agent = AgentLifecycle::explicit(AgentStatus::default(), None, now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        let mut permission = report(AgentEvent::PermissionRequest, "s", Some("t"));
        permission.tool = Some(call(Some("t2")));
        agent.apply(permission, 0, now);
        let mut other = report(AgentEvent::ToolFinished, "s", Some("t"));
        other.tool = Some(call(Some("t1")));
        agent.apply(other, 0, now);
        assert_eq!(agent.status.state, AgentState::Blocked);
        // Without an id on either side, the input pairs them.
        assert!(call(None).matches(&call(Some("t1"))));
        let mut finished = report(AgentEvent::ToolFinished, "s", Some("t"));
        finished.tool = Some(call(Some("t2")));
        agent.apply(finished, 0, now);
        assert_eq!(agent.status.state, AgentState::Working);
    }

    #[test]
    fn tool_inputs_match_when_approval_adds_fields() {
        let input = |name: &str, value| ToolInput::new(name.into(), &value);
        let asked = input("Ask", serde_json::json!({"questions": ["q"]}));
        let answered = input(
            "Ask",
            serde_json::json!({"questions": ["q"], "answers": {"q": "a"}}),
        );
        assert!(asked.covered_by(&answered));
        assert!(!answered.covered_by(&asked));
        assert!(!asked.covered_by(&input("Ask", serde_json::json!({"questions": ["r"]}))));
        assert!(!asked.covered_by(&input("Bash", serde_json::json!({"questions": ["q"]}))));
        // A key's hash includes its name.
        assert!(!asked.covered_by(&input("Ask", serde_json::json!({"answers": ["q"]}))));
    }

    #[test]
    fn completed_tool_resumes_only_the_matching_blocked_turn() {
        let now = Instant::now();
        let mut agent = AgentLifecycle::explicit(AgentStatus::default(), None, now);
        agent.apply(report(AgentEvent::TurnStart, "s", Some("t")), 0, now);
        let mut permission = report(AgentEvent::PermissionRequest, "s", Some("t"));
        permission.tool = Some(tool_call("approval"));
        agent.apply(permission, 0, now);
        assert_eq!(agent.status.state, AgentState::Blocked);
        assert_eq!(
            agent.apply(report(AgentEvent::ToolFinished, "s", Some("other")), 0, now),
            None
        );
        assert_eq!(agent.status.state, AgentState::Blocked);
        let mut other_tool = report(AgentEvent::ToolFinished, "s", Some("t"));
        other_tool.tool = Some(tool_call("other"));
        agent.apply(other_tool, 0, now);
        assert_eq!(agent.status.state, AgentState::Blocked);
        let mut approved_tool = report(AgentEvent::ToolFinished, "s", Some("t"));
        approved_tool.tool = Some(tool_call("approval"));
        agent.apply(approved_tool, 0, now);
        assert_eq!(agent.status.state, AgentState::Working);
        agent.apply(report(AgentEvent::TurnFinished, "s", Some("t")), 0, now);
        agent.status.state = AgentState::Idle;
        assert_eq!(
            agent.apply(
                report(AgentEvent::PermissionRequest, "s", Some("t")),
                0,
                now
            ),
            None
        );
        assert_eq!(agent.status.state, AgentState::Idle);
    }

    #[test]
    fn process_identity_and_unverified_lease_bound_liveness() {
        let now = Instant::now();
        let mut agent = AgentLifecycle::explicit(AgentStatus::default(), None, now);
        assert!(
            !agent.is_stale(now + UNVERIFIED_AGENT_TTL - Duration::from_secs(1), |_| {
                false
            })
        );
        assert!(agent.is_stale(now + UNVERIFIED_AGENT_TTL, |_| true));
        let mut start = report(AgentEvent::SessionStart, "s", None);
        start.process = Some(AgentProcess {
            pid: 42,
            start_time: 7,
        });
        agent.apply(start, 0, now);
        assert!(!agent.is_stale(now + UNVERIFIED_AGENT_TTL, |p| p.start_time == 7));
        assert!(agent.is_stale(now, |p| p.start_time == 8));
    }
}
