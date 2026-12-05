//! Codex's app-server (JSON-RPC over stdio): a thread per chat, a turn per
//! prompt, and approvals as server requests.

use std::collections::{HashMap, VecDeque};

use base64::Engine as _;
use serde_json::{json, Value};

use super::{headline, Driver, Options, Out, Permissions};
use crate::chat::event::{
    Answer, ChatEvent, ContextUsage, FileEdit, HostCommand, Location, ModeInfo, OptionKind,
    PermissionOption, PlanEntry, PlanStatus, Question, QuestionOption, ResetKind, SessionInfo,
    ToolKind, ToolStatus, TurnEnd, TurnUsage,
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
    /// Why no thread opened: prompts are refused with it.
    failed: Option<String>,
    /// Steers' input until Codex takes it: a turn may end first.
    steering: HashMap<u64, Vec<Value>>,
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
}

/// The mode menu's ids, as `[chat] permissions` names them.
fn mode_id(permissions: Permissions) -> &'static str {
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
            steering: HashMap::new(),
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
            self.workspace = Some(sandbox.clone());
        }
        mode_of(approval, reviewer, sandbox).map(mode_id)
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
                let params = json!({ "threadId": thread, "expectedTurnId": turn, "input": input });
                self.request("turn/steer", params, out);
                self.steering.insert(self.next_id, input);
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

    fn send_waiting(&mut self, out: &mut Out) {
        // A turn switching to workspace-write waits for the user's settings
        // when the thread has none of its own (it started in Bypass).
        let unsettled = !self.config_read
            && self.workspace.is_none()
            && self
                .next_mode
                .is_some_and(|mode| mode != Permissions::Bypass);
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

    fn on_response(&mut self, id: u64, message: &Value, out: &mut Out) {
        let Some(method) = self.requests.remove(&id) else {
            return;
        };
        let steered = self.steering.remove(&id);
        // A refused turn keeps the mode it would have changed.
        let mode = self.mode_requests.remove(&id);
        if let (Some(input), Some(_)) = (steered, message.get("error")) {
            // Refused, as its turn ended: it starts the next one.
            self.waiting.push_front(input);
            if !self.running {
                self.send_waiting(out);
            }
            return;
        }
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
                self.send_waiting(out);
            }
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
                "error": { "code": -32601, "message": "not supported by btmux" },
            })),
        }
    }

    fn on_item(&mut self, item: &Value, completed: bool, out: &mut Out) {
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
                    out.event(tool_update(id, status, Some(output), Vec::new()));
                } else {
                    let command = item["command"].as_str().unwrap_or_default();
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
        // Another thread's (a subagent's) events stay out of this chat.
        if params["threadId"]
            .as_str()
            .is_some_and(|thread| self.thread.as_deref().is_some_and(|ours| ours != thread))
        {
            return;
        }
        match method {
            "turn/started" => {
                self.turn = params["turn"]["id"].as_str().map(str::to_owned);
                if !self.running {
                    self.running = true;
                    out.event(ChatEvent::TurnStarted);
                }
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
                self.running = false;
                self.turn = None;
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
                "clientInfo": { "name": "btmux", "version": env!("CARGO_PKG_VERSION") },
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
            HostCommand::Prompt { text, images } => {
                if let Some(error) = &self.failed {
                    return Err(super::refused(error));
                }
                let input = self.input(&text, &images)?;
                out.event(ChatEvent::UserMessage {
                    text,
                    images: images.len() as u32,
                    queued: self.running,
                    automated: false,
                });
                self.waiting.push_back(input);
                self.send_waiting(out);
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
            codex
                .command(
                    HostCommand::Prompt {
                        text: text.into(),
                        images: vec![],
                    },
                    &mut out,
                )
                .unwrap();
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
        let out = command(
            &mut codex,
            HostCommand::Prompt {
                text: "go".into(),
                images: vec![],
            },
        )
        .unwrap();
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
        codex
            .command(
                HostCommand::Prompt {
                    text: "go".into(),
                    images: vec![],
                },
                out,
            )
            .unwrap();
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
        codex
            .command(
                HostCommand::Prompt {
                    text: "go".into(),
                    images: vec![],
                },
                &mut out,
            )
            .unwrap();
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
                codex
                    .command(
                        HostCommand::Prompt {
                            text,
                            images: vec![],
                        },
                        &mut out,
                    )
                    .unwrap();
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
        codex
            .command(
                HostCommand::Prompt {
                    text: "a".into(),
                    images: vec![],
                },
                &mut out,
            )
            .unwrap();
        codex.receive(
            json!({"method": "turn/started", "params": {"threadId": "t", "turn": {"id": "u"}}}),
            &mut out,
        );
        codex
            .command(
                HostCommand::Prompt {
                    text: "b".into(),
                    images: vec![],
                },
                &mut out,
            )
            .unwrap();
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
    fn prompts_are_refused_once_no_thread_opens() {
        let mut codex = Codex::new(Options::default());
        let mut out = Out::default();
        codex.start(&mut out);
        let prompt = || HostCommand::Prompt {
            text: "hi".into(),
            images: vec![],
        };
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
