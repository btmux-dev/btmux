//! The Agent Client Protocol (v1) over stdio, as `agy acp` and `grok agent
//! stdio` speak it. This client advertises no capabilities, so agents keep
//! files and terminals to themselves; `Flavor` holds what is particular to an
//! agent.

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{headline, kind_from, text_of, Driver, Options, Out, Permissions};
use crate::chat::event::{
    Answer, BackgroundKind, BackgroundTask, ChatEvent, Delivery, FileEdit, HostCommand, Location,
    ModeInfo, OptionKind, PermissionOption, PlanEntry, PlanStatus, SessionInfo, SlashCommand,
    ToolStatus, TurnEnd, TurnUsage,
};

const MAX_OUTPUT: usize = crate::chat::transcript::MAX_OUTPUT;
/// How long agy's reply to a daemon task's end may go without updates
/// before it counts as finished: agy marks neither its start nor its end.
const QUIET: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, PartialEq)]
pub enum Flavor {
    Agy,
    Grok,
}

impl Flavor {
    fn args(self, options: &Options) -> Vec<String> {
        match self {
            Self::Agy => {
                let mut args = vec!["acp".to_string()];
                if options.permissions == Permissions::Bypass {
                    args.push("--dangerously-skip-permissions".into());
                }
                for dir in &options.add_dirs {
                    args.extend(["--add-dir".into(), dir.clone()]);
                }
                args.extend(options.extra_args.iter().cloned());
                args
            }
            // `stdio` takes no options of its own; `agent` takes them all.
            // The approval mode goes in `session_meta`. The model opens the
            // session, which then lists that model's efforts; its
            // `--reasoning-effort` doesn't reach ACP sessions.
            Self::Grok => {
                let mut args = vec!["agent".to_string()];
                if let Some(model) = &options.model {
                    args.extend(["-m".into(), model.clone()]);
                }
                args.extend(options.extra_args.iter().cloned());
                args.push("stdio".into());
                args
            }
        }
    }

    /// The session modes for `permissions`, the first the agent offers wins.
    fn modes(self, permissions: Permissions) -> &'static [&'static str] {
        match (self, permissions) {
            // agy may open in auto, its default since 1.5.7, or a saved mode.
            (Self::Agy, Permissions::Ask) => &["default"],
            (Self::Agy, Permissions::AcceptEdits) => &["accept-edits"],
            (Self::Agy, Permissions::Auto) => &["auto", "accept-edits"],
            (Self::Agy, Permissions::Bypass) => &[],
            // Grok's modes are Agent, Plan, and Ask (questions only); its
            // approval mode is set apart, in `session_meta`.
            (Self::Grok, _) => &["default"],
        }
    }

    /// `_meta` for opening a session. Grok has no accept-edits mode over ACP,
    /// so the driver approves its edits (`approves_edits`).
    fn session_meta(self, permissions: Permissions) -> Option<Value> {
        match (self, permissions) {
            (Self::Grok, Permissions::Auto) => Some(json!({ "autoMode": true })),
            (Self::Grok, Permissions::Bypass) => Some(json!({ "yoloMode": true })),
            _ => None,
        }
    }

    /// Whether the driver answers edit permission requests itself, for an
    /// accept-edits mode the agent lacks.
    fn approves_edits(self, permissions: Permissions) -> bool {
        self == Self::Grok && permissions == Permissions::AcceptEdits
    }

    /// The session config option that sets the effort.
    fn effort_option(self) -> &'static str {
        match self {
            Self::Agy => "thought_level",
            Self::Grok => "reasoning_effort",
        }
    }

    /// Why `effort` can't be set on the session `opened` describes. Grok
    /// lists the efforts of the session's model, and some models take none.
    fn effort_refused(self, opened: &Value, effort: &str) -> Option<String> {
        let options = opened["configOptions"].as_array()?;
        if self == Self::Agy {
            return None;
        }
        let model = opened["models"]["currentModelId"]
            .as_str()
            .unwrap_or("This model");
        let Some(option) = options
            .iter()
            .find(|option| option["id"] == self.effort_option())
        else {
            return Some(format!(
                "{model} has no reasoning effort setting, so effort {effort} wasn't applied."
            ));
        };
        let efforts: Vec<&str> = option["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|choice| choice["value"].as_str())
            .collect();
        (!efforts.contains(&effort)).then(|| {
            format!(
                "{model} doesn't take effort {effort}, so it wasn't applied. It takes {}.",
                efforts.join(", ")
            )
        })
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Initializing,
    Opening,
    Ready,
}

pub struct Acp {
    flavor: Flavor,
    options: Options,
    info: SessionInfo,
    phase: Phase,
    session: Option<String>,
    can_resume: bool,
    can_load: bool,
    next_id: u64,
    requests: HashMap<u64, &'static str>,
    /// The running prompt's request id.
    prompt: Option<u64>,
    cancelling: bool,
    /// Prompts sent while one runs, sent when it ends.
    queue: VecDeque<(String, Vec<crate::chat::event::ChatImage>)>,
    /// Prompts sent now at the queue's front, ahead of the rest.
    now_queued: usize,
    /// The running turn is cancelled for a prompt sent now.
    superseding: bool,
    /// Permission requests by our string form of their id.
    pending: HashMap<String, Value>,
    /// The streamed message and thought, and how many came before.
    message: Option<(String, String)>,
    thought: Option<(String, String)>,
    texts: u64,
    turns: u64,
    /// Updates a `session/load` replays, which the transcript already has.
    loading: bool,
    /// Why no session opened: prompts are refused with it.
    failed: Option<String>,
    /// `session/set_mode` requests by id: the mode asked for, shown once accepted.
    mode_requests: HashMap<u64, String>,
    /// Grok's switch to the model asked for, which lists that model's
    /// efforts: the effort and prompts wait for it.
    switching_model: Option<u64>,
    /// Effort changes by request id: the effort asked for.
    effort_requests: HashMap<u64, String>,
    /// Running tool calls' kinds, while the driver approves edits.
    tool_kinds: HashMap<String, String>,
    context: Option<crate::chat::event::ContextUsage>,
    /// A turn the agent started by itself, with no prompt to answer: Grok's
    /// wake turns, which `turn_completed` ends, and agy's replies once a
    /// daemon task ends, which end after `QUIET` (`quiet_until`).
    own_turn: bool,
    quiet_until: Option<Instant>,
    /// The prompt Grok runs, from `_x.ai/queue/changed`, and the first it
    /// reported running while ours ran, which is ours.
    queue_running: Option<String>,
    prompt_queue_id: Option<String>,
    /// Grok's background tasks and subagents, and what was last reported.
    work: Vec<BackgroundTask>,
    reported: Vec<BackgroundTask>,
    /// Work seen ending, which a list asked for before may still name.
    ended: HashSet<String>,
}

impl Acp {
    /// Reports why no session opened, dropping prompts waiting for one.
    fn fail(&mut self, message: String, out: &mut Out) {
        let unsent = std::mem::take(&mut self.queue).len();
        self.now_queued = 0;
        let message = match unsent {
            0 => message,
            1 => format!("{message}. A message wasn't sent."),
            n => format!("{message}. {n} messages weren't sent."),
        };
        out.event(ChatEvent::Error {
            message: message.clone(),
        });
        self.failed = Some(message);
    }

    pub fn new(flavor: Flavor, options: Options) -> Self {
        let info = SessionInfo {
            session_id: options.resume.clone(),
            model: options.model.clone(),
            ..SessionInfo::default()
        };
        Self {
            flavor,
            options,
            info,
            phase: Phase::Initializing,
            session: None,
            can_resume: false,
            can_load: false,
            next_id: 0,
            requests: HashMap::new(),
            prompt: None,
            cancelling: false,
            queue: VecDeque::new(),
            now_queued: 0,
            superseding: false,
            pending: HashMap::new(),
            message: None,
            thought: None,
            texts: 0,
            turns: 0,
            loading: false,
            failed: None,
            mode_requests: HashMap::new(),
            switching_model: None,
            effort_requests: HashMap::new(),
            tool_kinds: HashMap::new(),
            context: None,
            own_turn: false,
            quiet_until: None,
            queue_running: None,
            prompt_queue_id: None,
            work: Vec::new(),
            reported: Vec::new(),
            ended: HashSet::new(),
        }
    }

    fn request(&mut self, method: &'static str, params: Value, out: &mut Out) -> u64 {
        self.next_id += 1;
        self.requests.insert(self.next_id, method);
        out.write(
            json!({ "jsonrpc": "2.0", "id": self.next_id, "method": method, "params": params }),
        );
        self.next_id
    }

    fn info_changed(&self, out: &mut Out) {
        out.event(ChatEvent::SessionInfo {
            info: self.info.clone(),
        });
    }

    /// Takes the effort and its choices from the session's config options,
    /// if `options` lists them; returns whether the info changed.
    fn read_configs(&mut self, options: &Value) -> bool {
        let Some(options) = options.as_array() else {
            return false;
        };
        let option = options
            .iter()
            .find(|option| option["id"] == self.flavor.effort_option());
        let effort = option.and_then(|o| o["currentValue"].as_str().map(str::to_owned));
        let efforts = Some(
            option
                .and_then(|o| o["options"].as_array())
                .into_iter()
                .flatten()
                .filter_map(|choice| choice["value"].as_str().map(str::to_owned))
                .collect(),
        );
        let changed = self.info.effort != effort || self.info.efforts != efforts;
        self.info.effort = effort;
        self.info.efforts = efforts;
        changed
    }

    /// Ends the streamed message or thought, if one is open.
    fn flush(&mut self, out: &mut Out) {
        if let Some((id, text)) = self.thought.take() {
            out.event(ChatEvent::Thinking { id, text });
        }
        if let Some((id, text)) = self.message.take() {
            out.event(ChatEvent::AssistantMessage { id, text });
        }
    }

    fn send_prompt(
        &mut self,
        text: String,
        images: Vec<crate::chat::event::ChatImage>,
        out: &mut Out,
    ) {
        let Some(session) = self.session.clone() else {
            self.queue.push_front((text, images));
            return;
        };
        let mut prompt = vec![json!({ "type": "text", "text": text })];
        for image in &images {
            prompt.push(json!({ "type": "image", "mimeType": image.mime, "data": image.data }));
        }
        self.turns += 1;
        self.cancelling = false;
        self.now_queued = self.now_queued.saturating_sub(1);
        self.prompt_queue_id = None;
        let id = self.request(
            "session/prompt",
            json!({ "sessionId": session, "prompt": prompt }),
            out,
        );
        self.prompt = Some(id);
        out.event(ChatEvent::TurnStarted);
    }

    fn opened(&mut self, result: &Value, out: &mut Out) {
        if let Some(session) = result["sessionId"].as_str() {
            self.session = Some(session.into());
        } else if self.session.is_none() {
            self.session = self.options.resume.clone();
        }
        self.loading = false;
        self.info.session_id = self.session.clone();
        if let Some(model) = result["models"]["currentModelId"].as_str() {
            self.info.model = Some(model.into());
        }
        if let Some(modes) = result["modes"]["availableModes"].as_array() {
            self.info.modes = modes
                .iter()
                .filter_map(|mode| {
                    Some(ModeInfo {
                        id: mode["id"].as_str()?.into(),
                        name: mode["name"].as_str().unwrap_or_default().into(),
                    })
                })
                .collect();
        }
        if let Some(mode) = result["modes"]["currentModeId"].as_str() {
            self.info.mode = Some(mode.into());
        }
        self.read_configs(&result["configOptions"]);
        let session = self.session.clone().unwrap_or_default();
        let mut switching = false;
        if let Some(model) = self.options.model.clone() {
            if self.info.model.as_deref() != Some(model.as_str()) {
                if self.flavor == Flavor::Grok {
                    // Its reply lists the new model's options, efforts among them.
                    let id = self.request(
                        "session/set_config_option",
                        json!({ "sessionId": session, "configId": "model", "value": model }),
                        out,
                    );
                    self.switching_model = Some(id);
                    switching = true;
                } else {
                    self.request(
                        "session/set_model",
                        json!({ "sessionId": session, "modelId": model }),
                        out,
                    );
                    self.info.model = Some(model);
                }
            }
        }
        if !switching {
            self.set_effort(result, out);
            self.phase = Phase::Ready;
        }
        let wanted = self.flavor.modes(self.options.permissions);
        if let Some(mode) = wanted
            .iter()
            .find(|mode| self.info.modes.iter().any(|m| m.id == **mode))
            .filter(|mode| self.info.mode.as_deref() != Some(**mode))
        {
            self.set_mode(session, mode.to_string(), out);
        }
        self.info_changed(out);
        // A resumed Grok session's work may still run, which a fresh host
        // doesn't know about.
        if self.flavor == Flavor::Grok && self.options.resume.is_some() {
            let session = self.session.clone();
            for method in ["_x.ai/task/list", "_x.ai/subagent/list_running"] {
                self.request(method, json!({ "sessionId": session }), out);
            }
        }
        self.next_prompt(out);
    }

    /// Sets the effort asked for, if the session `opened` describes takes it.
    fn set_effort(&mut self, opened: &Value, out: &mut Out) {
        let Some(effort) = self.options.effort.clone() else {
            return;
        };
        if let Some(message) = self.flavor.effort_refused(opened, &effort) {
            out.event(ChatEvent::Error { message });
            return;
        }
        self.request(
            "session/set_config_option",
            json!({
                "sessionId": self.session.clone().unwrap_or_default(),
                "configId": self.flavor.effort_option(),
                "value": effort,
            }),
            out,
        );
    }

    /// Grok switched models (or refused): sets the effort against the
    /// options its reply lists, then sends waiting prompts.
    fn switched_model(&mut self, result: &Value, error: Option<String>, out: &mut Out) {
        self.switching_model = None;
        self.phase = Phase::Ready;
        match error {
            Some(error) => out.event(ChatEvent::Error {
                message: format!("The model wasn't changed: {error}"),
            }),
            None => {
                self.info.model = self.options.model.clone();
                self.read_configs(&result["configOptions"]);
                self.info_changed(out);
                let session = json!({
                    "configOptions": result["configOptions"],
                    "models": { "currentModelId": self.info.model },
                });
                self.set_effort(&session, out);
            }
        }
        self.next_prompt(out);
    }

    fn on_response(&mut self, id: u64, message: &Value, out: &mut Out) {
        let Some(method) = self.requests.remove(&id) else {
            return;
        };
        let error = message.get("error").map(|error| {
            let text = error["message"].as_str().unwrap_or("request failed");
            // Grok says what was invalid in `data`.
            match error["data"].as_str() {
                Some(data) if !data.is_empty() => format!("{text}: {data}"),
                _ => text.to_string(),
            }
        });
        let result = &message["result"];
        match method {
            "initialize" => {
                let capabilities = &result["agentCapabilities"];
                self.can_load = capabilities["loadSession"] == true;
                self.can_resume = capabilities["sessionCapabilities"]["resume"].is_object();
                if let Some(error) = error {
                    self.fail(format!("The agent refused to start: {error}"), out);
                    return;
                }
                self.phase = Phase::Opening;
                let mut params = json!({ "cwd": self.options.cwd, "mcpServers": [] });
                // Sent only to agents that advertise it, as ACP requires.
                // Grok (2.0.9) doesn't, and its `agent stdio` has no
                // `--add-dir`: it reaches other folders as its approval
                // mode allows, asking in `ask`.
                let can_add_dirs =
                    capabilities["sessionCapabilities"]["additionalDirectories"].is_object();
                if can_add_dirs && !self.options.add_dirs.is_empty() {
                    params["additionalDirectories"] = json!(self.options.add_dirs);
                }
                if let Some(meta) = self.flavor.session_meta(self.options.permissions) {
                    params["_meta"] = meta;
                }
                match self.options.resume.clone() {
                    Some(session) if self.can_resume => {
                        params["sessionId"] = session.into();
                        self.request("session/resume", params, out);
                    }
                    Some(session) if self.can_load => {
                        self.loading = true;
                        params["sessionId"] = session.into();
                        self.request("session/load", params, out);
                    }
                    _ => {
                        self.request("session/new", params, out);
                    }
                }
            }
            "session/new" | "session/load" | "session/resume" => match error {
                Some(error) => {
                    self.loading = false;
                    self.fail(format!("The agent couldn't open the session: {error}"), out);
                }
                None => self.opened(result, out),
            },
            "session/prompt" => {
                self.prompt = None;
                let reason = self.turn_end(result["stopReason"].as_str(), error.is_some());
                self.end_turn(reason, usage(&result["usage"]), error, out);
                // Grok may have started a turn of its own before answering.
                let ours = result["_meta"]["promptId"]
                    .as_str()
                    .map(str::to_owned)
                    .or(self.prompt_queue_id.take());
                if self.queue_running.is_some() && self.queue_running != ours {
                    self.start_own_turn(out);
                }
                self.next_prompt(out);
            }
            "_x.ai/task/list" | "_x.ai/subagent/list_running" => {
                if error.is_none() {
                    self.listed(method, result, out);
                }
            }
            _ if self.switching_model == Some(id) => self.switched_model(result, error, out),
            _ => {
                let requested = self.mode_requests.remove(&id);
                let effort = self.effort_requests.remove(&id);
                match error {
                    Some(error) if effort.is_some() => out.event(ChatEvent::Error {
                        message: format!("The effort wasn't changed: {error}"),
                    }),
                    Some(error) => out.event(ChatEvent::Error { message: error }),
                    None => {
                        let mut changed = self.read_configs(&result["configOptions"]);
                        if let Some(effort) = effort.filter(|_| !result["configOptions"].is_array())
                        {
                            changed |= self.info.effort.as_ref() != Some(&effort);
                            self.info.effort = Some(effort);
                        }
                        if let Some(mode) = requested {
                            if self.info.mode.as_deref() != Some(mode.as_str()) {
                                self.info.mode = Some(mode);
                                changed = true;
                            }
                        }
                        if changed {
                            self.info_changed(out);
                        }
                    }
                }
            }
        }
    }

    fn turn_end(&self, stop: Option<&str>, error: bool) -> TurnEnd {
        match stop {
            _ if error && self.cancelling => TurnEnd::Interrupted,
            _ if error => TurnEnd::Error,
            Some("cancelled") => TurnEnd::Interrupted,
            Some("max_tokens" | "max_turn_requests") => TurnEnd::Limit,
            Some("refusal") => TurnEnd::Error,
            _ => TurnEnd::Done,
        }
    }

    /// Ends the running turn: the prompt's, or one the agent started.
    fn end_turn(
        &mut self,
        reason: TurnEnd,
        usage: Option<TurnUsage>,
        error: Option<String>,
        out: &mut Out,
    ) {
        self.flush(out);
        for (request_id, _) in self.pending.drain() {
            out.event(ChatEvent::RequestDone {
                request_id,
                outcome: Some("cancelled".into()),
            });
        }
        self.own_turn = false;
        self.quiet_until = None;
        self.cancelling = false;
        let reason = match reason {
            TurnEnd::Interrupted if std::mem::take(&mut self.superseding) => TurnEnd::Superseded,
            reason => {
                self.superseding = false;
                reason
            }
        };
        out.event(ChatEvent::TurnEnded {
            reason,
            usage,
            message: error
                .or_else(|| (reason == TurnEnd::Error).then(|| "The agent refused.".to_string())),
        });
    }

    /// A turn the agent started without a prompt.
    fn start_own_turn(&mut self, out: &mut Out) {
        if self.running() {
            return;
        }
        self.flush(out);
        self.own_turn = true;
        self.turns += 1;
        self.cancelling = false;
        out.event(ChatEvent::TurnStarted);
    }

    /// Sends the next queued prompt, if no turn runs.
    fn next_prompt(&mut self, out: &mut Out) {
        if !self.running() && self.phase == Phase::Ready {
            if let Some((text, images)) = self.queue.pop_front() {
                self.send_prompt(text, images, out);
            }
        }
    }

    /// Whether a notification is about this chat's session, not, say, a
    /// subagent's.
    fn ours(&self, params: &Value) -> bool {
        let session = self.session.as_deref().or(self.options.resume.as_deref());
        match (params["sessionId"].as_str(), session) {
            (Some(theirs), Some(ours)) => theirs == ours,
            _ => true,
        }
    }

    fn on_notification(&mut self, method: &str, params: &Value, out: &mut Out) {
        if !self.ours(params) {
            return;
        }
        let update = &params["update"];
        match method {
            "session/update" => {
                // A Grok wake turn's updates name the work that woke it.
                if let Some(prompt) = params["_meta"]["promptId"].as_str() {
                    self.woken_by(prompt, out);
                }
                self.on_update(update, out);
            }
            _ if self.flavor != Flavor::Grok => {}
            "_x.ai/queue/changed" => self.on_queue(params, out),
            "_x.ai/task_backgrounded" | "_x.ai/task_completed" | "_x.ai/session_notification" => {
                self.on_grok_update(update, out)
            }
            _ => {}
        }
    }

    /// Grok's prompt queue: a running prompt that isn't ours is a turn it
    /// started, as it does once background work ends.
    fn on_queue(&mut self, params: &Value, out: &mut Out) {
        self.queue_running = params["runningPromptId"].as_str().map(str::to_owned);
        if self.prompt.is_some() {
            if self.prompt_queue_id.is_none() {
                self.prompt_queue_id = self.queue_running.clone();
            }
            return;
        }
        if self.phase != Phase::Ready {
            return;
        }
        match &self.queue_running {
            Some(_) => self.start_own_turn(out),
            // It ended without saying how.
            None if self.own_turn => {
                self.end_turn(TurnEnd::Done, None, None, out);
                self.next_prompt(out);
            }
            None => {}
        }
    }

    /// Grok's `_x.ai` session updates: background work and its own turns.
    /// `_x.ai/sessions/changed` calls a session idle while work runs, so it
    /// isn't used.
    fn on_grok_update(&mut self, update: &Value, out: &mut Out) {
        let text = |key: &str| update[key].as_str().filter(|text| !text.is_empty());
        match update["sessionUpdate"].as_str().unwrap_or_default() {
            "task_backgrounded" => {
                if let Some(id) = text("task_id") {
                    let task = grok_task(id, update);
                    self.add_work(task, out);
                }
            }
            "task_completed" => {
                if let Some(id) = update["task_snapshot"]["task_id"].as_str() {
                    self.end_work(id, out);
                }
            }
            "subagent_spawned" => {
                if let Some(id) = text("subagent_id") {
                    let description = text("description").or(text("subagent_type"));
                    let task = BackgroundTask {
                        id: id.into(),
                        kind: BackgroundKind::Agent,
                        description: description.map(headline).unwrap_or_default(),
                    };
                    self.add_work(task, out);
                }
            }
            "subagent_finished" => {
                if let Some(id) = text("subagent_id") {
                    self.end_work(id, out);
                }
            }
            "turn_completed" if self.own_turn && self.prompt.is_none() => {
                if let Some(prompt) = text("prompt_id") {
                    self.woken_by(prompt, out);
                }
                let reason = self.turn_end(text("stop_reason"), false);
                self.end_turn(reason, usage(&update["usage"]), None, out);
                self.next_prompt(out);
            }
            _ => {}
        }
    }

    /// A wake turn's prompt id names the work whose end started it
    /// (`task-completed-<id>#…`), which may only say it ended later.
    fn woken_by(&mut self, prompt: &str, out: &mut Out) {
        if !self.own_turn || self.flavor != Flavor::Grok {
            return;
        }
        let id = ["task-completed-", "subagent-completed-"]
            .iter()
            .find_map(|prefix| prompt.strip_prefix(prefix))
            .and_then(|rest| rest.rsplit_once('#'))
            .map(|(id, _)| id);
        if let Some(id) = id {
            self.end_work(id, out);
        }
    }

    fn add_work(&mut self, task: BackgroundTask, out: &mut Out) {
        if self.ended.contains(&task.id) || self.work.iter().any(|t| t.id == task.id) {
            return;
        }
        self.work.push(task);
        self.report_work(out);
    }

    fn end_work(&mut self, id: &str, out: &mut Out) {
        self.ended.insert(id.to_owned());
        self.work.retain(|task| task.id != id);
        self.report_work(out);
    }

    /// Grok's running tasks or subagents, listed after a resume, when the
    /// chat knows of none.
    fn listed(&mut self, method: &str, result: &Value, out: &mut Out) {
        // Grok wraps the result in another `result`.
        let result = if result["result"].is_object() {
            &result["result"]
        } else {
            result
        };
        let agents = method == "_x.ai/subagent/list_running";
        let listed: Vec<BackgroundTask> = if agents {
            result["subagents"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|agent| {
                    let description = agent["description"]
                        .as_str()
                        .or(agent["subagentType"].as_str());
                    Some(BackgroundTask {
                        id: agent["subagentId"].as_str()?.into(),
                        kind: BackgroundKind::Agent,
                        description: description.map(headline).unwrap_or_default(),
                    })
                })
                .collect()
        } else {
            result["tasks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|task| task["completed"] != true && task["is_backgrounded"] != false)
                .filter_map(|task| Some(grok_task(task["task_id"].as_str()?, task)))
                .collect()
        };
        // Added to what notifications said meanwhile: a list may predate them.
        for task in listed {
            if !self.ended.contains(&task.id) && !self.work.iter().any(|t| t.id == task.id) {
                self.work.push(task);
            }
        }
        self.report_work(out);
    }

    fn report_work(&mut self, out: &mut Out) {
        if self.work != self.reported {
            self.reported = self.work.clone();
            out.event(ChatEvent::Background {
                tasks: self.work.clone(),
            });
        }
    }

    /// Asks for `mode`, shown once the agent accepts it.
    fn set_mode(&mut self, session: String, mode: String, out: &mut Out) {
        let id = self.request(
            "session/set_mode",
            json!({ "sessionId": session, "modeId": mode }),
            out,
        );
        self.mode_requests.insert(id, mode);
    }

    fn tool_event(&mut self, update: &Value, start: bool, out: &mut Out) {
        // Grok sends a background command's raw output with nothing else,
        // which would make a finished call pending again.
        if !start
            && ["status", "title", "content"]
                .iter()
                .all(|key| update[key].is_null())
        {
            return;
        }
        self.flush(out);
        let Some(id) = update["toolCallId"].as_str().map(str::to_owned) else {
            return;
        };
        let mut edits = Vec::new();
        let mut texts = Vec::new();
        for item in update["content"].as_array().into_iter().flatten() {
            match item["type"].as_str() {
                Some("diff") => edits.push(FileEdit {
                    path: item["path"].as_str().unwrap_or_default().into(),
                    old_text: item["oldText"].as_str().map(str::to_owned),
                    new_text: item["newText"].as_str().map(str::to_owned),
                    diff: None,
                }),
                Some("content") => {
                    texts.push(text_of(&Value::Array(vec![item["content"].clone()])))
                }
                _ => {}
            }
        }
        let status = match update["status"].as_str() {
            Some("completed") => ToolStatus::Completed,
            Some("failed") => ToolStatus::Failed,
            Some("in_progress") => ToolStatus::Running,
            _ => ToolStatus::Pending,
        };
        if self.flavor.approves_edits(self.options.permissions) {
            if let Some(kind) = update["kind"].as_str() {
                self.tool_kinds.insert(id.clone(), kind.into());
            }
            if status.ended() {
                self.tool_kinds.remove(&id);
            }
        }
        if start {
            out.event(ChatEvent::ToolCall {
                id: id.clone(),
                kind: kind_from(update["kind"].as_str().unwrap_or("other")),
                title: update["title"].as_str().unwrap_or("Tool").into(),
                input: update["rawInput"].clone(),
                locations: locations(update),
                edits: std::mem::take(&mut edits),
            });
            if status == ToolStatus::Pending {
                return;
            }
        }
        let mut output = (!texts.is_empty()).then(|| texts.join("\n"));
        if output.is_none() && status.ended() {
            output = update["rawOutput"]["output"].as_str().map(str::to_owned);
        }
        if let Some(output) = &mut output {
            crate::chat::event::truncate(output, MAX_OUTPUT);
        }
        out.event(ChatEvent::ToolUpdate {
            id,
            status,
            title: (!start)
                .then(|| update["title"].as_str().map(str::to_owned))
                .flatten(),
            output,
            edits,
        });
    }

    /// agy answers a daemon task's end after its prompt's turn, with no
    /// start or end: updates other than usage and commands begin a turn,
    /// which ends after `QUIET` without updates, or at the next prompt.
    fn agy_reply(&mut self, kind: &str, out: &mut Out) {
        let content = matches!(
            kind,
            "agent_message_chunk"
                | "agent_thought_chunk"
                | "tool_call"
                | "tool_call_update"
                | "plan"
        );
        if content && !self.own_turn {
            self.start_own_turn(out);
        }
        if self.own_turn {
            self.quiet_until = Some(Instant::now() + QUIET);
        }
    }

    fn on_update(&mut self, update: &Value, out: &mut Out) {
        let kind = update["sessionUpdate"].as_str().unwrap_or_default();
        if self.loading
            && matches!(
                kind,
                "user_message_chunk"
                    | "agent_message_chunk"
                    | "agent_thought_chunk"
                    | "tool_call"
                    | "tool_call_update"
                    | "plan"
            )
        {
            return;
        }
        if self.flavor == Flavor::Agy && self.prompt.is_none() && self.phase == Phase::Ready {
            self.agy_reply(kind, out);
        }
        match kind {
            "agent_message_chunk" | "agent_thought_chunk" => {
                let text = text_of(&Value::Array(vec![update["content"].clone()]));
                if text.is_empty() {
                    return;
                }
                let thought = kind == "agent_thought_chunk";
                // A thought ends at the message after it, and vice versa.
                let (open, other) = if thought {
                    (&mut self.thought, self.message.take())
                } else {
                    (&mut self.message, self.thought.take())
                };
                let close = other.map(|(id, text)| {
                    if thought {
                        ChatEvent::AssistantMessage { id, text }
                    } else {
                        ChatEvent::Thinking { id, text }
                    }
                });
                if open.is_none() {
                    self.texts += 1;
                    *open = Some((format!("{}-{}", self.turns, self.texts), String::new()));
                }
                let (id, all) = open.as_mut().expect("opened");
                all.push_str(&text);
                let id = id.clone();
                if let Some(close) = close {
                    out.event(close);
                }
                out.event(if thought {
                    ChatEvent::ThinkingDelta { id, text }
                } else {
                    ChatEvent::AssistantDelta { id, text }
                });
            }
            "tool_call" => self.tool_event(update, true, out),
            "tool_call_update" => self.tool_event(update, false, out),
            "plan" => {
                let entries = update["entries"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|entry| PlanEntry {
                        content: entry["content"].as_str().unwrap_or_default().into(),
                        status: match entry["status"].as_str() {
                            Some("in_progress") => PlanStatus::InProgress,
                            Some("completed") => PlanStatus::Completed,
                            _ => PlanStatus::Pending,
                        },
                    })
                    .collect();
                out.event(ChatEvent::Plan { entries });
            }
            "available_commands_update" => {
                self.info.commands = update["availableCommands"]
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
                self.info_changed(out);
            }
            "usage_update" => {
                if let Some(used) = update["used"].as_u64() {
                    let size = update["size"].as_u64();
                    super::report_context(&mut self.context, used, size, out);
                }
            }
            "current_mode_update" => {
                self.info.mode = update["currentModeId"].as_str().map(str::to_owned);
                self.info_changed(out);
            }
            // Guarded, so an unchanged update falls through to nothing.
            "config_option_update" if self.read_configs(&update["configOptions"]) => {
                self.info_changed(out);
            }
            _ => {}
        }
    }

    fn on_request(&mut self, id: Value, method: &str, params: &Value, out: &mut Out) {
        if method != "session/request_permission" {
            // No fs or terminal capability was advertised.
            out.write(json!({
                "jsonrpc": "2.0", "id": id,
                "error": { "code": -32601, "message": "Method not found" },
            }));
            return;
        }
        self.flush(out);
        let key = match &id {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        let tool = &params["toolCall"];
        if let Some(option) = self.approved_edit(params) {
            out.write(json!({
                "jsonrpc": "2.0", "id": id,
                "result": { "outcome": { "outcome": "selected", "optionId": option } },
            }));
            return;
        }
        let options = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|option| {
                Some(PermissionOption {
                    id: option["optionId"].as_str()?.into(),
                    label: option["name"].as_str().unwrap_or_default().into(),
                    kind: match option["kind"].as_str() {
                        Some("allow_always") => OptionKind::AllowAlways,
                        Some("reject_once") => OptionKind::RejectOnce,
                        Some("reject_always") => OptionKind::RejectAlways,
                        _ => OptionKind::AllowOnce,
                    },
                })
            })
            .collect();
        self.pending.insert(key.clone(), id);
        out.event(ChatEvent::Permission {
            request_id: key,
            title: tool["title"].as_str().unwrap_or("Use a tool").into(),
            detail: None,
            tool_call_id: tool["toolCallId"].as_str().map(str::to_owned),
            options,
        });
    }
}

impl Acp {
    /// The option approving `params`' tool call, if it edits files and the
    /// driver approves edits.
    fn approved_edit(&self, params: &Value) -> Option<String> {
        if !self.flavor.approves_edits(self.options.permissions) {
            return None;
        }
        let tool = &params["toolCall"];
        let kind = tool["kind"].as_str().or_else(|| {
            let id = tool["toolCallId"].as_str()?;
            self.tool_kinds.get(id).map(String::as_str)
        });
        if kind != Some("edit") {
            return None;
        }
        let options = params["options"].as_array()?;
        ["allow_once", "allow_always"].iter().find_map(|wanted| {
            options.iter().find(|option| option["kind"] == *wanted)?["optionId"]
                .as_str()
                .map(str::to_owned)
        })
    }
}

fn locations(update: &Value) -> Vec<Location> {
    update["locations"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|location| {
            Some(Location {
                path: location["path"].as_str()?.into(),
                line: location["line"].as_u64().map(|line| line as u32),
            })
        })
        .collect()
}

/// A Grok background task, from `task_backgrounded` or a task list.
fn grok_task(id: &str, task: &Value) -> BackgroundTask {
    let text = |key: &str| task[key].as_str().filter(|text| !text.is_empty());
    let monitor = text("monitor_description");
    BackgroundTask {
        id: id.into(),
        kind: if monitor.is_some() {
            BackgroundKind::Monitor
        } else if text("command").is_some() {
            BackgroundKind::Shell
        } else {
            BackgroundKind::Other
        },
        description: monitor
            .or(text("description"))
            .or(text("command"))
            .map(headline)
            .unwrap_or_default(),
    }
}

/// A turn's usage, as ACP and Grok's `turn_completed` give it.
fn usage(usage: &Value) -> Option<TurnUsage> {
    usage.is_object().then(|| TurnUsage {
        input_tokens: usage["inputTokens"].as_u64(),
        output_tokens: usage["outputTokens"].as_u64(),
        cached_tokens: usage["cachedReadTokens"].as_u64(),
        cost_usd: None,
    })
}

impl Driver for Acp {
    fn args(&self) -> Vec<String> {
        self.flavor.args(&self.options)
    }

    fn start(&mut self, out: &mut Out) {
        self.request(
            "initialize",
            json!({
                "protocolVersion": 1,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
                "clientInfo": { "name": "oodi", "version": env!("CARGO_PKG_VERSION") },
            }),
            out,
        );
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
                if let Some(error) = &self.failed {
                    return Err(super::refused(error));
                }
                // agy's reply without a turn ends at the next prompt; Grok's
                // own turns end on their own.
                if self.quiet_until.is_some() && self.prompt.is_none() {
                    self.end_turn(TurnEnd::Done, None, None, out);
                }
                let busy = self.running();
                let queued = busy || self.phase != Phase::Ready;
                let now = busy && delivery == Delivery::Now && self.session.is_some();
                out.event(ChatEvent::UserMessage {
                    text: text.clone(),
                    images: images.len() as u32,
                    queued: busy && !now,
                    now,
                    automated: false,
                });
                if now {
                    // Cancelled, then sent once the cancelled prompt
                    // returns, after earlier ones sent now.
                    let at = self.now_queued.min(self.queue.len());
                    self.queue.insert(at, (text, images));
                    self.now_queued += 1;
                    self.superseding = true;
                    if !self.cancelling {
                        return self.command(HostCommand::Interrupt, out);
                    }
                } else if queued {
                    self.queue.push_back((text, images));
                } else {
                    self.send_prompt(text, images, out);
                }
            }
            HostCommand::Halt => {
                self.queue.clear();
                self.now_queued = 0;
                self.superseding = false;
                if self.session.is_some() && self.running() {
                    return self.command(HostCommand::Interrupt, out);
                }
            }
            HostCommand::Interrupt => {
                let session = self.session.clone().ok_or("no session yet")?;
                if !self.running() {
                    return Err("no turn is running".into());
                }
                self.cancelling = true;
                out.write(json!({
                    "jsonrpc": "2.0", "method": "session/cancel",
                    "params": { "sessionId": session },
                }));
                // Nothing will say agy's reply without a turn ended.
                if self.quiet_until.is_some() && self.prompt.is_none() {
                    self.end_turn(TurnEnd::Interrupted, None, None, out);
                    self.next_prompt(out);
                    return Ok(());
                }
                for (request_id, id) in self.pending.drain() {
                    out.write(json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": { "outcome": { "outcome": "cancelled" } },
                    }));
                    out.event(ChatEvent::RequestDone {
                        request_id,
                        outcome: Some("cancelled".into()),
                    });
                }
            }
            HostCommand::Answer { request_id, answer } => {
                let Answer { option_id, .. } = answer;
                let id = self
                    .pending
                    .remove(&request_id)
                    .ok_or("that request was already answered")?;
                let outcome = match &option_id {
                    Some(option) => json!({ "outcome": "selected", "optionId": option }),
                    None => json!({ "outcome": "cancelled" }),
                };
                out.write(json!({ "jsonrpc": "2.0", "id": id, "result": { "outcome": outcome } }));
                out.event(ChatEvent::RequestDone {
                    request_id,
                    outcome: option_id.or(Some("cancelled".into())),
                });
            }
            HostCommand::SetModel { model } => {
                let session = self.session.clone().ok_or("no session yet")?;
                if self.flavor == Flavor::Grok {
                    // Its reply lists the new model's options, efforts among them.
                    self.request(
                        "session/set_config_option",
                        json!({ "sessionId": session, "configId": "model", "value": model }),
                        out,
                    );
                } else {
                    self.request(
                        "session/set_model",
                        json!({ "sessionId": session, "modelId": model }),
                        out,
                    );
                }
                self.info.model = Some(model);
                self.info_changed(out);
            }
            HostCommand::SetMode { mode } => {
                let session = self.session.clone().ok_or("no session yet")?;
                self.set_mode(session, mode, out);
            }
            HostCommand::SetEffort { effort } => {
                let session = self.session.clone().ok_or("no session yet")?;
                match &self.info.efforts {
                    Some(efforts) if efforts.is_empty() => {
                        return Err("this model has no effort setting".into())
                    }
                    Some(efforts) if !efforts.contains(&effort) => {
                        return Err(format!("this model takes effort {}", efforts.join(", ")))
                    }
                    _ => {}
                }
                let id = self.request(
                    "session/set_config_option",
                    json!({
                        "sessionId": session,
                        "configId": self.flavor.effort_option(),
                        "value": effort,
                    }),
                    out,
                );
                self.effort_requests.insert(id, effort);
            }
            HostCommand::Stop | HostCommand::ContinueInTui => {}
        }
        Ok(())
    }

    fn running(&self) -> bool {
        self.prompt.is_some() || self.own_turn
    }

    fn deadline(&self) -> Option<Instant> {
        self.quiet_until
    }

    fn wake(&mut self, out: &mut Out) {
        if self.quiet_until.is_some_and(|at| at <= Instant::now()) {
            self.end_turn(TurnEnd::Done, None, None, out);
            self.next_prompt(out);
        }
    }

    fn session_id(&self) -> Option<String> {
        self.session.clone().or_else(|| self.options.resume.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::drivers::fixtures;

    #[test]
    fn prompts_queued_while_opening_are_delivered_in_order() {
        let mut acp = Acp::new(Flavor::Agy, Options::default());
        let mut out = Out::default();
        for text in ["first", "second", "third"] {
            acp.command(HostCommand::prompt(text), &mut out).unwrap();
        }
        acp.opened(&json!({ "sessionId": "s" }), &mut out);
        for id in 1..=3 {
            acp.receive(
                json!({ "id": id, "result": { "stopReason": "end_turn" } }),
                &mut out,
            );
        }
        let prompts: Vec<_> = out
            .writes
            .iter()
            .filter(|line| line["method"] == "session/prompt")
            .map(|line| line["params"]["prompt"][0]["text"].as_str().unwrap())
            .collect();
        assert_eq!(prompts, ["first", "second", "third"]);
    }

    #[test]
    fn prompts_are_refused_once_no_session_opens() {
        let mut acp = Acp::new(Flavor::Agy, Options::default());
        let mut out = Out::default();
        acp.start(&mut out);
        let prompt = || HostCommand::prompt("hi");
        acp.command(prompt(), &mut out).unwrap();
        let initialize = out.writes[0]["id"].clone();
        acp.receive(json!({ "id": initialize, "result": {} }), &mut out);
        let open = out.writes.last().unwrap()["id"].clone();
        acp.receive(
            json!({ "id": open, "error": { "message": "no such session" } }),
            &mut out,
        );
        assert!(out.events.iter().any(|event| matches!(
            event,
            ChatEvent::Error { message } if message.contains("A message wasn't sent")
        )));
        let error = acp.command(prompt(), &mut out).unwrap_err();
        assert!(error.contains("no such session"), "{error}");
        assert!(error.ends_with("start a new one."), "{error}");
    }

    /// Replays a recording, sending its prompts as commands.
    fn replay(name: &str, options: Options) -> (Acp, Vec<ChatEvent>, Vec<Value>) {
        replay_as(Flavor::Agy, name, options)
    }

    fn replay_as(
        flavor: Flavor,
        name: &str,
        options: Options,
    ) -> (Acp, Vec<ChatEvent>, Vec<Value>) {
        let mut acp = Acp::new(flavor, options);
        let mut out = Out::default();
        acp.start(&mut out);
        let mut events = out.events;
        let mut writes = out.writes;
        for (incoming, line) in fixtures::load(name) {
            let mut out = Out::default();
            if incoming {
                acp.receive(line, &mut out);
            } else if line["method"] == "session/prompt" {
                let text = line["params"]["prompt"][0]["text"]
                    .as_str()
                    .unwrap()
                    .to_string();
                acp.command(HostCommand::prompt(text), &mut out).unwrap();
            } else if line["method"] == "session/cancel" {
                acp.command(HostCommand::Interrupt, &mut out).unwrap();
            } else if line["method"] == "session/set_model" {
                let model = line["params"]["modelId"].as_str().unwrap().to_string();
                acp.command(HostCommand::SetModel { model }, &mut out)
                    .unwrap();
            } else if let Some(option) = line["result"]["outcome"]["optionId"].as_str() {
                let request_id = match &line["id"] {
                    Value::String(id) => id.clone(),
                    id => id.to_string(),
                };
                acp.command(
                    HostCommand::Answer {
                        request_id,
                        answer: Answer {
                            option_id: Some(option.into()),
                            ..Answer::default()
                        },
                    },
                    &mut out,
                )
                .unwrap();
            }
            events.extend(out.events);
            writes.extend(out.writes);
        }
        (acp, events, writes)
    }

    #[test]
    fn usage_updates_are_the_context() {
        let (_, events, _) = replay("acp-edit.jsonl", Options::default());
        let contexts: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::Context { used, size } => Some((*used, *size)),
                _ => None,
            })
            .collect();
        let size = Some(1_048_576);
        assert_eq!(
            contexts,
            [
                (0, size),
                (10_002, size),
                (10_083, size),
                (10_198, size),
                (10_288, size)
            ]
        );
    }

    #[test]
    fn sessions_add_directories_where_advertised() {
        let options = Options {
            add_dirs: vec!["/epics/3".into()],
            ..Options::default()
        };
        let opened = |flavor, capabilities: Value| {
            let mut acp = Acp::new(flavor, options.clone());
            let mut out = Out::default();
            acp.start(&mut out);
            acp.receive(
                json!({"jsonrpc": "2.0", "id": 1, "result": {"protocolVersion": 1, "agentCapabilities": capabilities}}),
                &mut out,
            );
            out.writes.pop().unwrap()
        };
        // As agy 1.5.27 and Grok 2.0.9 answer `initialize`.
        let agy = json!({"loadSession": true, "sessionCapabilities": {"resume": {}, "close": {}, "load": {}, "list": {}, "additionalDirectories": {}, "fork": {}}});
        let grok = json!({"loadSession": true, "sessionCapabilities": {"list": {}, "resume": {}, "close": {}}});
        let open = opened(Flavor::Agy, agy);
        assert_eq!(open["method"], "session/new");
        assert_eq!(open["params"]["additionalDirectories"], json!(["/epics/3"]));
        let open = opened(Flavor::Grok, grok);
        assert_eq!(open["method"], "session/new");
        assert!(open["params"].get("additionalDirectories").is_none());
        // So did the recorded agy 1.5.24 session.
        let (acp, _, writes) = replay("acp-edit.jsonl", options.clone());
        assert_eq!(
            writes[1]["params"]["additionalDirectories"],
            json!(["/epics/3"])
        );
        assert!(acp
            .args()
            .windows(2)
            .any(|w| w == ["--add-dir", "/epics/3"]));
        assert!(!Flavor::Grok.args(&options).iter().any(|a| a == "--add-dir"));
    }

    #[test]
    fn edits_commands_and_permissions() {
        let (acp, events, writes) = replay(
            "acp-edit.jsonl",
            Options {
                cwd: "/work".into(),
                permissions: Permissions::Ask,
                ..Options::default()
            },
        );
        assert_eq!(writes[1]["method"], "session/new");
        assert_eq!(writes[1]["params"]["cwd"], "/work");
        assert!(writes[1]["params"].get("additionalDirectories").is_none());
        let edit = events
            .iter()
            .find_map(|e| match e {
                ChatEvent::ToolUpdate { edits, .. } if !edits.is_empty() => Some(edits.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(edit[0].path, "/work/hello.txt");
        assert_eq!(edit[0].new_text.as_deref(), Some("hi\n"));
        let permissions: Vec<_> = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::Permission {
                    request_id,
                    options,
                    ..
                } => Some((request_id.clone(), options.len())),
                _ => None,
            })
            .collect();
        assert_eq!(permissions, [("1".to_string(), 2), ("2".to_string(), 2)]);
        // String ids are answered as strings.
        assert!(writes
            .iter()
            .any(|w| w["id"] == "1" && w["result"]["outcome"]["optionId"] == "allow"));
        assert!(events.iter().any(|e| matches!(e,
            ChatEvent::ToolUpdate { status: ToolStatus::Completed, output: Some(o), .. } if o.contains("hi"))));
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::AssistantMessage { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(text.ends_with("done"));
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
        assert_eq!(ends, 2);
        assert!(acp.info.commands.len() == 3);
        assert_eq!(acp.info.modes.len(), 4);
    }

    #[test]
    fn cancel_interrupts_the_turn() {
        let (_, events, writes) = replay(
            "acp-interrupt.jsonl",
            Options {
                permissions: Permissions::Ask,
                ..Options::default()
            },
        );
        assert!(writes.iter().any(|w| w["method"] == "session/cancel"));
        assert!(matches!(
            events.last(),
            Some(ChatEvent::TurnEnded {
                reason: TurnEnd::Interrupted,
                ..
            })
        ));
    }

    #[test]
    fn refused_requests_are_errors() {
        let (_, events, _) = replay("acp-error.jsonl", Options::default());
        assert!(events.iter().any(|e| matches!(e,
            ChatEvent::Error { message } if message.contains("Unknown model ID"))));
    }

    /// The modes `permissions` sets, given the agent's.
    fn opened_with(permissions: Permissions, modes: &[&str]) -> (Acp, Vec<String>) {
        opened_in(permissions, "default", modes)
    }

    /// The modes `permissions` sets, given the agent's and the one it opens in.
    fn opened_in(permissions: Permissions, current: &str, modes: &[&str]) -> (Acp, Vec<String>) {
        let mut acp = Acp::new(
            Flavor::Agy,
            Options {
                permissions,
                ..Options::default()
            },
        );
        let mut out = Out::default();
        acp.start(&mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {}}}),
            &mut out,
        );
        let available: Vec<_> = modes
            .iter()
            .map(|id| json!({"id": id, "name": id}))
            .collect();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s", "modes": {"currentModeId": current, "availableModes": available}}}),
            &mut out,
        );
        let set = out
            .writes
            .iter()
            .filter(|w| w["method"] == "session/set_mode")
            .map(|w| w["params"]["modeId"].as_str().unwrap().to_string())
            .collect();
        (acp, set)
    }

    #[test]
    fn grok_sets_approval_in_session_meta_and_opens_with_the_model() {
        let options = |permissions, resume: Option<&str>| Options {
            permissions,
            model: Some("grok-4.6".into()),
            resume: resume.map(Into::into),
            extra_args: vec!["--no-memory".into()],
            ..Options::default()
        };
        let opened = |permissions, resume, capabilities: Value| {
            let mut acp = Acp::new(Flavor::Grok, options(permissions, resume));
            let mut out = Out::default();
            acp.start(&mut out);
            acp.receive(
                json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": capabilities}}),
                &mut out,
            );
            (acp, out.writes.pop().unwrap())
        };
        let (acp, open) = opened(Permissions::Auto, None, json!({}));
        assert_eq!(
            acp.args(),
            ["agent", "-m", "grok-4.6", "--no-memory", "stdio"]
        );
        assert_eq!(open["method"], "session/new");
        assert_eq!(open["params"]["_meta"], json!({ "autoMode": true }));
        let resume = json!({"sessionCapabilities": {"resume": {}}});
        let (_, open) = opened(Permissions::Bypass, Some("s"), resume);
        assert_eq!(open["method"], "session/resume");
        assert_eq!(open["params"]["sessionId"], "s");
        assert_eq!(open["params"]["_meta"], json!({ "yoloMode": true }));
        let (_, open) = opened(Permissions::AcceptEdits, None, json!({}));
        assert!(open["params"].get("_meta").is_none());
    }

    /// The writes and events after a Grok session opens with `config`
    /// options, asked for `effort`.
    fn grok_opened(effort: &str, config: Value) -> (Vec<Value>, Vec<ChatEvent>) {
        let mut acp = Acp::new(
            Flavor::Grok,
            Options {
                permissions: Permissions::Ask,
                effort: Some(effort.into()),
                ..Options::default()
            },
        );
        let mut out = Out::default();
        acp.start(&mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {}}}),
            &mut out,
        );
        out = Out::default();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s",
                "models": {"currentModelId": "grok-4.6"},
                "modes": {"currentModeId": "plan",
                    "availableModes": [{"id": "default"}, {"id": "plan"}, {"id": "ask"}]},
                "configOptions": config}}),
            &mut out,
        );
        (out.writes, out.events)
    }

    #[test]
    fn grok_effort_is_the_session_option_its_model_lists() {
        let efforts = json!([
            {"id": "model", "options": [{"value": "grok-4.6"}]},
            {"id": "reasoning_effort", "currentValue": "high",
             "options": [{"value": "low"}, {"value": "medium"}, {"value": "high"}]},
        ]);
        let (writes, events) = grok_opened("low", efforts.clone());
        let set = writes
            .iter()
            .find(|w| w["method"] == "session/set_config_option")
            .unwrap();
        assert_eq!(set["params"]["configId"], "reasoning_effort");
        assert_eq!(set["params"]["value"], "low");
        assert!(!events.iter().any(|e| matches!(e, ChatEvent::Error { .. })));
        // Ask is no approval mode: Grok's Agent mode asks.
        let mode = writes.iter().find(|w| w["method"] == "session/set_mode");
        assert_eq!(mode.unwrap()["params"]["modeId"], "default");

        // An effort the model doesn't list, or a model without efforts, is
        // reported instead of sent.
        for (effort, config, says) in [
            ("minimal", efforts, "It takes low, medium, high."),
            (
                "low",
                json!([{"id": "model"}]),
                "has no reasoning effort setting",
            ),
        ] {
            let (writes, events) = grok_opened(effort, config);
            assert!(!writes
                .iter()
                .any(|w| w["method"] == "session/set_config_option"));
            assert!(events.iter().any(|e| matches!(e,
                ChatEvent::Error { message } if message.contains(says))));
        }
    }

    #[test]
    fn efforts_show_and_change_as_session_config_options() {
        let efforts = json!([
            {"id": "reasoning_effort", "currentValue": "high",
             "options": [{"value": "low"}, {"value": "high"}]},
        ]);
        let mut acp = Acp::new(Flavor::Grok, Options::default());
        let mut out = Out::default();
        acp.start(&mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {}}}),
            &mut out,
        );
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s",
                "models": {"currentModelId": "grok-4.6"}, "configOptions": efforts}}),
            &mut out,
        );
        assert_eq!(acp.info.effort.as_deref(), Some("high"));
        assert_eq!(acp.info.efforts, Some(vec!["low".into(), "high".into()]));

        let set_effort = |effort: &str| HostCommand::SetEffort {
            effort: effort.into(),
        };
        let mut out = Out::default();
        assert!(acp.command(set_effort("max"), &mut out).is_err());
        acp.command(set_effort("low"), &mut out).unwrap();
        let set = &out.writes[0];
        assert_eq!(set["method"], "session/set_config_option");
        assert_eq!(set["params"]["configId"], "reasoning_effort");
        acp.receive(
            json!({"jsonrpc": "2.0", "id": set["id"], "result": {"configOptions": [
                {"id": "reasoning_effort", "currentValue": "low",
                 "options": [{"value": "low"}, {"value": "high"}]}]}}),
            &mut out,
        );
        assert!(matches!(out.events.last(),
            Some(ChatEvent::SessionInfo { info }) if info.effort.as_deref() == Some("low")));

        // A model change lists the new model's efforts, keeping what it takes.
        let mut out = Out::default();
        acp.command(
            HostCommand::SetModel {
                model: "grok-mini".into(),
            },
            &mut out,
        )
        .unwrap();
        let switch = &out.writes[0];
        assert_eq!(switch["method"], "session/set_config_option");
        assert_eq!(switch["params"]["configId"], "model");
        acp.receive(
            json!({"jsonrpc": "2.0", "id": switch["id"], "result": {"configOptions": [
                {"id": "model", "currentValue": "grok-mini"},
                {"id": "reasoning_effort", "currentValue": "low",
                 "options": [{"value": "low"}]}]}}),
            &mut out,
        );
        assert!(
            matches!(out.events.last(), Some(ChatEvent::SessionInfo { info })
            if info.model.as_deref() == Some("grok-mini")
                && info.efforts == Some(vec!["low".to_string()]))
        );

        // A model without efforts, as the agent reports it.
        acp.receive(
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s",
                "update": {"sessionUpdate": "config_option_update", "configOptions": []}}}),
            &mut out,
        );
        assert_eq!(acp.info.effort, None);
        assert_eq!(acp.info.efforts, Some(vec![]));
    }

    fn prompt() -> HostCommand {
        HostCommand::prompt("hi")
    }

    /// A Grok chat whose session opened on `current`.
    fn grok_session(options: Options, current: &str, out: &mut Out) -> Acp {
        let mut acp = Acp::new(Flavor::Grok, options);
        acp.start(out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {}}}),
            out,
        );
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s",
                "models": {"currentModelId": current},
                "modes": {"currentModeId": "default", "availableModes": [{"id": "default"}]},
                "configOptions": [{"id": "model"}]}}),
            out,
        );
        acp
    }

    #[test]
    fn grok_sets_the_effort_its_new_model_lists_before_prompting() {
        let mut out = Out::default();
        let mut acp = Acp::new(
            Flavor::Grok,
            Options {
                permissions: Permissions::Ask,
                model: Some("grok-4.6".into()),
                effort: Some("low".into()),
                ..Options::default()
            },
        );
        acp.start(&mut out);
        acp.command(prompt(), &mut out).unwrap();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {}}}),
            &mut out,
        );
        out = Out::default();
        // The session opened on another model, without efforts.
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s",
                "models": {"currentModelId": "grok-4.7"},
                "configOptions": [{"id": "model"}]}}),
            &mut out,
        );
        let methods = |writes: &[Value]| -> Vec<String> {
            writes
                .iter()
                .filter_map(|w| w["method"].as_str().map(str::to_owned))
                .collect()
        };
        assert_eq!(methods(&out.writes), ["session/set_config_option"]);
        let switch = out.writes[0].clone();
        assert_eq!(switch["params"]["configId"], "model");
        assert_eq!(switch["params"]["value"], "grok-4.6");
        assert!(!out
            .events
            .iter()
            .any(|e| matches!(e, ChatEvent::Error { .. })));
        // Prompts wait for the switch, whose reply lists the new model's efforts.
        acp.command(prompt(), &mut out).unwrap();
        out = Out::default();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": switch["id"], "result": {"configOptions": [
                {"id": "model", "currentValue": "grok-4.6"},
                {"id": "reasoning_effort", "options": [{"value": "low"}, {"value": "high"}]},
            ]}}),
            &mut out,
        );
        assert_eq!(
            methods(&out.writes),
            ["session/set_config_option", "session/prompt"]
        );
        assert_eq!(out.writes[0]["params"]["configId"], "reasoning_effort");
        assert_eq!(out.writes[0]["params"]["value"], "low");
        assert!(out.events.iter().any(|e| matches!(e,
            ChatEvent::SessionInfo { info } if info.model.as_deref() == Some("grok-4.6"))));
    }

    #[test]
    fn grok_accept_edits_approves_edits_only() {
        let mut out = Out::default();
        let options = Options {
            permissions: Permissions::AcceptEdits,
            ..Options::default()
        };
        let mut acp = grok_session(options.clone(), "grok-4.7", &mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s",
                "update": {"sessionUpdate": "tool_call", "toolCallId": "t1",
                    "kind": "edit", "title": "Edit a.rs", "status": "pending"}}}),
            &mut out,
        );
        let options_of = json!([
            {"optionId": "no", "name": "Reject", "kind": "reject_once"},
            {"optionId": "always", "name": "Always", "kind": "allow_always"},
            {"optionId": "yes", "name": "Allow", "kind": "allow_once"},
        ]);
        let ask = |id: u32, tool: Value| {
            json!({"jsonrpc": "2.0", "id": id, "method": "session/request_permission",
                "params": {"sessionId": "s", "toolCall": tool, "options": options_of}})
        };
        let asked = |out: &Out| {
            out.events
                .iter()
                .any(|e| matches!(e, ChatEvent::Permission { .. }))
        };
        // The edit's kind may come with the request or with its tool call.
        for (id, tool) in [
            (7, json!({"toolCallId": "t1"})),
            (8, json!({"toolCallId": "t2", "kind": "edit"})),
        ] {
            out = Out::default();
            acp.receive(ask(id, tool), &mut out);
            assert!(!asked(&out));
            assert_eq!(out.writes[0]["id"], id);
            assert_eq!(out.writes[0]["result"]["outcome"]["optionId"], "yes");
        }
        out = Out::default();
        acp.receive(
            ask(9, json!({"toolCallId": "t3", "kind": "execute"})),
            &mut out,
        );
        assert!(asked(&out) && out.writes.is_empty());

        // Other permissions ask for edits too.
        let mut out = Out::default();
        let ask_options = Options {
            permissions: Permissions::Ask,
            ..options
        };
        let mut acp = grok_session(ask_options, "grok-4.7", &mut out);
        out = Out::default();
        acp.receive(
            ask(7, json!({"toolCallId": "t2", "kind": "edit"})),
            &mut out,
        );
        assert!(asked(&out));
    }

    #[test]
    fn errors_name_what_was_invalid() {
        let mut acp = Acp::new(Flavor::Grok, Options::default());
        let mut out = Out::default();
        acp.start(&mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {}}}),
            &mut out,
        );
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 2, "error": {"code": -32602,
                "message": "Invalid params", "data": "Cannot use this model: x"}}),
            &mut out,
        );
        assert!(out.events.iter().any(|e| matches!(e,
            ChatEvent::Error { message } if message.ends_with("Invalid params: Cannot use this model: x"))));
    }

    #[test]
    fn auto_uses_the_agents_auto_mode_else_accept_edits() {
        let all = ["default", "accept-edits", "auto", "plan"];
        let (mut acp, set) = opened_with(Permissions::Auto, &all);
        assert_eq!(set, ["auto"]);
        // Shown once the agent accepts it.
        assert_eq!(acp.info.mode.as_deref(), Some("default"));
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 3, "result": {}}),
            &mut Out::default(),
        );
        assert_eq!(acp.info.mode.as_deref(), Some("auto"));
        let (_, set) = opened_with(Permissions::Auto, &["default", "accept-edits"]);
        assert_eq!(set, ["accept-edits"]);
        // Ask leaves agy's default mode, and leaves auto, which agy may open in.
        let (_, set) = opened_with(Permissions::Ask, &all);
        assert!(set.is_empty());
        let (_, set) = opened_in(Permissions::Ask, "auto", &all);
        assert_eq!(set, ["default"]);
        // Overlapping refusals keep the mode the agent is in.
        let (mut acp, _) = opened_with(Permissions::Auto, &all);
        let mut out = Out::default();
        for _ in 0..2 {
            acp.command(
                HostCommand::SetMode {
                    mode: "auto".into(),
                },
                &mut out,
            )
            .unwrap();
        }
        let refused = |id: u64| json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "auto mode unavailable"}});
        for id in [3, 4, 5] {
            acp.receive(refused(id), &mut out);
        }
        assert_eq!(acp.info.mode.as_deref(), Some("default"));
        assert_eq!(
            out.events
                .iter()
                .filter(|e| matches!(e, ChatEvent::Error { .. }))
                .count(),
            3
        );
        // A notification while a switch is pending shows at once; the
        // switch's acceptance follows it.
        acp.command(
            HostCommand::SetMode {
                mode: "accept-edits".into(),
            },
            &mut out,
        )
        .unwrap();
        acp.receive(
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "s",
                "update": {"sessionUpdate": "current_mode_update", "currentModeId": "plan"}}}),
            &mut out,
        );
        assert_eq!(acp.info.mode.as_deref(), Some("plan"));
        acp.receive(json!({"jsonrpc": "2.0", "id": 6, "result": {}}), &mut out);
        assert_eq!(acp.info.mode.as_deref(), Some("accept-edits"));
        assert!(acp.mode_requests.is_empty());
    }

    #[test]
    fn prompts_queue_behind_a_running_turn_and_permissions_set_modes() {
        let mut acp = Acp::new(
            Flavor::Agy,
            Options {
                permissions: Permissions::AcceptEdits,
                ..Options::default()
            },
        );
        let mut out = Out::default();
        acp.start(&mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {}}}),
            &mut out,
        );
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 2, "result": {"sessionId": "s", "modes": {"currentModeId": "default", "availableModes": [{"id": "default", "name": "Default"}, {"id": "accept-edits", "name": "Accept edits"}]}}}),
            &mut out,
        );
        assert!(out
            .writes
            .iter()
            .any(|w| w["method"] == "session/set_mode" && w["params"]["modeId"] == "accept-edits"));
        for text in ["a", "b"] {
            acp.command(HostCommand::prompt(text), &mut out).unwrap();
        }
        let prompts = || {
            out.writes
                .iter()
                .filter(|w| w["method"] == "session/prompt")
                .count()
        };
        assert_eq!(prompts(), 1);
        let id = out
            .writes
            .iter()
            .rev()
            .find(|w| w["method"] == "session/prompt")
            .unwrap()["id"]
            .clone();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}),
            &mut out,
        );
        assert_eq!(
            out.writes
                .iter()
                .filter(|w| w["method"] == "session/prompt")
                .count(),
            2
        );
    }

    #[test]
    fn prompts_sent_now_cancel_the_turn_and_go_first() {
        let (mut acp, _) = opened_in(Permissions::Auto, "default", &["default"]);
        let mut out = Out::default();
        let send = |acp: &mut Acp, text: &str, delivery, out: &mut Out| {
            let prompt = HostCommand::Prompt {
                text: text.into(),
                images: vec![],
                delivery,
            };
            acp.command(prompt, out).unwrap();
        };
        // With no turn running, a prompt sent now is an ordinary one.
        send(&mut acp, "a", Delivery::Now, &mut out);
        assert!(!out.writes.iter().any(|w| w["method"] == "session/cancel"));
        send(&mut acp, "queued", Delivery::Steer, &mut out);
        send(&mut acp, "now", Delivery::Now, &mut out);
        send(&mut acp, "now too", Delivery::Now, &mut out);
        let flags: Vec<_> = out
            .events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::UserMessage { queued, now, .. } => Some((*queued, *now)),
                _ => None,
            })
            .collect();
        assert_eq!(
            flags,
            [(false, false), (true, false), (false, true), (false, true)]
        );
        let cancels = |out: &Out| {
            out.writes
                .iter()
                .filter(|w| w["method"] == "session/cancel")
                .count()
        };
        assert_eq!(cancels(&out), 1);
        let prompts = |out: &Out| -> Vec<(Value, String)> {
            out.writes
                .iter()
                .filter(|w| w["method"] == "session/prompt")
                .map(|w| {
                    let text = w["params"]["prompt"][0]["text"].as_str().unwrap();
                    (w["id"].clone(), text.to_owned())
                })
                .collect()
        };
        assert_eq!(prompts(&out).len(), 1);
        let id = prompts(&out)[0].0.clone();
        out.events.clear();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "cancelled"}}),
            &mut out,
        );
        assert!(matches!(
            out.events.as_slice(),
            [
                ChatEvent::TurnEnded {
                    reason: TurnEnd::Superseded,
                    message: None,
                    ..
                },
                ChatEvent::TurnStarted,
            ]
        ));
        // Then each in turn: those sent now first, in order.
        let mut texts = Vec::new();
        for _ in 0..3 {
            let (id, text) = prompts(&out).pop().unwrap();
            texts.push(text);
            acp.receive(
                json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}),
                &mut out,
            );
        }
        assert_eq!(texts, ["now", "now too", "queued"]);
        assert_eq!(cancels(&out), 1);
        let ends: Vec<_> = out
            .events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::TurnEnded { reason, .. } => Some(*reason),
                _ => None,
            })
            .collect();
        assert_eq!(
            ends,
            [
                TurnEnd::Superseded,
                TurnEnd::Done,
                TurnEnd::Done,
                TurnEnd::Done
            ]
        );
        assert!(!acp.running());
    }

    #[test]
    fn resumes_without_replaying_history() {
        let mut acp = Acp::new(
            Flavor::Agy,
            Options {
                resume: Some("old".into()),
                ..Options::default()
            },
        );
        let mut out = Out::default();
        acp.start(&mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {"loadSession": true, "sessionCapabilities": {"resume": {}}}}}),
            &mut out,
        );
        assert_eq!(out.writes[1]["method"], "session/resume");
        assert_eq!(out.writes[1]["params"]["sessionId"], "old");
        let mut acp = Acp::new(
            Flavor::Agy,
            Options {
                resume: Some("old".into()),
                ..Options::default()
            },
        );
        let mut out = Out::default();
        acp.start(&mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {"loadSession": true}}}),
            &mut out,
        );
        assert_eq!(out.writes[1]["method"], "session/load");
        acp.receive(
            json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "old", "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "old"}}}}),
            &mut out,
        );
        assert!(out.events.is_empty());
        acp.receive(json!({"jsonrpc": "2.0", "id": 2, "result": {}}), &mut out);
        assert_eq!(acp.session_id().as_deref(), Some("old"));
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

    fn said(events: &[ChatEvent]) -> Vec<String> {
        events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::AssistantMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    fn bypass() -> Options {
        Options {
            permissions: Permissions::Bypass,
            ..Options::default()
        }
    }

    #[test]
    fn grok_background_shells_outlive_the_prompt_and_wake_it() {
        let (acp, events, _) = replay_as(Flavor::Grok, "grok-background-shell.jsonl", bypass());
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
        let shell = events
            .iter()
            .find_map(|e| match e {
                ChatEvent::Background { tasks } => tasks.first().cloned(),
                _ => None,
            })
            .unwrap();
        assert_eq!(shell.kind, BackgroundKind::Shell);
        assert_eq!(shell.description, "Sleep 25s then echo done");
        // The wake turn's reply shows; its hidden reminder doesn't.
        let said = said(&events);
        assert!(said.last().unwrap().contains("finished successfully"));
        assert!(!events
            .iter()
            .any(|e| matches!(e, ChatEvent::UserMessage { text, .. }
            if text.contains("system-reminder"))));
        // The command's raw output alone doesn't make the call pending again.
        let first_call = events
            .iter()
            .find_map(|e| match e {
                ChatEvent::ToolCall { id, .. } => Some(id.clone()),
                _ => None,
            })
            .unwrap();
        let last_status = events
            .iter()
            .filter_map(|e| match e {
                ChatEvent::ToolUpdate { id, status, .. } if *id == first_call => Some(*status),
                _ => None,
            })
            .next_back();
        assert_eq!(last_status, Some(ToolStatus::Completed));
        // Its usage is the wake turn's.
        assert!(matches!(
            events.last(),
            Some(ChatEvent::TurnEnded {
                usage: Some(TurnUsage {
                    input_tokens: Some(_),
                    ..
                }),
                ..
            })
        ));
        assert!(!acp.running());
    }

    #[test]
    fn grok_subagents_wake_it_before_they_finish_and_stay_out_of_the_chat() {
        let (acp, events, _) = replay_as(Flavor::Grok, "grok-background-agent.jsonl", bypass());
        // The wake turn names the subagent, which says it finished after.
        assert_eq!(
            outline(&events),
            [
                "start",
                "background 1",
                "end Done",
                "start",
                "background 0",
                "end Done"
            ]
        );
        assert!(events
            .iter()
            .any(|e| matches!(e, ChatEvent::Background { tasks }
            if tasks.len() == 1 && tasks[0].kind == BackgroundKind::Agent
                && tasks[0].description == "Sleep twenty seconds")));
        // The subagent's own messages and tool calls are its session's.
        let said = said(&events);
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(!said
            .iter()
            .any(|text| text.contains("wait for it to finish") || text == "ok"));
        assert!(!events
            .iter()
            .any(|e| matches!(e, ChatEvent::ToolCall { title, .. }
            if title.contains("sleep 20"))));
        assert!(!acp.running());
        assert!(acp.work.is_empty());
    }

    #[test]
    fn prompts_wait_for_grok_turns_and_interrupts_cancel_them() {
        let mut out = Out::default();
        let mut acp = grok_session(bypass(), "grok-4.7", &mut out);
        let notify = |method: &str, params: Value| {
            let mut params = params;
            params["sessionId"] = "s".into();
            json!({"jsonrpc": "2.0", "method": method, "params": params})
        };
        let mut out = Out::default();
        acp.receive(
            notify(
                "_x.ai/queue/changed",
                json!({"entries": [], "runningPromptId": "remote-turn-1"}),
            ),
            &mut out,
        );
        assert!(acp.running());
        acp.command(prompt(), &mut out).unwrap();
        assert!(matches!(
            out.events.last(),
            Some(ChatEvent::UserMessage { queued: true, .. })
        ));
        assert!(!out.writes.iter().any(|w| w["method"] == "session/prompt"));
        acp.command(HostCommand::Interrupt, &mut out).unwrap();
        assert_eq!(out.writes.last().unwrap()["method"], "session/cancel");
        acp.receive(
            notify(
                "_x.ai/session_notification",
                json!({"update": {
                "sessionUpdate": "turn_completed", "prompt_id": "x", "stop_reason": "cancelled"}}),
            ),
            &mut out,
        );
        assert!(out.events.iter().any(|e| matches!(
            e,
            ChatEvent::TurnEnded {
                reason: TurnEnd::Interrupted,
                ..
            }
        )));
        // The queued prompt goes once it ended.
        assert_eq!(out.writes.last().unwrap()["method"], "session/prompt");
        // A wake turn starting before the prompt's answer follows it.
        let id = out.writes.last().unwrap()["id"].clone();
        acp.receive(
            notify(
                "_x.ai/queue/changed",
                json!({"entries": [], "runningPromptId": "p1"}),
            ),
            &mut out,
        );
        acp.receive(
            notify(
                "_x.ai/queue/changed",
                json!({"entries": [], "runningPromptId": "remote-turn-2"}),
            ),
            &mut out,
        );
        let mut out = Out::default();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn", "_meta": {"promptId": "p1"}}}),
            &mut out,
        );
        assert_eq!(outline(&out.events), ["end Done", "start"]);
        // One that ends without `turn_completed` ends with the queue.
        let mut out = Out::default();
        acp.receive(
            notify("_x.ai/queue/changed", json!({"entries": []})),
            &mut out,
        );
        assert_eq!(outline(&out.events), ["end Done"]);
        assert!(!acp.running());
    }

    #[test]
    fn grok_prompt_replies_without_their_id_start_no_turn() {
        let mut out = Out::default();
        let mut acp = grok_session(bypass(), "grok-4.7", &mut out);
        acp.command(prompt(), &mut out).unwrap();
        let id = out.writes.last().unwrap()["id"].clone();
        acp.receive(
            json!({"jsonrpc": "2.0", "method": "_x.ai/queue/changed", "params": {"sessionId": "s",
                "entries": [], "runningPromptId": "p1"}}),
            &mut out,
        );
        // Refused, before Grok says its queue emptied.
        let mut out = Out::default();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": "boom"}}),
            &mut out,
        );
        assert_eq!(outline(&out.events), ["end Error"]);
        assert!(!acp.running());
        // A wake turn running at the reply still starts.
        acp.command(prompt(), &mut out).unwrap();
        let id = out.writes.last().unwrap()["id"].clone();
        for running in ["p2", "remote-turn-3"] {
            acp.receive(
                json!({"jsonrpc": "2.0", "method": "_x.ai/queue/changed", "params": {"sessionId": "s",
                    "entries": [], "runningPromptId": running}}),
                &mut out,
            );
        }
        let mut out = Out::default();
        acp.receive(
            json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}),
            &mut out,
        );
        assert_eq!(outline(&out.events), ["end Done", "start"]);
    }

    #[test]
    fn resumed_grok_sessions_list_running_work() {
        let mut acp = Acp::new(
            Flavor::Grok,
            Options {
                resume: Some("s".into()),
                ..Options::default()
            },
        );
        let mut out = Out::default();
        acp.start(&mut out);
        acp.receive(
            json!({"jsonrpc": "2.0", "id": 1, "result": {"agentCapabilities": {"sessionCapabilities": {"resume": {}}}}}),
            &mut out,
        );
        acp.receive(json!({"jsonrpc": "2.0", "id": 2, "result": {}}), &mut out);
        let lists: Vec<_> = out
            .writes
            .iter()
            .filter(|w| {
                w["method"]
                    .as_str()
                    .is_some_and(|m| m.starts_with("_x.ai/"))
            })
            .map(|w| {
                (
                    w["method"].as_str().unwrap().to_string(),
                    w["id"].as_u64().unwrap(),
                )
            })
            .collect();
        assert_eq!(lists.len(), 2);
        assert_eq!(lists[0].0, "_x.ai/task/list");
        let mut out = Out::default();
        // A task that ended while the list was asked for stays ended, and
        // one that started then stays started.
        acp.receive(
            json!({"jsonrpc": "2.0", "method": "_x.ai/task_backgrounded", "params": {"sessionId": "s",
                "update": {"sessionUpdate": "task_backgrounded", "task_id": "t0", "command": "npm test"}}}),
            &mut out,
        );
        acp.receive(
            json!({"jsonrpc": "2.0", "method": "_x.ai/task_completed", "params": {"sessionId": "s",
                "update": {"sessionUpdate": "task_completed", "task_snapshot": {"task_id": "t2"}}}}),
            &mut out,
        );
        acp.receive(
            json!({"jsonrpc": "2.0", "id": lists[0].1, "result": {"result": {"tasks": [
                {"task_id": "t1", "command": "make", "description": "Build", "completed": false},
                {"task_id": "t2", "command": "sleep 1", "completed": false},
                {"task_id": "t3", "command": "true", "completed": true},
                {"task_id": "t4", "command": "tail -f log", "monitor_description": "Watch the log", "completed": false},
            ]}}}),
            &mut out,
        );
        acp.receive(
            json!({"jsonrpc": "2.0", "id": lists[1].1, "result": {"result": {"subagents": [
                {"subagentId": "a1", "subagentType": "general-purpose", "description": "Review"},
            ]}}}),
            &mut out,
        );
        let ChatEvent::Background { tasks } = out.events.last().unwrap() else {
            panic!("{:?}", out.events);
        };
        let tasks: Vec<_> = tasks
            .iter()
            .map(|t| (t.id.as_str(), t.kind, t.description.as_str()))
            .collect();
        assert_eq!(
            tasks,
            [
                ("t0", BackgroundKind::Shell, "npm test"),
                ("t1", BackgroundKind::Shell, "Build"),
                ("t4", BackgroundKind::Monitor, "Watch the log"),
                ("a1", BackgroundKind::Agent, "Review"),
            ]
        );
        // Older Grok lacks the methods.
        let mut fresh = Acp::new(Flavor::Grok, Options::default());
        let mut out = Out::default();
        fresh.requests.insert(9, "_x.ai/task/list");
        fresh.receive(
            json!({"jsonrpc": "2.0", "id": 9, "error": {"code": -32601, "message": "Method not found"}}),
            &mut out,
        );
        assert!(out.events.is_empty());
    }

    #[test]
    fn agy_waits_for_background_commands_within_the_turn() {
        let (acp, events, _) = replay("agy-background.jsonl", bypass());
        assert_eq!(outline(&events), ["start", "end Done"]);
        assert!(said(&events).last().unwrap().contains("finished"));
        assert!(acp.deadline().is_none());
    }

    #[test]
    fn agy_replies_after_daemon_tasks_are_turns_that_end_when_quiet() {
        let (mut acp, events, _) = replay("agy-daemon.jsonl", bypass());
        // No background work: a daemon may never end, and agy calls it idle.
        assert_eq!(outline(&events), ["start", "end Done", "start"]);
        assert!(said(&events)[0].contains("daemon"));
        assert!(acp.running());
        let mut out = Out::default();
        acp.wake(&mut out);
        assert!(out.events.is_empty(), "not quiet yet");
        acp.quiet_until = Some(Instant::now());
        acp.wake(&mut out);
        assert_eq!(outline(&out.events), ["end Done"]);
        assert!(said(&out.events)[0].contains("finished after 25s"));
        assert!(!acp.running() && acp.deadline().is_none());
        // Usage alone starts nothing.
        let mut out = Out::default();
        let session = acp.session.clone();
        let update = |update: Value| {
            json!({"jsonrpc": "2.0", "method": "session/update",
                "params": {"sessionId": session, "update": update}})
        };
        acp.receive(
            update(json!({"sessionUpdate": "usage_update", "used": 1, "size": 2})),
            &mut out,
        );
        assert!(!acp.running());
        // The next prompt ends one.
        let chunk = json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hi"}});
        acp.receive(update(chunk), &mut out);
        assert!(acp.deadline().is_some());
        acp.command(prompt(), &mut out).unwrap();
        assert_eq!(outline(&out.events), ["start", "end Done", "start"]);
        assert!(out.writes.iter().any(|w| w["method"] == "session/prompt"));
        assert!(acp.deadline().is_none());
    }
}
