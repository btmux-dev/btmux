//! Subscription limits, read from the agent CLIs without sending a prompt.
//!
//! Each read starts the CLI, so it does its own auth and btmux never touches a
//! credential. `GET /api/agent-limits` reads at most once per `CACHE_FOR`,
//! waiting up to `REFRESH_WAIT` for a refresh, and only tabs showing the limits ask.

use std::ffi::{OsStr, OsString};
use std::io::ErrorKind;
use std::path::Path;
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::{extract::State, routing::get, Json, Router};
use serde::Serialize;
use serde_json::{json, Value};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::Mutex;

use crate::agent_launch::{self, Agent};
use crate::AppState;

const CACHE_FOR: Duration = Duration::from_secs(50);
/// A failed read keeps the last limits this long, so a network blip doesn't hide them.
const KEEP_AFTER_FAILURE: Duration = Duration::from_secs(600);
/// How long a request waits for refreshes it started, so fast CLIs answer fresh.
const REFRESH_WAIT: Duration = Duration::from_secs(3);
pub(crate) const READ_TIMEOUT: Duration = Duration::from_secs(15);
const EXIT_TIMEOUT: Duration = Duration::from_secs(2);
const SHELL_PATH_TIMEOUT: Duration = Duration::from_secs(10);
/// How often to ask the pane shell again while a CLI is on no known `PATH`.
const SHELL_PATH_RETRY: Duration = Duration::from_secs(600);
/// Shell startup can print anything, even on the line of an unterminated escape.
#[cfg(unix)]
const SHELL_PATH_MARKER: &str = "__btmux_path__";
/// Codex and Antigravity don't grade their windows; Claude's come graded.
const WARNING_PERCENT: f64 = 80.0;
const CODEX_DEFAULT_LIMIT: &str = "codex";
/// JSON-RPC invalid request: Codex's answer without a ChatGPT login.
const CODEX_NOT_SUBSCRIBED: i64 = -32600;

/// `--safe-mode` skips hooks, MCP servers, and plugins, keeping the login.
/// `--bare` wouldn't: it never reads OAuth credentials.
pub(crate) const CLAUDE_ARGS: &[&str] = &[
    "-p",
    "--safe-mode",
    "--no-session-persistence",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--verbose",
];
pub(crate) const CODEX_ARGS: &[&str] = &["app-server"];
/// Answered locally, without a model turn.
const AGY_ARGS: &[&str] = &["-p", "/usage", "--output-format", "json"];
pub(crate) const AGY_PROGRAM: &str = "agy";
/// agy's exit status when there is no account quota, as with an API key.
const AGY_NO_QUOTA: i32 = 2;
/// Asks Grok's background service, without a model turn.
const GROK_ARGS: &[&str] = &["usage", "--json"];

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub enum LimitSeverity {
    Normal,
    Warning,
    Critical,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct AgentLimit {
    pub label: String,
    pub percent: f64,
    /// Unix seconds.
    pub resets_at: Option<f64>,
    pub severity: LimitSeverity,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct AgentLimits {
    pub agent: String,
    /// As the CLI reports it, e.g. `max` or `prolite`.
    pub plan: Option<String>,
    /// Unix seconds of the last successful read.
    pub updated_at: f64,
    pub limits: Vec<AgentLimit>,
    /// A read was due or under way when the reply was sent, so a poll soon may get newer limits.
    pub refreshing: bool,
}

/// `Ok(None)` means no limits apply, such as with an API key or no login.
type Read = Result<Option<AgentLimits>, String>;

#[derive(Default)]
struct Slot {
    limits: Option<AgentLimits>,
    read_at: Option<Instant>,
    /// When the last read, successful or not, ended.
    fetched_at: Option<Instant>,
    /// Logged once per change, as tabs poll every minute.
    error: Option<String>,
}

impl Slot {
    fn due(&self, now: Instant) -> bool {
        self.fetched_at
            .is_none_or(|at| now.duration_since(at) >= CACHE_FOR)
    }

    fn update(&mut self, read: Read, now: Instant) {
        self.fetched_at = Some(now);
        match read {
            Ok(limits) => {
                self.limits = limits;
                self.read_at = Some(now);
                self.error = None;
            }
            Err(error) => {
                if self.error.as_ref() != Some(&error) {
                    tracing::warn!("agent limits: {error}");
                    self.error = Some(error);
                }
                if self
                    .read_at
                    .is_none_or(|at| now.duration_since(at) >= KEEP_AFTER_FAILURE)
                {
                    self.limits = None;
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Source {
    Claude,
    Codex,
    Agy,
    Grok,
}

const SOURCES: [Source; 4] = [Source::Claude, Source::Codex, Source::Agy, Source::Grok];

impl Source {
    async fn read(self, path: Option<OsString>) -> Read {
        match self {
            Source::Claude => read_claude(path).await,
            Source::Codex => read_codex(path).await,
            Source::Agy => read_agy(path).await,
            Source::Grok => read_grok(path).await,
        }
    }
}

/// One agent's limits, refreshed on its own, so a slow CLI holds up no other.
#[derive(Default)]
struct Reader {
    slot: std::sync::Mutex<Slot>,
    /// Held across a read, so concurrent tabs share it.
    reading: Mutex<()>,
}

impl Reader {
    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Concurrent requests share one read: those behind it find it done.
    async fn refresh(&self, read: impl std::future::Future<Output = Read>) {
        let _reading = self.reading.lock().await;
        if !self.slot().due(Instant::now()) {
            return;
        }
        let read = read.await;
        self.slot().update(read, Instant::now());
    }
}

static READERS: LazyLock<[Reader; 4]> = LazyLock::new(Default::default);
/// Shared with the Health tab, so it finds the CLIs where limits run them.
static SHELL_PATH: LazyLock<Mutex<ShellPath>> = LazyLock::new(Mutex::default);

pub fn routes() -> Router<AppState> {
    Router::new().route("/api/agent-limits", get(limits))
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/agent-limits",
    tag = "Agents",
    operation_id = "agent-limits",
    summary = "Subscription limits",
    description = "How much of each subscription limit Claude Code, Codex, Antigravity, and Grok Build accounts on the server have used, and when each resets. Agents using an API key, or not logged in, aren't listed.",
    responses(
        (status = 200, description = "Each logged-in agent's limits", body = Vec<AgentLimits>),
    ),
))]
pub(crate) async fn limits(State(state): State<AppState>) -> Json<Vec<AgentLimits>> {
    let readers: &'static [Reader; 4] = &READERS;
    if readers
        .iter()
        .any(|reader| reader.slot().due(Instant::now()))
    {
        let shell = state.read().await.shell().to_owned();
        let paths = async move { agent_paths(&shell).await };
        refresh_due(readers, REFRESH_WAIT, paths, |i, paths| {
            SOURCES[i].read(paths[i].clone())
        })
        .await;
    }
    Json(reply(readers, Instant::now()))
}

/// The limits each reader has, marked `refreshing` while a read is due or under way.
fn reply(readers: &[Reader], now: Instant) -> Vec<AgentLimits> {
    readers
        .iter()
        .filter_map(|reader| {
            let slot = reader.slot();
            let mut limits = slot.limits.clone()?;
            limits.refreshing = slot.due(now);
            Some(limits)
        })
        .collect()
}

/// Refreshes the readers that are due, in the background. A first read is
/// waited for; later ones, and finding the CLIs for them, get `wait`, then go
/// on behind the last limits.
async fn refresh_due<P, F, Fut>(
    readers: &'static [Reader],
    wait: Duration,
    paths: impl std::future::Future<Output = P> + Send + 'static,
    read: F,
) where
    P: Send + 'static,
    F: Fn(usize, &P) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Read> + Send + 'static,
{
    let deadline = tokio::time::Instant::now() + wait;
    let now = Instant::now();
    let mut due = Vec::new();
    let mut first = Vec::new();
    for (i, reader) in readers.iter().enumerate() {
        let slot = reader.slot();
        if slot.due(now) {
            due.push(i);
            if slot.fetched_at.is_none() {
                first.push(i);
            }
        }
    }
    if due.is_empty() {
        return;
    }
    let (send, started) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let paths = paths.await;
        let refreshes: Vec<_> = due
            .into_iter()
            .map(|i| (i, tokio::spawn(readers[i].refresh(read(i, &paths)))))
            .collect();
        let _ = send.send(refreshes);
    });
    let waiting = {
        let first = first.clone();
        async move {
            let Ok(refreshes) = started.await else {
                return;
            };
            let (firsts, later): (Vec<_>, Vec<_>) =
                refreshes.into_iter().partition(|(i, _)| first.contains(i));
            let firsts = futures_util::future::join_all(firsts.into_iter().map(|(_, task)| task));
            let later = futures_util::future::join_all(later.into_iter().map(|(_, task)| task));
            let _ = tokio::join!(firsts, tokio::time::timeout_at(deadline, later));
        }
    };
    if first.is_empty() {
        let _ = tokio::time::timeout_at(deadline, waiting).await;
    } else {
        waiting.await;
    }
}

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

/// The `PATH` the Claude, Codex, Antigravity, and Grok CLIs run with, `None` for the
/// server's own. Fewer have agy and grok, so their absence alone doesn't start the
/// shell again.
async fn agent_paths(shell: &str) -> [Option<OsString>; 4] {
    let [claude, codex] = programs_paths(
        shell,
        [agent_program(Agent::Claude), agent_program(Agent::Codex)],
        AskShell::Retry,
    )
    .await;
    let [agy, grok] = programs_paths(
        shell,
        [AGY_PROGRAM.into(), agent_program(Agent::Grok)],
        AskShell::Once,
    )
    .await;
    [claude, codex, agy, grok]
}

/// When a program missing from both `PATH`s starts the shell.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum AskShell {
    /// Every `SHELL_PATH_RETRY`, for requests a person made.
    Retry,
    /// Only if it was never asked, for background polling.
    Once,
}

/// The `PATH` each program runs with, `None` for the server's own.
pub(crate) async fn programs_paths<const N: usize>(
    shell: &str,
    programs: [OsString; N],
    ask: AskShell,
) -> [Option<OsString>; N] {
    let server = std::env::var_os("PATH");
    let mut shell_path = SHELL_PATH.lock().await;
    let shell_path = shell_path
        .refresh(shell, &programs, server.as_deref(), Instant::now(), ask)
        .await;
    programs.map(|program| agent_path(&program, server.as_deref(), shell_path))
}

/// `program` in `path`, as exec would find it (on Windows, with `.exe`,
/// `.cmd`, or `.bat` when it has no extension).
pub(crate) fn find_in(program: &OsStr, path: &OsStr) -> Option<std::path::PathBuf> {
    #[cfg(windows)]
    if Path::new(program).extension().is_none() {
        return agent_launch::windows_program(program.to_str()?, path);
    }
    std::env::split_paths(path)
        .map(|dir| dir.join(program))
        .find(|file| is_executable(file))
}

pub(crate) fn agent_program(agent: Agent) -> OsString {
    agent_launch::program(agent, &|key| std::env::var_os(key))
}

fn on_path(program: &OsStr, path: &OsStr) -> bool {
    find_in(program, path).is_some()
}

/// Whether exec would run it; its `PATH` search skips anything else.
#[cfg(unix)]
pub(crate) fn is_executable(file: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(path) = std::ffi::CString::new(file.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `path` is a valid C string for the duration of the call.
    file.is_file() && unsafe { libc::access(path.as_ptr(), libc::X_OK) } == 0
}

#[cfg(not(unix))]
pub(crate) fn is_executable(file: &Path) -> bool {
    file.is_file()
}

/// The `PATH` for a CLI the server's own can't find.
fn agent_path(program: &OsStr, server: Option<&OsStr>, shell: Option<&OsStr>) -> Option<OsString> {
    if server.is_some_and(|path| on_path(program, path)) {
        return None;
    }
    shell.map(Into::into)
}

/// The `PATH` panes get. A service's lacks what shell startup adds, like `~/.local/bin`.
#[derive(Default)]
struct ShellPath {
    value: Option<OsString>,
    asked_at: Option<Instant>,
}

impl ShellPath {
    /// Asks only while a program is on neither `PATH`, starting no shell when all are found.
    async fn refresh(
        &mut self,
        shell: &str,
        programs: &[OsString],
        server: Option<&OsStr>,
        now: Instant,
        ask: AskShell,
    ) -> Option<&OsStr> {
        let found = programs.iter().all(|program| {
            [server, self.value.as_deref()]
                .into_iter()
                .flatten()
                .any(|path| on_path(program, path))
        });
        let due = self
            .asked_at
            .is_none_or(|at| ask == AskShell::Retry && now.duration_since(at) >= SHELL_PATH_RETRY);
        if !found && due {
            self.asked_at = Some(now);
            match shell_path(shell, SHELL_PATH_TIMEOUT).await {
                Ok(path) => self.value = Some(path),
                Err(error) => tracing::warn!("no PATH from {shell}: {error}"),
            }
        }
        self.value.as_deref()
    }
}

#[cfg(unix)]
async fn shell_path(shell: &str, timeout: Duration) -> Result<OsString, String> {
    let mut command = Command::new(shell);
    command
        // Interactive but not login, as panes start it: the two read different files.
        .args([
            "-i",
            "-c",
            &format!("echo {SHELL_PATH_MARKER}; exec printenv PATH"),
        ])
        .env("TERM", "xterm-256color")
        .env("TERM_PROGRAM", "btmux")
        .current_dir(std::env::temp_dir())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // SAFETY: only an async-signal-safe call. No controlling terminal, or an
    // interactive shell would take over the one the server runs in.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn().map_err(|error| error.to_string())?;
    // `setsid` made it a group leader. Startup may wait on a child, which must die with it.
    let tree = crate::health::ProcessTree::new(&child);
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| "timed out".to_string())?
        .map_err(|error| error.to_string())?;
    if let Some(tree) = tree {
        tree.release();
    }
    parse_shell_path(&output.stdout).ok_or_else(|| "no PATH in its output".into())
}

#[cfg(not(unix))]
async fn shell_path(_shell: &str, _timeout: Duration) -> Result<OsString, String> {
    Err("unsupported".into())
}

#[cfg(unix)]
fn parse_shell_path(output: &[u8]) -> Option<OsString> {
    use std::os::unix::ffi::OsStrExt;
    let mut lines = output.split(|byte| *byte == b'\n');
    lines.find(|line| line.ends_with(SHELL_PATH_MARKER.as_bytes()))?;
    let path = OsStr::from_bytes(lines.next()?);
    // Others would resolve against the CLI's working directory, the shared temp dir.
    let dirs: Vec<_> = std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .collect();
    if dirs.is_empty() {
        return None;
    }
    std::env::join_paths(dirs).ok()
}

async fn read_claude(path: Option<OsString>) -> Read {
    let reply = exchange(
        agent_program(Agent::Claude),
        path,
        CLAUDE_ARGS,
        &[json!({
            "type": "control_request",
            "request_id": "usage",
            "request": { "subtype": "get_usage", "skip_behaviors": true },
        })],
        READ_TIMEOUT,
        |mut message| {
            (message["type"] == "control_response" && message["response"]["request_id"] == "usage")
                .then(|| message["response"].take())
        },
    )
    .await?;
    if reply["subtype"] != "success" {
        return Err("Claude Code refused get_usage".into());
    }
    parse_claude(&reply["response"], now_seconds())
}

async fn read_codex(path: Option<OsString>) -> Read {
    let reply = exchange(
        agent_program(Agent::Codex),
        path,
        CODEX_ARGS,
        &[
            json!({
                "id": 1,
                "method": "initialize",
                "params": { "clientInfo": { "name": "btmux", "version": env!("CARGO_PKG_VERSION") } },
            }),
            json!({ "method": "initialized" }),
            json!({
                "id": 2,
                "method": "account/rateLimits/read",
                "params": { "excludeResetCreditDetails": true },
            }),
        ],
        READ_TIMEOUT,
        |message| (message["id"] == 2).then_some(message),
    )
    .await?;
    parse_codex(&reply, now_seconds())
}

/// Answers `/usage` itself only from 1.1.11; older ones would send it as a prompt.
const AGY_MIN_VERSION: [u64; 3] = [1, 1, 11];
const AGY_VERSION_TIMEOUT: Duration = Duration::from_secs(5);

async fn read_agy(path: Option<OsString>) -> Read {
    let search = path.clone().or_else(|| std::env::var_os("PATH"));
    let program = search
        .and_then(|search| find_in(OsStr::new(AGY_PROGRAM), &search))
        .ok_or_else(|| format!("{AGY_PROGRAM}: not found"))?;
    read_agy_at(&program, path, READ_TIMEOUT).await
}

/// Checks the version of the same executable first, so no read can start a
/// model turn.
async fn read_agy_at(program: &Path, path: Option<OsString>, timeout: Duration) -> Read {
    // With the `PATH` it reads with, which a shim may need.
    let probed = run_to_end(program, path.clone(), &["--version"], AGY_VERSION_TIMEOUT).await?;
    let output = String::from_utf8_lossy(&probed.stdout);
    let version = probed
        .status
        .success()
        .then(|| crate::system_info::version(&output))
        .flatten()
        .ok_or_else(|| format!("{AGY_PROGRAM}: no version, so /usage may not be safe"))?;
    if !version_at_least(version, AGY_MIN_VERSION) {
        return Err(format!(
            "{AGY_PROGRAM} {version} predates 1.1.11, which answers /usage without a model turn"
        ));
    }
    let output = run_to_end(program, path, AGY_ARGS, timeout).await?;
    if output.status.code() == Some(AGY_NO_QUOTA) {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(format!("{AGY_PROGRAM} /usage failed: {}", output.status));
    }
    let reply = String::from_utf8_lossy(&output.stdout)
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .ok_or_else(|| format!("{AGY_PROGRAM} /usage printed no JSON"))?;
    parse_agy(&reply, now_seconds())
}

async fn read_grok(path: Option<OsString>) -> Read {
    let name = agent_program(Agent::Grok);
    let search = path.clone().or_else(|| std::env::var_os("PATH"));
    let program = search
        .and_then(|search| find_in(&name, &search))
        .ok_or("grok: not found")?;
    let output = run_to_end(&program, path, GROK_ARGS, READ_TIMEOUT).await?;
    let reply = serde_json::from_slice::<Value>(&output.stdout).ok();
    match reply {
        Some(reply) => parse_grok(&reply, now_seconds()),
        // Not signed in, or limits managed by a team, print no JSON.
        None if !output.status.success() => Ok(None),
        None => Err("grok usage printed no JSON".into()),
    }
}

/// One limit for the plan, as `grok usage --json` reports it.
fn parse_grok(reply: &Value, now: f64) -> Read {
    if reply["status"] != "ok" {
        return Err(format!(
            "grok usage: {}",
            reply["status"].as_str().unwrap_or("no status")
        ));
    }
    let Some(percent) = reply["usedPercent"].as_f64() else {
        return Ok(None);
    };
    let percent = percent.clamp(0.0, 100.0);
    let label = match reply["period"].as_str() {
        Some(period) if !period.is_empty() => capitalized(period),
        _ => "Plan".into(),
    };
    Ok(Some(AgentLimits {
        agent: "Grok".into(),
        plan: reply["plan"].as_str().map(str::to_owned),
        updated_at: now,
        limits: vec![AgentLimit {
            label,
            percent,
            resets_at: reply["resetsAt"]
                .as_str()
                .and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok())
                .map(|at| at.unix_timestamp() as f64),
            severity: graded(percent),
        }],
        refreshing: false,
    }))
}

/// Whether a dotted version is `min` or newer; a missing part counts as 0.
pub(crate) fn version_at_least(version: &str, min: [u64; 3]) -> bool {
    let mut parts = version
        .split(['.', '-', '+'])
        .map(|part| part.parse::<u64>());
    let mut have = [0; 3];
    for slot in &mut have {
        match parts.next() {
            Some(Ok(part)) => *slot = part,
            Some(Err(_)) => return false,
            None => break,
        }
    }
    have >= min
}

/// Runs `program` to its exit, without input, keeping its output. A timeout
/// or cancellation kills its whole tree, since hooks and wrappers can leave
/// children behind.
pub(crate) async fn run_to_end(
    program: &Path,
    path: Option<OsString>,
    args: &[&str],
    timeout: Duration,
) -> Result<std::process::Output, String> {
    let name = program.display().to_string();
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(std::env::temp_dir())
        // No hook runs for `/usage`, but this is no pane's agent if one does.
        .env_remove("BTMUX_PANE_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        // agy prints its help here.
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let child = command
        .spawn()
        .map_err(|error| format!("{name}: {error}"))?;
    let tree = crate::health::ProcessTree::new(&child);
    let output = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| format!("{name}: timed out"))?
        .map_err(|error| format!("{name}: {error}"))?;
    if let Some(tree) = tree {
        tree.release();
    }
    Ok(output)
}

/// Writes one JSON line per request, then returns the first output line `reply` accepts.
pub(crate) async fn exchange(
    program: OsString,
    path: Option<OsString>,
    args: &[&str],
    requests: &[Value],
    timeout: Duration,
    mut reply: impl FnMut(Value) -> Option<Value>,
) -> Result<Value, String> {
    let name = program.to_string_lossy().into_owned();
    let mut command = Command::new(program);
    command
        .args(args)
        // Outside any project, whose settings could apply.
        .current_dir(std::env::temp_dir())
        // Set when the server runs inside `btmux claude`; this is not that agent's usage.
        .env_remove("CLAUDE_CODE_ENABLE_TELEMETRY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // Also where Unix looks for `program`.
    if let Some(path) = path {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let mut child = command
        .spawn()
        .map_err(|error| format!("{name}: {error}"))?;
    let mut stdin = child.stdin.take().ok_or("no stdin")?;
    let stdout = child.stdout.take().ok_or("no stdout")?;
    let talk = async {
        let mut input = String::new();
        for request in requests {
            input.push_str(&request.to_string());
            input.push('\n');
        }
        let written = async {
            stdin.write_all(input.as_bytes()).await?;
            stdin.flush().await
        };
        // A program that closed its stdin may still reply; EOF reports one that didn't.
        match written.await {
            Err(error) if error.kind() != ErrorKind::BrokenPipe => return Err(error.to_string()),
            _ => {}
        }
        let mut lines = BufReader::new(stdout).lines();
        while let Some(line) = lines.next_line().await.map_err(|error| error.to_string())? {
            let Ok(message) = serde_json::from_str(&line) else {
                continue;
            };
            if let Some(value) = reply(message) {
                return Ok(value);
            }
        }
        Err("exited without a reply".to_string())
    };
    let result = tokio::time::timeout(timeout, talk)
        .await
        .unwrap_or_else(|_| Err("timed out".into()))
        .map_err(|error| format!("{name}: {error}"));
    // EOF ends both CLIs cleanly; dropping `child` kills one that doesn't stop.
    drop(stdin);
    let _ = tokio::time::timeout(EXIT_TIMEOUT, child.wait()).await;
    result
}

fn parse_claude(usage: &Value, now: f64) -> Read {
    if usage["rate_limits_available"] != true {
        return Ok(None);
    }
    // Null also while Claude Code's own usage fetch is failing.
    let rows = usage["rate_limits"]["limits"]
        .as_array()
        .ok_or("Claude Code reported no usage rows")?;
    let limits: Vec<_> = rows.iter().filter_map(claude_limit).collect();
    Ok((!limits.is_empty()).then(|| AgentLimits {
        agent: "Claude Code".into(),
        plan: usage["subscription_type"].as_str().map(Into::into),
        updated_at: now,
        limits,
        refreshing: false,
    }))
}

/// Rows keep the server's order, so a new meter needs no change here.
fn claude_limit(row: &Value) -> Option<AgentLimit> {
    let scope = &row["scope"];
    let scope = scope["model"]["display_name"]
        .as_str()
        .or_else(|| scope["surface"]["display_name"].as_str());
    let base = match row["kind"].as_str()? {
        "session" => "Current session".to_string(),
        "weekly_all" | "weekly_scoped" => "Current week".to_string(),
        kind => capitalized(&kind.replace('_', " ")),
    };
    Some(AgentLimit {
        label: match scope {
            Some(scope) => format!("{base} ({scope})"),
            None => base,
        },
        percent: row["percent"].as_f64()?.clamp(0.0, 100.0),
        resets_at: row["resets_at"]
            .as_str()
            .and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok())
            .map(|at| at.unix_timestamp() as f64),
        severity: match row["severity"].as_str() {
            Some("critical") => LimitSeverity::Critical,
            Some("warning") => LimitSeverity::Warning,
            _ => LimitSeverity::Normal,
        },
    })
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn parse_codex(reply: &Value, now: f64) -> Read {
    if !reply["error"].is_null() {
        return if reply["error"]["code"] == CODEX_NOT_SUBSCRIBED {
            Ok(None)
        } else {
            Err("Codex could not read rate limits".into())
        };
    }
    let result = &reply["result"];
    if !result.is_object() {
        return Err("Codex sent no rate limits".into());
    }
    let mut snapshots: Vec<(&String, &Value)> = result["rateLimitsByLimitId"]
        .as_object()
        .map(|buckets| buckets.iter().collect())
        .unwrap_or_default();
    snapshots.sort_by_key(|(id, _)| (id.as_str() != CODEX_DEFAULT_LIMIT, id.as_str()));
    let snapshots: Vec<&Value> = if snapshots.is_empty() {
        vec![&result["rateLimits"]]
    } else {
        snapshots
            .into_iter()
            .map(|(_, snapshot)| snapshot)
            .collect()
    };
    let plan = snapshots
        .iter()
        .find_map(|snapshot| snapshot["planType"].as_str())
        .filter(|plan| *plan != "unknown");
    let limits: Vec<_> = snapshots
        .iter()
        .flat_map(|snapshot| {
            [&snapshot["primary"], &snapshot["secondary"]]
                .into_iter()
                .filter_map(|window| codex_limit(snapshot, window))
        })
        .collect();
    Ok((!limits.is_empty()).then(|| AgentLimits {
        agent: "Codex".into(),
        plan: plan.map(Into::into),
        updated_at: now,
        limits,
        refreshing: false,
    }))
}

/// Named by duration, since the weekly window can be `primary` or `secondary`.
fn codex_limit(snapshot: &Value, window: &Value) -> Option<AgentLimit> {
    let percent = window["usedPercent"].as_f64()?.clamp(0.0, 100.0);
    let base = window["windowDurationMins"]
        .as_u64()
        .map_or("Limit".to_string(), window_label);
    let name = snapshot["limitName"].as_str().or_else(|| {
        snapshot["limitId"]
            .as_str()
            .filter(|id| *id != CODEX_DEFAULT_LIMIT)
    });
    Some(AgentLimit {
        label: match name {
            Some(name) => format!("{base} ({name})"),
            None => base,
        },
        percent,
        resets_at: window["resetsAt"].as_f64(),
        severity: graded(percent),
    })
}

fn graded(percent: f64) -> LimitSeverity {
    if percent >= 100.0 {
        LimitSeverity::Critical
    } else if percent >= WARNING_PERCENT {
        LimitSeverity::Warning
    } else {
        LimitSeverity::Normal
    }
}

/// Groups of models share each bucket, so buckets are named by window and group.
fn parse_agy(reply: &Value, now: f64) -> Read {
    let groups = reply["command"]["data"]["groups"]
        .as_array()
        .ok_or("Antigravity reported no usage groups")?;
    let limits: Vec<_> = groups
        .iter()
        .flat_map(|group| {
            let name = group["name"].as_str();
            group["buckets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(move |bucket| agy_limit(name, bucket))
        })
        .collect();
    Ok((!limits.is_empty()).then(|| AgentLimits {
        agent: "Antigravity".into(),
        plan: None,
        updated_at: now,
        limits,
        refreshing: false,
    }))
}

fn agy_limit(group: Option<&str>, bucket: &Value) -> Option<AgentLimit> {
    let window = bucket["window"].as_str();
    // Its JSON leaves out zero values, so a used-up bucket has no fraction.
    let remaining = match &bucket["remaining_fraction"] {
        Value::Null => 0.0,
        fraction => fraction.as_f64()?,
    };
    let percent = ((1.0 - remaining) * 100.0).clamp(0.0, 100.0);
    let base = match window.and_then(agy_window_minutes) {
        Some(minutes) => window_label(minutes),
        None => bucket["name"].as_str().or(window)?.to_string(),
    };
    Some(AgentLimit {
        label: match group {
            Some(group) => format!("{base} ({group})"),
            None => base,
        },
        percent,
        resets_at: bucket["reset_time"]
            .as_str()
            .and_then(|at| OffsetDateTime::parse(at, &Rfc3339).ok())
            .map(|at| at.unix_timestamp() as f64),
        severity: graded(percent),
    })
}

/// `weekly`, `daily`, or a count with `m`, `h`, `d`, or `w`, like `5h`.
fn agy_window_minutes(window: &str) -> Option<u64> {
    match window {
        "weekly" => return Some(7 * 24 * 60),
        "daily" => return Some(24 * 60),
        "hourly" => return Some(60),
        _ => {}
    }
    let unit = window.chars().last()?;
    let count: u64 = window[..window.len() - unit.len_utf8()].parse().ok()?;
    let minutes = match unit {
        'm' => 1,
        'h' => 60,
        'd' => 24 * 60,
        'w' => 7 * 24 * 60,
        _ => return None,
    };
    Some(count * minutes).filter(|m| *m > 0)
}

fn window_label(minutes: u64) -> String {
    const WEEK: u64 = 7 * 24 * 60;
    const DAY: u64 = 24 * 60;
    match minutes {
        WEEK => "Weekly".into(),
        minutes if minutes % DAY == 0 => format!("{}-day", minutes / DAY),
        minutes if minutes % 60 == 0 => format!("{}-hour", minutes / 60),
        minutes => format!("{minutes}-minute"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_000.0;

    fn limit(label: &str, percent: f64, resets_at: Option<f64>) -> AgentLimit {
        AgentLimit {
            label: label.into(),
            percent,
            resets_at,
            severity: LimitSeverity::Normal,
        }
    }

    #[test]
    fn claude_rows_keep_the_server_order_and_scope() {
        let usage = json!({
            "subscription_type": "max",
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": { "utilization": 99 },
                "limits": [
                    { "kind": "session", "group": "session", "percent": 20, "severity": "normal",
                      "resets_at": "2026-11-04T10:30:00.149117+00:00", "scope": null },
                    { "kind": "weekly_all", "group": "weekly", "percent": 85.5, "severity": "warning",
                      "resets_at": "2026-11-09T14:00:00+00:00", "scope": null },
                    { "kind": "weekly_scoped", "group": "weekly", "percent": 100, "severity": "critical",
                      "resets_at": null, "scope": { "model": { "display_name": "Fable" }, "surface": null } },
                    { "kind": "weekly_scoped", "percent": 0, "severity": "new_grade",
                      "scope": { "model": null, "surface": { "display_name": "Cowork" } } },
                    { "kind": "monthly_all", "percent": 1, "severity": "normal" },
                    { "kind": "no_percent" },
                    { "percent": 3 },
                ],
            },
        });
        let parsed = parse_claude(&usage, NOW).unwrap().unwrap();
        assert_eq!(parsed.agent, "Claude Code");
        assert_eq!(parsed.plan.as_deref(), Some("max"));
        assert_eq!(parsed.updated_at, NOW);
        assert_eq!(
            parsed.limits,
            [
                limit("Current session", 20.0, Some(1_793_788_200.0)),
                AgentLimit {
                    severity: LimitSeverity::Warning,
                    ..limit("Current week", 85.5, Some(1_794_232_800.0))
                },
                AgentLimit {
                    severity: LimitSeverity::Critical,
                    ..limit("Current week (Fable)", 100.0, None)
                },
                limit("Current week (Cowork)", 0.0, None),
                limit("Monthly all", 1.0, None),
            ]
        );
    }

    #[test]
    fn claude_without_a_subscription_has_no_limits() {
        for usage in [
            json!({ "subscription_type": null, "rate_limits_available": false, "rate_limits": null }),
            json!({}),
            json!({ "rate_limits_available": true, "rate_limits": { "limits": [] } }),
        ] {
            assert_eq!(parse_claude(&usage, NOW), Ok(None));
        }
    }

    #[test]
    fn claude_failing_its_usage_fetch_is_a_failure() {
        let usage = json!({ "rate_limits_available": true, "rate_limits": { "limits": null } });
        assert!(parse_claude(&usage, NOW).is_err());
    }

    #[test]
    fn codex_names_windows_by_duration() {
        let reply = json!({ "id": 2, "result": { "rateLimits": {
            "limitId": "codex",
            "limitName": null,
            "primary": { "usedPercent": 8, "windowDurationMins": 10080, "resetsAt": 1_793_820_155 },
            "secondary": null,
            "planType": "prolite",
        } } });
        let parsed = parse_codex(&reply, NOW).unwrap().unwrap();
        assert_eq!(parsed.agent, "Codex");
        assert_eq!(parsed.plan.as_deref(), Some("prolite"));
        assert_eq!(parsed.limits, [limit("Weekly", 8.0, Some(1_793_820_155.0))]);
    }

    #[test]
    fn codex_lists_the_default_bucket_first_and_grades_windows() {
        let reply = json!({ "result": {
            "rateLimits": { "primary": { "usedPercent": 1, "windowDurationMins": 1 } },
            "rateLimitsByLimitId": {
                "another": {
                    "limitId": "another",
                    "limitName": null,
                    "primary": { "usedPercent": 150, "windowDurationMins": 1440 },
                    "planType": "unknown",
                },
                "codex": {
                    "limitId": "codex",
                    "primary": { "usedPercent": 80, "windowDurationMins": 300, "resetsAt": null },
                    "secondary": { "usedPercent": 79.5, "windowDurationMins": 10080 },
                    "planType": "plus",
                },
                "spark": {
                    "limitId": "spark",
                    "limitName": "Spark",
                    "primary": { "usedPercent": 2, "windowDurationMins": null },
                    "secondary": { "usedPercent": 2, "windowDurationMins": 45 },
                },
            },
        } });
        let parsed = parse_codex(&reply, NOW).unwrap().unwrap();
        assert_eq!(parsed.plan.as_deref(), Some("plus"));
        assert_eq!(
            parsed.limits,
            [
                AgentLimit {
                    severity: LimitSeverity::Warning,
                    ..limit("5-hour", 80.0, None)
                },
                limit("Weekly", 79.5, None),
                AgentLimit {
                    severity: LimitSeverity::Critical,
                    ..limit("1-day (another)", 100.0, None)
                },
                limit("Limit (Spark)", 2.0, None),
                limit("45-minute (Spark)", 2.0, None),
            ]
        );
    }

    #[test]
    fn codex_needs_a_chatgpt_login() {
        let reply =
            json!({ "error": { "code": -32600, "message": "chatgpt authentication required" } });
        assert_eq!(parse_codex(&reply, NOW), Ok(None));
        let no_windows =
            json!({ "result": { "rateLimits": { "primary": null, "secondary": null } } });
        assert_eq!(parse_codex(&no_windows, NOW), Ok(None));
    }

    #[test]
    fn codex_failures_are_not_an_absent_login() {
        assert!(parse_codex(&json!({ "error": { "code": -32603 } }), NOW).is_err());
        assert!(parse_codex(&json!({ "id": 2 }), NOW).is_err());
    }

    #[test]
    fn agy_names_buckets_by_window_and_group() {
        let reply = json!({ "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": [
            { "name": "Gemini Models", "buckets": [
                { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly",
                  "remaining_fraction": 0.75, "reset_time": "2026-11-09T14:00:00Z" },
                { "id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h",
                  "remaining_fraction": 0.125 },
            ] },
            { "name": "Gemini 4 Argon", "buckets": [
                { "name": "Argon Monthly Limit", "window": "monthly", "remaining_fraction": 0 },
                { "id": "argon-weekly", "name": "Used up", "window": "weekly" },
                { "name": "Not a number", "window": "weekly", "remaining_fraction": "x" },
            ] },
        ] } } });
        let parsed = parse_agy(&reply, NOW).unwrap().unwrap();
        assert_eq!(parsed.agent, "Antigravity");
        assert_eq!(
            parsed.limits,
            [
                limit("Weekly (Gemini Models)", 25.0, Some(1_794_232_800.0)),
                AgentLimit {
                    severity: LimitSeverity::Warning,
                    ..limit("5-hour (Gemini Models)", 87.5, None)
                },
                AgentLimit {
                    severity: LimitSeverity::Critical,
                    ..limit("Argon Monthly Limit (Gemini 4 Argon)", 100.0, None)
                },
                AgentLimit {
                    severity: LimitSeverity::Critical,
                    ..limit("Weekly (Gemini 4 Argon)", 100.0, None)
                },
            ]
        );
        assert!(parse_agy(&json!({ "status": "SUCCESS" }), NOW).is_err());
        let empty = json!({ "command": { "data": { "groups": [] } } });
        assert_eq!(parse_agy(&empty, NOW), Ok(None));
    }

    #[test]
    fn grok_reports_one_plan_limit() {
        let reply = json!({ "status": "ok", "plan": "Free", "period": null, "usedPercent": 2.0,
            "resetsAt": "2026-12-26T10:40:13Z", "payAsYouGo": { "mode": "disabled" },
            "partialFailure": null });
        let parsed = parse_grok(&reply, NOW).unwrap().unwrap();
        assert_eq!(parsed.agent, "Grok");
        assert_eq!(parsed.plan.as_deref(), Some("Free"));
        assert_eq!(parsed.limits, [limit("Plan", 2.0, Some(1_798_281_613.0))]);
        let weekly = json!({ "status": "ok", "period": "weekly", "usedPercent": 91.5 });
        let parsed = parse_grok(&weekly, NOW).unwrap().unwrap();
        assert_eq!(parsed.limits[0].label, "Weekly");
        assert_eq!(parsed.limits[0].severity, LimitSeverity::Warning);
        assert_eq!(parse_grok(&json!({ "status": "ok" }), NOW), Ok(None));
        assert!(parse_grok(&json!({ "status": "error" }), NOW).is_err());
    }

    #[test]
    fn failures_keep_recent_limits_until_they_expire() {
        let start = Instant::now();
        let limits = AgentLimits {
            agent: "Codex".into(),
            plan: None,
            updated_at: NOW,
            limits: vec![limit("Weekly", 1.0, None)],
            refreshing: false,
        };
        let mut slot = Slot::default();
        slot.update(Err("offline".into()), start);
        assert_eq!(slot.limits, None);
        slot.update(Ok(Some(limits.clone())), start);
        slot.update(
            Err("offline".into()),
            start + KEEP_AFTER_FAILURE - Duration::from_secs(1),
        );
        assert_eq!(slot.limits.as_ref(), Some(&limits));
        slot.update(Err("offline".into()), start + KEEP_AFTER_FAILURE);
        assert_eq!(slot.limits, None);
        // A logout takes effect at once.
        slot.update(Ok(Some(limits)), start);
        slot.update(Ok(None), start);
        assert_eq!(slot.limits, None);
        assert_eq!(slot.error, None);
    }

    mod refresh {
        use super::*;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use tokio::sync::Notify;

        const WAIT: Duration = Duration::from_millis(100);

        fn named(agent: &str) -> AgentLimits {
            AgentLimits {
                agent: agent.into(),
                plan: None,
                updated_at: NOW,
                limits: vec![],
                refreshing: false,
            }
        }

        /// Readers whose reads finish once their gate opens, counting reads made and run.
        struct Fake {
            readers: &'static [Reader; 3],
            gates: Arc<[Notify; 3]>,
            made: Arc<[AtomicUsize; 3]>,
            ran: Arc<[AtomicUsize; 3]>,
        }

        impl Fake {
            /// Reader 0 was never read; the others were, long ago.
            fn new() -> Self {
                let readers: &'static [Reader; 3] = Box::leak(Box::default());
                let long_ago = Instant::now().checked_sub(CACHE_FOR * 2).unwrap();
                for reader in &readers[1..] {
                    let mut slot = reader.slot();
                    slot.fetched_at = Some(long_ago);
                    slot.limits = Some(named("old"));
                }
                Fake {
                    readers,
                    gates: Arc::default(),
                    made: Arc::default(),
                    ran: Arc::default(),
                }
            }

            /// Reads of the `gated` readers wait for their gate.
            fn refresh(
                &self,
                wait: Duration,
                paths: impl std::future::Future<Output = ()> + Send + 'static,
                gated: &[usize],
            ) -> tokio::task::JoinHandle<()> {
                let (gates, made, ran) = (self.gates.clone(), self.made.clone(), self.ran.clone());
                let gated = gated.to_vec();
                tokio::spawn(refresh_due(self.readers, wait, paths, move |i, _: &()| {
                    made[i].fetch_add(1, Ordering::SeqCst);
                    let (gates, ran, gated) = (gates.clone(), ran.clone(), gated.contains(&i));
                    async move {
                        ran[i].fetch_add(1, Ordering::SeqCst);
                        if gated {
                            gates[i].notified().await;
                        }
                        Ok(Some(named("new")))
                    }
                }))
            }

            fn agent(&self, i: usize) -> Option<String> {
                self.readers[i]
                    .slot()
                    .limits
                    .as_ref()
                    .map(|l| l.agent.clone())
            }

            fn counts(counts: &[AtomicUsize; 3]) -> [usize; 3] {
                counts.each_ref().map(|n| n.load(Ordering::SeqCst))
            }
        }

        async fn finishes<T>(task: &mut tokio::task::JoinHandle<T>, within: Duration) -> bool {
            tokio::time::timeout(within, task).await.is_ok()
        }

        #[tokio::test]
        async fn first_reads_are_waited_for_and_later_ones_briefly() {
            tokio::time::timeout(Duration::from_secs(10), async {
                let fake = Fake::new();
                let mut request = fake.refresh(WAIT, async {}, &[0, 2]);
                // A slow first read holds the reply past the short wait.
                assert!(!finishes(&mut request, WAIT * 3).await);
                fake.gates[0].notify_one();
                assert!(finishes(&mut request, WAIT * 3).await);
                // A fast refresh answers fresh; a slow one goes on behind the last limits.
                assert_eq!(
                    [fake.agent(0), fake.agent(1), fake.agent(2)],
                    [Some("new".into()), Some("new".into()), Some("old".into())]
                );
                let shown = reply(fake.readers, Instant::now());
                assert_eq!(
                    shown.iter().map(|l| l.refreshing).collect::<Vec<_>>(),
                    [false, false, true]
                );
                // A request during the slow read waits for it instead of starting another.
                let mut again = fake.refresh(Duration::from_secs(60), async {}, &[]);
                while Fake::counts(&fake.made)[2] < 2 {
                    tokio::task::yield_now().await;
                }
                assert!(!finishes(&mut again, WAIT).await);
                fake.gates[2].notify_one();
                assert!(finishes(&mut again, WAIT * 10).await);
                assert_eq!(fake.agent(2), Some("new".into()));
                assert_eq!(Fake::counts(&fake.ran), [1, 1, 1]);
                assert!(reply(fake.readers, Instant::now())
                    .iter()
                    .all(|l| !l.refreshing));
            })
            .await
            .expect("refreshes hung");
        }

        #[tokio::test]
        async fn finding_the_clis_counts_toward_the_short_wait() {
            tokio::time::timeout(Duration::from_secs(10), async {
                let fake = Fake::new();
                // Read once, so every reader has limits.
                fake.refresh(WAIT, async {}, &[]).await.unwrap();
                for reader in fake.readers {
                    let mut slot = reader.slot();
                    slot.fetched_at = Instant::now().checked_sub(CACHE_FOR * 2);
                    slot.limits = Some(named("old"));
                }
                let paths = Arc::new(Notify::new());
                let found = paths.clone();
                let mut request = fake.refresh(WAIT, async move { found.notified().await }, &[]);
                assert!(finishes(&mut request, WAIT * 5).await);
                assert_eq!(Fake::counts(&fake.ran), [1, 1, 1]);
                // The refreshes go on once the CLIs are found.
                paths.notify_one();
                while (0..3).any(|i| fake.agent(i).as_deref() != Some("new")) {
                    tokio::task::yield_now().await;
                }
                assert_eq!(Fake::counts(&fake.ran), [2, 2, 2]);
            })
            .await
            .expect("refreshes hung");
        }

        #[tokio::test]
        async fn a_first_read_waits_for_the_clis_to_be_found() {
            tokio::time::timeout(Duration::from_secs(10), async {
                let fake = Fake::new();
                let paths = Arc::new(Notify::new());
                let found = paths.clone();
                let mut request = fake.refresh(WAIT, async move { found.notified().await }, &[]);
                assert!(!finishes(&mut request, WAIT * 3).await);
                paths.notify_one();
                assert!(finishes(&mut request, WAIT * 10).await);
                assert_eq!(fake.agent(0), Some("new".into()));
            })
            .await
            .expect("refreshes hung");
        }
    }

    #[test]
    fn agy_versions_are_compared_by_number() {
        for (version, ok) in [
            ("1.1.11", true),
            ("1.5.14", true),
            ("1.10.0", true),
            ("2.0", true),
            ("1.1.10", false),
            ("1.0.99", false),
            ("1", false),
            ("dev", false),
        ] {
            assert_eq!(version_at_least(version, AGY_MIN_VERSION), ok, "{version}");
        }
    }

    #[cfg(unix)]
    mod exchange {
        use super::*;
        use crate::health::tests::{assert_child_exits, spawns_child, test_script, CHILD_STARTED};

        /// An agy that reports `version` and logs the arguments of other runs.
        fn fake_agy(version: &str, usage: &str) -> (std::path::PathBuf, std::path::PathBuf) {
            test_script(
                &format!(
                    "if [ \"$1\" = --version ]; then echo {version}; exit 0; fi\n\
                     echo \"$@\" >> \"$0.calls\"\n{usage}"
                ),
                0o755,
            )
        }

        #[tokio::test]
        async fn agy_reads_only_from_a_version_that_answers_usage_itself() {
            let reply = r#"{"command":{"data":{"groups":[{"name":"G","buckets":[{"window":"5h","remaining_fraction":0.5}]}]}}}"#;
            let (dir, path) = fake_agy("1.1.10", &format!("echo '{reply}'"));
            assert!(read_agy_at(&path, None, CHILD_STARTED).await.is_err());
            // Never asked, so it can't have sent `/usage` as a prompt.
            assert!(!dir.join("tool.calls").exists());
            std::fs::remove_dir_all(&dir).unwrap();

            let (dir, path) = fake_agy("1.5.14", &format!("echo '{reply}'"));
            let limits = read_agy_at(&path, None, CHILD_STARTED)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(limits.limits[0].label, "5-hour (G)");
            assert_eq!(
                std::fs::read_to_string(dir.join("tool.calls"))
                    .unwrap()
                    .trim(),
                AGY_ARGS.join(" ")
            );
            std::fs::remove_dir_all(&dir).unwrap();

            // An API key has no account quota.
            let (dir, path) = fake_agy("1.5.14", "exit 2");
            assert_eq!(read_agy_at(&path, None, CHILD_STARTED).await, Ok(None));
            std::fs::remove_dir_all(&dir).unwrap();

            // A shim answers its version only with the `PATH` it was found on.
            let (dir, path) = test_script(
                "case \":$PATH:\" in *:/btmux-shim:*) ;; *) exit 1;; esac\n\
                 if [ \"$1\" = --version ]; then echo 1.5.14; else exit 2; fi",
                0o755,
            );
            assert!(read_agy_at(&path, None, CHILD_STARTED).await.is_err());
            let shim = Some(OsString::from("/btmux-shim:/usr/bin:/bin"));
            assert_eq!(read_agy_at(&path, shim, CHILD_STARTED).await, Ok(None));
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[tokio::test]
        async fn agy_timeouts_and_cancellation_kill_its_children() {
            let (dir, path) = test_script(&spawns_child("wait"), 0o755);
            let timed_out = run_to_end(&path, None, &[], CHILD_STARTED).await;
            assert!(timed_out.unwrap_err().ends_with("timed out"));
            assert_child_exits(&dir).await;
            std::fs::remove_dir_all(&dir).unwrap();

            let (dir, path) = test_script(&spawns_child("wait"), 0o755);
            let cancelled = tokio::time::timeout(
                CHILD_STARTED,
                run_to_end(&path, None, &[], Duration::from_secs(30)),
            )
            .await;
            assert!(cancelled.is_err());
            assert_child_exits(&dir).await;
            std::fs::remove_dir_all(&dir).unwrap();
        }

        async fn run(script: &str, timeout: Duration) -> Result<Value, String> {
            let args = ["-c", script];
            super::super::exchange(
                "sh".into(),
                None,
                &args,
                &[json!({ "ping": 1 }), json!({ "ping": 2 })],
                timeout,
                |message| (message["reply"] == true).then_some(message),
            )
            .await
        }

        #[tokio::test]
        async fn skips_other_output_and_returns_the_reply() {
            let reply = run(
                r#"read a; read b; echo noise; echo '{"reply":false}'; echo "{\"reply\":true,\"got\":$b}""#,
                Duration::from_secs(10),
            )
            .await
            .unwrap();
            assert_eq!(reply["got"]["ping"], 2);
        }

        #[tokio::test]
        async fn fails_when_the_program_exits_or_hangs() {
            let exited = run("exit 0", Duration::from_secs(10)).await.unwrap_err();
            assert!(exited.contains("without a reply"), "{exited}");
            let started = Instant::now();
            let hung = run("while :; do sleep 1; done", Duration::from_millis(50))
                .await
                .unwrap_err();
            assert!(hung.contains("timed out"), "{hung}");
            assert!(started.elapsed() < Duration::from_secs(5));
        }

        // More than a pipe holds, so the write always outlives the program.
        async fn run_unread(script: &str) -> Result<Value, String> {
            super::super::exchange(
                "sh".into(),
                None,
                &["-c", script],
                &[json!("x".repeat(1 << 20))],
                Duration::from_secs(10),
                |message| (message["reply"] == true).then_some(message),
            )
            .await
        }

        #[tokio::test]
        async fn reads_the_output_of_a_program_that_ignores_its_input() {
            let reply = run_unread(r#"echo '{"reply":true}'"#).await.unwrap();
            assert_eq!(reply["reply"], true);
            let exited = run_unread("exit 0").await.unwrap_err();
            assert!(exited.contains("without a reply"), "{exited}");
        }

        #[tokio::test]
        async fn fails_when_the_program_is_missing() {
            let error = super::super::exchange(
                "btmux-no-such-agent".into(),
                None,
                &[],
                &[],
                Duration::from_secs(5),
                Some,
            )
            .await
            .unwrap_err();
            assert!(error.contains("btmux-no-such-agent"), "{error}");
        }

        #[tokio::test]
        async fn finds_the_program_on_the_given_path() {
            let dir = std::env::temp_dir().join(format!("btmux-limits-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            // A link, since running a just-written script can fail with ETXTBSY.
            let sh = crate::vscode::find_on_path("sh").unwrap();
            std::os::unix::fs::symlink(sh, dir.join("btmux-test-agent")).unwrap();
            let reply = super::super::exchange(
                "btmux-test-agent".into(),
                Some(dir.clone().into()),
                &["-c", r#"echo '{"reply":true}'"#],
                &[],
                Duration::from_secs(10),
                Some,
            )
            .await;
            std::fs::remove_dir_all(dir).unwrap();
            assert_eq!(reply.unwrap()["reply"], true);
        }

        #[tokio::test]
        async fn asks_the_shell_for_its_path() {
            let path = shell_path("sh", Duration::from_secs(10)).await.unwrap();
            assert!(!path.is_empty());
            assert!(shell_path("btmux-no-such-shell", Duration::from_secs(10))
                .await
                .is_err());
        }

        #[test]
        fn parses_the_path_after_startup_noise() {
            assert_eq!(
                parse_shell_path(b"welcome\n\x1b[6 q__btmux_path__\n/a/b:/c\n"),
                Some("/a/b:/c".into())
            );
            for path in [".:/a/b:/c", ":/a/b:/c", "/a/b::rel:/c:"] {
                let output = format!("__btmux_path__\n{path}\n");
                assert_eq!(
                    parse_shell_path(output.as_bytes()),
                    Some("/a/b:/c".into()),
                    "{path}"
                );
            }
            for output in [
                &b"/a/b:/c\n"[..],
                b"__btmux_path__\n",
                b"__btmux_path__\n\n",
                b"__btmux_path__\nnot a path\n",
                b"__btmux_path__\n.:rel:\n",
            ] {
                assert_eq!(parse_shell_path(output), None);
            }
        }

        #[tokio::test]
        async fn shell_path_timeouts_kill_descendants() {
            for end in ["wait", "exit 0"] {
                let (dir, shell) = test_script(&spawns_child(end), 0o755);
                let shell = shell.to_str().unwrap();
                assert!(shell_path(shell, CHILD_STARTED).await.is_err());
                assert_child_exits(&dir).await;
                std::fs::remove_dir_all(&dir).unwrap();
            }
        }

        #[tokio::test]
        async fn cancelling_shell_path_kills_descendants() {
            let (dir, shell) = test_script(&spawns_child("wait"), 0o755);
            let asked = shell_path(shell.to_str().unwrap(), Duration::from_secs(30));
            let result = tokio::time::timeout(CHILD_STARTED, asked).await;
            assert!(result.is_err(), "{result:?}");
            assert_child_exits(&dir).await;
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[tokio::test]
        async fn shell_path_leaves_background_jobs_of_a_shell_that_answered() {
            let (dir, shell) = test_script(
                &format!(
                    "/bin/sleep 60 >/dev/null 2>&1 &\necho $! > \"$0.child\"\n\
                     echo {SHELL_PATH_MARKER}\necho /a/b"
                ),
                0o755,
            );
            let path = shell_path(shell.to_str().unwrap(), Duration::from_secs(30)).await;
            assert_eq!(path.unwrap(), "/a/b");
            let pid: libc::pid_t = std::fs::read_to_string(dir.join("tool.child"))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            // SAFETY: signal 0 only checks; SIGKILL goes to the test's own child.
            unsafe {
                assert_eq!(libc::kill(pid, 0), 0, "the job should still run");
                libc::kill(pid, libc::SIGKILL);
            }
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn only_a_cli_the_server_cannot_find_gets_the_shell_path() {
            let sh = OsStr::new("sh");
            let server = std::env::var_os("PATH").unwrap();
            let shell = OsStr::new("/shell/bin");
            assert_eq!(agent_path(sh, Some(&server), Some(shell)), None);
            assert_eq!(
                agent_path(
                    OsStr::new("btmux-no-such-agent"),
                    Some(&server),
                    Some(shell)
                ),
                Some(shell.into())
            );
            assert_eq!(agent_path(sh, None, Some(shell)), Some(shell.into()));
            assert_eq!(
                agent_path(OsStr::new("btmux-no-such-agent"), Some(&server), None),
                None
            );
        }

        #[test]
        fn a_file_it_cannot_execute_is_not_on_the_path() {
            use std::os::unix::fs::PermissionsExt;
            let dir = std::env::temp_dir().join(format!("btmux-limits-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(dir.join("folder")).unwrap();
            let file = dir.join("file");
            std::fs::write(&file, "").unwrap();
            let set_mode = |mode| {
                std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
            };
            let path = dir.as_os_str();
            let shell = OsStr::new("/shell/bin");

            set_mode(0o644);
            assert!(!on_path(OsStr::new("file"), path));
            assert_eq!(
                agent_path(OsStr::new("file"), Some(path), Some(shell)),
                Some(shell.into())
            );
            set_mode(0o755);
            assert!(on_path(OsStr::new("file"), path));
            assert_eq!(
                agent_path(OsStr::new("file"), Some(path), Some(shell)),
                None
            );
            assert!(!on_path(OsStr::new("folder"), path));
            std::fs::remove_dir_all(dir).unwrap();
        }

        #[tokio::test]
        async fn asks_the_shell_once_until_the_retry_is_due() {
            let start = Instant::now();
            let empty = OsStr::new("/btmux-no-such-dir");
            let mut path = ShellPath::default();
            let programs = [OsString::from("claude")];
            // A shell that can't start leaves nothing, and isn't run again before the retry.
            path.refresh(
                "btmux-no-such-shell",
                &programs,
                Some(empty),
                start,
                AskShell::Retry,
            )
            .await;
            let asked = path.asked_at;
            assert_eq!(asked, Some(start));
            path.refresh(
                "sh",
                &programs,
                Some(empty),
                start + Duration::from_secs(1),
                AskShell::Retry,
            )
            .await;
            assert_eq!(path.asked_at, asked);
            assert_eq!(path.value, None);
            let later = start + SHELL_PATH_RETRY;
            // Background polling never asks again.
            let mut once = ShellPath {
                asked_at: asked,
                ..ShellPath::default()
            };
            once.refresh("sh", &programs, Some(empty), later, AskShell::Once)
                .await;
            assert_eq!(once.asked_at, asked);
            assert!(path
                .refresh("sh", &programs, Some(empty), later, AskShell::Retry)
                .await
                .is_some());
            assert_eq!(path.asked_at, Some(later));
        }
    }
}
