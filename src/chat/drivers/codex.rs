//! Codex's app-server (JSON-RPC over stdio): a thread per chat, a turn per
//! prompt, and approvals as server requests.

use std::collections::{HashMap, VecDeque};

use base64::Engine as _;
use serde_json::{json, Value};

use super::{headline, Driver, Options, Out, Permissions};
use crate::chat::event::{
    Answer, BackgroundKind, BackgroundTask, ChatEvent, ContextUsage, Delivery, FileEdit,
    HostCommand, Location, ModeInfo, OptionKind, PermissionOption, PlanEntry, PlanStatus, Question,
    QuestionOption, ResetKind, SessionInfo, ToolKind, ToolStatus, TurnEnd, TurnUsage,
};

const MAX_OUTPUT: usize = crate::chat::transcript::MAX_OUTPUT;

enum Pending {
    /// Command and file change approvals take a decision.
    Decision,
    /// Permission requests grant what they asked.
    Permissions(Value),
    UserInput,
    Elicitation(Option<serde_json::Map<String, Value>>),
}

pub struct Codex {
    options: Options,
    info: SessionInfo,
    thread: Option<String>,
    turn: Option<String>,
    running: bool,
    next_id: u64,
    /// Our requests awaiting a reply, by id: what they were.
    requests: HashMap<u64, &'static str>,
    /// Server requests awaiting an answer, by our string form of their id.
    pending: HashMap<String, (Value, Pending)>,
    /// Prompts waiting for a thread or for the new turn's ID.
    waiting: VecDeque<Vec<Value>>,
    /// A halt came before the running turn's ID: interrupt it once known.
    halting: bool,
    /// Why no thread opened: prompts are refused with it.
    failed: Option<String>,
    /// Steers by request id, until Codex commits their input to the turn
    /// (a `userMessage` item with their client id): a turn may end first.
    steering: HashMap<u64, Steer>,
    /// Prompts sent now: the running turn is interrupted, and they start
    /// the next one, ahead of `waiting`, which waits for them.
    superseding: Vec<Vec<Value>>,
    /// The `turn/interrupt` sent for them, until its turn ends or Codex
    /// refuses.
    superseding_request: Option<u64>,
    /// `turn/interrupt` requests by id: the turn each stops.
    interrupts: HashMap<u64, String>,
    images: Option<crate::ws::nvim::PrivateDir>,
    usage: Option<TurnUsage>,
    context: Option<ContextUsage>,
    /// `model/list`, by model.
    models: Option<HashMap<String, ModelEfforts>>,
    failure: Option<String>,
    /// The thread's workspace-write sandbox, with the user's writable roots
    /// and network access, for switching back to it.
    workspace: Option<Value>,
    /// The approvals reviewer of modes other than Auto: the thread's own,
    /// unless that was Auto's.
    reviewer: String,
    /// A mode picked for the next turn: Codex changes modes only with one.
    next_mode: Option<Permissions>,
    /// `turn/start` requests carrying a mode, shown once accepted.
    mode_requests: HashMap<u64, Permissions>,
    /// `config/read` answered, or failed.
    config_read: bool,
    /// Unified exec commands not yet completed, in start order.
    terminals: Vec<Terminal>,
    /// Running sub-agents: their thread and description.
    agents: Vec<(String, String)>,
    /// Every sub-agent this thread started, by thread: its description.
    agent_names: HashMap<String, String>,
    /// The background work last reported.
    background: Vec<BackgroundTask>,
}

/// A `turn/steer` whose input Codex hasn't committed to the turn yet.
struct Steer {
    /// Its `clientUserMessageId`, which the committed item's `clientId` echoes.
    client: String,
    input: Vec<Value>,
    /// Codex accepted it into the turn's input queue, which an interrupt
    /// drops.
    accepted: bool,
}

/// A command with a process (unified exec), which may outlive its turn.
struct Terminal {
    id: String,
    command: String,
    /// Its turn ended first: its completion comes late.
    outlived: bool,
    /// In the background work: interrupts and resyncs take it out.
    counted: bool,
}

/// The mode menu's ids, as `[chat] permissions` names them.
pub(super) fn mode_id(permissions: Permissions) -> &'static str {
    match permissions {
        Permissions::Ask => "ask",
        Permissions::AcceptEdits => "accept-edits",
        Permissions::Auto => "auto",
        Permissions::Bypass => "bypass",
    }
}

pub(super) fn permissions_of(mode: &str) -> Option<Permissions> {
    [
        Permissions::Ask,
        Permissions::AcceptEdits,
        Permissions::Auto,
        Permissions::Bypass,
    ]
    .into_iter()
    .find(|p| mode_id(*p) == mode)
}

fn modes() -> Vec<ModeInfo> {
    [
        (Permissions::Ask, "Ask"),
        (Permissions::AcceptEdits, "Accept edits"),
        (Permissions::Auto, "Auto"),
        (Permissions::Bypass, "Bypass permissions"),
    ]
    .into_iter()
    .map(|(permissions, name)| ModeInfo {
        id: mode_id(permissions).into(),
        name: name.into(),
    })
    .collect()
}

fn auto_reviewer(reviewer: &Value) -> bool {
    matches!(reviewer.as_str(), Some("auto_review" | "guardian_subagent"))
}

/// The mode a thread's settings amount to, if one of ours.
fn mode_of(approval: &Value, reviewer: &Value, sandbox: &Value) -> Option<Permissions> {
    match (approval.as_str()?, sandbox["type"].as_str()?) {
        ("never", "dangerFullAccess") => Some(Permissions::Bypass),
        ("untrusted", "workspaceWrite") => Some(Permissions::Ask),
        ("on-request", "workspaceWrite") if auto_reviewer(reviewer) => Some(Permissions::Auto),
        ("on-request", "workspaceWrite") => Some(Permissions::AcceptEdits),
        _ => None,
    }
}

/// A model's efforts and its default effort.
type ModelEfforts = (Vec<String>, Option<String>);

impl Codex {
    pub fn new(options: Options) -> Self {
        let info = SessionInfo {
            session_id: options.resume.clone(),
            model: options.model.clone(),
            mode: Some(mode_id(options.permissions).into()),
            modes: modes(),
            effort: options.effort.clone(),
            ..SessionInfo::default()
        };
        Self {
            options,
            info,
            thread: None,
            turn: None,
            running: false,
            next_id: 0,
            requests: HashMap::new(),
            pending: HashMap::new(),
            waiting: VecDeque::new(),
            halting: false,
            steering: HashMap::new(),
            superseding: Vec::new(),
            superseding_request: None,
            interrupts: HashMap::new(),
            failed: None,
            images: None,
            usage: None,
            context: None,
            models: None,
            failure: None,
            workspace: None,
            reviewer: "user".into(),
            next_mode: None,
            mode_requests: HashMap::new(),
            config_read: false,
            terminals: Vec::new(),
            agents: Vec::new(),
            agent_names: HashMap::new(),
            background: Vec::new(),
        }
    }

    /// A `turn/start`'s overrides for `mode`, which last for later turns.
    /// Workspace-write keeps the thread's own sandbox fields: omitted ones
    /// would default to no extra roots and no network.
    fn mode_params(&self, mode: Permissions, params: &mut Value) {
        let workspace = || {
            self.workspace
                .clone()
                .unwrap_or_else(|| json!({ "type": "workspaceWrite" }))
        };
        let (approval, reviewer, sandbox) = match mode {
            Permissions::Ask => ("untrusted", self.reviewer.as_str(), workspace()),
            Permissions::AcceptEdits => ("on-request", self.reviewer.as_str(), workspace()),
            Permissions::Auto => ("on-request", "auto_review", workspace()),
            Permissions::Bypass => (
                "never",
                self.reviewer.as_str(),
                json!({ "type": "dangerFullAccess" }),
            ),
        };
        params["approvalPolicy"] = json!(approval);
        params["approvalsReviewer"] = json!(reviewer);
        params["sandboxPolicy"] = sandbox;
    }

    /// Takes in the thread's settings, from a thread response or an update,
    /// returning the mode they amount to.
    fn settings(
        &mut self,
        approval: &Value,
        reviewer: &Value,
        sandbox: &Value,
    ) -> Option<&'static str> {
        if sandbox["type"] == "workspaceWrite" {
            let mut sandbox = sandbox.clone();
            // The next turn adds them, keeping the user's own roots.
            if self.add_roots(&mut sandbox) && self.next_mode.is_none() {
                self.next_mode = mode_of(approval, reviewer, &sandbox);
            }
            self.workspace = Some(sandbox);
        }
        mode_of(approval, reviewer, sandbox).map(mode_id)
    }

    /// Adds `add_dirs` to a workspace-write sandbox's writable roots.
    /// Returns whether any was missing.
    fn add_roots(&self, sandbox: &mut Value) -> bool {
        if self.options.add_dirs.is_empty() {
            return false;
        }
        if !sandbox["writableRoots"].is_array() {
            sandbox["writableRoots"] = json!([]);
        }
        let Some(roots) = sandbox["writableRoots"].as_array_mut() else {
            return false;
        };
        let mut added = false;
        for dir in &self.options.add_dirs {
            if !roots.iter().any(|root| root == dir) {
                roots.push(json!(dir));
                added = true;
            }
        }
        added
    }

    fn show_mode(&mut self, mode: Option<&str>, out: &mut Out) {
        if self.info.mode.as_deref() != mode {
            self.info.mode = mode.map(str::to_owned);
            out.event(ChatEvent::SessionInfo {
                info: self.info.clone(),
            });
        }
    }

    /// Fits the effort to the model, once `model/list` named its efforts: an
    /// override it doesn't take gives way to its default.
    fn fit_effort(&mut self) {
        let Some(models) = &self.models else {
            return;
        };
        let Some((efforts, default)) = self.info.model.as_ref().and_then(|m| models.get(m)) else {
            self.info.efforts = None;
            return;
        };
        self.info.efforts = Some(efforts.clone());
        let takes = |effort: &Option<String>| effort.as_ref().is_some_and(|e| efforts.contains(e));
        if self.options.effort.is_some() && !takes(&self.options.effort) {
            self.options.effort = default.clone();
        }
        if !takes(&self.info.effort) {
            self.info.effort = self.options.effort.clone().or_else(|| default.clone());
        }
    }

    fn request(&mut self, method: &'static str, params: Value, out: &mut Out) {
        self.next_id += 1;
        self.requests.insert(self.next_id, method);
        out.write(json!({ "id": self.next_id, "method": method, "params": params }));
    }

    /// The approval policy, sandbox, and approvals reviewer, which only
    /// `Auto` sets, so other modes keep the user's `approvals_reviewer`.
    fn policy(&self) -> (&'static str, &'static str, Option<&'static str>) {
        match self.options.permissions {
            Permissions::Ask => ("untrusted", "workspace-write", None),
            Permissions::AcceptEdits => ("on-request", "workspace-write", None),
            // As the TUI's `--approve-for-me`.
            Permissions::Auto => ("on-request", "workspace-write", Some("auto_review")),
            Permissions::Bypass => ("never", "danger-full-access", None),
        }
    }

    fn input(
        &mut self,
        text: &str,
        images: &[crate::chat::event::ChatImage],
    ) -> Result<Vec<Value>, String> {
        let mut input = vec![json!({ "type": "text", "text": text })];
        for image in images {
            let extension =
                crate::paste_image::extension(&image.mime).ok_or("unsupported image type")?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(&image.data)
                .map_err(|_| "invalid image data")?;
            if self.images.is_none() {
                self.images = Some(crate::ws::nvim::PrivateDir::new()?);
            }
            let path =
                crate::paste_image::save_in(self.images.as_ref().unwrap(), extension, &bytes)?;
            input.push(json!({
                "type": "localImage",
                "path": path,
            }));
        }
        Ok(input)
    }

    fn prompt(&mut self, input: Vec<Value>, out: &mut Out) {
        let thread = self.thread.clone().expect("thread is ready");
        match (&self.turn, self.running) {
            (Some(turn), true) => {
                let client = format!("oodi-steer-{}", self.next_id + 1);
                let params = json!({
                    "threadId": thread,
                    "expectedTurnId": turn,
                    "input": input,
                    "clientUserMessageId": client,
                });
                self.request("turn/steer", params, out);
                let steer = Steer {
                    client,
                    input,
                    accepted: false,
                };
                self.steering.insert(self.next_id, steer);
            }
            _ => {
                let mut params = json!({ "threadId": thread, "input": input });
                if let Some(effort) = &self.options.effort {
                    params["effort"] = json!(effort);
                }
                if let Some(model) = &self.options.model {
                    params["model"] = json!(model);
                }
                let mode = self.next_mode.take();
                if let Some(mode) = mode {
                    self.mode_params(mode, &mut params);
                }
                self.request("turn/start", params, out);
                if let Some(mode) = mode {
                    self.mode_requests.insert(self.next_id, mode);
                }
                self.running = true;
                self.failure = None;
                out.event(ChatEvent::TurnStarted);
            }
        }
    }

    /// Interrupts the turn a halt or a prompt sent now came before.
    fn halt_late(&mut self, out: &mut Out) {
        if std::mem::take(&mut self.halting)
            && self.turn.is_some()
            && self.command(HostCommand::Interrupt, out).is_ok()
            && !self.superseding.is_empty()
        {
            self.superseding_request = Some(self.next_id);
        }
    }

    fn send_waiting(&mut self, out: &mut Out) {
        // A turn switching to workspace-write waits for the user's settings
        // when the thread has none of its own (it started in Bypass).
        let unsettled = !self.config_read
            && self.workspace.is_none()
            && self
                .next_mode
                .is_some_and(|mode| mode != Permissions::Bypass);
        // Nothing steers a turn being stopped for prompts sent now.
        if self.stopping() {
            return;
        }
        while self.thread.is_some() && (!self.running || self.turn.is_some()) {
            if !self.running && unsettled {
                break;
            }
            let Some(input) = self.waiting.pop_front() else {
                break;
            };
            self.prompt(input, out);
        }
    }

    /// A turn is being stopped for prompts sent now.
    fn stopping(&self) -> bool {
        !self.superseding.is_empty() && (self.superseding_request.is_some() || self.halting)
    }

    /// At a turn's end, the steers Codex hasn't committed that are to be
    /// sent again: all of them if it was interrupted for prompts sent now
    /// (it drops accepted input on an interrupt, and refuses later ones).
    /// Otherwise accepted ones are forgotten (a turn ending by itself took
    /// them in; a plain interrupt drops them, as Stop means), and refusals
    /// of the rest requeue them.
    fn uncommitted_steers(&mut self, superseded: bool) -> Vec<Vec<Value>> {
        if !superseded {
            self.steering.retain(|_, steer| !steer.accepted);
            return Vec::new();
        }
        let mut steers: Vec<_> = self.steering.drain().collect();
        steers.sort_unstable_by_key(|(id, _)| *id);
        steers.into_iter().map(|(_, steer)| steer.input).collect()
    }

    /// Puts prompts sent now first in `waiting`, once their turn ended: one
    /// starts the next turn, the rest steer it. Returns whether there were any.
    fn unsupersede(&mut self) -> bool {
        let now = std::mem::take(&mut self.superseding);
        let any = !now.is_empty();
        for input in now.into_iter().rev() {
            self.waiting.push_front(input);
        }
        any
    }

    fn on_response(&mut self, id: u64, message: &Value, out: &mut Out) {
        let Some(method) = self.requests.remove(&id) else {
            return;
        };
        if method == "turn/interrupt" {
            let target = self.interrupts.remove(&id);
            let Some(error) = message.get("error") else {
                return;
            };
            let superseding = self.superseding_request == Some(id);
            if superseding {
                self.superseding_request = None;
            }
            // Its turn ended first; for prompts sent now, `turn/completed`
            // sent them.
            if !self.running || self.turn != target {
                return;
            }
            // Refused while the turn runs: prompts sent now wait for its
            // end, and steering goes on.
            if superseding {
                let text = error["message"].as_str().unwrap_or("request failed");
                out.event(ChatEvent::Error {
                    message: format!(
                        "Codex didn't stop the turn: {text}. The message is sent when it ends."
                    ),
                });
                self.send_waiting(out);
                return;
            }
        }
        if method == "turn/steer" {
            // None: requeued as its turn ended, or dropped by a halt.
            let Some(steer) = self.steering.get_mut(&id) else {
                return;
            };
            if message.get("error").is_none() {
                steer.accepted = true;
                return;
            }
            // Refused, as its turn ended: it starts the next one.
            if let Some(steer) = self.steering.remove(&id) {
                self.waiting.push_front(steer.input);
            }
            if !self.running {
                self.send_waiting(out);
            }
            return;
        }
        // A refused turn keeps the mode it would have changed.
        let mode = self.mode_requests.remove(&id);
        if let Some(error) = message.get("error") {
            let text = error["message"]
                .as_str()
                .unwrap_or("request failed")
                .to_string();
            match method {
                "thread/start" | "thread/resume" => {
                    let unsent = std::mem::take(&mut self.waiting).len();
                    let message = match unsent {
                        0 => format!("Codex couldn't start the thread: {text}"),
                        1 => format!(
                            "Codex couldn't start the thread: {text}. A message wasn't sent."
                        ),
                        n => format!(
                            "Codex couldn't start the thread: {text}. {n} messages weren't sent."
                        ),
                    };
                    out.event(ChatEvent::Error {
                        message: message.clone(),
                    });
                    self.failed = Some(message);
                }
                "turn/start" if self.running => {
                    self.running = false;
                    self.halting = false;
                    self.superseding_request = None;
                    self.unsupersede();
                    out.event(ChatEvent::TurnEnded {
                        reason: TurnEnd::Error,
                        usage: None,
                        message: Some(text),
                    });
                    self.send_waiting(out);
                }
                // Older Codex: switches use workspace-write's defaults.
                "config/read" => {
                    self.config_read = true;
                    self.send_waiting(out);
                }
                // Older Codex: efforts aren't checked.
                "model/list" => {}
                // Older Codex: nothing to resync.
                "thread/backgroundTerminals/list" => {}
                _ => out.event(ChatEvent::Error { message: text }),
            }
            return;
        }
        let result = &message["result"];
        match method {
            "thread/start" | "thread/resume" => {
                let thread = &result["thread"];
                self.thread = thread["id"].as_str().map(str::to_owned);
                self.info.session_id = self.thread.clone();
                if let Some(model) = result["model"].as_str().or(thread["model"].as_str()) {
                    self.info.model = Some(model.into());
                }
                if self.options.effort.is_none() {
                    self.info.effort = result["reasoningEffort"].as_str().map(str::to_owned);
                }
                let reviewer = &result["approvalsReviewer"];
                if let Some(reviewer) = reviewer.as_str().filter(|_| !auto_reviewer(reviewer)) {
                    self.reviewer = reviewer.into();
                }
                let mode = self.settings(&result["approvalPolicy"], reviewer, &result["sandbox"]);
                self.info.mode = mode.map(str::to_owned);
                self.fit_effort();
                out.event(ChatEvent::SessionInfo {
                    info: self.info.clone(),
                });
                if method == "thread/resume" {
                    if let Some(thread) = self.thread.clone() {
                        self.request(
                            "thread/backgroundTerminals/list",
                            json!({ "threadId": thread }),
                            out,
                        );
                    }
                }
                self.send_waiting(out);
            }
            "thread/backgroundTerminals/list" => self.resync_terminals(result, out),
            "model/list" => {
                let models = result["data"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|entry| {
                        let id = entry["model"].as_str().or(entry["id"].as_str())?;
                        let efforts = entry["supportedReasoningEfforts"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter_map(|e| e["reasoningEffort"].as_str().map(str::to_owned))
                            .collect();
                        let default = entry["defaultReasoningEffort"].as_str().map(str::to_owned);
                        Some((id.to_owned(), (efforts, default)))
                    })
                    .collect();
                self.models = Some(models);
                let before = self.info.clone();
                self.fit_effort();
                if self.info != before {
                    out.event(ChatEvent::SessionInfo {
                        info: self.info.clone(),
                    });
                }
            }
            "config/read" if self.workspace.is_none() => {
                let config = &result["config"]["sandbox_workspace_write"];
                let mut workspace = json!({ "type": "workspaceWrite" });
                for (from, to) in [
                    ("writable_roots", "writableRoots"),
                    ("network_access", "networkAccess"),
                    ("exclude_tmpdir_env_var", "excludeTmpdirEnvVar"),
                    ("exclude_slash_tmp", "excludeSlashTmp"),
                ] {
                    if let Some(value) = config.get(from).filter(|v| !v.is_null()) {
                        workspace[to] = value.clone();
                    }
                }
                self.add_roots(&mut workspace);
                self.workspace = Some(workspace);
                self.config_read = true;
                self.send_waiting(out);
            }
            "config/read" => {
                self.config_read = true;
                self.send_waiting(out);
            }
            "turn/start" => {
                if let Some(mode) = mode {
                    self.show_mode(Some(mode_id(mode)), out);
                }
                if let Some(turn) = result["turn"]["id"].as_str() {
                    self.turn = Some(turn.into());
                    self.halt_late(out);
                    self.send_waiting(out);
                }
            }
            _ => {}
        }
    }

    fn on_request(&mut self, id: Value, method: &str, params: &Value, out: &mut Out) {
        let key = id.to_string();
        let item = params["itemId"].as_str().map(str::to_owned);
        let decisions = |session: &str| {
            vec![
                PermissionOption {
                    id: "accept".into(),
                    label: "Allow once".into(),
                    kind: OptionKind::AllowOnce,
                },
                PermissionOption {
                    id: "acceptForSession".into(),
                    label: session.into(),
                    kind: OptionKind::AllowAlways,
                },
                PermissionOption {
                    id: "decline".into(),
                    label: "Deny".into(),
                    kind: OptionKind::RejectOnce,
                },
                PermissionOption {
                    id: "cancel".into(),
                    label: "Deny and stop".into(),
                    kind: OptionKind::RejectAlways,
                },
            ]
        };
        match method {
            "item/commandExecution/requestApproval" => {
                let command = params["command"].as_str().unwrap_or("a command");
                self.pending.insert(key.clone(), (id, Pending::Decision));
                out.event(ChatEvent::Permission {
                    request_id: key,
                    title: format!("Run {}", headline(unwrap_shell(command))),
                    detail: params["reason"].as_str().map(str::to_owned),
                    tool_call_id: item,
                    options: decisions("Allow for this session"),
                });
            }
            "item/fileChange/requestApproval" => {
                self.pending.insert(key.clone(), (id, Pending::Decision));
                out.event(ChatEvent::Permission {
                    request_id: key,
                    title: "Edit files".into(),
                    detail: params["reason"].as_str().map(str::to_owned),
                    tool_call_id: item,
                    options: decisions("Allow these files for this session"),
                });
            }
            "item/permissions/requestApproval" => {
                let permissions = params["permissions"].clone();
                self.pending
                    .insert(key.clone(), (id, Pending::Permissions(permissions.clone())));
                out.event(ChatEvent::Permission {
                    request_id: key,
                    title: "Grant more access".into(),
                    detail: params["reason"]
                        .as_str()
                        .map(str::to_owned)
                        .or_else(|| Some(permissions.to_string())),
                    tool_call_id: item,
                    options: vec![
                        PermissionOption {
                            id: "turn".into(),
                            label: "Allow for this turn".into(),
                            kind: OptionKind::AllowOnce,
                        },
                        PermissionOption {
                            id: "session".into(),
                            label: "Allow for this session".into(),
                            kind: OptionKind::AllowAlways,
                        },
                        PermissionOption {
                            id: "deny".into(),
                            label: "Deny".into(),
                            kind: OptionKind::RejectOnce,
                        },
                    ],
                });
            }
            "item/tool/requestUserInput" => {
                let questions = params["questions"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|q| Question {
                        id: q["id"].as_str().unwrap_or_default().into(),
                        header: q["header"].as_str().map(str::to_owned),
                        question: q["question"].as_str().unwrap_or_default().into(),
                        options: q["options"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .map(|o| QuestionOption {
                                label: o["label"].as_str().unwrap_or_default().into(),
                                description: o["description"].as_str().map(str::to_owned),
                            })
                            .collect(),
                        multi_select: false,
                    })
                    .collect();
                self.pending.insert(key.clone(), (id, Pending::UserInput));
                out.event(ChatEvent::Question {
                    request_id: key,
                    questions,
                });
            }
            "mcpServer/elicitation/request" => {
                let server = params["serverName"].as_str().unwrap_or("An MCP server");
                let message = params["message"].as_str();
                let fields = params["requestedSchema"]["properties"].as_object().cloned();
                let event = if let Some(fields) =
                    fields.as_ref().filter(|fields| !fields.is_empty())
                {
                    let questions = fields
                        .iter()
                        .enumerate()
                        .map(|(index, (id, field))| Question {
                            id: id.clone(),
                            question: field["title"].as_str().unwrap_or(id).into(),
                            header: (index == 0).then_some(message).flatten().map(str::to_owned),
                            options: elicitation_options(field),
                            multi_select: field["type"] == "array",
                        })
                        .collect();
                    ChatEvent::Question {
                        request_id: key.clone(),
                        questions,
                    }
                } else {
                    let detail = [message, params["url"].as_str()]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                        .join("\n");
                    ChatEvent::Permission {
                        request_id: key.clone(),
                        title: format!("{server} asks to continue"),
                        detail: Some(detail),
                        tool_call_id: None,
                        options: vec![
                            PermissionOption {
                                id: "accept".into(),
                                label: "Accept".into(),
                                kind: OptionKind::AllowOnce,
                            },
                            PermissionOption {
                                id: "decline".into(),
                                label: "Decline".into(),
                                kind: OptionKind::RejectOnce,
                            },
                        ],
                    }
                };
                self.pending.insert(key, (id, Pending::Elicitation(fields)));
                out.event(event);
            }
            _ => out.write(json!({
                "id": id,
                "error": { "code": -32601, "message": "not supported by oodi" },
            })),
        }
    }

    fn report_background(&mut self, out: &mut Out) {
        let terminals = self
            .terminals
            .iter()
            .filter(|terminal| terminal.counted)
            .map(|terminal| BackgroundTask {
                id: terminal.id.clone(),
                kind: BackgroundKind::Shell,
                description: headline(unwrap_shell(&terminal.command)),
            });
        let agents = self
            .agents
            .iter()
            .map(|(thread, description)| BackgroundTask {
                id: thread.clone(),
                kind: BackgroundKind::Agent,
                description: description.clone(),
            });
        let tasks: Vec<_> = terminals.chain(agents).collect();
        if tasks != self.background {
            self.background = tasks.clone();
            out.event(ChatEvent::Background { tasks });
        }
    }

    /// The turn ended: its open commands run on in the background, unless
    /// it was interrupted, which ends the wait for all background work.
    fn outlive_turn(&mut self, interrupted: bool, out: &mut Out) {
        for terminal in &mut self.terminals {
            if !terminal.outlived {
                terminal.outlived = true;
                terminal.counted = true;
                if !interrupted {
                    out.event(tool_update(
                        terminal.id.clone(),
                        ToolStatus::Completed,
                        Some("Running in the background.".into()),
                        Vec::new(),
                    ));
                }
            }
            if interrupted {
                terminal.counted = false;
            }
        }
        if interrupted {
            self.agents.clear();
        }
        self.report_background(out);
    }

    /// A sub-agent of ours is running; `description` names one not seen yet.
    fn agent_running(&mut self, thread: &str, description: impl FnOnce() -> String) {
        let name = self
            .agent_names
            .entry(thread.to_owned())
            .or_insert_with(description)
            .clone();
        if !self.agents.iter().any(|(agent, _)| agent == thread) {
            self.agents.push((thread.to_owned(), name));
        }
    }

    fn agent_ended(&mut self, thread: &str) {
        self.agents.retain(|(agent, _)| agent != thread);
    }

    /// `thread/backgroundTerminals/list`, after a resume: what still runs.
    fn resync_terminals(&mut self, result: &Value, out: &mut Out) {
        let Some(data) = result["data"].as_array() else {
            return;
        };
        // A turn's own commands aren't background work yet.
        if self.running {
            return;
        }
        if result["nextCursor"].is_null() {
            for terminal in &mut self.terminals {
                terminal.counted = data.iter().any(|t| t["itemId"] == terminal.id.as_str());
            }
        }
        for listed in data {
            let Some(id) = listed["itemId"].as_str() else {
                continue;
            };
            match self.terminals.iter_mut().find(|t| t.id == id) {
                Some(terminal) => {
                    terminal.outlived = true;
                    terminal.counted = true;
                }
                None => self.terminals.push(Terminal {
                    id: id.to_owned(),
                    command: listed["command"].as_str().unwrap_or_default().to_owned(),
                    outlived: true,
                    counted: true,
                }),
            }
        }
        self.report_background(out);
    }

    fn on_item(&mut self, item: &Value, completed: bool, out: &mut Out) {
        // A steer's input committed to the turn: no interrupt drops it now.
        if let Some(client) = item["clientId"]
            .as_str()
            .filter(|_| item["type"] == "userMessage")
        {
            self.steering.retain(|_, steer| steer.client != client);
        }
        let id = item["id"].as_str().unwrap_or_default().to_string();
        let status = match item["status"].as_str() {
            Some("completed") => ToolStatus::Completed,
            Some("failed" | "declined") => ToolStatus::Failed,
            _ if completed => ToolStatus::Completed,
            _ => ToolStatus::Running,
        };
        match item["type"].as_str() {
            Some("agentMessage") if completed => out.event(ChatEvent::AssistantMessage {
                id,
                text: item["text"].as_str().unwrap_or_default().into(),
            }),
            Some("reasoning") if completed => {
                let text = item["summary"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n\n");
                if !text.is_empty() {
                    out.event(ChatEvent::Thinking { id, text });
                }
            }
            Some("contextCompaction") if completed => out.event(ChatEvent::ContextReset {
                kind: ResetKind::Compacted,
                trigger: None,
            }),
            Some("plan") if completed => {
                let text = item["text"].as_str().unwrap_or_default().to_string();
                out.event(ChatEvent::AssistantMessage { id, text });
            }
            Some("commandExecution") => {
                if completed {
                    let mut output = item["aggregatedOutput"]
                        .as_str()
                        .unwrap_or_default()
                        .to_string();
                    crate::chat::event::truncate(&mut output, MAX_OUTPUT);
                    let status = match item["exitCode"].as_i64() {
                        Some(code) if code != 0 => ToolStatus::Failed,
                        _ => status,
                    };
                    let terminal = self
                        .terminals
                        .iter()
                        .position(|terminal| terminal.id == id)
                        .map(|index| self.terminals.remove(index));
                    let id = match terminal {
                        // Its turn is over: a row of its own, after it.
                        Some(terminal) if terminal.outlived => {
                            let command = item["command"].as_str().unwrap_or(&terminal.command);
                            let late = format!("{id}:ended");
                            out.event(ChatEvent::ToolCall {
                                id: late.clone(),
                                kind: ToolKind::Execute,
                                title: format!("{} (background)", headline(unwrap_shell(command))),
                                input: json!({ "command": command, "cwd": item["cwd"] }),
                                locations: Vec::new(),
                                edits: Vec::new(),
                            });
                            late
                        }
                        _ => id,
                    };
                    out.event(tool_update(id, status, Some(output), Vec::new()));
                    self.report_background(out);
                } else {
                    let command = item["command"].as_str().unwrap_or_default();
                    // Unified exec: it may run on after the turn.
                    if item["processId"].is_string()
                        && !self.terminals.iter().any(|terminal| terminal.id == id)
                    {
                        self.terminals.push(Terminal {
                            id: id.clone(),
                            command: command.to_owned(),
                            outlived: false,
                            counted: false,
                        });
                    }
                    let kind = match item["commandActions"][0]["type"].as_str() {
                        Some("read") => ToolKind::Read,
                        Some("search" | "listFiles") => ToolKind::Search,
                        _ => ToolKind::Execute,
                    };
                    out.event(ChatEvent::ToolCall {
                        id,
                        kind,
                        title: headline(unwrap_shell(command)),
                        input: json!({ "command": command, "cwd": item["cwd"] }),
                        locations: Vec::new(),
                        edits: Vec::new(),
                    });
                }
            }
            Some("fileChange") => {
                let edits: Vec<_> = item["changes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|change| {
                        let path = change["path"].as_str().unwrap_or_default().to_string();
                        let diff = change["diff"].as_str().unwrap_or_default().to_string();
                        match change["kind"]["type"].as_str() {
                            Some("add") => FileEdit {
                                path,
                                old_text: None,
                                new_text: Some(diff),
                                diff: None,
                            },
                            Some("delete") => FileEdit {
                                path,
                                old_text: Some(diff),
                                new_text: Some(String::new()),
                                diff: None,
                            },
                            _ => FileEdit {
                                path,
                                old_text: None,
                                new_text: None,
                                diff: Some(diff),
                            },
                        }
                    })
                    .collect();
                if completed {
                    out.event(tool_update(id, status, None, Vec::new()));
                } else {
                    let title = match edits.as_slice() {
                        [edit] => edit.path.clone(),
                        edits => format!("{} files", edits.len()),
                    };
                    out.event(ChatEvent::ToolCall {
                        id,
                        kind: ToolKind::Edit,
                        title,
                        input: Value::Null,
                        locations: edits
                            .iter()
                            .map(|edit| Location {
                                path: edit.path.clone(),
                                line: None,
                            })
                            .collect(),
                        edits,
                    });
                }
            }
            Some("mcpToolCall" | "dynamicToolCall") => {
                if completed {
                    let output = item["result"]["content"]
                        .as_array()
                        .map(|blocks| super::text_of(&Value::Array(blocks.clone())))
                        .or_else(|| item["error"]["message"].as_str().map(str::to_owned));
                    out.event(tool_update(id, status, output, Vec::new()));
                } else {
                    let server = item["server"].as_str().unwrap_or("");
                    let tool = item["tool"].as_str().unwrap_or("tool");
                    out.event(ChatEvent::ToolCall {
                        id,
                        kind: ToolKind::Other,
                        title: if server.is_empty() {
                            tool.into()
                        } else {
                            format!("{server}: {tool}")
                        },
                        input: item["arguments"].clone(),
                        locations: Vec::new(),
                        edits: Vec::new(),
                    });
                }
            }
            Some("subAgentActivity") => {
                let Some(thread) = item["agentThreadId"].as_str() else {
                    return;
                };
                // A message sent to it (`interacted`) may start no turn: its
                // thread's `turn/started` says when one does.
                match item["kind"].as_str() {
                    Some("started") => self.agent_running(thread, || {
                        let path = item["agentPath"].as_str().unwrap_or_default();
                        headline(path.rsplit('/').next().unwrap_or(path))
                    }),
                    Some("completed" | "interrupted") => self.agent_ended(thread),
                    _ => {}
                }
                self.report_background(out);
            }
            // The older multi-agent runtime.
            Some("collabAgentToolCall") => {
                for (thread, state) in item["agentsStates"].as_object().into_iter().flatten() {
                    match state["status"].as_str() {
                        Some("pendingInit" | "running") => self.agent_running(thread, || {
                            item["prompt"].as_str().map(headline).unwrap_or_default()
                        }),
                        Some(_) => self.agent_ended(thread),
                        None => {}
                    }
                }
                self.report_background(out);
            }
            Some("webSearch") => {
                if completed {
                    out.event(tool_update(id, ToolStatus::Completed, None, Vec::new()));
                } else {
                    out.event(ChatEvent::ToolCall {
                        id,
                        kind: ToolKind::Fetch,
                        title: item["query"].as_str().unwrap_or("Web search").into(),
                        input: Value::Null,
                        locations: Vec::new(),
                        edits: Vec::new(),
                    });
                }
            }
            _ => {}
        }
    }

    fn on_notification(&mut self, method: &str, params: &Value, out: &mut Out) {
        // Another thread's (a sub-agent's) events stay out of this chat, but
        // for its turns starting and ending, which the older multi-agent
        // runtime and messages sent to a sub-agent report no other way.
        if let Some(thread) = params["threadId"]
            .as_str()
            .filter(|thread| self.thread.as_deref().is_some_and(|ours| ours != *thread))
        {
            match method {
                "turn/started" if self.agent_names.contains_key(thread) => {
                    self.agent_running(thread, String::new)
                }
                "turn/completed" | "thread/closed" => self.agent_ended(thread),
                _ => return,
            }
            self.report_background(out);
            return;
        }
        match method {
            "turn/started" => {
                self.turn = params["turn"]["id"].as_str().map(str::to_owned);
                if !self.running {
                    self.running = true;
                    out.event(ChatEvent::TurnStarted);
                }
                self.halt_late(out);
                self.send_waiting(out);
            }
            "turn/completed" => {
                let turn = &params["turn"];
                let error = turn["error"]["message"].as_str().map(str::to_owned);
                let reason = match turn["status"].as_str() {
                    Some("interrupted") => TurnEnd::Interrupted,
                    Some("failed") => {
                        if turn["error"]["codexErrorInfo"]
                            .as_str()
                            .is_some_and(|info| info.contains("Limit") || info.contains("Quota"))
                        {
                            TurnEnd::Limit
                        } else {
                            TurnEnd::Error
                        }
                    }
                    _ => TurnEnd::Done,
                };
                for (request_id, _) in self.pending.drain() {
                    out.event(ChatEvent::RequestDone {
                        request_id,
                        outcome: Some("cancelled".into()),
                    });
                }
                self.outlive_turn(reason == TurnEnd::Interrupted, out);
                self.running = false;
                self.turn = None;
                self.halting = false;
                self.superseding_request = None;
                // Prompts sent now go first, then steers the interrupt
                // dropped. A turn that ended by itself (the interrupt lost
                // the race, or was refused) dropped none.
                let superseded = !self.superseding.is_empty() && reason == TurnEnd::Interrupted;
                for input in self.uncommitted_steers(superseded).into_iter().rev() {
                    self.waiting.push_front(input);
                }
                self.unsupersede();
                let reason = if superseded {
                    TurnEnd::Superseded
                } else {
                    reason
                };
                out.event(ChatEvent::TurnEnded {
                    reason,
                    usage: self.usage.take(),
                    message: error.or_else(|| self.failure.take()),
                });
                self.send_waiting(out);
            }
            "item/started" => self.on_item(&params["item"], false, out),
            "item/completed" => self.on_item(&params["item"], true, out),
            "item/agentMessage/delta" => {
                if let (Some(id), Some(text)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                {
                    out.event(ChatEvent::AssistantDelta {
                        id: id.into(),
                        text: text.into(),
                    });
                }
            }
            "item/reasoning/summaryTextDelta" => {
                if let (Some(id), Some(text)) =
                    (params["itemId"].as_str(), params["delta"].as_str())
                {
                    out.event(ChatEvent::ThinkingDelta {
                        id: id.into(),
                        text: text.into(),
                    });
                }
            }
            "turn/plan/updated" => {
                let entries = params["plan"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|step| PlanEntry {
                        content: step["step"].as_str().unwrap_or_default().into(),
                        status: match step["status"].as_str() {
                            Some("inProgress") => PlanStatus::InProgress,
                            Some("completed") => PlanStatus::Completed,
                            _ => PlanStatus::Pending,
                        },
                    })
                    .collect();
                out.event(ChatEvent::Plan { entries });
            }
            "thread/tokenUsage/updated" => {
                let last = &params["tokenUsage"]["last"];
                let usage = self.usage.get_or_insert_with(TurnUsage::default);
                let add = |total: &mut Option<u64>, key: &str| {
                    if let Some(count) = last[key].as_u64() {
                        *total = Some(total.unwrap_or_default().saturating_add(count));
                    }
                };
                add(&mut usage.input_tokens, "inputTokens");
                add(&mut usage.output_tokens, "outputTokens");
                add(&mut usage.cached_tokens, "cachedInputTokens");
                // The last request's whole size, baseline included.
                if let Some(used) = last["totalTokens"].as_u64() {
                    let size = params["tokenUsage"]["modelContextWindow"].as_u64();
                    super::report_context(&mut self.context, used, size, out);
                }
            }
            "serverRequest/resolved" => {
                let key = params["requestId"].to_string();
                if self.pending.remove(&key).is_some() {
                    out.event(ChatEvent::RequestDone {
                        request_id: key,
                        outcome: None,
                    });
                }
            }
            "error" if params["willRetry"] != true => {
                let message = params["error"]["message"]
                    .as_str()
                    .unwrap_or("Codex reported an error")
                    .to_string();
                if self.running {
                    // `turn/completed` follows and carries it.
                    self.failure = Some(message);
                } else {
                    out.event(ChatEvent::Error { message });
                }
            }
            "thread/settings/updated" => {
                let settings = &params["threadSettings"];
                let mode = self.settings(
                    &settings["approvalPolicy"],
                    &settings["approvalsReviewer"],
                    &settings["sandboxPolicy"],
                );
                self.show_mode(mode, out);
            }
            "thread/closed" => {
                self.terminals.clear();
                self.agents.clear();
                self.report_background(out);
            }
            "thread/started" if self.thread.is_none() => {
                self.thread = params["thread"]["id"].as_str().map(str::to_owned);
            }
            _ => {}
        }
    }

    fn answer(&mut self, request_id: &str, answer: Answer, out: &mut Out) -> Result<(), String> {
        let (id, pending) = self
            .pending
            .remove(request_id)
            .ok_or("that request was already answered")?;
        let option = answer.option_id.as_deref();
        let (result, outcome) = match pending {
            Pending::Decision => {
                let decision = option
                    .filter(|o| matches!(*o, "accept" | "acceptForSession" | "cancel"))
                    .unwrap_or("decline");
                (json!({ "decision": decision }), decision.to_string())
            }
            Pending::Permissions(permissions) => match option {
                Some(scope @ ("turn" | "session")) => (
                    json!({ "permissions": permissions, "scope": scope }),
                    "allowed".into(),
                ),
                _ => (json!({ "permissions": {} }), "denied".into()),
            },
            Pending::UserInput => {
                let answers: serde_json::Map<_, _> = answer
                    .answers
                    .iter()
                    .map(|(id, text)| (id.clone(), json!({ "answers": [text] })))
                    .collect();
                (json!({ "answers": answers }), "answered".into())
            }
            Pending::Elicitation(fields) => {
                let accept = option == Some("accept") || !answer.answers.is_empty();
                let action = if accept { "accept" } else { "decline" };
                let content = match (accept, fields) {
                    (true, Some(fields)) => Value::Object(
                        answer
                            .answers
                            .iter()
                            .filter_map(|(id, text)| {
                                Some((id.clone(), elicitation_value(fields.get(id)?, text)))
                            })
                            .collect(),
                    ),
                    _ => Value::Null,
                };
                (
                    json!({ "action": action, "content": content }),
                    action.into(),
                )
            }
        };
        out.write(json!({ "id": id, "result": result }));
        out.event(ChatEvent::RequestDone {
            request_id: request_id.into(),
            outcome: Some(outcome),
        });
        Ok(())
    }
}

fn elicitation_options(field: &Value) -> Vec<QuestionOption> {
    let field = if field["type"] == "array" {
        &field["items"]
    } else {
        field
    };
    let options = |value: &Value, key| {
        value
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(move |option| {
                let label = if key {
                    option["const"].as_str()?
                } else {
                    option.as_str()?
                };
                Some(QuestionOption {
                    label: label.into(),
                    description: option
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                })
            })
            .collect::<Vec<_>>()
    };
    if field["type"] == "boolean" {
        return ["true", "false"]
            .into_iter()
            .map(|label| QuestionOption {
                label: label.into(),
                description: None,
            })
            .collect();
    }
    let mut choices = options(&field["enum"], false);
    choices.extend(options(&field["oneOf"], true));
    choices.extend(options(&field["anyOf"], true));
    choices
}

fn elicitation_value(field: &Value, text: &str) -> Value {
    match field["type"].as_str() {
        Some("boolean") => text
            .parse::<bool>()
            .map_or_else(|_| json!(text), Value::Bool),
        Some("integer" | "number") => text
            .parse::<serde_json::Number>()
            .map_or_else(|_| json!(text), Value::Number),
        Some("array") => json!(text.split(',').map(str::trim).collect::<Vec<_>>()),
        _ => json!(text),
    }
}

fn tool_update(
    id: String,
    status: ToolStatus,
    output: Option<String>,
    edits: Vec<FileEdit>,
) -> ChatEvent {
    ChatEvent::ToolUpdate {
        id,
        status,
        title: None,
        output,
        edits,
    }
}

/// `/bin/zsh -lc 'cmd'` → `cmd`.
fn unwrap_shell(command: &str) -> &str {
    for shell in ["bash", "zsh", "sh"] {
        for prefix in [format!("/bin/{shell} -lc "), format!("{shell} -lc ")] {
            if let Some(rest) = command.strip_prefix(prefix.as_str()) {
                let rest = rest.trim();
                for quote in ['\'', '"'] {
                    if let Some(inner) = rest
                        .strip_prefix(quote)
                        .and_then(|rest| rest.strip_suffix(quote))
                    {
                        return inner;
                    }
                }
                return rest;
            }
        }
    }
    command
}

impl Driver for Codex {
    fn args(&self) -> Vec<String> {
        let mut args = vec!["app-server".to_string()];
        args.extend(self.options.extra_args.iter().cloned());
        args
    }

    fn start(&mut self, out: &mut Out) {
        self.request(
            "initialize",
            json!({
                "clientInfo": { "name": "oodi", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "experimentalApi": true },
            }),
            out,
        );
        out.write(json!({ "method": "initialized" }));
        let (policy, sandbox, reviewer) = self.policy();
        let mut params = json!({
            "cwd": self.options.cwd,
            "approvalPolicy": policy,
            "sandbox": sandbox,
        });
        if let Some(reviewer) = reviewer {
            params["approvalsReviewer"] = json!(reviewer);
        }
        if let Some(model) = &self.options.model {
            params["model"] = json!(model);
        }
        match self.options.resume.clone() {
            Some(thread) => {
                params["threadId"] = json!(thread);
                self.request("thread/resume", params, out);
            }
            None => self.request("thread/start", params, out),
        }
        // The user's workspace-write settings, for a thread that isn't in it.
        self.request("config/read", json!({ "cwd": self.options.cwd }), out);
        // Each model's efforts, to fit the effort to a model picked later.
        self.request("model/list", json!({}), out);
    }

    fn receive(&mut self, message: Value, out: &mut Out) {
        let method = message["method"].as_str().map(str::to_owned);
        match (message.get("id").cloned(), method) {
            (Some(id), Some(method)) => self.on_request(id, &method, &message["params"], out),
            (Some(id), None) => {
                if let Some(id) = id.as_u64() {
                    self.on_response(id, &message, out);
                }
            }
            (None, Some(method)) => self.on_notification(&method, &message["params"], out),
            (None, None) => {}
        }
    }

    fn command(&mut self, command: HostCommand, out: &mut Out) -> Result<(), String> {
        match command {
            HostCommand::Prompt {
                text,
                images,
                delivery,
            } => {
                if let Some(error) = &self.failed {
                    return Err(super::refused(error));
                }
                let input = self.input(&text, &images)?;
                let now = self.running && delivery == Delivery::Now;
                out.event(ChatEvent::UserMessage {
                    text,
                    images: images.len() as u32,
                    queued: self.running && !now,
                    now,
                    automated: false,
                });
                if !now {
                    self.waiting.push_back(input);
                    self.send_waiting(out);
                    return Ok(());
                }
                // Interrupted, then sent once `turn/completed` comes; before
                // the turn's id, once it's known. One sent after Codex refused
                // to stop the turn asks again.
                self.superseding.push(input);
                if self.superseding_request.is_none() && !self.halting {
                    match (&self.thread, &self.turn) {
                        (Some(_), Some(_)) => {
                            self.command(HostCommand::Interrupt, out)?;
                            self.superseding_request = Some(self.next_id);
                        }
                        _ => self.halting = true,
                    }
                }
            }
            HostCommand::Halt => {
                self.waiting.clear();
                self.superseding.clear();
                self.steering.clear();
                if self.thread.is_some() && self.turn.is_some() {
                    return self.command(HostCommand::Interrupt, out);
                }
                self.halting = self.running;
            }
            HostCommand::Interrupt => {
                let (Some(thread), Some(turn)) = (self.thread.clone(), self.turn.clone()) else {
                    return Err("no turn is running".into());
                };
                self.request(
                    "turn/interrupt",
                    json!({ "threadId": thread, "turnId": turn }),
                    out,
                );
                self.interrupts.insert(self.next_id, turn);
            }
            HostCommand::Answer { request_id, answer } => self.answer(&request_id, answer, out)?,
            HostCommand::SetModel { model } => {
                // Applies from the next turn.
                self.options.model = Some(model.clone());
                self.info.model = Some(model);
                self.fit_effort();
                out.event(ChatEvent::SessionInfo {
                    info: self.info.clone(),
                });
            }
            HostCommand::SetEffort { effort } => {
                if let Some(efforts) = &self.info.efforts {
                    if !efforts.contains(&effort) {
                        return Err(format!("this model doesn't take effort {effort}"));
                    }
                }
                // Applies from the next turn, as the model does.
                self.options.effort = Some(effort.clone());
                self.info.effort = Some(effort);
                out.event(ChatEvent::SessionInfo {
                    info: self.info.clone(),
                });
            }
            HostCommand::SetMode { mode } => {
                let mode = permissions_of(&mode).ok_or_else(|| format!("unknown mode {mode}"))?;
                // Sent with the next turn, as `turn/steer` takes none.
                self.next_mode = Some(mode);
            }
            HostCommand::Stop | HostCommand::ContinueInTui => {}
        }
        Ok(())
    }

    fn running(&self) -> bool {
        self.running
    }

    fn session_id(&self) -> Option<String> {
        self.thread.clone().or_else(|| self.options.resume.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::drivers::fixtures;

    #[test]
    fn elicitation_answers_have_the_requested_json_types() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.on_request(
            json!(7),
            "mcpServer/elicitation/request",
            &json!({
                "serverName": "Example", "message": "Choose values", "mode": "form",
                "requestedSchema": { "type": "object", "properties": {
                    "retries": { "type": "integer" },
                    "enabled": { "type": "boolean" },
                    "labels": { "type": "array", "items": { "enum": ["first", "second"] } },
                } },
            }),
            &mut out,
        );
        let ChatEvent::Question { questions, .. } = &out.events[0] else {
            panic!("expected a form")
        };
        assert!(questions
            .iter()
            .any(|q| q.id == "labels" && q.multi_select && q.options.len() == 2));
        let answer = Answer {
            answers: [
                ("retries".into(), "2".into()),
                ("enabled".into(), "true".into()),
                ("labels".into(), "first, second".into()),
            ]
            .into(),
            ..Answer::default()
        };
        codex.answer("7", answer, &mut out).unwrap();
        assert_eq!(
            out.writes[0]["result"],
            json!({ "action": "accept", "content": {
            "retries": 2, "enabled": true, "labels": ["first", "second"],
        } })
        );
    }

    #[test]
    fn images_use_private_local_files() {
        let mut codex = Codex::new(Options::default());
        let image = crate::chat::event::ChatImage {
            mime: "image/png".into(),
            data: "AQID".into(),
        };
        let input = codex.input("", &[image]).unwrap();
        assert_eq!(input[1]["type"], "localImage");
        let path = std::path::PathBuf::from(input[1]["path"].as_str().unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), [1, 2, 3]);
        drop(codex);
        assert!(!path.exists());
    }

    #[test]
    fn prompts_wait_for_a_turn_id_and_picked_model_and_effort_apply() {
        let mut codex = Codex::new(Options::default());
        codex.thread = Some("thread".into());
        let mut out = Out::default();
        codex
            .command(
                HostCommand::SetModel {
                    model: "picked".into(),
                },
                &mut out,
            )
            .unwrap();
        codex
            .command(
                HostCommand::SetEffort {
                    effort: "low".into(),
                },
                &mut out,
            )
            .unwrap();
        assert!(matches!(out.events.last(),
            Some(ChatEvent::SessionInfo { info }) if info.effort.as_deref() == Some("low")));
        for text in ["first", "second"] {
            codex.command(HostCommand::prompt(text), &mut out).unwrap();
        }
        assert_eq!(out.writes.len(), 1);
        assert_eq!(out.writes[0]["params"]["model"], "picked");
        assert_eq!(out.writes[0]["params"]["effort"], "low");
        codex.receive(
            json!({ "id": 1, "result": { "turn": { "id": "turn" } } }),
            &mut out,
        );
        assert_eq!(out.writes[1]["method"], "turn/steer");
        assert_eq!(out.writes[1]["params"]["expectedTurnId"], "turn");
        assert_eq!(out.writes[1]["params"]["input"][0]["text"], "second");
    }

    #[test]
    fn a_model_change_keeps_an_effort_it_takes_else_uses_its_default() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.start(&mut out);
        let list = out
            .writes
            .iter()
            .find(|w| w["method"] == "model/list")
            .unwrap()["id"]
            .clone();
        codex.receive(
            json!({ "id": list, "result": { "data": [
                { "model": "big", "defaultReasoningEffort": "medium",
                  "supportedReasoningEfforts": [{ "reasoningEffort": "medium" }, { "reasoningEffort": "high" }] },
                { "model": "mini", "defaultReasoningEffort": "low",
                  "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "medium" }] },
            ] } }),
            &mut out,
        );
        codex.thread = Some("thread".into());
        codex.info.model = Some("big".into());
        let command = |codex: &mut Codex, sent| {
            let mut out = Out::default();
            codex.command(sent, &mut out).map(|_| out)
        };
        let model = |name: &str| HostCommand::SetModel { model: name.into() };
        let effort = |name: &str| HostCommand::SetEffort {
            effort: name.into(),
        };
        command(&mut codex, model("big")).unwrap();
        assert!(
            command(&mut codex, effort("low")).is_err(),
            "big takes no low"
        );
        command(&mut codex, effort("medium")).unwrap();
        // Kept by a model that takes it.
        let out = command(&mut codex, model("mini")).unwrap();
        assert!(
            matches!(out.events.last(), Some(ChatEvent::SessionInfo { info })
            if info.effort.as_deref() == Some("medium")
                && info.efforts == Some(vec!["low".into(), "medium".into()]))
        );
        // Replaced by the model's default where it isn't.
        command(&mut codex, model("big")).unwrap();
        command(&mut codex, effort("high")).unwrap();
        let out = command(&mut codex, model("mini")).unwrap();
        assert!(
            matches!(out.events.last(), Some(ChatEvent::SessionInfo { info })
            if info.effort.as_deref() == Some("low"))
        );
        let out = command(&mut codex, HostCommand::prompt("go")).unwrap();
        let turn = out
            .writes
            .iter()
            .find(|w| w["method"] == "turn/start")
            .unwrap();
        assert_eq!(turn["params"]["model"], "mini");
        assert_eq!(turn["params"]["effort"], "low");
    }

    #[test]
    fn auto_routes_approvals_to_codexs_reviewer() {
        for resume in [None, Some("thread".to_string())] {
            let mut codex = Codex::new(Options {
                permissions: Permissions::Auto,
                resume: resume.clone(),
                ..Options::default()
            });
            let mut out = Out::default();
            codex.start(&mut out);
            let params = &out.writes[2]["params"];
            assert_eq!(params["approvalPolicy"], "on-request");
            assert_eq!(params["sandbox"], "workspace-write");
            assert_eq!(params["approvalsReviewer"], "auto_review");
        }
    }

    /// A prompt, then Codex's reply to it: the `turn/start` sent.
    fn turn(codex: &mut Codex, reply: Value, out: &mut Out) -> Value {
        codex.command(HostCommand::prompt("go"), out).unwrap();
        let start = out.writes.last().unwrap().clone();
        assert_eq!(start["method"], "turn/start");
        let mut reply = reply;
        reply["id"] = start["id"].clone();
        codex.receive(reply, out);
        codex.receive(
            json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
            out,
        );
        start["params"].clone()
    }

    #[test]
    fn added_directories_join_the_users_writable_roots() {
        let mut codex = Codex::new(Options {
            permissions: Permissions::AcceptEdits,
            add_dirs: vec!["/epics/3".into()],
            ..Options::default()
        });
        let mut out = Out::default();
        codex.start(&mut out);
        let workspace = json!({"type": "workspaceWrite", "writableRoots": ["/extra"]});
        codex.receive(
            json!({"id": 2, "result": {"thread": {"id": "t"}, "approvalPolicy": "on-request",
                "approvalsReviewer": "user", "sandbox": workspace}}),
            &mut out,
        );
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "u"}}}),
            &mut out,
        );
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(
            params["sandboxPolicy"]["writableRoots"],
            json!(["/extra", "/epics/3"])
        );
        // Once applied, later turns carry no mode.
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "v"}}}),
            &mut out,
        );
        assert!(params.get("sandboxPolicy").is_none());
    }

    #[test]
    fn modes_switch_from_the_next_turn_keeping_the_users_sandbox() {
        let mut codex = Codex::new(Options {
            permissions: Permissions::Ask,
            ..Options::default()
        });
        let ids: Vec<_> = codex.info.modes.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["ask", "accept-edits", "auto", "bypass"]);
        let mut out = Out::default();
        codex.start(&mut out);
        // Codex merges the user's sandbox settings into the thread's.
        let workspace = json!({"type": "workspaceWrite", "writableRoots": ["/extra"],
            "networkAccess": true, "excludeTmpdirEnvVar": false, "excludeSlashTmp": false});
        codex.receive(
            json!({"id": 2, "result": {"thread": {"id": "t"}, "approvalPolicy": "untrusted",
                "approvalsReviewer": "user", "sandbox": workspace}}),
            &mut out,
        );
        assert_eq!(codex.info.mode.as_deref(), Some("ask"));
        assert!(codex
            .command(
                HostCommand::SetMode {
                    mode: "plan".into()
                },
                &mut out
            )
            .is_err());

        codex
            .command(
                HostCommand::SetMode {
                    mode: "bypass".into(),
                },
                &mut out,
            )
            .unwrap();
        // Not until a turn takes it.
        assert_eq!(codex.info.mode.as_deref(), Some("ask"));
        let mut out = Out::default();
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "u"}}}),
            &mut out,
        );
        assert_eq!(params["approvalPolicy"], "never");
        assert_eq!(params["sandboxPolicy"], json!({"type": "dangerFullAccess"}));
        assert_eq!(params["approvalsReviewer"], "user");
        assert_eq!(codex.info.mode.as_deref(), Some("bypass"));
        assert!(out.events.iter().any(|e| matches!(e,
            ChatEvent::SessionInfo { info } if info.mode.as_deref() == Some("bypass"))));

        // Later turns carry no mode; a switch back keeps the user's fields.
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "u"}}}),
            &mut out,
        );
        assert!(params.get("approvalPolicy").is_none());
        codex
            .command(
                HostCommand::SetMode {
                    mode: "accept-edits".into(),
                },
                &mut out,
            )
            .unwrap();
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "u"}}}),
            &mut out,
        );
        assert_eq!(params["approvalPolicy"], "on-request");
        assert_eq!(params["sandboxPolicy"], workspace);
        assert_eq!(codex.info.mode.as_deref(), Some("accept-edits"));

        codex
            .command(
                HostCommand::SetMode {
                    mode: "auto".into(),
                },
                &mut out,
            )
            .unwrap();
        let params = turn(
            &mut codex,
            json!({"error": {"message": "refused"}}),
            &mut out,
        );
        assert_eq!(params["approvalsReviewer"], "auto_review");
        // A refused turn changes nothing, and the next sends no mode.
        assert_eq!(codex.info.mode.as_deref(), Some("accept-edits"));
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "u"}}}),
            &mut out,
        );
        assert!(params.get("approvalsReviewer").is_none());

        // Changes made elsewhere show too.
        codex.receive(
            json!({"method": "thread/settings/updated", "params": {"threadId": "t", "threadSettings": {
                "approvalPolicy": "on-request", "approvalsReviewer": "auto_review", "sandboxPolicy": workspace}}}),
            &mut out,
        );
        assert_eq!(codex.info.mode.as_deref(), Some("auto"));
    }

    #[test]
    fn leaving_bypass_uses_the_users_workspace_settings() {
        let mut codex = Codex::new(Options {
            permissions: Permissions::Bypass,
            ..Options::default()
        });
        let mut out = Out::default();
        codex.start(&mut out);
        assert_eq!(out.writes[2]["params"]["sandbox"], "danger-full-access");
        let config = out
            .writes
            .iter()
            .find(|w| w["method"] == "config/read")
            .unwrap()["id"]
            .clone();
        codex.receive(
            json!({"id": 2, "result": {"thread": {"id": "t"}, "approvalPolicy": "never",
                "approvalsReviewer": "user", "sandbox": {"type": "dangerFullAccess"}}}),
            &mut out,
        );
        assert_eq!(codex.info.mode.as_deref(), Some("bypass"));
        codex.receive(
            json!({"id": config, "result": {"config": {"sandbox_mode": null, "sandbox_workspace_write": {
                "writable_roots": ["/extra"], "network_access": true,
                "exclude_tmpdir_env_var": false, "exclude_slash_tmp": true}}}}),
            &mut out,
        );
        codex
            .command(
                HostCommand::SetMode {
                    mode: "accept-edits".into(),
                },
                &mut out,
            )
            .unwrap();
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "u"}}}),
            &mut out,
        );
        assert_eq!(
            params["sandboxPolicy"],
            json!({"type": "workspaceWrite", "writableRoots": ["/extra"], "networkAccess": true,
                "excludeTmpdirEnvVar": false, "excludeSlashTmp": true})
        );
        // A Codex without `config/read` isn't an error.
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.start(&mut out);
        let config = out
            .writes
            .iter()
            .find(|w| w["method"] == "config/read")
            .unwrap()["id"]
            .clone();
        codex.receive(
            json!({"id": config, "error": {"message": "unknown method"}}),
            &mut out,
        );
        assert!(out.events.is_empty(), "{:?}", out.events);
    }

    #[test]
    fn a_switch_before_the_first_turn_waits_for_the_users_workspace_settings() {
        let mut codex = Codex::new(Options {
            permissions: Permissions::Bypass,
            ..Options::default()
        });
        let mut out = Out::default();
        codex.start(&mut out);
        let config = out
            .writes
            .iter()
            .find(|w| w["method"] == "config/read")
            .unwrap()["id"]
            .clone();
        codex
            .command(
                HostCommand::SetMode {
                    mode: "auto".into(),
                },
                &mut out,
            )
            .unwrap();
        codex.command(HostCommand::prompt("go"), &mut out).unwrap();
        codex.receive(
            json!({"id": 2, "result": {"thread": {"id": "t"}, "approvalPolicy": "never",
                "approvalsReviewer": "user", "sandbox": {"type": "dangerFullAccess"}}}),
            &mut out,
        );
        assert!(!out.writes.iter().any(|w| w["method"] == "turn/start"));
        codex.receive(
            json!({"id": config, "result": {"config": {"sandbox_workspace_write": {
                "writable_roots": ["/extra"], "network_access": true}}}}),
            &mut out,
        );
        let start = out
            .writes
            .iter()
            .find(|w| w["method"] == "turn/start")
            .unwrap();
        assert_eq!(
            start["params"]["sandboxPolicy"]["writableRoots"],
            json!(["/extra"])
        );
    }

    #[test]
    fn resumed_threads_show_their_mode_and_leaving_auto_restores_the_reviewer() {
        let mut codex = Codex::new(Options {
            resume: Some("t".into()),
            ..Options::default()
        });
        let mut out = Out::default();
        codex.start(&mut out);
        codex.receive(
            json!({"id": 2, "result": {"thread": {"id": "t"}, "approvalPolicy": "on-request",
                "approvalsReviewer": "auto_review", "sandbox": {"type": "workspaceWrite"}}}),
            &mut out,
        );
        assert_eq!(codex.info.mode.as_deref(), Some("auto"));
        codex
            .command(HostCommand::SetMode { mode: "ask".into() }, &mut out)
            .unwrap();
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "u"}}}),
            &mut out,
        );
        assert_eq!(params["approvalPolicy"], "untrusted");
        assert_eq!(params["approvalsReviewer"], "user");
        assert_eq!(params["sandboxPolicy"], json!({"type": "workspaceWrite"}));

        // A thread started outside Auto keeps the reviewer it started with.
        let mut codex = Codex::new(Options {
            permissions: Permissions::AcceptEdits,
            ..Options::default()
        });
        codex.start(&mut out);
        codex.receive(
            json!({"id": 2, "result": {"thread": {"id": "t"}, "approvalPolicy": "on-request",
                "approvalsReviewer": "custom", "sandbox": {"type": "workspaceWrite"}}}),
            &mut out,
        );
        for mode in ["auto", "accept-edits"] {
            codex
                .command(HostCommand::SetMode { mode: mode.into() }, &mut out)
                .unwrap();
            turn(
                &mut codex,
                json!({"result": {"turn": {"id": "u"}}}),
                &mut out,
            );
        }
        codex
            .command(
                HostCommand::SetMode {
                    mode: "bypass".into(),
                },
                &mut out,
            )
            .unwrap();
        let params = turn(
            &mut codex,
            json!({"result": {"turn": {"id": "u"}}}),
            &mut out,
        );
        assert_eq!(params["approvalsReviewer"], "custom");
    }

    fn started(name: &str) -> (Codex, Vec<ChatEvent>) {
        let mut codex = Codex::new(Options {
            cwd: "/work".into(),
            permissions: Permissions::Ask,
            ..Options::default()
        });
        let mut out = Out::default();
        codex.start(&mut out);
        assert_eq!(out.writes[2]["method"], "thread/start");
        assert_eq!(out.writes[2]["params"]["approvalPolicy"], "untrusted");
        assert!(out.writes[2]["params"].get("approvalsReviewer").is_none());
        let mut events = Vec::new();
        // The recording numbers its requests as the driver does.
        for (incoming, line) in fixtures::load(name) {
            if incoming {
                let mut out = Out::default();
                codex.receive(line, &mut out);
                events.extend(out.events);
            } else if line["method"] == "turn/start" && codex.thread.is_some() {
                let mut out = Out::default();
                let text = line["params"]["input"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string();
                codex.command(HostCommand::prompt(text), &mut out).unwrap();
                assert_eq!(out.writes[0]["method"], "turn/start");
                events.extend(out.events);
            }
        }
        (codex, events)
    }

    #[test]
    fn file_changes_are_edits_with_an_approval() {
        let (_, events) = started("codex-edit.jsonl");
        let edit = events
            .iter()
            .find_map(|e| match e {
                ChatEvent::ToolCall {
                    kind: ToolKind::Edit,
                    edits,
                    ..
                } => Some(edits.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(edit[0].path, "/work/notes.txt");
        assert_eq!(edit[0].new_text.as_deref(), Some("a\n"));
        let permission = events
            .iter()
            .position(|e| matches!(e, ChatEvent::Permission { title, .. } if title == "Edit files"))
            .unwrap();
        let resolved = events
            .iter()
            .position(|e| matches!(e, ChatEvent::RequestDone { .. }))
            .unwrap();
        assert!(resolved > permission);
        assert!(matches!(
            events.last(),
            Some(ChatEvent::TurnEnded {
                reason: TurnEnd::Done,
                usage: Some(_),
                ..
            })
        ));
    }

    #[test]
    fn context_is_the_last_requests_total() {
        let (_, events) = started("codex-edit.jsonl");
        let contexts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::Context { used, size } => Some((*used, *size)),
                _ => None,
            })
            .collect();
        assert_eq!(contexts, [(18_067, Some(475_000)), (18_131, Some(475_000))]);
        // A zero window is unknown.
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.receive(
            json!({"method": "thread/tokenUsage/updated", "params": {"tokenUsage": {
                "last": {"totalTokens": 5}, "modelContextWindow": 0}}}),
            &mut out,
        );
        let context = out.events.iter().find_map(|e| match e {
            ChatEvent::Context { used, size } => Some((*used, *size)),
            _ => None,
        });
        assert_eq!(context, Some((5, None)));
    }

    #[test]
    fn commands_stream_and_answer_approvals() {
        let (mut codex, events) = started("codex-command.jsonl");
        let titles: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::ToolCall { title, kind, .. } => Some((title.clone(), *kind)),
                _ => None,
            })
            .collect();
        assert!(titles.contains(&(
            "printf 'hi\\\\n' > hello.txt && cat hello.txt".into(),
            ToolKind::Execute
        )));
        let deltas = events
            .iter()
            .filter(|e| matches!(e, ChatEvent::AssistantDelta { .. }))
            .count();
        assert!(deltas > 5);
        let ends = events
            .iter()
            .filter(|e| matches!(e, ChatEvent::TurnEnded { .. }))
            .count();
        assert_eq!(ends, 2);
        // A permission answered here.
        let mut out = Out::default();
        codex.on_request(
            json!(7),
            "item/commandExecution/requestApproval",
            &json!({"itemId": "x", "command": "/bin/zsh -lc 'ls'"}),
            &mut out,
        );
        let ChatEvent::Permission {
            request_id, title, ..
        } = &out.events[0]
        else {
            panic!()
        };
        assert_eq!(title, "Run ls");
        let request_id = request_id.clone();
        codex
            .command(
                HostCommand::Answer {
                    request_id,
                    answer: Answer {
                        option_id: Some("acceptForSession".into()),
                        ..Answer::default()
                    },
                },
                &mut out,
            )
            .unwrap();
        assert_eq!(
            out.writes[0],
            json!({"id": 7, "result": {"decision": "acceptForSession"}})
        );
    }

    #[test]
    fn prompts_during_a_turn_steer_it() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.thread = Some("t".into());
        codex.command(HostCommand::prompt("a"), &mut out).unwrap();
        codex.receive(
            json!({"method": "turn/started", "params": {"threadId": "t", "turn": {"id": "u"}}}),
            &mut out,
        );
        codex.command(HostCommand::prompt("b"), &mut out).unwrap();
        assert_eq!(out.writes[1]["method"], "turn/steer");
        assert_eq!(out.writes[1]["params"]["expectedTurnId"], "u");
        assert!(matches!(
            out.events.last(),
            Some(ChatEvent::UserMessage { queued: true, .. })
        ));

        // The turn ended before Codex took it: it starts the next turn.
        codex.receive(
            json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
            &mut out,
        );
        let steer = out.writes[1]["id"].clone();
        codex.receive(
            json!({"id": steer, "error": {"message": "no active turn to steer"}}),
            &mut out,
        );
        let last = out.writes.last().unwrap();
        assert_eq!(last["method"], "turn/start");
        assert_eq!(last["params"]["input"][0]["text"], "b");
        assert!(!out
            .events
            .iter()
            .any(|event| matches!(event, ChatEvent::Error { .. })));
    }

    #[test]
    fn prompts_sent_now_interrupt_and_start_the_next_turn() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.thread = Some("t".into());
        let send = |codex: &mut Codex, text: &str, delivery, out: &mut Out| {
            let images = if text == "now" {
                vec![crate::chat::event::ChatImage {
                    mime: "image/png".into(),
                    data: "iVBORw0KGgo=".into(),
                }]
            } else {
                vec![]
            };
            let prompt = HostCommand::Prompt {
                text: text.into(),
                images,
                delivery,
            };
            codex.command(prompt, out).unwrap();
        };
        let methods = |out: &Out| -> Vec<String> {
            out.writes
                .iter()
                .map(|w| w["method"].as_str().unwrap_or("reply").to_owned())
                .collect()
        };
        // With no turn running, it starts one.
        send(&mut codex, "a", Delivery::Now, &mut out);
        assert_eq!(methods(&out), ["turn/start"]);
        codex.receive(
            json!({"method": "turn/started", "params": {"threadId": "t", "turn": {"id": "u"}}}),
            &mut out,
        );
        send(&mut codex, "steer", Delivery::Steer, &mut out);
        send(&mut codex, "now", Delivery::Now, &mut out);
        assert_eq!(
            methods(&out),
            ["turn/start", "turn/steer", "turn/interrupt"]
        );
        let steer = out.writes[1]["id"].clone();
        let interrupt = out.writes[2]["id"].clone();
        // Codex refuses the steer as the turn stops, and ends it.
        codex.receive(
            json!({"id": steer, "error": {"message": "no active turn to steer"}}),
            &mut out,
        );
        codex.receive(json!({"id": interrupt, "result": {}}), &mut out);
        out.events.clear();
        codex.receive(
            json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "interrupted"}}}),
            &mut out,
        );
        assert!(matches!(
            out.events.as_slice(),
            [
                ChatEvent::TurnEnded {
                    reason: TurnEnd::Superseded,
                    ..
                },
                ChatEvent::TurnStarted,
            ]
        ));
        let start = out.writes.last().unwrap();
        assert_eq!(start["method"], "turn/start");
        assert_eq!(start["params"]["input"][0]["text"], "now");
        assert_eq!(start["params"]["input"][1]["type"], "localImage");
        // The refused steer steers the new turn, once.
        let id = start["id"].clone();
        codex.receive(json!({"id": id, "result": {"turn": {"id": "v"}}}), &mut out);
        let last = out.writes.last().unwrap();
        assert_eq!(last["method"], "turn/steer");
        assert_eq!(last["params"]["expectedTurnId"], "v");
        assert_eq!(last["params"]["input"][0]["text"], "steer");
        assert_eq!(
            methods(&out),
            [
                "turn/start",
                "turn/steer",
                "turn/interrupt",
                "turn/start",
                "turn/steer"
            ]
        );
        assert!(!out
            .events
            .iter()
            .any(|event| matches!(event, ChatEvent::Error { .. })));
    }

    /// A running turn `u` on thread `t`, with a steer Codex accepted: its
    /// client id.
    fn steered(codex: &mut Codex, out: &mut Out) -> String {
        codex.thread = Some("t".into());
        codex.command(HostCommand::prompt("a"), out).unwrap();
        codex.receive(
            json!({"method": "turn/started", "params": {"threadId": "t", "turn": {"id": "u"}}}),
            out,
        );
        let image = crate::chat::event::ChatImage {
            mime: "image/png".into(),
            data: "iVBORw0KGgo=".into(),
        };
        let steer = HostCommand::Prompt {
            text: "steer".into(),
            images: vec![image],
            delivery: Delivery::Steer,
        };
        codex.command(steer, out).unwrap();
        let steer = out.writes.last().unwrap().clone();
        assert_eq!(steer["method"], "turn/steer");
        codex.receive(json!({"id": steer["id"], "result": {"turnId": "u"}}), out);
        steer["params"]["clientUserMessageId"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    fn send_now(codex: &mut Codex, text: &str, out: &mut Out) {
        let now = HostCommand::Prompt {
            text: text.into(),
            images: vec![],
            delivery: Delivery::Now,
        };
        codex.command(now, out).unwrap();
    }

    /// Texts sent as `turn/start` or `turn/steer`, in order.
    fn sent(out: &Out) -> Vec<(String, String)> {
        out.writes
            .iter()
            .filter(|w| w["method"] == "turn/start" || w["method"] == "turn/steer")
            .map(|w| {
                let text = w["params"]["input"][0]["text"].as_str().unwrap_or_default();
                (w["method"].as_str().unwrap().to_owned(), text.to_owned())
            })
            .collect()
    }

    fn interrupted(codex: &mut Codex, out: &mut Out) {
        codex.receive(
            json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "interrupted"}}}),
            out,
        );
    }

    #[test]
    fn steers_accepted_but_not_taken_in_follow_a_prompt_sent_now() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        steered(&mut codex, &mut out);
        send_now(&mut codex, "now", &mut out);
        // Codex drops the steer's queued input as it interrupts.
        interrupted(&mut codex, &mut out);
        let start = out.writes.last().unwrap().clone();
        codex.receive(
            json!({"id": start["id"], "result": {"turn": {"id": "v"}}}),
            &mut out,
        );
        assert_eq!(
            sent(&out)[2..],
            [
                ("turn/start".to_owned(), "now".to_owned()),
                ("turn/steer".to_owned(), "steer".to_owned())
            ]
        );
        // With its image.
        let last = out.writes.last().unwrap();
        assert_eq!(last["params"]["input"][1]["type"], "localImage");
        assert_eq!(last["params"]["expectedTurnId"], "v");
    }

    #[test]
    fn steers_taken_in_are_not_sent_again() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        let client = steered(&mut codex, &mut out);
        codex.receive(
            json!({"method": "item/started", "params": {"threadId": "t", "item": {"type": "userMessage", "id": "m", "clientId": client, "content": []}}}),
            &mut out,
        );
        send_now(&mut codex, "now", &mut out);
        interrupted(&mut codex, &mut out);
        let start = out.writes.last().unwrap().clone();
        codex.receive(
            json!({"id": start["id"], "result": {"turn": {"id": "v"}}}),
            &mut out,
        );
        assert_eq!(
            sent(&out),
            [
                ("turn/start".to_owned(), "a".to_owned()),
                ("turn/steer".to_owned(), "steer".to_owned()),
                ("turn/start".to_owned(), "now".to_owned())
            ]
        );
    }

    #[test]
    fn a_refused_interrupt_says_so_and_the_prompt_waits_for_the_turn() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        steered(&mut codex, &mut out);
        send_now(&mut codex, "now", &mut out);
        let interrupt = out.writes.last().unwrap().clone();
        assert_eq!(interrupt["method"], "turn/interrupt");
        codex.receive(
            json!({"id": interrupt["id"], "error": {"message": "busy"}}),
            &mut out,
        );
        assert!(out.events.iter().any(|e| matches!(
            e,
            ChatEvent::Error { message } if message.contains("busy")
        )));
        // Steering goes on, and another prompt sent now asks again.
        codex
            .command(HostCommand::prompt("more"), &mut out)
            .unwrap();
        assert_eq!(out.writes.last().unwrap()["method"], "turn/steer");
        send_now(&mut codex, "again", &mut out);
        assert_eq!(out.writes.last().unwrap()["method"], "turn/interrupt");
        interrupted(&mut codex, &mut out);
        assert!(out.events.iter().any(|e| matches!(
            e,
            ChatEvent::TurnEnded {
                reason: TurnEnd::Superseded,
                ..
            }
        )));
        let start = out.writes.last().unwrap();
        assert_eq!(start["method"], "turn/start");
        assert_eq!(start["params"]["input"][0]["text"], "now");
    }

    #[test]
    fn steers_are_not_resent_after_a_turn_that_ended_by_itself() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        steered(&mut codex, &mut out);
        send_now(&mut codex, "now", &mut out);
        codex.receive(
            json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
            &mut out,
        );
        assert!(out.events.iter().any(|e| matches!(
            e,
            ChatEvent::TurnEnded {
                reason: TurnEnd::Done,
                ..
            }
        )));
        let start = out.writes.last().unwrap().clone();
        codex.receive(
            json!({"id": start["id"], "result": {"turn": {"id": "v"}}}),
            &mut out,
        );
        assert_eq!(
            sent(&out)[2..],
            [("turn/start".to_owned(), "now".to_owned())]
        );
    }

    #[test]
    fn a_plain_interrupt_sends_no_steer_again() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        steered(&mut codex, &mut out);
        codex.command(HostCommand::Interrupt, &mut out).unwrap();
        interrupted(&mut codex, &mut out);
        assert_eq!(sent(&out).len(), 2);
        assert!(codex.steering.is_empty() && !codex.running());
    }

    #[test]
    fn a_prompt_sent_now_as_the_turn_ends_starts_the_next() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.thread = Some("t".into());
        codex.command(HostCommand::prompt("a"), &mut out).unwrap();
        let now = HostCommand::Prompt {
            text: "b".into(),
            images: vec![],
            delivery: Delivery::Now,
        };
        codex.command(now, &mut out).unwrap();
        // Interrupted once the turn's id is known.
        assert_eq!(out.writes.len(), 1);
        codex.receive(
            json!({"method": "turn/started", "params": {"threadId": "t", "turn": {"id": "u"}}}),
            &mut out,
        );
        let interrupt = out.writes.last().unwrap();
        assert_eq!(interrupt["method"], "turn/interrupt");
        let interrupt = interrupt["id"].clone();
        // It finished first: done, and the interrupt's refusal says nothing.
        codex.receive(
            json!({"method": "turn/completed", "params": {"threadId": "t", "turn": {"id": "u", "status": "completed"}}}),
            &mut out,
        );
        codex.receive(
            json!({"id": interrupt, "error": {"message": "no active turn"}}),
            &mut out,
        );
        assert!(out.events.iter().any(|e| matches!(
            e,
            ChatEvent::TurnEnded {
                reason: TurnEnd::Done,
                ..
            }
        )));
        assert!(!out
            .events
            .iter()
            .any(|event| matches!(event, ChatEvent::Error { .. })));
        let last = out.writes.last().unwrap();
        assert_eq!(last["method"], "turn/start");
        assert_eq!(last["params"]["input"][0]["text"], "b");
    }

    #[test]
    fn prompts_are_refused_once_no_thread_opens() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.start(&mut out);
        let prompt = || HostCommand::prompt("hi");
        codex.command(prompt(), &mut out).unwrap();
        let thread = out
            .writes
            .iter()
            .find(|line| line["method"] == "thread/start")
            .unwrap()["id"]
            .clone();
        codex.receive(
            json!({ "id": thread, "error": { "message": "no rollout" } }),
            &mut out,
        );
        assert!(out.events.iter().any(|event| matches!(
            event,
            ChatEvent::Error { message } if message.contains("A message wasn't sent")
        )));
        let error = codex.command(prompt(), &mut out).unwrap_err();
        assert!(error.contains("no rollout"), "{error}");
    }

    #[test]
    fn interrupts_and_errors_end_turns() {
        let (_, events) = started("codex-interrupt.jsonl");
        assert!(matches!(
            events.last(),
            Some(ChatEvent::TurnEnded {
                reason: TurnEnd::Interrupted,
                ..
            })
        ));
        let (_, events) = started("codex-error.jsonl");
        let Some(ChatEvent::TurnEnded {
            reason: TurnEnd::Error,
            message: Some(message),
            ..
        }) = events.last()
        else {
            panic!("{events:?}")
        };
        assert!(message.contains("not supported"));
    }

    #[test]
    fn questions_answer_by_id() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.on_request(
            json!("q1"),
            "item/tool/requestUserInput",
            &json!({"itemId": "i", "isBlocking": true, "questions": [
                {"id": "drink", "header": "Drink", "question": "Tea or coffee?",
                 "options": [{"label": "Tea", "description": ""}, {"label": "Coffee", "description": ""}]}
            ]}),
            &mut out,
        );
        let ChatEvent::Question {
            request_id,
            questions,
        } = &out.events[0]
        else {
            panic!()
        };
        assert_eq!(questions[0].options.len(), 2);
        let request_id = request_id.clone();
        codex
            .command(
                HostCommand::Answer {
                    request_id,
                    answer: Answer {
                        answers: [("drink".to_string(), "Tea".to_string())].into(),
                        ..Answer::default()
                    },
                },
                &mut out,
            )
            .unwrap();
        assert_eq!(
            out.writes[0],
            json!({"id": "q1", "result": {"answers": {"drink": {"answers": ["Tea"]}}}})
        );
    }

    #[test]
    fn resumes_threads() {
        let mut codex = Codex::new(Options {
            resume: Some("t1".into()),
            ..Options::default()
        });
        let mut out = Out::default();
        codex.start(&mut out);
        assert_eq!(out.writes[2]["method"], "thread/resume");
        assert_eq!(out.writes[2]["params"]["threadId"], "t1");
        assert_eq!(codex.session_id().as_deref(), Some("t1"));
    }

    /// The background sets reported, in order.
    fn sets(events: &[ChatEvent]) -> Vec<Vec<(BackgroundKind, String)>> {
        events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::Background { tasks } => Some(
                    tasks
                        .iter()
                        .map(|t| (t.kind, t.description.clone()))
                        .collect(),
                ),
                _ => None,
            })
            .collect()
    }

    /// Turn starts and ends, and background sets as their sizes.
    fn outline(events: &[ChatEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::TurnStarted => Some("start".into()),
                ChatEvent::TurnEnded { reason, .. } => Some(format!("end {reason:?}")),
                ChatEvent::Background { tasks } => Some(format!("background {}", tasks.len())),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn background_terminals_outlive_their_turn() {
        let (codex, events) = started("codex-background-terminal.jsonl");
        assert_eq!(
            sets(&events),
            [
                vec![(BackgroundKind::Shell, "sleep 25 && echo done".to_string())],
                vec![]
            ]
        );
        assert_eq!(
            outline(&events),
            ["start", "background 1", "end Done", "background 0"]
        );
        let id = "exec-00000000-0000-4000-8000-000000000004";
        // Its row in the turn says it runs on; its end gets a row of its own.
        let end = events
            .iter()
            .position(|e| matches!(e, ChatEvent::TurnEnded { .. }))
            .unwrap();
        assert!(events[..end].iter().any(|e| matches!(e,
            ChatEvent::ToolUpdate { id: update, status: ToolStatus::Completed, output: Some(output), .. }
            if update == id && output.contains("background"))));
        let late = format!("{id}:ended");
        assert!(matches!(&events[end + 1],
            ChatEvent::ToolCall { id, title, kind: ToolKind::Execute, .. }
            if *id == late && title == "sleep 25 && echo done (background)"));
        assert!(matches!(&events[end + 2],
            ChatEvent::ToolUpdate { id, status: ToolStatus::Completed, output: Some(output), .. }
            if *id == late && output == "done\n"));
        assert!(!codex.running() && codex.terminals.is_empty());
    }

    #[test]
    fn sub_agents_count_but_their_threads_stay_out() {
        let (codex, events) = started("codex-background-agent.jsonl");
        assert_eq!(
            sets(&events),
            [
                vec![(BackgroundKind::Agent, "run_command".to_string())],
                vec![]
            ]
        );
        assert_eq!(
            outline(&events),
            ["start", "background 1", "end Done", "background 0"]
        );
        // Neither the sub-agent's messages nor its command.
        assert!(!events.iter().any(|e| matches!(e,
            ChatEvent::AssistantMessage { id, .. } if id == "msg_4" || id == "msg_5")));
        assert!(!events
            .iter()
            .any(|e| matches!(e, ChatEvent::ToolCall { .. })));
        assert!(codex.agents.is_empty() && codex.terminals.is_empty());
    }

    #[test]
    fn a_halt_before_the_turn_id_interrupts_once_known() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.thread = Some("t".into());
        codex.config_read = true;
        let prompt = HostCommand::prompt("go");
        codex.command(prompt, &mut out).unwrap();
        assert!(codex.running() && codex.turn.is_none());
        codex.command(HostCommand::Halt, &mut out).unwrap();
        assert!(!out.writes.iter().any(|w| w["method"] == "turn/interrupt"));
        codex.receive(
            json!({"method": "turn/started", "params": {"threadId": "t", "turn": {"id": "u"}}}),
            &mut out,
        );
        let interrupt = out.writes.last().unwrap();
        assert_eq!(interrupt["method"], "turn/interrupt");
        assert_eq!(interrupt["params"]["turnId"], "u");
    }

    #[test]
    fn a_turn_a_sub_agent_wakes_is_a_turn() {
        let (codex, events) = started("codex-background-wake.jsonl");
        assert_eq!(
            outline(&events),
            [
                "start",
                "background 1",
                "end Done",
                "background 0",
                "start",
                "end Done"
            ]
        );
        let woken = events
            .iter()
            .rposition(|e| matches!(e, ChatEvent::TurnStarted))
            .unwrap();
        assert!(events[woken..].iter().any(|e| matches!(e,
            ChatEvent::AssistantMessage { id, .. } if id == "msg_6")));
        assert!(!codex.running() && codex.turn.is_none());

        // A prompt while it runs steers it; an interrupt stops it.
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.thread = Some("00000000-0000-4000-8000-000000000001".into());
        let lines = fixtures::load("codex-background-wake.jsonl");
        let wake = lines
            .iter()
            .rposition(|(_, line)| line["method"] == "turn/started")
            .unwrap();
        codex.receive(lines[wake].1.clone(), &mut out);
        assert!(codex.running());
        codex
            .command(HostCommand::prompt("and?"), &mut out)
            .unwrap();
        codex.command(HostCommand::Interrupt, &mut out).unwrap();
        let woken = "00000000-0000-4000-8000-000000000007";
        assert_eq!(out.writes[0]["method"], "turn/steer");
        assert_eq!(out.writes[0]["params"]["expectedTurnId"], woken);
        assert_eq!(out.writes[1]["method"], "turn/interrupt");
        assert_eq!(out.writes[1]["params"]["turnId"], woken);
    }

    fn line(method: &str, params: Value) -> Value {
        json!({ "method": method, "params": params })
    }

    fn command_item(id: &str, completed: bool) -> Value {
        let method = if completed {
            "item/completed"
        } else {
            "item/started"
        };
        line(
            method,
            json!({ "threadId": "t", "item": { "type": "commandExecution", "id": id,
                "command": "make", "processId": "1", "aggregatedOutput": "ok", "exitCode": 0 } }),
        )
    }

    /// A thread with a turn that left a terminal and a sub-agent running.
    fn waiting() -> Codex {
        let mut codex = Codex::new(Options::default());
        codex.thread = Some("t".into());
        let mut out = Out::default();
        for message in [
            line(
                "turn/started",
                json!({ "threadId": "t", "turn": { "id": "u" } }),
            ),
            command_item("c1", false),
            line(
                "item/completed",
                json!({ "threadId": "t", "item": { "type": "subAgentActivity", "id": "a",
                    "kind": "started", "agentThreadId": "child", "agentPath": "/root/build" } }),
            ),
        ] {
            codex.receive(message, &mut out);
        }
        assert_eq!(
            sets(&out.events),
            [vec![(BackgroundKind::Agent, "build".into())]]
        );
        codex
    }

    #[test]
    fn interrupts_and_closed_threads_end_the_wait() {
        let mut codex = waiting();
        let mut out = Out::default();
        codex.receive(
            line(
                "turn/completed",
                json!({ "threadId": "t", "turn": { "id": "u", "status": "interrupted" } }),
            ),
            &mut out,
        );
        assert_eq!(outline(&out.events), ["background 0", "end Interrupted"]);
        // Its late end still shows.
        let mut out = Out::default();
        codex.receive(command_item("c1", true), &mut out);
        assert!(matches!(&out.events[0], ChatEvent::ToolCall { id, .. } if id == "c1:ended"));
        assert!(sets(&out.events).is_empty());

        let mut codex = waiting();
        let mut out = Out::default();
        codex.receive(
            line(
                "turn/completed",
                json!({ "threadId": "t", "turn": { "id": "u", "status": "completed" } }),
            ),
            &mut out,
        );
        assert_eq!(
            sets(&out.events),
            [vec![
                (BackgroundKind::Shell, "make".into()),
                (BackgroundKind::Agent, "build".into())
            ]]
        );
        let mut out = Out::default();
        codex.receive(line("thread/closed", json!({ "threadId": "t" })), &mut out);
        assert_eq!(sets(&out.events), [vec![]]);
    }

    #[test]
    fn sub_agents_count_while_their_turns_run() {
        let mut codex = waiting();
        let activity = |kind: &str| {
            line(
                "item/completed",
                json!({ "threadId": "t", "item": { "type": "subAgentActivity", "id": kind,
                    "kind": kind, "agentThreadId": "child", "agentPath": "/root/build" } }),
            )
        };
        let child = |method: &str| {
            line(
                method,
                json!({ "threadId": "child", "turn": { "id": "v", "status": "completed" } }),
            )
        };
        let mut out = Out::default();
        codex.receive(activity("completed"), &mut out);
        // A message alone may start no turn; one it starts counts.
        codex.receive(activity("interacted"), &mut out);
        codex.receive(child("turn/started"), &mut out);
        codex.receive(child("turn/completed"), &mut out);
        assert_eq!(
            sets(&out.events),
            [
                vec![],
                vec![(BackgroundKind::Agent, "build".into())],
                vec![]
            ]
        );
        // Other threads' turns aren't ours to count.
        let mut out = Out::default();
        codex.receive(
            line(
                "turn/started",
                json!({ "threadId": "other", "turn": { "id": "w" } }),
            ),
            &mut out,
        );
        assert!(out.events.is_empty());
    }

    #[test]
    fn older_sub_agents_end_with_their_turn() {
        let mut codex = Codex::new(Options::default());
        codex.thread = Some("t".into());
        let mut out = Out::default();
        codex.receive(
            line(
                "item/completed",
                json!({ "threadId": "t", "item": { "type": "collabAgentToolCall", "id": "c",
                    "tool": "spawnAgent", "status": "completed", "prompt": "Run the tests",
                    "receiverThreadIds": ["child"],
                    "agentsStates": { "child": { "status": "pendingInit", "message": null } } } }),
            ),
            &mut out,
        );
        // Its own events (the start of a turn) are not ours.
        codex.receive(
            line(
                "turn/started",
                json!({ "threadId": "child", "turn": { "id": "v" } }),
            ),
            &mut out,
        );
        assert!(!codex.running());
        codex.receive(
            line(
                "turn/completed",
                json!({ "threadId": "child", "turn": { "id": "v", "status": "completed" } }),
            ),
            &mut out,
        );
        assert_eq!(
            sets(&out.events),
            [
                vec![(BackgroundKind::Agent, "Run the tests".into())],
                vec![]
            ]
        );
        assert_eq!(outline(&out.events), ["background 1", "background 0"]);
    }

    #[test]
    fn resumed_threads_resync_their_terminals() {
        let mut codex = Codex::new(Options {
            resume: Some("t".into()),
            ..Options::default()
        });
        let mut out = Out::default();
        codex.start(&mut out);
        codex.receive(
            json!({"id": 2, "result": {"thread": {"id": "t"}, "approvalPolicy": "untrusted",
                "approvalsReviewer": "user", "sandbox": {"type": "workspaceWrite"}}}),
            &mut out,
        );
        let list = out
            .writes
            .iter()
            .find(|w| w["method"] == "thread/backgroundTerminals/list")
            .unwrap();
        assert_eq!(list["params"]["threadId"], "t");
        let list = list["id"].clone();
        let mut out = Out::default();
        codex.receive(
            json!({"id": list, "result": {"data": [{"itemId": "c1", "processId": "1",
                "command": "sleep 9", "cwd": "/work"}], "nextCursor": null}}),
            &mut out,
        );
        assert_eq!(
            sets(&out.events),
            [vec![(BackgroundKind::Shell, "sleep 9".into())]]
        );
        let mut out = Out::default();
        codex.receive(command_item("c1", true), &mut out);
        assert_eq!(sets(&out.events), [vec![]]);
        // An older Codex without it says nothing.
        let mut codex = Codex::new(Options {
            resume: Some("t".into()),
            ..Options::default()
        });
        let mut out = Out::default();
        codex.start(&mut out);
        codex.receive(
            json!({"id": 2, "result": {"thread": {"id": "t"}}}),
            &mut out,
        );
        let list = out.writes.last().unwrap()["id"].clone();
        let mut out = Out::default();
        codex.receive(
            json!({"id": list, "error": {"message": "unknown method"}}),
            &mut out,
        );
        assert!(out.events.is_empty());
    }

    #[test]
    fn compaction_resets_the_context() {
        let (_, events) = started("codex-compact.jsonl");
        let reset = events
            .iter()
            .position(|e| {
                matches!(
                    e,
                    ChatEvent::ContextReset {
                        kind: ResetKind::Compacted,
                        trigger: None
                    }
                )
            })
            .unwrap();
        assert!(matches!(events[reset - 1], ChatEvent::TurnStarted));
        assert!(matches!(
            events[reset + 1],
            ChatEvent::TurnEnded {
                reason: TurnEnd::Done,
                ..
            }
        ));
    }
}
