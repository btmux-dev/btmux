//! Claude Code's stream-json protocol (the Agent SDK's transport):
//! `claude -p --input-format stream-json --output-format stream-json`, with
//! permission prompts sent to this host as `can_use_tool` control requests.

use std::collections::{HashMap, HashSet, VecDeque};

use serde_json::{json, Value};

use super::{headline, report_context, text_of, Driver, Options, Out, Permissions};
use crate::chat::event::{
    Answer, BackgroundKind, BackgroundTask, ChatEvent, ContextUsage, Delivery, FileEdit,
    HostCommand, Location, ModeInfo, OptionKind, PermissionOption, PlanEntry, PlanStatus, Question,
    QuestionOption, ResetKind, SessionInfo, SlashCommand, ToolKind, ToolStatus, TurnEnd, TurnUsage,
};

const MAX_OUTPUT: usize = crate::chat::transcript::MAX_OUTPUT;
/// How long a turn owed to unread prompts may take to start before it
/// counts as ended: a `Halt` may have dropped them, or Claude did.
const OWED_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

struct Pending {
    input: Value,
    /// `permission_suggestions`, applied by "always allow".
    suggestions: Value,
    question: bool,
}

pub struct Claude {
    options: Options,
    /// Set by `--session-id` for a new session, or the resumed one.
    session: String,
    info: SessionInfo,
    running: bool,
    interrupting: bool,
    /// The text of prompts written during a turn that Claude hasn't
    /// replayed yet, i.e. taken into a turn: each runs after this one's result.
    unread: VecDeque<String>,
    /// The prompt that opened this turn, until Claude replays it, so its
    /// replay doesn't take a later identical prompt's place in `unread`.
    opening: Option<String>,
    /// This turn was started for unread prompts, and how many it replayed.
    owed: bool,
    replayed: u32,
    /// Until when that turn may take to start, until Claude shows it.
    owed_until: Option<std::time::Instant>,
    /// A prompt sent now (`priority: "now"`) stops this turn: Claude ends it
    /// at once, or after the running tool call, and starts one for it.
    superseding: bool,
    pending: HashMap<String, Pending>,
    /// Text and thinking blocks seen per API message, streamed and final.
    streamed: HashMap<String, (u32, u32)>,
    finals: HashMap<String, (u32, u32)>,
    /// The API message streaming now.
    streaming: Option<String>,
    /// Block index → stream id of the current message's text or thinking.
    blocks: HashMap<u64, (String, bool)>,
    next_request: u64,
    /// `set_permission_mode` requests by id: the mode asked for, shown once accepted.
    mode_requests: HashMap<String, String>,
    /// `get_settings` requests by id, with the effort asked for, if any.
    settings_requests: HashMap<String, Option<String>>,
    /// `initialize`'s models: the name picked, the model it resolves to, and
    /// its efforts.
    models: Vec<(String, Option<String>, Vec<String>)>,
    /// The model `get_settings` last reported.
    applied_model: Option<String>,
    /// The context last reported, and the model of the message it came from.
    context: Option<ContextUsage>,
    context_model: Option<String>,
    /// Context window sizes by model, from results.
    windows: HashMap<String, u64>,
    /// Running background tasks, from `background_tasks_changed`: id, type,
    /// and description.
    tasks: Vec<(String, String, String)>,
    /// What was last reported of them.
    background: Vec<BackgroundTask>,
    /// This turn's Monitor tool calls, and the tasks they started (which
    /// Claude reports as shells).
    monitor_calls: HashSet<String>,
    monitors: HashSet<String>,
    /// Background work ended between turns: Claude starts one by itself.
    resuming: bool,
}

impl Claude {
    pub fn new(options: Options) -> Self {
        let session = options
            .resume
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        let info = SessionInfo {
            session_id: Some(session.clone()),
            model: options.model.clone(),
            mode: Some(mode_for(options.permissions).into()),
            modes: modes(options.permissions),
            commands: Vec::new(),
            effort: options.effort.clone(),
            efforts: None,
        };
        Self {
            options,
            session,
            info,
            running: false,
            interrupting: false,
            unread: VecDeque::new(),
            opening: None,
            owed: false,
            replayed: 0,
            owed_until: None,
            superseding: false,
            pending: HashMap::new(),
            streamed: HashMap::new(),
            finals: HashMap::new(),
            streaming: None,
            blocks: HashMap::new(),
            next_request: 0,
            mode_requests: HashMap::new(),
            settings_requests: HashMap::new(),
            models: Vec::new(),
            applied_model: None,
            context: None,
            context_model: None,
            windows: HashMap::new(),
            tasks: Vec::new(),
            background: Vec::new(),
            monitor_calls: HashSet::new(),
            monitors: HashSet::new(),
            resuming: false,
        }
    }

    /// Sets the efforts of the session's model, by name or resolved model;
    /// returns whether they changed.
    fn fit_efforts(&mut self) -> bool {
        let named = |model: &Option<String>| {
            let model = model.as_deref()?;
            self.models
                .iter()
                .find(|(name, resolved, _)| name == model || resolved.as_deref() == Some(model))
                .map(|(_, _, efforts)| efforts.clone())
        };
        let efforts = named(&self.info.model).or_else(|| named(&self.applied_model));
        let changed = self.info.efforts != efforts;
        self.info.efforts = efforts;
        changed
    }

    /// Asks for the effort in use, which Claude may clamp to the model's.
    fn read_settings(&mut self, asked: Option<String>, out: &mut Out) {
        let id = self.control(json!({ "subtype": "get_settings" }), out);
        self.settings_requests.insert(id, asked);
    }

    fn control(&mut self, request: Value, out: &mut Out) -> String {
        self.next_request += 1;
        let id = format!("oodi-{}", self.next_request);
        out.write(json!({
            "type": "control_request",
            "request_id": id,
            "request": request,
        }));
        id
    }

    /// Shows the effort `get_settings` reports, saying so when it isn't
    /// the one asked for (a model without it, or a level only `--effort` takes).
    fn on_settings(&mut self, response: &Value, asked: Option<String>, out: &mut Out) {
        if response["subtype"] == "error" {
            if asked.is_some() {
                let error = response["error"].as_str().unwrap_or("request failed");
                out.event(ChatEvent::Error {
                    message: format!("The effort wasn't changed: {error}"),
                });
            }
            return;
        }
        let applied = &response["response"]["applied"];
        if !applied.is_object() {
            return;
        }
        self.applied_model = applied["model"].as_str().map(str::to_owned);
        let fitted = self.fit_efforts();
        let effort = applied["effort"].as_str().map(str::to_owned);
        if let Some(asked) = asked.filter(|asked| effort.as_deref() != Some(asked.as_str())) {
            out.event(ChatEvent::Error {
                message: match &effort {
                    Some(effort) => format!("Effort {asked} wasn't applied; it stays {effort}."),
                    None => format!("Effort {asked} wasn't applied."),
                },
            });
        }
        if self.info.effort != effort || fitted {
            self.info.effort = effort;
            out.event(ChatEvent::SessionInfo {
                info: self.info.clone(),
            });
        }
    }

    /// Shows the mode Claude confirmed, which may not be the one asked for
    /// (auto mode falls back to default where the account or model lacks it).
    fn show_mode(&mut self, mode: &str, out: &mut Out) {
        if self.info.mode.as_deref() != Some(mode) {
            self.info.mode = Some(mode.into());
            out.event(ChatEvent::SessionInfo {
                info: self.info.clone(),
            });
        }
    }

    fn start_turn(&mut self, out: &mut Out) {
        if !self.running {
            self.running = true;
            self.interrupting = false;
            self.resuming = false;
            self.owed = false;
            self.replayed = 0;
            self.monitor_calls.clear();
            out.event(ChatEvent::TurnStarted);
        }
    }

    /// A full snapshot of the running background tasks. Ambient ones run
    /// on their own, not for a turn.
    fn on_background_tasks(&mut self, tasks: &Value, out: &mut Out) {
        let Some(tasks) = tasks.as_array() else {
            return;
        };
        self.tasks = tasks
            .iter()
            .filter(|task| task["ambient"] != true)
            .filter_map(|task| {
                let id = task["task_id"].as_str()?.to_owned();
                if task["tool_use_id"]
                    .as_str()
                    .is_some_and(|call| self.monitor_calls.contains(call))
                {
                    self.monitors.insert(id.clone());
                }
                let description = task["description"]
                    .as_str()
                    .or(task["subagent_type"].as_str())
                    .map(headline)
                    .unwrap_or_default();
                let kind = task["task_type"].as_str().unwrap_or_default().to_owned();
                Some((id, kind, description))
            })
            .collect();
        let tasks = &self.tasks;
        self.monitors
            .retain(|id| tasks.iter().any(|(task, _, _)| task == id));
        self.report_background(out);
    }

    /// `task_started` names the tool call a task came from: a Monitor's is
    /// one.
    fn on_task_started(&mut self, message: &Value, out: &mut Out) {
        let (Some(task), Some(call)) =
            (message["task_id"].as_str(), message["tool_use_id"].as_str())
        else {
            return;
        };
        if self.monitor_calls.contains(call) && self.monitors.insert(task.to_owned()) {
            self.report_background(out);
        }
    }

    fn report_background(&mut self, out: &mut Out) {
        let tasks: Vec<_> = self
            .tasks
            .iter()
            .map(|(id, kind, description)| BackgroundTask {
                id: id.clone(),
                kind: if self.monitors.contains(id) {
                    BackgroundKind::Monitor
                } else {
                    match kind.as_str() {
                        "local_bash" => BackgroundKind::Shell,
                        "local_agent" | "remote_agent" => BackgroundKind::Agent,
                        _ => BackgroundKind::Other,
                    }
                },
                description: description.clone(),
            })
            .collect();
        if tasks == self.background {
            return;
        }
        // Each task's end starts a turn (with a `task-notification` origin).
        if tasks.is_empty() && !self.running {
            self.resuming = true;
        }
        self.background = tasks.clone();
        out.event(ChatEvent::Background { tasks });
    }

    fn prompt(
        &mut self,
        text: String,
        images: Vec<crate::chat::event::ChatImage>,
        now: bool,
        out: &mut Out,
    ) {
        let mut content = vec![json!({ "type": "text", "text": text })];
        for image in images {
            content.push(json!({
                "type": "image",
                "source": { "type": "base64", "media_type": image.mime, "data": image.data },
            }));
        }
        let mut line = json!({
            "type": "user",
            "message": { "role": "user", "content": content },
            "parent_tool_use_id": null,
            "session_id": self.session,
        });
        if now {
            line["priority"] = json!("now");
        }
        out.write(line);
        self.start_turn(out);
    }

    fn on_stream(&mut self, event: &Value, out: &mut Out) {
        match event["type"].as_str() {
            Some("message_start") => {
                self.start_turn(out);
                self.streaming = event["message"]["id"].as_str().map(str::to_owned);
                self.blocks.clear();
            }
            Some("content_block_start") => {
                let Some(message) = self.streaming.clone() else {
                    return;
                };
                let thinking = match event["content_block"]["type"].as_str() {
                    Some("text") => false,
                    Some("thinking") => true,
                    _ => return,
                };
                let counts = self.streamed.entry(message.clone()).or_default();
                let id = block_id(&message, thinking, counts);
                if let Some(index) = event["index"].as_u64() {
                    self.blocks.insert(index, (id, thinking));
                }
            }
            Some("content_block_delta") => {
                let Some((id, thinking)) = event["index"]
                    .as_u64()
                    .and_then(|index| self.blocks.get(&index))
                else {
                    return;
                };
                let delta = &event["delta"];
                let text = match delta["type"].as_str() {
                    Some("text_delta") => delta["text"].as_str(),
                    Some("thinking_delta") => delta["thinking"].as_str(),
                    _ => None,
                };
                let Some(text) = text.filter(|text| !text.is_empty()) else {
                    return;
                };
                let (id, text) = (id.clone(), text.to_string());
                out.event(if *thinking {
                    ChatEvent::ThinkingDelta { id, text }
                } else {
                    ChatEvent::AssistantDelta { id, text }
                });
            }
            _ => {}
        }
    }

    /// The window of the model last seen, else the only one known.
    fn window(&self) -> Option<u64> {
        let model = self.context_model.as_deref();
        model
            .and_then(|model| self.windows.get(model).copied())
            .or_else(|| {
                let mut sizes = self.windows.values();
                match (sizes.next(), sizes.next()) {
                    (Some(size), None) => Some(*size),
                    _ => None,
                }
            })
    }

    /// Tokens in context, as Claude Code's status line counts them: the
    /// request's input, cached or not. Output can be stale on partial messages.
    fn on_message_usage(&mut self, message: &Value, out: &mut Out) {
        let usage = &message["usage"];
        if !usage.is_object() || message["model"] == "<synthetic>" {
            return;
        }
        let used = [
            "input_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
        ]
        .iter()
        .filter_map(|key| usage[*key].as_u64())
        .fold(0_u64, u64::saturating_add);
        self.context_model = message["model"].as_str().map(str::to_owned);
        let size = self.window();
        report_context(&mut self.context, used, size, out);
    }

    /// Learns context window sizes from a result's per-model usage.
    fn on_model_usage(&mut self, result: &Value, out: &mut Out) {
        for key in ["model_usage_since_last_result", "modelUsage"] {
            let Some(models) = result[key].as_object() else {
                continue;
            };
            for (model, usage) in models {
                if let Some(size) = usage["contextWindow"].as_u64().filter(|size| *size > 0) {
                    self.windows.insert(model.clone(), size);
                }
            }
        }
        if let Some(used) = self.context.map(|context| context.used) {
            let size = self.window();
            report_context(&mut self.context, used, size, out);
        }
    }

    fn on_assistant(&mut self, message: &Value, out: &mut Out) {
        self.start_turn(out);
        self.on_message_usage(message, out);
        let id = message["id"].as_str().unwrap_or("message").to_string();
        let Some(blocks) = message["content"].as_array() else {
            return;
        };
        for block in blocks {
            match block["type"].as_str() {
                Some(kind @ ("text" | "thinking")) => {
                    let thinking = kind == "thinking";
                    let counts = self.finals.entry(id.clone()).or_default();
                    let block_id = block_id(&id, thinking, counts);
                    let text = block[kind].as_str().unwrap_or_default().to_string();
                    if thinking {
                        if !text.is_empty() {
                            out.event(ChatEvent::Thinking { id: block_id, text });
                        }
                    } else {
                        out.event(ChatEvent::AssistantMessage { id: block_id, text });
                    }
                }
                Some("tool_use") => {
                    if block["name"] == "Monitor" {
                        if let Some(id) = block["id"].as_str() {
                            self.monitor_calls.insert(id.into());
                        }
                    }
                    tool_use(block, out)
                }
                _ => {}
            }
        }
    }

    fn on_user(&mut self, line: &Value, out: &mut Out) {
        // `--replay-user-messages`: Claude took a prompt into a turn.
        // Matched by text, as the prompt that opened the turn is replayed too.
        if line["isReplay"] == true {
            let text = text_of(&line["message"]["content"]);
            if self.opening.as_ref() == Some(&text) {
                self.opening = None;
                return;
            }
            if let Some(at) = self.unread.iter().position(|unread| *unread == text) {
                self.unread.remove(at);
                self.replayed += 1;
            }
            return;
        }
        let Some(blocks) = line["message"]["content"].as_array() else {
            return;
        };
        for block in blocks {
            if block["type"] != "tool_result" {
                continue;
            }
            let Some(id) = block["tool_use_id"].as_str() else {
                continue;
            };
            let mut output = text_of(&block["content"]);
            crate::chat::event::truncate(&mut output, MAX_OUTPUT);
            out.event(ChatEvent::ToolUpdate {
                id: id.into(),
                status: if block["is_error"] == true {
                    ToolStatus::Failed
                } else {
                    ToolStatus::Completed
                },
                title: None,
                output: Some(output),
                edits: Vec::new(),
            });
        }
    }

    fn on_result(&mut self, result: &Value, out: &mut Out) {
        let subtype = result["subtype"].as_str().unwrap_or_default();
        let message = result["result"]
            .as_str()
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                result["errors"]
                    .as_array()
                    .map(|errors| text_of(&Value::Array(errors.clone())))
            });
        let superseded = std::mem::take(&mut self.superseding)
            && result["terminal_reason"]
                .as_str()
                .is_some_and(|reason| reason.starts_with("aborted"));
        let reason = if self.interrupting {
            TurnEnd::Interrupted
        } else if superseded {
            TurnEnd::Superseded
        } else if subtype.starts_with("error_max") {
            TurnEnd::Limit
        } else if subtype != "success" || result["is_error"] == true {
            TurnEnd::Error
        } else {
            TurnEnd::Done
        };
        let usage = &result["usage"];
        let usage = TurnUsage {
            input_tokens: usage["input_tokens"].as_u64(),
            output_tokens: usage["output_tokens"].as_u64(),
            cached_tokens: usage["cache_read_input_tokens"].as_u64(),
            cost_usd: result["total_cost_usd"].as_f64(),
        };
        self.on_model_usage(result, out);
        for (request_id, _) in self.pending.drain() {
            out.event(ChatEvent::RequestDone {
                request_id,
                outcome: Some("cancelled".into()),
            });
        }
        // A turn started for unread prompts that replayed none ran one that
        // Claude doesn't replay (a slash command).
        if self.owed && self.replayed == 0 {
            let at = self.unread.iter().position(|text| text.starts_with('/'));
            self.unread.remove(at.unwrap_or(0));
        }
        self.running = false;
        self.interrupting = false;
        self.opening = None;
        self.streaming = None;
        self.streamed.clear();
        self.finals.clear();
        out.event(ChatEvent::TurnEnded {
            reason,
            usage: Some(usage),
            message: (!matches!(reason, TurnEnd::Done | TurnEnd::Superseded))
                .then_some(message)
                .flatten(),
        });
        // Prompts that came too late for this turn run in turns of their own,
        // which Claude starts by itself: shown running from now, never done.
        // So does one sent now, even if Claude replayed it before this result.
        if !self.unread.is_empty() || superseded {
            self.start_turn(out);
            // Owed to unread prompts, whose replays it counts.
            self.owed = !self.unread.is_empty();
            self.owed_until = Some(std::time::Instant::now() + OWED_WAIT);
        }
    }

    fn on_control_request(&mut self, id: &str, request: &Value, out: &mut Out) {
        if request["subtype"] != "can_use_tool" {
            out.write(json!({
                "type": "control_response",
                "response": { "subtype": "error", "request_id": id, "error": "not supported by oodi" },
            }));
            return;
        }
        let name = request["tool_name"].as_str().unwrap_or("tool");
        let input = request["input"].clone();
        if name == "AskUserQuestion" {
            let questions = input["questions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|q| Question {
                    id: q["question"].as_str().unwrap_or_default().into(),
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
                    multi_select: q["multiSelect"] == true,
                })
                .collect();
            self.pending.insert(
                id.into(),
                Pending {
                    input,
                    suggestions: Value::Null,
                    question: true,
                },
            );
            out.event(ChatEvent::Question {
                request_id: id.into(),
                questions,
            });
            return;
        }
        let suggestions = request["permission_suggestions"].clone();
        let mut options = vec![PermissionOption {
            id: "allow".into(),
            label: "Allow once".into(),
            kind: OptionKind::AllowOnce,
        }];
        if suggestions.as_array().is_some_and(|s| !s.is_empty()) {
            options.push(PermissionOption {
                id: "allow_always".into(),
                label: "Always allow".into(),
                kind: OptionKind::AllowAlways,
            });
        }
        options.push(PermissionOption {
            id: "deny".into(),
            label: "Deny".into(),
            kind: OptionKind::RejectOnce,
        });
        let display = request["display_name"].as_str().unwrap_or(name);
        let title = match tool_title(name, &input) {
            title if title == name => display.to_string(),
            title => format!("{display}: {title}"),
        };
        let detail = request["decision_reason"]
            .as_str()
            .or(request["blocked_path"].as_str())
            .map(str::to_owned);
        self.pending.insert(
            id.into(),
            Pending {
                input,
                suggestions,
                question: false,
            },
        );
        out.event(ChatEvent::Permission {
            request_id: id.into(),
            title,
            detail,
            tool_call_id: request["tool_use_id"].as_str().map(str::to_owned),
            options,
        });
    }

    fn answer(&mut self, request_id: &str, answer: Answer, out: &mut Out) -> Result<(), String> {
        let pending = self
            .pending
            .remove(request_id)
            .ok_or("that request was already answered")?;
        let response = if pending.question {
            let mut input = pending.input;
            let mut answers = serde_json::Map::new();
            let questions = input["questions"].as_array().cloned().unwrap_or_default();
            for question in &questions {
                let key = question["question"].as_str().unwrap_or_default();
                let text = answer.answers.get(key).cloned().or_else(|| {
                    (questions.len() == 1)
                        .then(|| answer.text.clone())
                        .flatten()
                });
                if let Some(text) = text {
                    answers.insert(key.into(), text.into());
                }
            }
            if answers.is_empty() {
                json!({ "behavior": "deny", "message": "The user dismissed the question." })
            } else {
                input["answers"] = Value::Object(answers);
                json!({ "behavior": "allow", "updatedInput": input })
            }
        } else {
            match answer.option_id.as_deref() {
                Some("allow") => json!({ "behavior": "allow", "updatedInput": pending.input }),
                Some("allow_always") => json!({
                    "behavior": "allow",
                    "updatedInput": pending.input,
                    "updatedPermissions": pending.suggestions,
                }),
                _ => json!({
                    "behavior": "deny",
                    "message": answer
                        .text
                        .filter(|text| !text.trim().is_empty())
                        .unwrap_or_else(|| "The user denied this.".into()),
                }),
            }
        };
        out.write(json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": response },
        }));
        out.event(ChatEvent::RequestDone {
            request_id: request_id.into(),
            outcome: Some(if pending.question {
                "answered".into()
            } else {
                answer_outcome(&response)
            }),
        });
        Ok(())
    }
}

fn answer_outcome(response: &Value) -> String {
    if response["behavior"] == "allow" {
        "allowed".into()
    } else {
        "denied".into()
    }
}

fn block_id(message: &str, thinking: bool, counts: &mut (u32, u32)) -> String {
    let count = if thinking {
        &mut counts.1
    } else {
        &mut counts.0
    };
    *count += 1;
    format!(
        "{message}:{}{}",
        if thinking { "r" } else { "t" },
        *count - 1
    )
}

/// Claude's mode ids. The CLI lists `manual` for Ask but still takes
/// `default`, which is what Claude reports either way.
pub(super) fn mode_for(permissions: Permissions) -> &'static str {
    match permissions {
        Permissions::Ask => "default",
        Permissions::AcceptEdits => "acceptEdits",
        Permissions::Auto => "auto",
        Permissions::Bypass => "bypassPermissions",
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
    .find(|p| mode_for(*p) == mode)
}

fn modes(permissions: Permissions) -> Vec<ModeInfo> {
    let mut modes = vec![
        ModeInfo {
            id: "default".into(),
            name: "Ask".into(),
        },
        ModeInfo {
            id: "acceptEdits".into(),
            name: "Accept edits".into(),
        },
        ModeInfo {
            id: "auto".into(),
            name: "Auto".into(),
        },
        ModeInfo {
            id: "plan".into(),
            name: "Plan".into(),
        },
    ];
    // Only a session started with it may switch to it.
    if permissions == Permissions::Bypass {
        modes.push(ModeInfo {
            id: "bypassPermissions".into(),
            name: "Bypass permissions".into(),
        });
    }
    modes
}

pub fn tool_kind(name: &str) -> ToolKind {
    match name {
        "Read" | "NotebookRead" | "LS" => ToolKind::Read,
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => ToolKind::Edit,
        "Bash" | "PowerShell" | "BashOutput" | "KillShell" => ToolKind::Execute,
        "Grep" | "Glob" | "ToolSearch" | "LSP" => ToolKind::Search,
        "WebFetch" | "WebSearch" => ToolKind::Fetch,
        _ => ToolKind::Other,
    }
}

pub fn tool_title(name: &str, input: &Value) -> String {
    let field = |key: &str| input[key].as_str().map(headline);
    let title = match name {
        "Bash" | "PowerShell" => field("command"),
        "Read" | "Edit" | "MultiEdit" | "Write" => field("file_path"),
        "NotebookEdit" | "NotebookRead" => field("notebook_path"),
        "Grep" | "Glob" => field("pattern"),
        "WebFetch" => field("url"),
        "WebSearch" => field("query"),
        "Task" | "Agent" => field("description"),
        "Skill" => field("skill"),
        _ => None,
    };
    title
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| name.to_string())
}

fn tool_use(block: &Value, out: &mut Out) {
    let name = block["name"].as_str().unwrap_or("tool");
    let input = &block["input"];
    let id = block["id"].as_str().unwrap_or_default().to_string();
    if name == "TodoWrite" {
        let entries = input["todos"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|todo| PlanEntry {
                content: todo["content"].as_str().unwrap_or_default().into(),
                status: match todo["status"].as_str() {
                    Some("in_progress") => PlanStatus::InProgress,
                    Some("completed") => PlanStatus::Completed,
                    _ => PlanStatus::Pending,
                },
            })
            .collect();
        out.event(ChatEvent::Plan { entries });
    }
    let path = ["file_path", "notebook_path", "path"]
        .into_iter()
        .find_map(|key| input[key].as_str());
    let locations = path
        .map(|path| Location {
            path: path.into(),
            line: input["offset"].as_u64().map(|line| line as u32),
        })
        .into_iter()
        .collect();
    let mut edits = Vec::new();
    if let Some(path) = path {
        match name {
            "Edit" => edits.push(FileEdit {
                path: path.into(),
                old_text: input["old_string"].as_str().map(str::to_owned),
                new_text: input["new_string"].as_str().map(str::to_owned),
                diff: None,
            }),
            "MultiEdit" => {
                for edit in input["edits"].as_array().into_iter().flatten() {
                    edits.push(FileEdit {
                        path: path.into(),
                        old_text: edit["old_string"].as_str().map(str::to_owned),
                        new_text: edit["new_string"].as_str().map(str::to_owned),
                        diff: None,
                    });
                }
            }
            "Write" => edits.push(FileEdit {
                path: path.into(),
                old_text: None,
                new_text: input["content"].as_str().map(str::to_owned),
                diff: None,
            }),
            _ => {}
        }
    }
    out.event(ChatEvent::ToolCall {
        id,
        kind: tool_kind(name),
        title: tool_title(name, input),
        input: input.clone(),
        locations,
        edits,
    });
}

impl Driver for Claude {
    fn args(&self) -> Vec<String> {
        let mut args: Vec<String> = [
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--verbose",
            "--include-partial-messages",
            // Tells when Claude takes in a prompt sent during a turn.
            "--replay-user-messages",
            "--permission-prompts",
            "host",
            "--permission-prompt-tool",
            "stdio",
            "--permission-mode",
            mode_for(self.options.permissions),
        ]
        .map(String::from)
        .into();
        if self.options.permissions == Permissions::Bypass {
            args.push("--dangerously-skip-permissions".into());
        }
        if let Some(model) = &self.options.model {
            args.extend(["--model".into(), model.clone()]);
        }
        if let Some(effort) = &self.options.effort {
            args.extend(["--effort".into(), effort.clone()]);
        }
        for dir in &self.options.add_dirs {
            args.extend(["--add-dir".into(), dir.clone()]);
        }
        // Sent after turns, maybe not every one; off, it costs nothing.
        if self.options.prompt_suggestions {
            args.extend(["--prompt-suggestions".into(), "true".into()]);
        }
        match &self.options.resume {
            Some(session) => args.extend(["--resume".into(), session.clone()]),
            None => args.extend(["--session-id".into(), self.session.clone()]),
        }
        args.extend(self.options.extra_args.iter().cloned());
        args
    }

    fn start(&mut self, out: &mut Out) {
        out.write(json!({
            "type": "control_request",
            "request_id": "oodi-init",
            "request": { "subtype": "initialize" },
        }));
        out.event(ChatEvent::SessionInfo {
            info: self.info.clone(),
        });
    }

    fn receive(&mut self, message: Value, out: &mut Out) {
        // A subagent's own messages stay inside its tool call.
        if message["parent_tool_use_id"].is_string() {
            return;
        }
        // Claude started the turn owed to unread prompts. A slash command's
        // `/compact` says only `status` (compacting) until it ends.
        if matches!(
            message["type"].as_str(),
            Some("stream_event" | "assistant" | "user")
        ) || (message["type"] == "system"
            && matches!(message["subtype"].as_str(), Some("init" | "status")))
        {
            self.owed_until = None;
        }
        match message["type"].as_str() {
            Some("stream_event") => self.on_stream(&message["event"], out),
            Some("assistant") => self.on_assistant(&message["message"], out),
            Some("user") => self.on_user(&message, out),
            Some("result") => self.on_result(&message, out),
            Some("control_request") => {
                if let Some(id) = message["request_id"].as_str() {
                    self.on_control_request(id, &message["request"], out);
                }
            }
            Some("control_cancel_request") => {
                if let Some(id) = message["request_id"].as_str() {
                    if self.pending.remove(id).is_some() {
                        out.event(ChatEvent::RequestDone {
                            request_id: id.into(),
                            outcome: Some("cancelled".into()),
                        });
                    }
                }
            }
            Some("control_response") => {
                let response = &message["response"];
                let id = response["request_id"].as_str().unwrap_or_default();
                let requested = self.mode_requests.remove(id);
                if let Some(asked) = self.settings_requests.remove(id) {
                    self.on_settings(response, asked, out);
                } else if response["subtype"] == "error" {
                    let error = response["error"].as_str().unwrap_or("request failed");
                    out.event(ChatEvent::Error {
                        message: error.into(),
                    });
                } else if let Some(requested) = requested {
                    let mode = response["response"]["mode"]
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or(requested);
                    self.show_mode(&mode, out);
                } else if response["request_id"] == "oodi-init" {
                    let reply = &response["response"];
                    self.info.commands = reply["commands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|c| {
                            Some(SlashCommand {
                                name: c["name"].as_str()?.into(),
                                description: c["description"].as_str().map(str::to_owned),
                            })
                        })
                        .collect();
                    if let Some(mode) = reply["current_permission_mode"].as_str() {
                        self.info.mode = Some(mode.into());
                    }
                    self.models = reply["models"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|model| {
                            let efforts = if model["supportsEffort"] == true {
                                model["supportedEffortLevels"]
                                    .as_array()
                                    .into_iter()
                                    .flatten()
                                    .filter_map(|e| e.as_str().map(str::to_owned))
                                    .collect()
                            } else {
                                Vec::new()
                            };
                            Some((
                                model["value"].as_str()?.to_owned(),
                                model["resolvedModel"].as_str().map(str::to_owned),
                                efforts,
                            ))
                        })
                        .collect();
                    self.fit_efforts();
                    out.event(ChatEvent::SessionInfo {
                        info: self.info.clone(),
                    });
                    self.read_settings(None, out);
                }
            }
            // After a turn's result, if at all. Late for a turn that has
            // started since (a queued prompt) or a session `/clear` left.
            Some("prompt_suggestion") => {
                let stale = self.running
                    || message["session_id"]
                        .as_str()
                        .is_some_and(|session| session != self.session);
                if let Some(text) = message["suggestion"].as_str().filter(|_| !stale) {
                    out.event(ChatEvent::PromptSuggestion { text: text.into() });
                }
            }
            // `/clear`; the new session's `init` follows.
            Some("conversation_reset") => out.event(ChatEvent::ContextReset {
                kind: ResetKind::Cleared,
                trigger: message["trigger"].as_str().map(str::to_owned),
            }),
            // `/compact`, or compaction when the context fills up.
            Some("system") if message["subtype"] == "compact_boundary" => {
                out.event(ChatEvent::ContextReset {
                    kind: ResetKind::Compacted,
                    trigger: message["compact_metadata"]["trigger"]
                        .as_str()
                        .map(str::to_owned),
                })
            }
            // Snapshots, unlike `task_started` and the rest, which a
            // subagent's own tool calls also send.
            Some("system") if message["subtype"] == "background_tasks_changed" => {
                self.on_background_tasks(&message["tasks"], out)
            }
            Some("system") if message["subtype"] == "task_started" => {
                self.on_task_started(&message, out)
            }
            Some("system") if message["subtype"] == "status" => {
                if let Some(mode) = message["permissionMode"].as_str() {
                    self.show_mode(mode, out);
                }
            }
            // Each turn starts with one. Between turns, with background work
            // running or just ended, it starts a turn Claude began by itself:
            // a task ended, or a monitor saw an event.
            Some("system") if message["subtype"] == "init" => {
                if !self.running && (self.resuming || !self.background.is_empty()) {
                    self.start_turn(out);
                }
                let mut info = self.info.clone();
                if let Some(session) = message["session_id"].as_str() {
                    self.session = session.into();
                    info.session_id = Some(session.into());
                }
                if let Some(model) = message["model"].as_str() {
                    info.model = Some(model.into());
                }
                if let Some(mode) = message["permissionMode"].as_str() {
                    info.mode = Some(mode.into());
                }
                if info.commands.is_empty() {
                    info.commands = message["slash_commands"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|name| {
                            Some(SlashCommand {
                                name: name.as_str()?.into(),
                                description: None,
                            })
                        })
                        .collect();
                }
                let old = std::mem::replace(&mut self.info, info);
                self.fit_efforts();
                if old != self.info {
                    out.event(ChatEvent::SessionInfo {
                        info: self.info.clone(),
                    });
                }
            }
            _ => {}
        }
    }

    fn command(&mut self, command: HostCommand, out: &mut Out) -> Result<(), String> {
        match command {
            HostCommand::Prompt {
                text,
                images,
                delivery,
            } => {
                // Written at once: Claude takes a prompt sent during a turn
                // into it at the next tool boundary, else runs it after. One
                // sent now ends the turn instead, and runs in the next.
                let during = self.running;
                let now = during && delivery == Delivery::Now;
                out.event(ChatEvent::UserMessage {
                    text: text.clone(),
                    images: images.len() as u32,
                    queued: during && !now,
                    now,
                    automated: false,
                });
                if during {
                    self.unread.push_back(text.clone());
                } else if !text.starts_with('/') {
                    // Slash commands aren't replayed.
                    self.opening = Some(text.clone());
                }
                self.superseding |= now;
                self.prompt(text, images, now, out);
            }
            // `cancel_queued` also drops prompts Claude hasn't taken in.
            HostCommand::Halt => {
                self.unread.clear();
                self.opening = None;
                self.superseding = false;
                if self.running {
                    self.interrupting = true;
                    self.control(
                        json!({ "subtype": "interrupt", "cancel_queued": true }),
                        out,
                    );
                }
            }
            HostCommand::Interrupt => {
                if !self.running {
                    return Err("no turn is running".into());
                }
                self.interrupting = true;
                self.control(json!({ "subtype": "interrupt" }), out);
            }
            HostCommand::Answer { request_id, answer } => {
                self.answer(&request_id, answer, out)?;
            }
            HostCommand::SetModel { model } => {
                self.control(json!({ "subtype": "set_model", "model": model }), out);
                self.info.model = Some(model);
                self.fit_efforts();
                out.event(ChatEvent::SessionInfo {
                    info: self.info.clone(),
                });
                // The new model may take another effort.
                self.read_settings(None, out);
            }
            HostCommand::SetEffort { effort } => {
                if let Some(efforts) = &self.info.efforts {
                    if !efforts.contains(&effort) {
                        return Err(format!("this model doesn't take effort {effort}"));
                    }
                }
                self.control(
                    json!({ "subtype": "apply_flag_settings", "settings": { "effortLevel": effort } }),
                    out,
                );
                self.read_settings(Some(effort), out);
            }
            HostCommand::SetMode { mode } => {
                if !self.info.modes.iter().any(|m| m.id == mode) {
                    return Err(format!("unknown mode {mode}"));
                }
                let id = self.control(
                    json!({ "subtype": "set_permission_mode", "mode": mode }),
                    out,
                );
                // Shown once Claude accepts it: it refuses modes it lacks.
                self.mode_requests.insert(id, mode);
            }
            HostCommand::Stop | HostCommand::ContinueInTui => {}
        }
        Ok(())
    }

    fn running(&self) -> bool {
        self.running
    }

    fn deadline(&self) -> Option<std::time::Instant> {
        self.owed_until
    }

    /// The owed turn never started.
    fn wake(&mut self, out: &mut Out) {
        if self
            .owed_until
            .is_some_and(|at| at <= std::time::Instant::now())
        {
            self.owed_until = None;
            self.unread.clear();
            self.opening = None;
            self.superseding = false;
            self.running = false;
            out.event(ChatEvent::TurnEnded {
                reason: if std::mem::take(&mut self.interrupting) {
                    TurnEnd::Interrupted
                } else {
                    TurnEnd::Done
                },
                usage: None,
                message: None,
            });
        }
    }

    fn session_id(&self) -> Option<String> {
        Some(self.session.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::drivers::fixtures;

    fn driver() -> Claude {
        Claude::new(Options {
            cwd: "/work".into(),
            permissions: Permissions::Ask,
            ..Options::default()
        })
    }

    #[test]
    fn args_add_directories() {
        let claude = Claude::new(Options {
            add_dirs: vec!["/state/epics/3".into()],
            ..Options::default()
        });
        assert!(claude
            .args()
            .windows(2)
            .any(|w| w == ["--add-dir", "/state/epics/3"]));
    }

    #[test]
    fn args_name_the_session_and_permissions() {
        let args = driver().args();
        assert!(args
            .windows(2)
            .any(|w| w == ["--permission-prompt-tool", "stdio"]));
        assert!(args
            .windows(2)
            .any(|w| w == ["--permission-mode", "default"]));
        assert!(args.contains(&"--session-id".to_string()));
        assert!(args.contains(&"--replay-user-messages".to_string()));
        let resumed = Claude::new(Options {
            resume: Some("abc".into()),
            permissions: Permissions::Bypass,
            ..Options::default()
        })
        .args();
        assert!(resumed.windows(2).any(|w| w == ["--resume", "abc"]));
        assert!(resumed.contains(&"--dangerously-skip-permissions".to_string()));
    }

    #[test]
    fn auto_mode_shows_the_mode_claude_reports() {
        let mut claude = Claude::new(Options {
            permissions: Permissions::Auto,
            ..Options::default()
        });
        let args = claude.args();
        assert!(args.windows(2).any(|w| w == ["--permission-mode", "auto"]));
        assert!(!args.contains(&"--dangerously-skip-permissions".to_string()));
        assert!(claude.info.modes.iter().any(|m| m.id == "auto"));
        assert_eq!(claude.info.mode.as_deref(), Some("auto"));
        // Without auto mode for the account or model, Claude falls back and says so.
        let mut out = Out::default();
        claude.receive(
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": "oodi-init", "response": {"current_permission_mode": "auto"}}}),
            &mut out,
        );
        claude.receive(
            json!({"type": "system", "subtype": "status", "status": null, "permissionMode": "default"}),
            &mut out,
        );
        assert_eq!(claude.info.mode.as_deref(), Some("default"));
        assert!(matches!(out.events.last(),
            Some(ChatEvent::SessionInfo { info }) if info.mode.as_deref() == Some("default")));
        // Switches show once accepted: overlapping refusals keep the mode.
        let mut out = Out::default();
        let set = |claude: &mut Claude, mode: &str, out: &mut Out| {
            claude
                .command(HostCommand::SetMode { mode: mode.into() }, out)
                .unwrap();
            out.writes.last().unwrap()["request_id"].clone()
        };
        let refused = |id: Value| {
            json!({"type": "control_response", "response": {"subtype": "error", "request_id": id,
                "error": "Cannot set permission mode to auto: auto mode unavailable for this model"}})
        };
        let first = set(&mut claude, "auto", &mut out);
        let second = set(&mut claude, "auto", &mut out);
        assert_eq!(out.writes[0]["request"]["subtype"], "set_permission_mode");
        assert_eq!(claude.info.mode.as_deref(), Some("default"));
        claude.receive(refused(first), &mut out);
        claude.receive(refused(second), &mut out);
        assert_eq!(claude.info.mode.as_deref(), Some("default"));
        assert_eq!(
            out.events
                .iter()
                .filter(|e| matches!(e,
                    ChatEvent::Error { message } if message.contains("auto mode unavailable")))
                .count(),
            2
        );
        assert!(!out
            .events
            .iter()
            .any(|e| matches!(e, ChatEvent::SessionInfo { .. })));
        // A notification while a switch is pending shows at once; the
        // switch's acceptance follows it.
        let mut out = Out::default();
        let id = set(&mut claude, "acceptEdits", &mut out);
        claude.receive(
            json!({"type": "system", "subtype": "status", "status": null, "permissionMode": "plan"}),
            &mut out,
        );
        assert_eq!(claude.info.mode.as_deref(), Some("plan"));
        let refused_auto = set(&mut claude, "auto", &mut out);
        claude.receive(
            json!({"type": "control_response", "response": {"subtype": "success", "request_id": id, "response": {"mode": "acceptEdits"}}}),
            &mut out,
        );
        assert_eq!(claude.info.mode.as_deref(), Some("acceptEdits"));
        claude.receive(refused(refused_auto), &mut out);
        assert_eq!(claude.info.mode.as_deref(), Some("acceptEdits"));
        assert!(claude.mode_requests.is_empty());
    }

    #[test]
    fn streams_text_tools_edits_and_turn_ends() {
        let mut claude = driver();
        let mut out = Out::default();
        claude.command(HostCommand::prompt("go"), &mut out).unwrap();
        assert!(matches!(out.events[1], ChatEvent::TurnStarted));
        let events = fixtures::replay(&mut claude, "claude-edit.jsonl");
        let deltas: String = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::AssistantDelta { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        let finals: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::AssistantMessage { id, text } => Some((id.clone(), text.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(finals.len(), 1);
        assert_eq!(deltas, finals[0].1);
        let write = events
            .iter()
            .find_map(|e| match e {
                ChatEvent::ToolCall {
                    kind: ToolKind::Edit,
                    edits,
                    title,
                    ..
                } => Some((title.clone(), edits.clone())),
                _ => None,
            })
            .unwrap();
        assert_eq!(write.0, "/work/hello.txt");
        assert_eq!(write.1[0].new_text.as_deref(), Some("hi"));
        assert!(events.iter().any(|e| matches!(e,
            ChatEvent::ToolUpdate { status: ToolStatus::Completed, output: Some(o), .. } if o == "hi")));
        let Some(ChatEvent::TurnEnded { reason, usage, .. }) = events.last() else {
            panic!("no turn end: {events:?}");
        };
        assert_eq!(*reason, TurnEnd::Done);
        assert!(usage.as_ref().unwrap().cost_usd.unwrap() > 0.0);
        assert!(!claude.running());
    }

    #[test]
    fn permissions_round_trip() {
        let mut claude = driver();
        let events = fixtures::replay(&mut claude, "claude-edit.jsonl");
        let (request_id, options) = events
            .iter()
            .find_map(|e| match e {
                ChatEvent::Permission {
                    request_id,
                    options,
                    title,
                    ..
                } => {
                    assert_eq!(title, "Write: /work/hello.txt");
                    Some((request_id.clone(), options.clone()))
                }
                _ => None,
            })
            .unwrap();
        // The turn ended, which withdrew it; a new one asks again.
        assert!(events
            .iter()
            .any(|e| matches!(e, ChatEvent::RequestDone { .. })));
        assert_eq!(options.len(), 3);
        let mut out = Out::default();
        claude.on_control_request(
            &request_id,
            &json!({
                "subtype": "can_use_tool", "tool_name": "Write",
                "input": {"file_path": "/work/a", "content": "x"},
                "permission_suggestions": [{"type": "setMode", "mode": "acceptEdits", "destination": "session"}],
            }),
            &mut out,
        );
        claude
            .command(
                HostCommand::Answer {
                    request_id: request_id.clone(),
                    answer: Answer {
                        option_id: Some("allow_always".into()),
                        ..Answer::default()
                    },
                },
                &mut out,
            )
            .unwrap();
        let reply = &out.writes[0]["response"];
        assert_eq!(reply["request_id"], request_id);
        assert_eq!(reply["response"]["behavior"], "allow");
        assert_eq!(
            reply["response"]["updatedPermissions"][0]["mode"],
            "acceptEdits"
        );
        assert!(claude
            .command(
                HostCommand::Answer {
                    request_id,
                    answer: Answer::default()
                },
                &mut out
            )
            .is_err());
    }

    #[test]
    fn questions_are_answered_with_the_tools_input() {
        let mut claude = driver();
        let events = fixtures::replay(&mut claude, "claude-question.jsonl");
        let (request_id, questions) = events
            .iter()
            .find_map(|e| match e {
                ChatEvent::Question {
                    request_id,
                    questions,
                } => Some((request_id.clone(), questions.clone())),
                _ => None,
            })
            .unwrap();
        assert_eq!(questions[0].options.len(), 2);
        let mut claude = driver();
        let mut out = Out::default();
        for (incoming, line) in fixtures::load("claude-question.jsonl") {
            if incoming && line["type"] == "control_request" {
                claude.receive(line, &mut out);
                break;
            }
        }
        claude
            .command(
                HostCommand::Answer {
                    request_id,
                    answer: Answer {
                        text: Some("Tea".into()),
                        ..Answer::default()
                    },
                },
                &mut out,
            )
            .unwrap();
        let response = &out.writes[0]["response"]["response"];
        assert_eq!(response["behavior"], "allow");
        assert_eq!(
            response["updatedInput"]["answers"][&questions[0].question],
            "Tea"
        );
    }

    #[test]
    fn interrupts_end_the_turn_as_interrupted() {
        let mut claude = driver();
        let mut out = Out::default();
        claude.command(HostCommand::prompt("go"), &mut out).unwrap();
        claude.command(HostCommand::Interrupt, &mut out).unwrap();
        assert_eq!(out.writes[1]["request"]["subtype"], "interrupt");
        let events = fixtures::replay(&mut claude, "claude-interrupt.jsonl");
        assert!(matches!(
            events.last(),
            Some(ChatEvent::TurnEnded {
                reason: TurnEnd::Interrupted,
                ..
            })
        ));
    }

    #[test]
    fn halts_drop_unread_prompts_and_interrupt() {
        let mut claude = driver();
        let mut out = Out::default();
        claude.command(HostCommand::Halt, &mut out).unwrap();
        assert!(out.writes.is_empty() && out.events.is_empty());
        for text in ["go", "then this"] {
            let prompt = HostCommand::prompt(text);
            claude.command(prompt, &mut out).unwrap();
        }
        // Written at once, not held back, with its images.
        assert_eq!(out.writes.len(), 2);
        let image = crate::chat::event::ChatImage {
            mime: "image/png".into(),
            data: "iVBORw0KGgo=".into(),
        };
        let with_image = HostCommand::Prompt {
            text: "look".into(),
            images: vec![image],
            delivery: Default::default(),
        };
        claude.command(with_image, &mut out).unwrap();
        let content = &out.writes[2]["message"]["content"];
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        assert_eq!(out.writes[2]["message"]["content"][1]["type"], "image");
        assert_eq!(claude.unread.len(), 2);
        out.writes.truncate(2);
        claude.command(HostCommand::Halt, &mut out).unwrap();
        assert!(claude.unread.is_empty());
        let interrupt = &out.writes[2]["request"];
        assert_eq!(interrupt["subtype"], "interrupt");
        assert_eq!(interrupt["cancel_queued"], true);
    }

    fn prompted() -> Claude {
        let mut claude = driver();
        claude
            .command(HostCommand::prompt("go"), &mut Out::default())
            .unwrap();
        claude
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

    /// A recorded prompt as the command that wrote it.
    fn prompt_of(line: &Value) -> HostCommand {
        HostCommand::Prompt {
            text: text_of(&line["message"]["content"]),
            images: vec![],
            delivery: if line["priority"] == "now" {
                Delivery::Now
            } else {
                Delivery::Steer
            },
        }
    }

    /// Replays a recorded session, sending its prompts through `command`
    /// (an interrupt as `Halt`): returns the events and the driver's writes.
    fn drive(claude: &mut Claude, name: &str) -> (Vec<ChatEvent>, Vec<Value>) {
        let mut out = Out::default();
        for (incoming, line) in fixtures::load(name) {
            if incoming {
                claude.receive(line, &mut out);
            } else if line["type"] == "user" {
                let prompt = prompt_of(&line);
                claude.command(prompt, &mut out).unwrap();
            } else if line["request"]["subtype"] == "interrupt" {
                claude.command(HostCommand::Halt, &mut out).unwrap();
            }
        }
        (out.events, out.writes)
    }

    fn sent_during_turns(events: &[ChatEvent]) -> Vec<bool> {
        events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::UserMessage { queued, .. } => Some(*queued),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn prompts_sent_during_a_turn_are_taken_in_at_a_tool_boundary() {
        let mut claude = driver();
        let (events, writes) = drive(&mut claude, "claude-steer.jsonl");
        assert_eq!(sent_during_turns(&events), [false, true]);
        // Written as is, without a priority.
        let prompts: Vec<_> = writes.iter().filter(|w| w["type"] == "user").collect();
        let steer = prompts[1];
        assert_eq!(
            steer["message"]["content"][0]["text"],
            "Also tell me the capital of France, in one word."
        );
        assert!(steer.get("priority").is_none());
        // One turn: Claude replayed it before its next request.
        assert_eq!(outline(&events), ["start", "end Done"]);
        assert!(!claude.running() && claude.unread.is_empty());
        assert!(claude.deadline().is_none());
    }

    #[test]
    fn prompts_too_late_for_a_turn_run_in_the_next_without_a_gap() {
        let mut claude = driver();
        let mut out = Out::default();
        let mut gaps = Vec::new();
        let mut events = Vec::new();
        for (incoming, line) in fixtures::load("claude-steer-late.jsonl") {
            if incoming {
                let result = line["type"] == "result";
                claude.receive(line, &mut out);
                if result {
                    // Shown running from its result on, never done between.
                    gaps.push(claude.running());
                }
            } else if line["type"] == "user" {
                let prompt = HostCommand::prompt(text_of(&line["message"]["content"]));
                claude.command(prompt, &mut out).unwrap();
            }
            events.append(&mut out.events);
        }
        assert_eq!(sent_during_turns(&events), [false, true]);
        assert_eq!(gaps, [true, false]);
        assert_eq!(outline(&events), ["start", "end Done", "start", "end Done"]);
        assert!(claude.unread.is_empty() && claude.deadline().is_none());
    }

    #[test]
    fn prompts_sent_now_end_the_turn_and_run_in_the_next() {
        for name in ["claude-now-tools.jsonl", "claude-now-streaming.jsonl"] {
            let mut claude = driver();
            let mut out = Out::default();
            let mut gaps = Vec::new();
            let mut events = Vec::new();
            for (incoming, line) in fixtures::load(name) {
                if incoming {
                    let result = line["type"] == "result";
                    claude.receive(line, &mut out);
                    if result {
                        gaps.push(claude.running());
                    }
                } else if line["type"] == "user" {
                    let prompt = prompt_of(&line);
                    claude.command(prompt, &mut out).unwrap();
                }
                events.append(&mut out.events);
            }
            // Written once, with its priority.
            let prompts: Vec<_> = out.writes.iter().filter(|w| w["type"] == "user").collect();
            assert_eq!(prompts.len(), 2, "{name}");
            assert!(prompts[0].get("priority").is_none());
            assert_eq!(prompts[1]["priority"], "now");
            let flags: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    ChatEvent::UserMessage { queued, now, .. } => Some((*queued, *now)),
                    _ => None,
                })
                .collect();
            assert_eq!(flags, [(false, false), (false, true)], "{name}");
            // Superseded, never done or interrupted, and running throughout.
            assert_eq!(
                outline(&events),
                ["start", "end Superseded", "start", "end Done"],
                "{name}"
            );
            assert!(events.iter().all(|e| !matches!(
                e,
                ChatEvent::TurnEnded {
                    message: Some(_),
                    ..
                }
            )));
            assert_eq!(gaps, [true, false], "{name}");
            assert!(claude.unread.is_empty() && claude.deadline().is_none());
            assert!(!claude.superseding);
        }
    }

    #[test]
    fn the_opening_replay_leaves_an_identical_prompt_sent_now_unread() {
        let mut claude = driver();
        let mut out = Out::default();
        let session = claude.session.clone();
        claude
            .command(HostCommand::prompt("same"), &mut out)
            .unwrap();
        let now = HostCommand::Prompt {
            text: "same".into(),
            images: vec![],
            delivery: Delivery::Now,
        };
        claude.command(now, &mut out).unwrap();
        let replay = json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": "same" }] },
            "session_id": session,
            "isReplay": true,
        });
        claude.receive(replay.clone(), &mut out);
        assert_eq!(claude.unread.len(), 1);
        let mut out = Out::default();
        claude.receive(
            json!({ "type": "result", "subtype": "success", "terminal_reason": "aborted_streaming" }),
            &mut out,
        );
        assert_eq!(outline(&out.events), ["end Superseded", "start"]);
        claude.receive(replay, &mut out);
        assert!(claude.unread.is_empty());
    }

    #[test]
    fn a_prompt_sent_now_replayed_before_the_result_still_keeps_the_chat_running() {
        let mut claude = prompted();
        let mut out = Out::default();
        let now = HostCommand::Prompt {
            text: "stop".into(),
            images: vec![],
            delivery: Delivery::Now,
        };
        claude.command(now, &mut out).unwrap();
        let replay = json!({
            "type": "user",
            "message": { "role": "user", "content": [{ "type": "text", "text": "stop" }] },
            "isReplay": true,
        });
        claude.receive(replay, &mut out);
        assert!(claude.unread.is_empty());
        let mut out = Out::default();
        claude.receive(
            json!({ "type": "result", "subtype": "success", "terminal_reason": "aborted_tools" }),
            &mut out,
        );
        assert_eq!(outline(&out.events), ["end Superseded", "start"]);
        assert!(claude.deadline().is_some() && !claude.owed);
    }

    #[test]
    fn prompts_sent_now_between_turns_are_ordinary() {
        let mut claude = driver();
        let mut out = Out::default();
        let now = HostCommand::Prompt {
            text: "go".into(),
            images: vec![],
            delivery: Delivery::Now,
        };
        claude.command(now, &mut out).unwrap();
        assert!(out.writes[0].get("priority").is_none());
        assert!(matches!(
            out.events[0],
            ChatEvent::UserMessage {
                queued: false,
                now: false,
                ..
            }
        ));
        assert!(!claude.superseding && claude.unread.is_empty());
        // A turn that finished before Claude read it ends done.
        claude.command(HostCommand::prompt("x"), &mut out).unwrap();
        let now = HostCommand::Prompt {
            text: "y".into(),
            images: vec![],
            delivery: Delivery::Now,
        };
        claude.command(now, &mut out).unwrap();
        let mut out = Out::default();
        claude.receive(
            json!({ "type": "result", "subtype": "success", "terminal_reason": "completed" }),
            &mut out,
        );
        assert_eq!(outline(&out.events), ["end Done", "start"]);
        assert!(!claude.superseding);
    }

    #[test]
    fn halts_drop_prompts_claude_has_not_taken_in() {
        let mut claude = driver();
        let (events, writes) = drive(&mut claude, "claude-steer-halt.jsonl");
        let interrupt = writes
            .iter()
            .find(|w| w["request"]["subtype"] == "interrupt")
            .unwrap();
        assert_eq!(interrupt["request"]["cancel_queued"], true);
        assert_eq!(outline(&events), ["start", "end Interrupted"]);
        assert!(!claude.running() && claude.deadline().is_none());
    }

    #[test]
    fn owed_turns_end_without_replays() {
        let session = |claude: &Claude| claude.session.clone();
        let mut claude = prompted();
        let mut out = Out::default();
        let prompt = |text: &str| HostCommand::prompt(text);
        // A slash command isn't replayed: its own turn still ends.
        claude.command(prompt("/context"), &mut out).unwrap();
        let result =
            json!({ "type": "result", "subtype": "success", "session_id": session(&claude) });
        claude.receive(result.clone(), &mut out);
        assert!(claude.running() && claude.deadline().is_some());
        // As `/compact` does while it runs: no deadline from then on.
        claude.receive(
            json!({ "type": "system", "subtype": "status", "status": "compacting" }),
            &mut out,
        );
        assert!(claude.deadline().is_none());
        claude.receive(
            json!({ "type": "system", "subtype": "init", "session_id": session(&claude) }),
            &mut out,
        );
        claude.receive(result.clone(), &mut out);
        assert!(!claude.running());
        // One Claude never starts ends after a while.
        claude.command(prompt("go"), &mut out).unwrap();
        claude.command(prompt("and this"), &mut out).unwrap();
        claude.receive(result, &mut out);
        assert!(claude.running());
        claude.owed_until = Some(std::time::Instant::now());
        let mut out = Out::default();
        claude.wake(&mut out);
        assert!(!claude.running() && claude.unread.is_empty());
        assert_eq!(outline(&out.events), ["end Done"]);
    }

    #[test]
    fn background_shells_outlive_turns_and_resume_them() {
        let mut claude = prompted();
        let events = fixtures::replay(&mut claude, "claude-background-bash.jsonl");
        assert_eq!(
            sets(&events),
            [
                vec![(
                    BackgroundKind::Shell,
                    "Sleep 25 seconds then echo done".to_string()
                )],
                vec![]
            ]
        );
        // Claude's own turn starts at its `init`, right after the set empties.
        assert_eq!(
            outline(&events),
            [
                "background 1",
                "end Done",
                "background 0",
                "start",
                "end Done"
            ]
        );
        let empty = events
            .iter()
            .position(|e| matches!(e, ChatEvent::Background { tasks } if tasks.is_empty()))
            .unwrap();
        assert!(matches!(events[empty + 1], ChatEvent::TurnStarted));
        assert!(!claude.running());
        assert!(claude.background.is_empty());
    }

    #[test]
    fn monitors_stay_in_the_set_across_the_turns_they_start() {
        let mut claude = prompted();
        let events = fixtures::replay(&mut claude, "claude-background-monitor.jsonl");
        // Reported as a shell, then known as a monitor by its tool call.
        let sets = sets(&events);
        assert_eq!(sets.len(), 3);
        assert_eq!(sets[0][0].0, BackgroundKind::Shell);
        assert_eq!(sets[1][0].0, BackgroundKind::Monitor);
        assert!(sets[2].is_empty());
        assert_eq!(
            outline(&events),
            [
                "background 1",
                "background 1",
                "end Done",
                "start",
                "end Done",
                "start",
                "end Done",
                "background 0",
                "start",
                "end Done"
            ]
        );
    }

    #[test]
    fn background_agents_count_but_their_own_tools_dont() {
        let mut claude = prompted();
        let events = fixtures::replay(&mut claude, "claude-background-agent.jsonl");
        assert_eq!(
            sets(&events),
            [
                vec![(
                    BackgroundKind::Agent,
                    "Run sleep 20 in background".to_string()
                )],
                vec![]
            ]
        );
        assert_eq!(
            outline(&events),
            [
                "background 1",
                "end Done",
                "background 0",
                "start",
                "end Done"
            ]
        );
    }

    #[test]
    fn interrupted_turns_leave_background_work_running() {
        let mut claude = prompted();
        let mut out = Out::default();
        let mut events = Vec::new();
        for (incoming, line) in fixtures::load("claude-background-interrupt.jsonl") {
            let interrupt = !incoming && line["request"]["subtype"] == "interrupt";
            if interrupt {
                claude.command(HostCommand::Interrupt, &mut out).unwrap();
            } else if incoming {
                claude.receive(line, &mut out);
            }
        }
        events.extend(out.events);
        // Claude still resumes once the shell ends: waiting is right.
        assert_eq!(
            outline(&events),
            [
                "background 1",
                "end Interrupted",
                "background 0",
                "start",
                "end Done"
            ]
        );
    }

    #[test]
    fn ambient_tasks_and_unchanged_sets_are_not_reported() {
        let mut claude = prompted();
        let mut out = Out::default();
        let snapshot = |tasks: Value| json!({"type": "system", "subtype": "background_tasks_changed", "tasks": tasks});
        let shell = json!({"task_id": "b1", "task_type": "local_bash", "description": "make"});
        let ambient = json!({"task_id": "a1", "task_type": "local_bash", "ambient": true});
        claude.receive(snapshot(json!([ambient.clone()])), &mut out);
        assert!(out.events.is_empty());
        claude.receive(snapshot(json!([shell.clone(), ambient])), &mut out);
        claude.receive(snapshot(json!([shell])), &mut out);
        assert_eq!(
            sets(&out.events),
            [vec![(BackgroundKind::Shell, "make".into())]]
        );
        // A turn's own `init` doesn't start another.
        let mut out = Out::default();
        claude.receive(json!({"type": "system", "subtype": "init"}), &mut out);
        assert!(!out
            .events
            .iter()
            .any(|e| matches!(e, ChatEvent::TurnStarted)));
    }

    /// Claude's reply to the control request `request` wrote.
    fn reply(request: &Value, response: Value) -> Value {
        json!({ "type": "control_response", "response": {
            "subtype": "success", "request_id": request["request_id"], "response": response } })
    }

    #[test]
    fn efforts_apply_as_flag_settings_and_show_what_claude_uses() {
        let mut claude = driver();
        let mut out = Out::default();
        claude.start(&mut out);
        let levels = ["low", "medium", "high", "xhigh", "max"];
        claude.receive(
            reply(
                &out.writes[0],
                json!({ "commands": [], "models": [
                    { "value": "default", "resolvedModel": "opus-1",
                      "supportsEffort": true, "supportedEffortLevels": levels },
                    { "value": "haiku", "resolvedModel": "haiku-1" },
                ] }),
            ),
            &mut out,
        );
        let get = out.writes.last().unwrap().clone();
        assert_eq!(get["request"]["subtype"], "get_settings");
        claude.receive(
            reply(
                &get,
                json!({ "applied": { "model": "opus-1", "effort": "high" } }),
            ),
            &mut out,
        );
        assert_eq!(claude.info.effort.as_deref(), Some("high"));
        assert_eq!(
            claude.info.efforts,
            Some(levels.map(String::from).to_vec()),
            "by resolved model"
        );

        let set = |effort: &str| HostCommand::SetEffort {
            effort: effort.into(),
        };
        // Accepted, max too; then one Claude doesn't apply.
        for (asked, applied, error) in [
            ("low", "low", false),
            ("max", "max", false),
            ("xhigh", "high", true),
        ] {
            let mut out = Out::default();
            claude.command(set(asked), &mut out).unwrap();
            assert_eq!(out.writes[0]["request"]["subtype"], "apply_flag_settings");
            assert_eq!(out.writes[0]["request"]["settings"]["effortLevel"], asked);
            claude.receive(reply(&out.writes[0], json!({})), &mut out);
            claude.receive(
                reply(
                    &out.writes[1],
                    json!({ "applied": { "model": "opus-1", "effort": applied } }),
                ),
                &mut out,
            );
            assert_eq!(claude.info.effort.as_deref(), Some(applied));
            assert_eq!(
                out.events
                    .iter()
                    .any(|e| matches!(e, ChatEvent::Error { .. })),
                error,
                "{asked}: {:?}",
                out.events
            );
        }

        // A failed readback says the effort didn't change.
        let mut out = Out::default();
        claude.command(set("medium"), &mut out).unwrap();
        claude.receive(
            json!({ "type": "control_response", "response": {
                "subtype": "error", "request_id": out.writes[1]["request_id"], "error": "busy" } }),
            &mut out,
        );
        assert!(out.events.iter().any(|e| matches!(e,
            ChatEvent::Error { message } if message.contains("effort wasn't changed"))));

        // A level the model doesn't list is refused; a model without efforts lists none.
        assert!(claude.command(set("minimal"), &mut Out::default()).is_err());
        claude
            .command(
                HostCommand::SetModel {
                    model: "haiku".into(),
                },
                &mut Out::default(),
            )
            .unwrap();
        assert_eq!(claude.info.efforts, Some(vec![]));
    }

    #[test]
    fn context_counts_input_and_learns_the_window_from_results() {
        let mut claude = driver();
        let contexts = |events: &[ChatEvent]| -> Vec<(u64, Option<u64>)> {
            events
                .iter()
                .filter_map(|e| match e {
                    ChatEvent::Context { used, size } => Some((*used, *size)),
                    _ => None,
                })
                .collect()
        };
        let events = fixtures::replay(&mut claude, "claude-edit.jsonl");
        assert_eq!(
            contexts(&events),
            [(25_627, None), (28_217, None), (28_217, Some(1_000_000))]
        );
        // The window is remembered; a subagent's context is its own.
        let mut out = Out::default();
        let message = |parent: Value, model: &str, input: u64| {
            json!({"type": "assistant", "parent_tool_use_id": parent, "message": {
                "id": "m", "model": model, "content": [],
                "usage": {"input_tokens": input, "cache_creation_input_tokens": 0,
                    "cache_read_input_tokens": 0, "output_tokens": 5}}})
        };
        claude.receive(message(json!("toolu_1"), "claude-haiku-5-5", 99), &mut out);
        claude.receive(message(Value::Null, "claude-haiku-5-5", 30_000), &mut out);
        claude.receive(message(Value::Null, "<synthetic>", 0), &mut out);
        assert_eq!(contexts(&out.events), [(30_000, Some(1_000_000))]);
        // With several windows known, the message's model picks one.
        let mut out = Out::default();
        claude.receive(
            json!({"type": "result", "subtype": "success", "usage": {},
                "modelUsage": {"claude-big": {"contextWindow": 2_000_000}}}),
            &mut out,
        );
        claude.receive(message(Value::Null, "claude-big", 30_000), &mut out);
        claude.receive(message(Value::Null, "claude-other", 30_000), &mut out);
        assert_eq!(
            contexts(&out.events),
            [(30_000, Some(2_000_000)), (30_000, None)]
        );
    }

    #[test]
    fn errors_and_session_info() {
        let mut claude = driver();
        let events = fixtures::replay(&mut claude, "claude-error.jsonl");
        assert!(events.iter().any(|e| matches!(e,
            ChatEvent::SessionInfo { info } if info.model.as_deref() == Some("claude-nonexistent-9")
                && info.session_id.as_deref() == Some("00000000-0000-4000-8000-000000000002"))));
        let Some(ChatEvent::TurnEnded {
            reason: TurnEnd::Error,
            message: Some(message),
            ..
        }) = events.last()
        else {
            panic!("{events:?}");
        };
        assert!(message.contains("issue with the selected model"));
        assert_eq!(
            claude.session_id().as_deref(),
            Some("00000000-0000-4000-8000-000000000002")
        );
    }

    #[test]
    fn clear_and_compact_reset_the_context() {
        let mut claude = driver();
        let events = fixtures::replay(&mut claude, "claude-clear.jsonl");
        let resets: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::ContextReset { kind, trigger } => Some((*kind, trigger.as_deref())),
                _ => None,
            })
            .collect();
        assert_eq!(
            resets,
            [
                (ResetKind::Compacted, Some("manual")),
                (ResetKind::Cleared, Some("clear"))
            ]
        );
        // The cleared conversation is a new session.
        assert_eq!(
            claude.session_id().as_deref(),
            Some("00000000-0000-4000-8000-000000000004")
        );
        let ends = events
            .iter()
            .filter(|e| {
                matches!(
                    e,
                    ChatEvent::TurnEnded {
                        reason: TurnEnd::Done,
                        ..
                    }
                )
            })
            .count();
        assert_eq!(ends, 5);
    }

    #[test]
    fn prompt_suggestions_are_asked_for_and_follow_results() {
        let args = driver().args();
        assert!(args
            .windows(2)
            .any(|w| w == ["--prompt-suggestions", "true"]));
        let off = Claude::new(Options {
            prompt_suggestions: false,
            ..Options::default()
        });
        assert!(!off.args().iter().any(|arg| arg == "--prompt-suggestions"));

        let mut claude = driver();
        let events = fixtures::replay(&mut claude, "claude-suggestions.jsonl");
        let suggestions: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::PromptSuggestion { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            suggestions,
            ["fix the add function", "commit this", "yes, add them"]
        );
        // Each comes after its turn's end.
        let ends: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, ChatEvent::TurnEnded { .. }))
            .map(|(i, _)| i + 1)
            .collect();
        let at: Vec<_> = events
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, ChatEvent::PromptSuggestion { .. }))
            .map(|(i, _)| i)
            .collect();
        assert_eq!(ends, at);
        // The state keeps the last, until the next prompt.
        let mut transcript = crate::chat::transcript::Transcript::new(1 << 20);
        for (seq, event) in events.into_iter().enumerate() {
            transcript.push(crate::chat::event::SeqEvent {
                seq: seq as u64 + 1,
                at: 0,
                event,
            });
        }
        assert_eq!(
            transcript.state().suggestion.as_deref(),
            Some("yes, add them")
        );
    }

    #[test]
    fn late_suggestions_for_older_turns_and_sessions_are_dropped() {
        let mut claude = driver();
        let mut out = Out::default();
        let prompt = |text: &str| HostCommand::prompt(text);
        claude
            .command(prompt("suggest something"), &mut out)
            .unwrap();
        claude.command(prompt("something slow"), &mut out).unwrap();
        let session = claude.session.clone();
        let result = json!({ "type": "result", "subtype": "success", "session_id": session });
        let suggestion = |session: &str| json!({ "type": "prompt_suggestion", "suggestion": "run the tests", "session_id": session });
        // The result starts the queued turn before the suggestion arrives.
        claude.receive(result.clone(), &mut out);
        assert!(claude.running());
        claude.receive(suggestion(&session), &mut out);
        claude.receive(result.clone(), &mut out);
        assert!(!out
            .events
            .iter()
            .any(|e| matches!(e, ChatEvent::PromptSuggestion { .. })));
        // After `/clear`, the old session's is stale too.
        claude.receive(
            json!({ "type": "system", "subtype": "init", "session_id": "new-session" }),
            &mut out,
        );
        let mut out = Out::default();
        claude.receive(suggestion(&session), &mut out);
        assert!(out.events.is_empty());
        claude.receive(suggestion("new-session"), &mut out);
        assert_eq!(
            out.events,
            [ChatEvent::PromptSuggestion {
                text: "run the tests".into()
            }]
        );
    }
}
