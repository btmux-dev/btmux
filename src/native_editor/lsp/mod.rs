//! The native editor's language servers. btmux is their only client: it syncs
//! buffers to them itself and routes each tab's requests (from
//! `@codemirror/lsp-client`, which takes btmux for the server) with ids of
//! its own, answering what the server asks of its client.

pub mod annotations;
pub mod config;
pub mod file_events;
pub mod process;
pub mod watch;

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::buffer::Applied;
use super::{EditorServerMessage, Inner, SocketId};

/// A server with no buffers stops after this long.
const IDLE: Duration = Duration::from_secs(60);
/// Crashes within a minute after which a server stays down.
const MAX_CRASHES: usize = 3;
/// `timeout` unset: seconds to start, or to answer while silent.
const DEFAULT_TIMEOUT: u64 = 20;
/// How often servers are checked for a start or answer overdue.
const CHECK: Duration = Duration::from_secs(1);
/// `id` of the `initialize` request.
const INITIALIZE: i64 = 0;
/// JSON-RPC error codes.
const METHOD_NOT_FOUND: i64 = -32601;
const SERVER_NOT_INITIALIZED: i64 = -32002;
const CONTENT_MODIFIED: i64 = -32801;
const REQUEST_FAILED: i64 = -32803;
const REQUEST_CANCELED: i64 = -32800;
/// Answers to an edit that needs confirmation.
const APPLY_ALL: &str = "Apply all changes";
const SKIP_CONFIRMATIONS: &str = "Skip these changes";
const CANCEL: &str = "Cancel";

#[derive(Serialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum ServerState {
    Starting,
    Ready,
    /// It failed to start, or crashed too often.
    Failed,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LspServerStatus {
    #[cfg_attr(test, ts(type = "number"))]
    pub id: u64,
    pub name: String,
    pub root: String,
    pub state: ServerState,
    pub message: Option<String>,
    /// Ready, but a request is overdue and it has sent nothing since.
    pub unresponsive: bool,
    /// Work in progress (`$/progress`).
    pub progress: Vec<LspProgress>,
}

/// One `$/progress` token's work, from its `begin` and later `report`s.
#[derive(Serialize, Debug, Clone, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct LspProgress {
    /// The token, as JSON.
    pub token: String,
    pub title: String,
    pub message: Option<String>,
    pub percent: Option<u32>,
}

/// A request to the server, waiting for its answer.
struct Request {
    pending: Pending,
    sent: Instant,
    /// The tab gave up on it, so a missing answer doesn't count.
    canceled: bool,
}

enum Pending {
    /// A tab's request, by its own id.
    Tab(SocketId, Value),
    /// btmux's pull of a document's diagnostics: its buffer, at a version.
    Pull(String, Uuid, Option<u64>),
    /// btmux's own request, answered with the response.
    Btmux(tokio::sync::oneshot::Sender<Value>),
}

/// What a tab's answer to a prompt goes to.
enum Prompt {
    /// `window/showMessageRequest`, by its request id, with its action items,
    /// whose chosen one is the reply, properties included.
    Message(Value, Vec<Value>),
    /// `workspace/applyEdit` with changes that need confirmation: its
    /// request id, edit, and whether its first action skips them (else
    /// cancels); the second applies all.
    Edit(Value, Value, bool),
}

/// After a change, wait this long for more before pulling diagnostics.
const PULL_DELAY: Duration = Duration::from_millis(250);

/// The document sync notifications a server asked for (`textDocumentSync`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Sync {
    open_close: bool,
    change: Change,
    /// `didSave`, and whether with the text.
    save: Option<bool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Change {
    #[default]
    None,
    Full,
    Incremental,
}

impl Sync {
    /// A bare kind other than `None` means open/close and saves without
    /// text, as in VS Code and Neovim; omitted is `None`. Changes need
    /// open/close, as they go to open documents.
    fn parse(sync: &Value) -> Self {
        let change = |kind: Option<u64>| match kind {
            Some(1) => Change::Full,
            Some(2) => Change::Incremental,
            _ => Change::None,
        };
        if let Some(kind) = sync.as_u64() {
            let change = change(Some(kind));
            let synced = change != Change::None;
            return Sync {
                open_close: synced,
                change,
                save: synced.then_some(false),
            };
        }
        let save = match &sync["save"] {
            Value::Bool(true) => Some(false),
            Value::Object(o) => Some(o.get("includeText") == Some(&Value::Bool(true))),
            _ => None,
        };
        let open_close = sync["openClose"] == true;
        Sync {
            open_close,
            change: if open_close {
                change(sync["change"].as_u64())
            } else {
                Change::None
            },
            save,
        }
    }
}

pub(super) struct Server {
    id: u64,
    name: String,
    root: PathBuf,
    /// Bumped on each restart; messages from an older process are ignored.
    generation: u32,
    handle: Option<process::Handle>,
    state: ServerState,
    message: Option<String>,
    /// The `initialize` result, given to each tab's client.
    init: Option<Value>,
    sync: Sync,
    buffers: HashSet<Uuid>,
    /// Without changes, the buffer version last opened or saved.
    seen: HashMap<Uuid, u64>,
    /// Tabs whose clients connected.
    sockets: HashSet<SocketId>,
    /// Tabs' `initialize` requests waiting for the server's.
    waiting: Vec<(SocketId, Value)>,
    pending: HashMap<i64, Request>,
    next_request: i64,
    /// When the process last sent anything (or started).
    heard: Instant,
    /// A request is overdue, with nothing sent since it was.
    unresponsive: bool,
    /// The latest diagnostics per URI, for tabs that connect later.
    diagnostics: BTreeMap<String, Diagnostics>,
    /// By token.
    progress: BTreeMap<String, LspProgress>,
    crashes: VecDeque<Instant>,
    config: crate::config::LanguageServerConfig,
    /// The Multipass instance it runs in, for files in a sandbox.
    sandbox: Option<String>,
    /// It wants diagnostics pulled (`textDocument/diagnostic`).
    pull: bool,
    /// A file's pulled diagnostics depend on other files.
    inter_file: bool,
    /// The latest scheduled pull per buffer; older ones are skipped.
    pulls: HashMap<Uuid, u64>,
    next_pull: u64,
    /// `workspace/didChangeWatchedFiles` registrations, by id.
    watchers: Vec<(String, Vec<watch::FileWatcher>)>,
    root_watch: Option<watch::RootWatch>,
    /// Prompts waiting for a tab, by token, with the `lsp_prompt` sent for
    /// each, which tabs attaching later get too.
    prompts: BTreeMap<u64, (Prompt, String)>,
    next_prompt: u64,
}

type ServerKey = (String, PathBuf, Option<String>);

/// A document's diagnostics: published, and pulled (`textDocument/diagnostic`),
/// each with the buffer version its positions refer to.
#[derive(Default)]
struct Diagnostics {
    pushed: (Vec<Value>, Option<u64>),
    pulled: (Vec<Value>, Option<u64>),
}

impl Diagnostics {
    /// `versions` gives each diagnostic's version, as the sources' differ.
    fn params(&self, uri: &str) -> Value {
        let (mut all, mut versions) = (Vec::new(), Vec::new());
        for (items, version) in [&self.pushed, &self.pulled] {
            all.extend(items.iter().cloned());
            versions.extend(items.iter().map(|_| *version));
        }
        json!({ "uri": uri, "diagnostics": all, "versions": versions })
    }

    fn items(&self) -> impl Iterator<Item = &Value> {
        self.pushed.0.iter().chain(&self.pulled.0)
    }
}

#[derive(Default)]
pub(super) struct Lsp {
    servers: HashMap<u64, Server>,
    by_key: HashMap<ServerKey, u64>,
    next_id: u64,
    /// Ids the server before an upgrade gave, for servers not started again yet.
    handed: HashMap<ServerKey, u64>,
    /// Ids were handed to an upgrade: none are given out, so none are reused.
    sealed: bool,
}

/// Server ids as `btmux upgrade` hands them over: a server started again
/// keeps its id, which resumed tabs' clients use, and no id is reused.
#[cfg(unix)]
#[derive(serde::Serialize, serde::Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct HandedServers {
    next_id: u64,
    servers: Vec<HandedServer>,
}

#[cfg(unix)]
#[derive(serde::Serialize, serde::Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct HandedServer {
    name: String,
    #[serde(with = "super::buffer::path_bytes")]
    #[cfg_attr(test, ts(type = "Array<number>"))]
    root: PathBuf,
    /// The Multipass instance.
    sandbox: Option<String>,
    id: u64,
}

#[cfg(unix)]
impl Lsp {
    /// The ids, which stop being given out until `unseal`.
    pub(super) fn seal(&mut self) -> HandedServers {
        self.sealed = true;
        let ids = self.by_key.iter().chain(&self.handed);
        HandedServers {
            next_id: self.next_id,
            servers: ids
                .map(|((name, root, sandbox), id)| HandedServer {
                    name: name.clone(),
                    root: root.clone(),
                    sandbox: sandbox.clone(),
                    id: *id,
                })
                .collect(),
        }
    }

    pub(super) fn unseal(&mut self) {
        self.sealed = false;
    }

    pub(super) fn restore(&mut self, handed: HandedServers) {
        self.next_id = self.next_id.max(handed.next_id);
        for server in handed.servers {
            let key = (server.name, server.root, server.sandbox);
            self.handed.insert(key, server.id);
        }
    }
}

/// Semantic token types and modifiers btmux colors.
pub const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "class",
    "enum",
    "interface",
    "struct",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "method",
    "macro",
    "keyword",
    "modifier",
    "comment",
    "string",
    "number",
    "regexp",
    "operator",
    "decorator",
];
pub const TOKEN_MODIFIERS: &[&str] = &[
    "declaration",
    "definition",
    "readonly",
    "static",
    "deprecated",
    "abstract",
    "async",
    "modification",
    "documentation",
    "defaultLibrary",
];

fn notification(method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

fn response(id: Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn not_applied(id: Value, reason: &str) -> Value {
    response(id, json!({ "applied": false, "failureReason": reason }))
}

const NO_TAB: &str = "No editor is open to confirm the changes";

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// What btmux supports as a client: `@codemirror/lsp-client`'s features and
/// btmux's own (`features.ts`, `completion.ts`), plus what btmux answers itself.
fn client_capabilities() -> Value {
    json!({
        "general": { "positionEncodings": ["utf-16"], "markdown": { "parser": "marked" } },
        "workspace": {
            "applyEdit": true,
            "workspaceEdit": {
                "documentChanges": true,
                "resourceOperations": ["create", "rename", "delete"],
                "failureHandling": "textOnlyTransactional",
                "normalizesLineEndings": true,
                "changeAnnotationSupport": { "groupsOnLabel": false },
            },
            "configuration": true,
            "workspaceFolders": true,
            "didChangeConfiguration": { "dynamicRegistration": false },
            "didChangeWatchedFiles": { "dynamicRegistration": true, "relativePatternSupport": true },
            "fileOperations": {
                "dynamicRegistration": false,
                "willCreate": true,
                "didCreate": true,
                "willRename": true,
                "didRename": true,
                "willDelete": true,
                "didDelete": true,
            },
            "executeCommand": {},
            "symbol": { "resolveSupport": { "properties": ["location.range"] } },
            "semanticTokens": { "refreshSupport": true },
            "inlayHint": { "refreshSupport": true },
            "codeLens": { "refreshSupport": true },
            "diagnostics": { "refreshSupport": true },
            "foldingRange": { "refreshSupport": true },
        },
        "textDocument": {
            "synchronization": { "didSave": true, "dynamicRegistration": false },
            "completion": {
                "completionItem": {
                    "snippetSupport": true,
                    "documentationFormat": ["markdown", "plaintext"],
                    "insertReplaceSupport": false,
                    "labelDetailsSupport": true,
                    "resolveSupport": { "properties": ["documentation", "detail", "additionalTextEdits"] },
                },
                "completionList": {
                    "itemDefaults": ["commitCharacters", "editRange", "insertTextFormat", "data"],
                },
                // The kinds `completion.ts` shows.
                "completionItemKind": { "valueSet": (1..=25).collect::<Vec<u8>>() },
                "contextSupport": true,
            },
            "hover": { "contentFormat": ["markdown", "plaintext"] },
            "formatting": {},
            "rename": {
                "prepareSupport": true,
                "prepareSupportDefaultBehavior": 1,
                "honorsChangeAnnotations": true,
            },
            "signatureHelp": {
                "contextSupport": true,
                "signatureInformation": {
                    "documentationFormat": ["markdown", "plaintext"],
                    "parameterInformation": { "labelOffsetSupport": true },
                    "activeParameterSupport": true,
                },
            },
            "definition": {},
            "declaration": {},
            "implementation": {},
            "typeDefinition": {},
            "references": {},
            "publishDiagnostics": {
                "relatedInformation": true,
                "versionSupport": true,
                "tagSupport": { "valueSet": [1, 2] },
                "codeDescriptionSupport": true,
                "dataSupport": true,
            },
            "diagnostic": {
                "relatedDocumentSupport": false,
                "relatedInformation": true,
                "tagSupport": { "valueSet": [1, 2] },
                "codeDescriptionSupport": true,
                "dataSupport": true,
            },
            "codeAction": {
                "codeActionLiteralSupport": { "codeActionKind": { "valueSet": [
                    "", "quickfix", "refactor", "refactor.extract", "refactor.inline",
                    "refactor.rewrite", "source", "source.organizeImports", "source.fixAll",
                ] } },
                "isPreferredSupport": true,
                "disabledSupport": true,
                "dataSupport": true,
                "resolveSupport": { "properties": ["edit"] },
                "honorsChangeAnnotations": true,
            },
            "codeLens": {},
            "documentHighlight": {},
            "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
            "foldingRange": { "lineFoldingOnly": false },
            "selectionRange": {},
            "rangeFormatting": {},
            "onTypeFormatting": {},
            "inlayHint": {
                "resolveSupport": {
                    "properties": ["tooltip", "textEdits", "label.tooltip", "label.location", "label.command"],
                },
            },
            "inlineCompletion": {},
            "callHierarchy": {},
            "typeHierarchy": {},
            "semanticTokens": {
                "requests": { "full": true, "range": false },
                "tokenTypes": TOKEN_TYPES,
                "tokenModifiers": TOKEN_MODIFIERS,
                "formats": ["relative"],
                "overlappingTokenSupport": false,
                "multilineTokenSupport": false,
            },
        },
        "window": {
            "showMessage": { "messageActionItem": { "additionalPropertiesSupport": true } },
            "showDocument": { "support": true },
            "workDoneProgress": true,
        },
    })
}

/// The params of `server`'s `will…Files` or `did…Files`, if it registered
/// for any of `changes` under its root.
fn interested(
    server: &Server,
    kind: file_events::Kind,
    will: bool,
    changes: &[file_events::FileChange],
) -> Option<Value> {
    let init = server.init.as_ref().filter(|_| server.ready())?;
    let ours: Vec<_> = changes
        .iter()
        .filter(|c| c.old.starts_with(&server.root) || c.new.starts_with(&server.root))
        .cloned()
        .collect();
    file_events::params(init, kind, will, &ours)
}

fn toml_json(value: &Option<toml::Value>) -> Value {
    value
        .as_ref()
        .and_then(|v| serde_json::to_value(v).ok())
        .unwrap_or(Value::Null)
}

/// `section` (dotted) of the server's settings, for `workspace/configuration`.
/// A server's workspace folders: its root, or none for home or above.
fn workspace_folders(root: &std::path::Path) -> Value {
    if watch::too_broad(root) {
        return Value::Null;
    }
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    json!([{ "uri": config::uri(root), "name": name }])
}

fn setting(settings: &Value, section: Option<&str>) -> Value {
    let Some(section) = section.filter(|s| !s.is_empty()) else {
        return settings.clone();
    };
    let mut value = settings;
    for key in section.split('.') {
        match value.get(key) {
            Some(v) => value = v,
            None => return Value::Null,
        }
    }
    value.clone()
}

/// Apply a `$/progress` `begin` or `report`; what a report leaves out stays.
fn update_progress(progress: &mut LspProgress, value: &Value) {
    if let Some(title) = value["title"].as_str() {
        title.clone_into(&mut progress.title);
    }
    if let Some(message) = value["message"].as_str() {
        progress.message = Some(message.to_owned()).filter(|m| !m.is_empty());
    }
    if let Some(percent) = value["percentage"].as_u64() {
        progress.percent = Some(percent.min(100) as u32);
    }
}

impl Server {
    fn status(&self) -> LspServerStatus {
        LspServerStatus {
            id: self.id,
            name: self.name.clone(),
            root: crate::fs_ops::client_path(&self.root),
            state: self.state.clone(),
            message: self.message.clone(),
            unresponsive: self.unresponsive,
            progress: self.progress.values().cloned().collect(),
        }
    }

    /// Send a request, returning its id.
    fn request(&mut self, pending: Pending, method: &str, params: Value) -> i64 {
        let sid = self.next_request;
        self.next_request += 1;
        self.pending.insert(
            sid,
            Request {
                pending,
                sent: Instant::now(),
                canceled: false,
            },
        );
        let mut message = json!({ "jsonrpc": "2.0", "id": sid, "method": method });
        if !params.is_null() {
            message["params"] = params;
        }
        self.send(message);
        sid
    }

    /// `None` for `timeout = 0`, which turns the checks off.
    fn timeout(&self) -> Option<Duration> {
        let secs = self.config.timeout.unwrap_or(DEFAULT_TIMEOUT);
        (secs > 0).then(|| Duration::from_secs(secs))
    }

    fn send(&self, message: Value) {
        if let Some(handle) = &self.handle {
            let _ = handle.tx.send(message);
        }
    }

    fn ready(&self) -> bool {
        self.state == ServerState::Ready
    }

    /// The version of a buffer (now at `current`) the server has, if any.
    fn version_of(&self, buffer: Uuid, current: u64) -> Option<u64> {
        if self.sync.change == Change::None {
            self.seen.get(&buffer).copied()
        } else {
            Some(current)
        }
    }
}

impl Inner {
    pub(super) fn lsp_statuses(&self) -> Vec<LspServerStatus> {
        let mut list: Vec<_> = self.lsp.servers.values().map(Server::status).collect();
        list.sort_by_key(|s| s.id);
        list
    }

    fn send_lsp_statuses(&mut self) {
        let msg = super::to_json(&EditorServerMessage::LspStatus {
            servers: self.lsp_statuses(),
        });
        let sockets: Vec<_> = self.sockets.keys().copied().collect();
        for socket in sockets {
            self.send_raw(socket, msg.clone());
        }
    }

    fn send_lsp(&mut self, socket: SocketId, server: u64, message: Value) {
        let msg = super::to_json(&EditorServerMessage::Lsp { server, message });
        self.send_raw(socket, msg);
    }

    /// Give a newly loaded buffer its servers, starting them as needed.
    pub(super) fn lsp_attach(&mut self, buffer: Uuid, target: config::Target) {
        let config = config::current();
        // `did_open` reads it.
        if let Some(b) = self.buffers.get_mut(&buffer) {
            b.language_id = Some(target.language_id);
        }
        let mut ids = Vec::new();
        for config::TargetServer {
            name,
            root,
            program,
        } in target.servers
        {
            let Some(mut server_config) = config.servers.get(&name).cloned() else {
                continue;
            };
            if let Some(program) = program {
                server_config.command = program.to_string_lossy().into_owned();
            }
            let key = (name.clone(), root.clone(), target.sandbox.clone());
            let id = match self.lsp.by_key.get(&key) {
                Some(id) => *id,
                // Until the exec; its tab reopens the file after it.
                None if self.lsp.sealed => continue,
                None => {
                    let id = self.lsp.handed.remove(&key).unwrap_or_else(|| {
                        self.lsp.next_id += 1;
                        self.lsp.next_id - 1
                    });
                    self.lsp.by_key.insert(key, id);
                    self.lsp.servers.insert(
                        id,
                        Server {
                            id,
                            name,
                            root,
                            generation: 0,
                            handle: None,
                            state: ServerState::Starting,
                            message: None,
                            init: None,
                            sync: Sync::default(),
                            buffers: HashSet::new(),
                            seen: HashMap::new(),
                            sockets: HashSet::new(),
                            waiting: Vec::new(),
                            pending: HashMap::new(),
                            next_request: 1,
                            heard: Instant::now(),
                            unresponsive: false,
                            diagnostics: BTreeMap::new(),
                            progress: BTreeMap::new(),
                            crashes: VecDeque::new(),
                            config: server_config,
                            sandbox: target.sandbox.clone(),
                            pull: false,
                            inter_file: false,
                            pulls: HashMap::new(),
                            next_pull: 0,
                            watchers: Vec::new(),
                            root_watch: None,
                            prompts: BTreeMap::new(),
                            next_prompt: 0,
                        },
                    );
                    self.start_server(id, &config.shell);
                    id
                }
            };
            let server = self.lsp.servers.get_mut(&id).expect("just inserted");
            server.buffers.insert(buffer);
            if server.ready() {
                self.did_open(id, buffer);
                self.schedule_pull(id, buffer);
            }
            ids.push(id);
        }
        if let Some(b) = self.buffers.get_mut(&buffer) {
            b.servers = ids;
        }
        self.send_lsp_statuses();
    }

    fn start_server(&mut self, id: u64, shell: &str) {
        let Some(server) = self.lsp.servers.get_mut(&id) else {
            return;
        };
        server.generation += 1;
        let generation = server.generation;
        server.state = ServerState::Starting;
        server.init = None;
        server.heard = Instant::now();
        server.unresponsive = false;
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(CHECK);
            tick.tick().await;
            loop {
                tick.tick().await;
                if !super::hub().lsp_check(id, generation) {
                    break;
                }
            }
        });
        let handle = process::spawn(
            server.name.clone(),
            server.root.clone(),
            server.config.clone(),
            shell.to_owned(),
            server.sandbox.clone(),
            move |message| super::hub().lsp_receive(id, generation, message),
            move |exit| super::hub().lsp_exited(id, generation, exit),
        );
        // No folder for home or above, so servers don't scan it.
        let (root, path) = if watch::too_broad(&server.root) {
            (Value::Null, Value::Null)
        } else {
            (
                json!(config::uri(&server.root)),
                json!(crate::fs_ops::client_path(&server.root)),
            )
        };
        let _ = handle.tx.send(json!({
            "jsonrpc": "2.0",
            "id": INITIALIZE,
            "method": "initialize",
            "params": {
                "processId": std::process::id(),
                "clientInfo": { "name": "btmux", "version": env!("CARGO_PKG_VERSION") },
                "rootUri": root,
                "rootPath": path,
                "workspaceFolders": workspace_folders(&server.root),
                "initializationOptions": toml_json(&server.config.initialization_options),
                "capabilities": client_capabilities(),
            },
        }));
        server.handle = Some(handle);
    }

    fn did_open(&mut self, server: u64, buffer: Uuid) {
        let (Some(server), Some(b)) =
            (self.lsp.servers.get_mut(&server), self.buffers.get(&buffer))
        else {
            return;
        };
        if !server.sync.open_close {
            return;
        }
        server.seen.insert(buffer, b.version);
        server.send(notification(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": config::uri(&b.path),
                "languageId": b.language_id.clone().unwrap_or_default(),
                "version": b.version,
                "text": b.rope.to_string(),
            } }),
        ));
    }

    /// Pull `buffer`'s diagnostics from a server that wants that, once
    /// changes settle.
    fn schedule_pull(&mut self, id: u64, buffer: Uuid) {
        let Some(server) = self.lsp.servers.get_mut(&id).filter(|s| s.pull) else {
            return;
        };
        server.next_pull += 1;
        let seq = server.next_pull;
        server.pulls.insert(buffer, seq);
        tokio::spawn(async move {
            tokio::time::sleep(PULL_DELAY).await;
            super::hub().lsp_pull(id, buffer, seq);
        });
    }

    fn pull_now(&mut self, id: u64, buffer: Uuid) {
        let Some(b) = self.buffers.get(&buffer) else {
            return;
        };
        let uri = config::uri(&b.path);
        let Some(server) = self.lsp.servers.get_mut(&id).filter(|s| s.ready()) else {
            return;
        };
        let params = json!({ "textDocument": { "uri": uri } });
        let version = server.version_of(buffer, b.version);
        server.request(
            Pending::Pull(uri, buffer, version),
            "textDocument/diagnostic",
            params,
        );
    }

    /// Take one source's diagnostics for `uri`; tabs get both sources'
    /// together, and tabs connecting later get them from the cache.
    fn publish(
        &mut self,
        id: u64,
        uri: &str,
        pulled: bool,
        items: Vec<Value>,
        version: Option<u64>,
    ) {
        let Some(server) = self.lsp.servers.get_mut(&id) else {
            return;
        };
        // Versions name an open buffer's text; a closed one's are gone.
        let open = server
            .buffers
            .iter()
            .filter_map(|b| self.buffers.get(b))
            .find(|b| config::uri(&b.path) == uri);
        let version = match open {
            Some(_) if pulled => version,
            // The server's version if it gives one, else the last it was
            // sent: a guess, wrong for a publish computed before that,
            // which the server's next publish corrects.
            Some(b) => version.or(server.version_of(b.id, b.version)),
            None => None,
        };
        let entry = server.diagnostics.entry(uri.to_owned()).or_default();
        if pulled {
            entry.pulled = (items, version);
        } else {
            entry.pushed = (items, version);
        }
        let params = entry.params(uri);
        if entry.items().next().is_none() {
            server.diagnostics.remove(uri);
        }
        let message = notification("textDocument/publishDiagnostics", params);
        let sockets: Vec<_> = server.sockets.iter().copied().collect();
        for socket in sockets {
            self.send_lsp(socket, id, message.clone());
        }
    }

    /// Tell a buffer's servers what changed.
    pub(super) fn lsp_changed(&mut self, buffer: Uuid, applied: &[Applied]) {
        let Some(b) = self.buffers.get(&buffer) else {
            return;
        };
        if applied.is_empty() {
            return;
        }
        let uri = config::uri(&b.path);
        let mut full = None;
        for id in &b.servers {
            let Some(server) = self.lsp.servers.get(id).filter(|s| s.ready()) else {
                continue;
            };
            if server.sync.change == Change::None {
                continue;
            }
            if server.sync.change == Change::Full {
                let text = full.get_or_insert_with(|| b.rope.to_string());
                server.send(notification(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": b.version },
                        "contentChanges": [{ "text": text }],
                    }),
                ));
                continue;
            }
            for change in applied {
                server.send(notification(
                    "textDocument/didChange",
                    json!({
                        "textDocument": { "uri": uri, "version": change.version },
                        "contentChanges": change.changes,
                    }),
                ));
            }
        }
        let servers = self
            .buffers
            .get(&buffer)
            .map(|b| b.servers.clone())
            .unwrap_or_default();
        for id in servers {
            // Other files' diagnostics may depend on this one: those tabs
            // follow, not every buffer renames or automation loaded.
            let others: Vec<Uuid> = match self.lsp.servers.get(&id) {
                // It never sees the change.
                Some(s) if s.sync.change == Change::None => continue,
                Some(s) if s.inter_file => s
                    .buffers
                    .iter()
                    .filter(|b| {
                        **b == buffer || self.subs.get(b).is_some_and(|tabs| !tabs.is_empty())
                    })
                    .copied()
                    .collect(),
                _ => vec![buffer],
            };
            for other in others {
                self.schedule_pull(id, other);
            }
        }
    }

    pub(super) fn lsp_saved(&mut self, buffer: Uuid) {
        let Some(b) = self.buffers.get(&buffer) else {
            return;
        };
        for id in &b.servers {
            let Some(server) = self.lsp.servers.get_mut(id).filter(|s| s.ready()) else {
                continue;
            };
            let Some(text) = server.sync.save else {
                continue;
            };
            let mut params = json!({ "textDocument": { "uri": config::uri(&b.path) } });
            if text {
                params["text"] = b.rope.to_string().into();
            }
            if server.seen.contains_key(&buffer) {
                let version = if text { b.version } else { b.saved_version };
                server.seen.insert(buffer, version);
            }
            server.send(notification("textDocument/didSave", params));
        }
    }

    /// The buffer is gone: close it, and stop servers left without buffers.
    pub(super) fn lsp_closed(&mut self, buffer: Uuid, path: &std::path::Path, servers: &[u64]) {
        for id in servers {
            let Some(server) = self.lsp.servers.get_mut(id) else {
                continue;
            };
            server.buffers.remove(&buffer);
            server.seen.remove(&buffer);
            // A reopened buffer's versions start over.
            if let Some(entry) = server.diagnostics.get_mut(&config::uri(path)) {
                entry.pushed.1 = None;
                entry.pulled.1 = None;
            }
            if server.ready() && server.sync.open_close {
                server.send(notification(
                    "textDocument/didClose",
                    json!({ "textDocument": { "uri": config::uri(path) } }),
                ));
            }
            if server.buffers.is_empty() {
                let (id, generation) = (server.id, server.generation);
                tokio::spawn(async move {
                    tokio::time::sleep(IDLE).await;
                    super::hub().lsp_idle(id, generation);
                });
            }
        }
    }

    pub(super) fn lsp_disconnected(&mut self, socket: SocketId) {
        for server in self.lsp.servers.values_mut() {
            let had = server.sockets.remove(&socket);
            server.waiting.retain(|(s, _)| *s != socket);
            server
                .pending
                .retain(|_, r| !matches!(r.pending, Pending::Tab(s, _) if s == socket));
            // Nobody is left to answer.
            if had && server.sockets.is_empty() {
                for (prompt, _) in std::mem::take(&mut server.prompts).into_values() {
                    server.send(match prompt {
                        Prompt::Message(rid, _) => response(rid, Value::Null),
                        Prompt::Edit(rid, ..) => not_applied(rid, NO_TAB),
                    });
                }
            }
        }
    }

    /// Ask the ready servers whose root holds a changed file, and that
    /// registered for them, about `changes` (`will…Files`): their answers.
    pub(super) fn lsp_will_change(
        &mut self,
        kind: file_events::Kind,
        changes: &[file_events::FileChange],
    ) -> Vec<(u64, tokio::sync::oneshot::Receiver<Value>)> {
        let mut answers = Vec::new();
        for server in self.lsp.servers.values_mut() {
            let Some(params) = interested(server, kind, true, changes) else {
                continue;
            };
            let (tx, rx) = tokio::sync::oneshot::channel();
            server.request(Pending::Btmux(tx), &kind.method(true), params);
            answers.push((server.id, rx));
        }
        answers
    }

    /// Tell those servers `changes` happened (`did…Files`).
    pub(super) fn lsp_did_change(
        &self,
        kind: file_events::Kind,
        changes: &[file_events::FileChange],
    ) {
        for server in self.lsp.servers.values() {
            if let Some(params) = interested(server, kind, false, changes) {
                server.send(notification(&kind.method(false), params));
            }
        }
    }

    /// The Multipass instance server `id` runs in, if it is still running.
    pub(super) fn lsp_sandbox(&self, id: u64) -> Option<Option<String>> {
        self.lsp.servers.get(&id).map(|s| s.sandbox.clone())
    }

    /// Tell tabs that prompts no longer need an answer.
    fn prompts_done(&mut self, id: u64, tokens: &[u64]) {
        let Some(server) = self.lsp.servers.get(&id) else {
            return;
        };
        let sockets: Vec<_> = server.sockets.iter().copied().collect();
        for token in tokens {
            let msg = super::to_json(&EditorServerMessage::LspPromptDone {
                server: id,
                token: *token,
            });
            for socket in &sockets {
                self.send_raw(*socket, msg.clone());
            }
        }
    }

    /// A message from a tab's client to `server`. `version` is the version of
    /// `buffer` its positions refer to.
    pub(super) fn lsp_from_tab(
        &mut self,
        socket: SocketId,
        id: u64,
        mut message: Value,
        buffer: Option<Uuid>,
        version: Option<u64>,
    ) {
        let method = message["method"].as_str().map(str::to_owned);
        let request_id = message.get("id").cloned();
        let Some(server) = self.lsp.servers.get_mut(&id) else {
            if let Some(rid) = request_id {
                self.send_lsp(socket, id, error(rid, REQUEST_FAILED, "No such server"));
            }
            return;
        };
        match (method.as_deref(), request_id) {
            (Some("initialize"), Some(rid)) => {
                // Prompts still waiting reach tabs attaching after them.
                if server.sockets.insert(socket) {
                    let prompts: Vec<_> = server.prompts.values().map(|(_, m)| m.clone()).collect();
                    for msg in prompts {
                        self.send_raw(socket, msg);
                    }
                }
                let Some(server) = self.lsp.servers.get_mut(&id) else {
                    return;
                };
                match (&server.state, &server.init) {
                    (ServerState::Ready, Some(init)) => {
                        let reply = response(rid, init.clone());
                        let diagnostics: Vec<_> = server
                            .diagnostics
                            .iter()
                            .map(|(uri, d)| d.params(uri))
                            .collect();
                        self.send_lsp(socket, id, reply);
                        for params in diagnostics {
                            self.send_lsp(
                                socket,
                                id,
                                notification("textDocument/publishDiagnostics", params),
                            );
                        }
                    }
                    (ServerState::Failed, _) => {
                        let message = server.message.clone().unwrap_or_default();
                        self.send_lsp(socket, id, error(rid, REQUEST_FAILED, &message));
                    }
                    _ => server.waiting.push((socket, rid)),
                }
            }
            (Some("shutdown"), Some(rid)) => self.send_lsp(socket, id, response(rid, Value::Null)),
            // btmux syncs documents itself.
            (
                Some(
                    "initialized"
                    | "exit"
                    | "textDocument/didOpen"
                    | "textDocument/didChange"
                    | "textDocument/didClose"
                    | "textDocument/didSave"
                    | "textDocument/willSave",
                ),
                None,
            ) => {}
            (Some("$/cancelRequest"), None) => {
                let cancelled = &message["params"]["id"];
                let found = server
                    .pending
                    .iter_mut()
                    .find_map(|(sid, r)| match &r.pending {
                        Pending::Tab(s, rid) if *s == socket && rid == cancelled => {
                            r.canceled = true;
                            Some(*sid)
                        }
                        _ => None,
                    });
                if let Some(sid) = found {
                    server.send(notification("$/cancelRequest", json!({ "id": sid })));
                }
            }
            (Some(_), Some(rid)) => {
                if !server.ready() {
                    let reply = error(rid, SERVER_NOT_INITIALIZED, "The server is starting");
                    self.send_lsp(socket, id, reply);
                    return;
                }
                let current = buffer.and_then(|b| self.buffers.get(&b)).map(|b| b.version);
                if version.is_some() && current != version {
                    let reply = error(rid, CONTENT_MODIFIED, "The document changed");
                    self.send_lsp(socket, id, reply);
                    return;
                }
                let server = self.lsp.servers.get_mut(&id).expect("checked");
                let method = method.as_deref().unwrap_or_default();
                let params = message["params"].take();
                server.request(Pending::Tab(socket, rid), method, params);
            }
            (Some(_), None) => server.send(message),
            // Answers to requests btmux handles itself never reach tabs.
            (None, _) => {}
        }
    }
}

enum Answer {
    Reply(Value),
    /// `workspace/applyEdit`, answered once files load.
    ApplyEdit,
    /// Answered later (a prompt), or not at all (the server is gone).
    Later,
}

impl super::Hub {
    /// The language servers' diagnostics for open files (under `under`, if
    /// given), for automation.
    pub fn diagnostics(&self, under: Option<&std::path::Path>) -> Vec<Value> {
        let inner = self.inner.lock().unwrap();
        let mut out = Vec::new();
        for server in inner.lsp.servers.values() {
            for (uri, diagnostics) in &server.diagnostics {
                let Some(path) = config::path(uri) else {
                    continue;
                };
                if under.is_some_and(|under| !path.starts_with(under)) {
                    continue;
                }
                for d in diagnostics.items() {
                    let severity = match d["severity"].as_u64() {
                        Some(1) => "error",
                        Some(2) => "warning",
                        Some(3) => "info",
                        _ => "hint",
                    };
                    out.push(json!({
                        "path": crate::fs_ops::client_path(&path),
                        // 1-based, as editors show them.
                        "line": d["range"]["start"]["line"].as_u64().map(|l| l + 1),
                        "column": d["range"]["start"]["character"].as_u64().map(|c| c + 1),
                        "severity": severity,
                        "message": d["message"],
                        "source": d.get("source").cloned().unwrap_or_else(|| server.name.clone().into()),
                    }));
                }
            }
        }
        out
    }

    fn lsp_pull(&self, id: u64, buffer: Uuid, seq: u64) {
        let mut inner = self.inner.lock().unwrap();
        let current = inner
            .lsp
            .servers
            .get_mut(&id)
            .and_then(|s| s.pulls.get(&buffer).copied());
        if current != Some(seq) {
            return;
        }
        if let Some(server) = inner.lsp.servers.get_mut(&id) {
            server.pulls.remove(&buffer);
        }
        inner.pull_now(id, buffer);
    }

    /// A tab answered a prompt; the first answer wins.
    pub(super) fn lsp_prompt_answer(&'static self, id: u64, token: u64, action: Option<usize>) {
        let mut inner = self.inner.lock().unwrap();
        let Some(server) = inner.lsp.servers.get_mut(&id) else {
            return;
        };
        let Some((prompt, _)) = server.prompts.remove(&token) else {
            return;
        };
        let apply = match prompt {
            Prompt::Message(rid, mut items) => {
                let result = match action {
                    Some(i) if i < items.len() => items.swap_remove(i),
                    _ => Value::Null,
                };
                server.send(response(rid, result));
                None
            }
            Prompt::Edit(rid, mut edit, skip) => match action {
                Some(1) => Some((rid, edit)),
                Some(0) if skip => {
                    annotations::skip_confirmations(&mut edit);
                    Some((rid, edit))
                }
                _ => {
                    server.send(not_applied(rid, "Declined"));
                    None
                }
            },
        };
        inner.prompts_done(id, &[token]);
        drop(inner);
        if let Some((rid, edit)) = apply {
            self.lsp_apply_edit(id, rid, edit);
        }
    }

    /// Apply a server's `workspace/applyEdit`, loading files first.
    fn lsp_apply_edit(&'static self, id: u64, rid: Value, edit: Value) {
        tokio::spawn(async move {
            let reply = match self.apply_edit(edit, None, Some(id)).await {
                Ok(()) => response(rid, json!({ "applied": true })),
                Err(e) => not_applied(rid, &e),
            };
            let inner = self.inner.lock().unwrap();
            if let Some(server) = inner.lsp.servers.get(&id) {
                server.send(reply);
            }
        });
    }

    fn lsp_files_changed(&self, id: u64, generation: u32, changes: Vec<(PathBuf, u8)>) {
        let inner = self.inner.lock().unwrap();
        let Some(server) = inner.lsp.servers.get(&id) else {
            return;
        };
        if server.generation != generation || !server.ready() {
            return;
        }
        let watchers: Vec<_> = server.watchers.iter().flat_map(|(_, w)| w).collect();
        if let Some(params) = watch::changes(&watchers, &changes) {
            server.send(notification("workspace/didChangeWatchedFiles", params));
        }
    }

    fn lsp_receive(&'static self, id: u64, generation: u32, message: Value) {
        let mut inner = self.inner.lock().unwrap();
        let Some(server) = inner.lsp.servers.get_mut(&id) else {
            return;
        };
        // A stopped process's messages, already on their way, are ignored.
        if server.generation != generation || server.handle.is_none() {
            return;
        }
        server.heard = Instant::now();
        if std::mem::take(&mut server.unresponsive) {
            inner.send_lsp_statuses();
        }
        let method = message["method"].as_str().map(str::to_owned);
        match (method, message.get("id").cloned()) {
            (None, Some(rid)) => {
                let Some(sid) = rid.as_i64() else { return };
                if sid == INITIALIZE {
                    inner.lsp_initialized(id, message);
                    return;
                }
                let Some(server) = inner.lsp.servers.get_mut(&id) else {
                    return;
                };
                match server.pending.remove(&sid).map(|r| r.pending) {
                    Some(Pending::Tab(socket, tab_id)) => {
                        let mut reply = message;
                        reply["id"] = tab_id;
                        inner.send_lsp(socket, id, reply);
                    }
                    Some(Pending::Pull(uri, buffer, version)) => {
                        // Not if the buffer closed meanwhile: a reopened one's
                        // versions start over.
                        let version = version.filter(|_| inner.buffers.contains_key(&buffer));
                        let result = &message["result"];
                        if result["kind"] == "full" {
                            let items = result["items"].clone();
                            let items = items.as_array().cloned().unwrap_or_default();
                            inner.publish(id, &uri, true, items, version);
                        }
                    }
                    Some(Pending::Btmux(tx)) => {
                        let _ = tx.send(message);
                    }
                    None => {}
                }
            }
            (Some(method), Some(rid)) => {
                let answer = inner.answer_server(id, &method, rid.clone(), &message["params"]);
                match answer {
                    Answer::Reply(reply) => {
                        if let Some(server) = inner.lsp.servers.get(&id) {
                            server.send(reply);
                        }
                    }
                    Answer::Later => {}
                    Answer::ApplyEdit => {
                        drop(inner);
                        self.lsp_apply_edit(id, rid, message["params"]["edit"].clone());
                    }
                }
            }
            (Some(method), None) => inner.server_notification(id, &method, message),
            (None, None) => {}
        }
    }

    fn lsp_exited(&'static self, id: u64, generation: u32, exit: process::Exit) {
        let mut inner = self.inner.lock().unwrap();
        let Some(server) = inner.lsp.servers.get_mut(&id) else {
            return;
        };
        // Stopped after a failed `initialize`: not a crash.
        if server.generation != generation || server.handle.is_none() {
            return;
        }
        server.handle = None;
        server.progress.clear();
        server.unresponsive = false;
        // The process's registrations and prompts went with it; a restarted
        // one registers again, under its own generation.
        server.watchers.clear();
        server.root_watch = None;
        let prompts: Vec<u64> = std::mem::take(&mut server.prompts).into_keys().collect();
        let now = Instant::now();
        server.crashes.push_back(now);
        while server
            .crashes
            .front()
            .is_some_and(|t| now.duration_since(*t) > Duration::from_secs(60))
        {
            server.crashes.pop_front();
        }
        let pending: Vec<_> = server.pending.drain().collect();
        let waiting = std::mem::take(&mut server.waiting);
        let restart = exit.started && server.crashes.len() < MAX_CRASHES;
        server.message = Some(exit.message.clone());
        server.state = if restart {
            ServerState::Starting
        } else {
            ServerState::Failed
        };
        for (_, r) in pending {
            if let Pending::Tab(socket, rid) = r.pending {
                inner.send_lsp(socket, id, error(rid, REQUEST_FAILED, &exit.message));
            }
        }
        for (socket, rid) in waiting {
            inner.send_lsp(socket, id, error(rid, REQUEST_FAILED, &exit.message));
        }
        inner.prompts_done(id, &prompts);
        if restart {
            let shell = config::current().shell.clone();
            inner.start_server(id, &shell);
        }
        inner.send_lsp_statuses();
    }

    /// Fail a server that went silent while starting, and mark one not
    /// responding while a request is overdue with nothing sent since it was.
    /// False once that process is gone.
    fn lsp_check(&self, id: u64, generation: u32) -> bool {
        let mut inner = self.inner.lock().unwrap();
        let Some(server) = inner.lsp.servers.get_mut(&id) else {
            return false;
        };
        if server.generation != generation || server.handle.is_none() {
            return false;
        }
        let Some(timeout) = server.timeout() else {
            return true;
        };
        match server.state {
            // Progress or log messages while starting show it's alive.
            ServerState::Starting if server.heard.elapsed() >= timeout => {
                let message = format!(
                    "{} didn't start within {} s",
                    server.name,
                    timeout.as_secs()
                );
                tracing::info!(target: process::LOG_TARGET, "{message}");
                server.state = ServerState::Failed;
                // Stopped, so its exit isn't taken for a crash.
                if let Some(handle) = server.handle.take() {
                    drop(handle.stop);
                }
                let waiting = std::mem::take(&mut server.waiting);
                server.message = Some(message.clone());
                for (socket, rid) in waiting {
                    inner.send_lsp(socket, id, error(rid, REQUEST_FAILED, &message));
                }
                inner.send_lsp_statuses();
                false
            }
            ServerState::Ready => {
                // Anything it sent since a request shows it's alive.
                let heard = server.heard;
                let unresponsive = server
                    .pending
                    .values()
                    .any(|r| !r.canceled && heard < r.sent && r.sent.elapsed() >= timeout);
                if unresponsive != server.unresponsive {
                    server.unresponsive = unresponsive;
                    if unresponsive {
                        tracing::info!(
                            target: process::LOG_TARGET,
                            "{}: not responding for {} s",
                            server.name,
                            timeout.as_secs()
                        );
                    }
                    inner.send_lsp_statuses();
                }
                true
            }
            _ => true,
        }
    }

    /// Stop a server that still has no buffers.
    fn lsp_idle(&self, id: u64, generation: u32) {
        let mut inner = self.inner.lock().unwrap();
        let Some(server) = inner.lsp.servers.get(&id) else {
            return;
        };
        if !server.buffers.is_empty() || server.generation != generation {
            return;
        }
        let server = inner.lsp.servers.remove(&id).expect("checked");
        inner.lsp.by_key.remove(&(
            server.name.clone(),
            server.root.clone(),
            server.sandbox.clone(),
        ));
        if let Some(handle) = server.handle {
            let _ = handle
                .tx
                .send(json!({ "jsonrpc": "2.0", "id": -1, "method": "shutdown" }));
            let _ = handle.tx.send(notification("exit", Value::Null));
            drop(handle.stop);
        }
        inner.send_lsp_statuses();
    }
}

impl Inner {
    fn lsp_initialized(&mut self, id: u64, message: Value) {
        let Some(server) = self.lsp.servers.get_mut(&id) else {
            return;
        };
        if server.state != ServerState::Starting {
            return;
        }
        if let Some(e) = message.get("error") {
            server.state = ServerState::Failed;
            server.message = Some(format!(
                "{} failed to start: {}",
                server.name,
                e["message"].as_str().unwrap_or("unknown error")
            ));
            if let Some(handle) = server.handle.take() {
                drop(handle.stop);
            }
            self.send_lsp_statuses();
            return;
        }
        let result = message["result"].clone();
        server.sync = Sync::parse(&result["capabilities"]["textDocumentSync"]);
        let provider = &result["capabilities"]["diagnosticProvider"];
        server.pull = !provider.is_null();
        server.inter_file = provider["interFileDependencies"] == true;
        server.state = ServerState::Ready;
        server.message = None;
        server.init = Some(result.clone());
        server.send(notification("initialized", json!({})));
        let settings = toml_json(&server.config.config);
        if !settings.is_null() {
            server.send(notification(
                "workspace/didChangeConfiguration",
                json!({ "settings": settings }),
            ));
        }
        let buffers: Vec<_> = server.buffers.iter().copied().collect();
        let waiting = std::mem::take(&mut server.waiting);
        for buffer in buffers {
            self.did_open(id, buffer);
            self.schedule_pull(id, buffer);
        }
        for (socket, rid) in waiting {
            self.send_lsp(socket, id, response(rid, result.clone()));
        }
        self.send_lsp_statuses();
    }

    /// Answer a request the server makes of its client.
    fn answer_server(&mut self, id: u64, method: &str, rid: Value, params: &Value) -> Answer {
        let Some(server) = self.lsp.servers.get_mut(&id) else {
            return Answer::Later;
        };
        Answer::Reply(match method {
            "workspace/applyEdit" => {
                let edit = &params["edit"];
                let labels = annotations::confirmations(edit);
                if labels.is_empty() {
                    return Answer::ApplyEdit;
                }
                if server.sockets.is_empty() {
                    not_applied(rid, NO_TAB)
                } else {
                    // The safe choice first, so Enter doesn't apply what needs confirming.
                    let mut rest = edit.clone();
                    let skip = annotations::skip_confirmations(&mut rest);
                    let first = if skip { SKIP_CONFIRMATIONS } else { CANCEL };
                    let actions = vec![first.to_owned(), APPLY_ALL.to_owned()];
                    let what = match params["label"].as_str() {
                        Some(label) => format!("{}: {label} includes", server.name),
                        None => format!("{} wants to make", server.name),
                    };
                    let message = format!(
                        "{what} changes that need confirmation: {}",
                        labels.join(", ")
                    );
                    self.prompt(
                        id,
                        Prompt::Edit(rid, edit.clone(), skip),
                        2,
                        message,
                        actions,
                    );
                    return Answer::Later;
                }
            }
            "workspace/configuration" => {
                let settings = toml_json(&server.config.config);
                let items = params["items"].as_array().cloned().unwrap_or_default();
                let values: Vec<_> = items
                    .iter()
                    .map(|item| setting(&settings, item["section"].as_str()))
                    .collect();
                response(rid, Value::Array(values))
            }
            "workspace/workspaceFolders" => response(rid, workspace_folders(&server.root)),
            "client/registerCapability" => {
                for registration in params["registrations"].as_array().into_iter().flatten() {
                    if registration["method"] != "workspace/didChangeWatchedFiles" {
                        continue;
                    }
                    let watchers = registration["registerOptions"]["watchers"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(watch::FileWatcher::parse)
                        .collect();
                    let rid = registration["id"].as_str().unwrap_or_default().to_owned();
                    server.watchers.push((rid, watchers));
                }
                if !server.watchers.is_empty() && server.root_watch.is_none() {
                    let generation = server.generation;
                    server.root_watch = watch::RootWatch::start(&server.root, move |changes| {
                        super::hub().lsp_files_changed(id, generation, changes)
                    });
                }
                response(rid, Value::Null)
            }
            "client/unregisterCapability" => {
                // The spec's spelling.
                for gone in params["unregisterations"].as_array().into_iter().flatten() {
                    let gone = gone["id"].as_str().unwrap_or_default();
                    server.watchers.retain(|(rid, _)| rid != gone);
                }
                if server.watchers.is_empty() {
                    server.root_watch = None;
                }
                response(rid, Value::Null)
            }
            "window/showMessageRequest" => {
                if server.sockets.is_empty() {
                    response(rid, Value::Null)
                } else {
                    let level = params["type"].as_u64().unwrap_or(3) as u8;
                    let message = params["message"].as_str().unwrap_or_default().to_owned();
                    let items: Vec<Value> = params["actions"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter(|a| a["title"].is_string())
                        .cloned()
                        .collect();
                    let actions = items
                        .iter()
                        .filter_map(|a| a["title"].as_str().map(str::to_owned))
                        .collect();
                    self.prompt(id, Prompt::Message(rid, items), level, message, actions);
                    return Answer::Later;
                }
            }
            "window/showDocument" => {
                let shown = !server.sockets.is_empty();
                let msg = super::to_json(&EditorServerMessage::LspShowDocument {
                    uri: params["uri"].as_str().unwrap_or_default().to_owned(),
                    external: params["external"].as_bool().unwrap_or(false),
                    selection: params.get("selection").cloned(),
                });
                let sockets: Vec<_> = server.sockets.iter().copied().collect();
                for socket in sockets {
                    self.send_raw(socket, msg.clone());
                }
                response(rid, json!({ "success": shown }))
            }
            "workspace/diagnostic/refresh" => {
                let buffers: Vec<_> = server.buffers.iter().copied().collect();
                for buffer in buffers {
                    self.schedule_pull(id, buffer);
                }
                response(rid, Value::Null)
            }
            "workspace/semanticTokens/refresh"
            | "workspace/inlayHint/refresh"
            | "workspace/codeLens/refresh"
            | "workspace/foldingRange/refresh" => {
                // Tabs ask again.
                let refresh = notification("$/btmux/refresh", json!({ "method": method }));
                let sockets: Vec<_> = server.sockets.iter().copied().collect();
                for socket in sockets {
                    self.send_lsp(socket, id, refresh.clone());
                }
                response(rid, Value::Null)
            }
            "window/workDoneProgress/create" => response(rid, Value::Null),
            _ => error(rid, METHOD_NOT_FOUND, "Not supported by btmux"),
        })
    }

    /// Ask every tab of server `id`; the first focused one shows it.
    fn prompt(
        &mut self,
        id: u64,
        prompt: Prompt,
        level: u8,
        message: String,
        actions: Vec<String>,
    ) {
        let Some(server) = self.lsp.servers.get_mut(&id) else {
            return;
        };
        let token = server.next_prompt;
        server.next_prompt += 1;
        let msg = super::to_json(&EditorServerMessage::LspPrompt {
            server: id,
            token,
            level,
            message,
            actions,
        });
        server.prompts.insert(token, (prompt, msg.clone()));
        let sockets: Vec<_> = server.sockets.iter().copied().collect();
        for socket in sockets {
            self.send_raw(socket, msg.clone());
        }
    }

    fn server_notification(&mut self, id: u64, method: &str, message: Value) {
        let Some(server) = self.lsp.servers.get_mut(&id) else {
            return;
        };
        match method {
            "textDocument/publishDiagnostics" => {
                let params = &message["params"];
                if let Some(uri) = params["uri"].as_str() {
                    let items = params["diagnostics"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    self.publish(id, uri, false, items, params["version"].as_u64());
                }
                return;
            }
            // The server withdrew a prompt.
            "$/cancelRequest" => {
                let canceled = &message["params"]["id"];
                let token = server.prompts.iter().find_map(|(token, (prompt, _))| {
                    let (Prompt::Message(rid, _) | Prompt::Edit(rid, ..)) = prompt;
                    (rid == canceled).then_some(*token)
                });
                if let Some(token) = token {
                    server.prompts.remove(&token);
                    server.send(error(canceled.clone(), REQUEST_CANCELED, "Canceled"));
                    self.prompts_done(id, &[token]);
                }
                return;
            }
            "$/progress" => {
                let params = &message["params"];
                let token = params["token"].to_string();
                let value = &params["value"];
                match value["kind"].as_str() {
                    Some("end") => {
                        server.progress.remove(&token);
                    }
                    Some(kind @ ("begin" | "report")) => {
                        if kind == "begin" {
                            server.progress.remove(&token);
                        }
                        let entry = server.progress.entry(token.clone()).or_insert(LspProgress {
                            token,
                            title: String::new(),
                            message: None,
                            percent: None,
                        });
                        update_progress(entry, value);
                    }
                    _ => {}
                }
                self.send_lsp_statuses();
                return;
            }
            "window/showMessage" | "window/logMessage" | "telemetry/event" => {}
            _ => {}
        }
        let server = self.lsp.servers.get(&id).expect("checked");
        let sockets: Vec<_> = server.sockets.iter().copied().collect();
        for socket in sockets {
            self.send_lsp(socket, id, message.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_carry_their_sources_versions() {
        let d = Diagnostics {
            pushed: (
                vec![json!({ "message": "a" }), json!({ "message": "b" })],
                Some(3),
            ),
            pulled: (vec![json!({ "message": "c" })], None),
        };
        let params = d.params("file:///x");
        assert_eq!(params["diagnostics"].as_array().unwrap().len(), 3);
        assert_eq!(params["versions"], json!([3, 3, null]));
    }

    #[test]
    fn sync_follows_capabilities() {
        let sync = |v: Value| Sync::parse(&v);
        // nil: no `save`, so no `didSave`.
        assert_eq!(
            sync(json!({ "openClose": true, "change": 2 })),
            Sync {
                open_close: true,
                change: Change::Incremental,
                save: None
            }
        );
        assert_eq!(
            sync(json!({ "openClose": true, "change": 1, "save": true })),
            Sync {
                open_close: true,
                change: Change::Full,
                save: Some(false)
            }
        );
        assert_eq!(
            sync(json!({ "save": { "includeText": true } })).save,
            Some(true)
        );
        assert_eq!(sync(json!({ "save": {} })).save, Some(false));
        assert_eq!(sync(json!({ "save": false })).save, None);
        assert_eq!(
            sync(json!(1)),
            Sync {
                open_close: true,
                change: Change::Full,
                save: Some(false)
            }
        );
        assert_eq!(sync(json!(0)), Sync::default());
        assert_eq!(sync(Value::Null), Sync::default());
        // Changes go only to opened documents.
        assert_eq!(sync(json!({ "change": 2 })), Sync::default());
        assert_eq!(
            sync(json!({ "openClose": false, "change": 1 })),
            Sync::default()
        );
        assert_eq!(sync(json!(2)).save, Some(false));
        // An unknown kind syncs nothing.
        assert_eq!(sync(json!(3)), Sync::default());
    }

    #[test]
    fn no_workspace_folder_at_home_or_above() {
        let home = dirs::home_dir().unwrap();
        assert!(workspace_folders(&home).is_null());
        assert!(workspace_folders(std::path::Path::new("/")).is_null());
        let project = home.join("project");
        assert_eq!(workspace_folders(&project)[0]["name"], "project");
    }

    #[test]
    fn settings_by_section() {
        let settings = json!({ "rust-analyzer": { "check": { "command": "clippy" } } });
        assert_eq!(
            setting(&settings, Some("rust-analyzer.check")),
            json!({ "command": "clippy" })
        );
        assert_eq!(setting(&settings, Some("nope")), Value::Null);
        assert_eq!(setting(&settings, None), settings);
    }

    #[test]
    fn progress_updates() {
        let mut progress = LspProgress {
            token: "1".into(),
            title: String::new(),
            message: None,
            percent: None,
        };
        update_progress(
            &mut progress,
            &json!({ "kind": "begin", "title": "Indexing", "message": "0/10", "percentage": 0 }),
        );
        update_progress(
            &mut progress,
            &json!({ "kind": "report", "percentage": 130 }),
        );
        assert_eq!(progress.title, "Indexing");
        assert_eq!(progress.message.as_deref(), Some("0/10"));
        assert_eq!(progress.percent, Some(100));
        update_progress(&mut progress, &json!({ "kind": "report", "message": "" }));
        assert_eq!(progress.message, None);
    }
}
