//! `GET /api/health`: which optional programs the server found, and whether they work.
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use std::future::Future;
use std::pin::Pin;

use axum::body::Body;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use axum::{extract::State, Json};
use futures_util::future::join_all;
use futures_util::stream::{FuturesUnordered, StreamExt};
use serde::Serialize;

use crate::config::{Editor, LanguageServerConfig, VscodeServer};
use crate::forge::Forge;
use crate::system_info::{shell_version, version};
use crate::AppState;

/// `code --version` starts Electron, and agents start Node.
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct HealthReport {
    pub groups: Vec<HealthGroup>,
    /// The server's `PATH`, where programs are looked up.
    pub path: Vec<String>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct HealthGroup {
    pub title: String,
    pub checks: Vec<HealthCheck>,
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct HealthCheck {
    pub name: String,
    pub status: HealthStatus,
    /// A version, or a word such as "Not found".
    pub value: String,
    pub path: Option<String>,
    pub purpose: String,
    /// What is wrong, or what happens without it.
    pub note: Option<String>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub enum HealthStatus {
    Ok,
    /// Optional and absent; nothing is broken.
    Missing,
    /// A feature won't work as it should.
    Warning,
    /// Something oodi is configured to use can't run.
    Error,
}

/// What looking for a program found.
#[derive(Default)]
pub(crate) struct Probe {
    path: Option<PathBuf>,
    /// `stdout` of a successful version command.
    pub(crate) output: Option<String>,
    /// Why the program couldn't start, as opposed to failing once started.
    pub(crate) launch_error: Option<std::io::Error>,
}

/// Kills a probe and its descendants when dropped, unless released. `kill_on_drop` only
/// reaches the probe, and CLI wrappers often wait on a child.
#[cfg(unix)]
pub(crate) struct ProcessTree(libc::pid_t);

#[cfg(unix)]
impl ProcessTree {
    /// The child must lead its own process group.
    pub(crate) fn new(child: &tokio::process::Child) -> Option<Self> {
        child.id().map(|pid| Self(pid as libc::pid_t))
    }

    pub(crate) fn release(self) {
        std::mem::forget(self);
    }
}

#[cfg(unix)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        // SAFETY: killpg has no memory-safety preconditions.
        unsafe { libc::killpg(self.0, libc::SIGKILL) };
    }
}

#[cfg(windows)]
pub(crate) struct ProcessTree(windows_sys::Win32::Foundation::HANDLE);

// SAFETY: a job handle can be used from any thread.
#[cfg(windows)]
unsafe impl Send for ProcessTree {}

#[cfg(windows)]
impl ProcessTree {
    pub(crate) fn new(child: &tokio::process::Child) -> Option<Self> {
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        let process = child.raw_handle()?;
        // SAFETY: null attributes and name are allowed, and `process` is the live child's.
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let tree = Self(job);
            (AssignProcessToJobObject(job, process as _) != 0).then_some(tree)
        }
    }

    pub(crate) fn release(self) {
        // SAFETY: the handle is owned, and `forget` keeps `drop` from closing it again.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
        std::mem::forget(self);
    }
}

#[cfg(windows)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and open.
        unsafe {
            windows_sys::Win32::System::JobObjects::TerminateJobObject(self.0, 1);
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

/// `name` on `PATH`, or a path as is.
fn locate(name: &str) -> Option<PathBuf> {
    let path = Path::new(name);
    if path.components().count() > 1 {
        return path.is_file().then(|| path.to_path_buf());
    }
    #[cfg(windows)]
    {
        let name = name.strip_suffix(".exe").unwrap_or(name);
        crate::agent_launch::windows_program(name, &std::env::var_os("PATH")?)
    }
    #[cfg(not(windows))]
    crate::vscode::find_on_path(name)
}

/// `stdout` if `path` succeeds in time. Dropping this kills the program's whole tree.
async fn run(
    path: &Path,
    args: &[&str],
    timeout: Duration,
    search_path: Option<&OsStr>,
) -> std::io::Result<Option<String>> {
    let mut command = tokio::process::Command::new(path);
    if let Some(search_path) = search_path {
        command.env("PATH", search_path);
    }
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // Outside any project, whose version manager settings could apply. A missing directory
    // would look like a launch failure.
    let dir = std::env::temp_dir();
    if dir.is_dir() {
        command.current_dir(dir);
    }
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let child = command.spawn()?;
    let tree = ProcessTree::new(&child);
    let Ok(Ok(output)) = tokio::time::timeout(timeout, child.wait_with_output()).await else {
        return Ok(None);
    };
    if let Some(tree) = tree {
        tree.release();
    }
    Ok(output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned()))
}

pub(crate) async fn probe(path: Option<PathBuf>, args: &[&str], timeout: Duration) -> Probe {
    probe_with(path, args, timeout, None).await
}

/// `search_path` replaces the program's `PATH`.
async fn probe_with(
    path: Option<PathBuf>,
    args: &[&str],
    timeout: Duration,
    search_path: Option<&OsStr>,
) -> Probe {
    let Some(path) = path else {
        return Probe::default();
    };
    let (output, launch_error) = match run(&path, args, timeout, search_path).await {
        Ok(output) => (output, None),
        Err(error) => (None, Some(error)),
    };
    Probe {
        path: Some(path),
        output,
        launch_error,
    }
}

async fn version_of(path: Option<PathBuf>) -> Probe {
    probe(path, &["--version"], PROBE_TIMEOUT).await
}

/// Found and run as plan limits run it: with the pane shell's `PATH` if the server's lacks it.
async fn agent_version(name: &str, search_path: Option<OsString>) -> Probe {
    let Some(search_path) = search_path else {
        return version_of(locate(name)).await;
    };
    let path = crate::agent_limits::find_in(OsStr::new(name), &search_path);
    probe_with(path, &["--version"], PROBE_TIMEOUT, Some(&search_path)).await
}

/// Found as forge status runs it.
async fn forge_cli_version(shell: &str, forge: crate::forge::Forge) -> Probe {
    let program = forge.program();
    let [path] = crate::agent_limits::programs_paths(
        shell,
        [OsString::from(program)],
        crate::agent_limits::AskShell::Retry,
    )
    .await;
    agent_version(program, path).await
}

fn check(name: &str, purpose: &str, status: HealthStatus, value: impl Into<String>) -> HealthCheck {
    HealthCheck {
        name: name.into(),
        status,
        value: value.into(),
        path: None,
        purpose: purpose.into(),
        note: None,
    }
}

impl HealthCheck {
    fn note(mut self, note: impl Into<String>) -> Self {
        self.note = Some(note.into());
        self
    }
}

fn display(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A program that should report a version. `missing` is its status and note when absent.
fn program(
    name: &str,
    purpose: &str,
    probe: Probe,
    missing: (HealthStatus, Option<String>),
) -> HealthCheck {
    let Some(path) = probe.path else {
        return HealthCheck {
            note: missing.1,
            ..check(name, purpose, missing.0, "Not found")
        };
    };
    let version = probe.output.as_deref().and_then(version);
    let mut result = check(
        name,
        purpose,
        if version.is_some() {
            HealthStatus::Ok
        } else {
            HealthStatus::Warning
        },
        version.unwrap_or("Found"),
    );
    result.path = Some(display(&path));
    if version.is_none() {
        result.note = Some("Found, but it didn't report a version, so it may not run.".into());
    }
    result
}

/// A program with no version command worth running.
fn present(
    name: &str,
    purpose: &str,
    path: Option<PathBuf>,
    missing: Option<String>,
) -> HealthCheck {
    match path {
        Some(path) => HealthCheck {
            path: Some(display(&path)),
            ..check(name, purpose, HealthStatus::Ok, "Found")
        },
        None => HealthCheck {
            note: missing,
            ..check(name, purpose, HealthStatus::Missing, "Not found")
        },
    }
}

/// Absent is an error only for the configured editor.
fn optional_editor(configured: bool, name: &str) -> (HealthStatus, Option<String>) {
    if configured {
        (
            HealthStatus::Error,
            Some(format!("The editor setting needs {name}.")),
        )
    } else {
        (HealthStatus::Missing, None)
    }
}

fn neovim(probe: Probe, configured: bool, started_usable: bool) -> HealthCheck {
    let purpose = "The built-in Neovim surface.";
    let suitable = probe
        .output
        .as_deref()
        .map(crate::ws::nvim::supported_version);
    let mut result = program(
        "Neovim",
        purpose,
        probe,
        optional_editor(configured, "Neovim"),
    );
    let (major, minor) = crate::ws::nvim::MIN_VERSION;
    match suitable {
        Some(false) => {
            result.status = if configured {
                HealthStatus::Error
            } else {
                HealthStatus::Warning
            };
            result.note = Some(format!("Needs Neovim {major}.{minor} or newer."));
        }
        // `nvim::available` is checked once.
        Some(true) if !started_usable => {
            result.status = HealthStatus::Warning;
            result.note = Some("Installed after oodi started. Restart oodi to use it.".into());
        }
        _ => {}
    }
    result
}

/// A surface whose server needs Unix.
fn unix_only(mut result: HealthCheck) -> HealthCheck {
    if cfg!(windows) {
        result.status = HealthStatus::Missing;
        result.value = "Unsupported".into();
        result.note = Some("Not available on Windows yet.".into());
    }
    result
}

fn ripgrep(probe: Probe, grep: bool) -> HealthCheck {
    let missing = if grep {
        (
            HealthStatus::Missing,
            Some("Content search falls back to grep, which is slower.".into()),
        )
    } else {
        (
            HealthStatus::Warning,
            Some("Content search needs ripgrep or grep.".into()),
        )
    };
    program(
        "ripgrep",
        "Content search in the file browser.",
        probe,
        missing,
    )
}

fn fd(probe: Probe) -> HealthCheck {
    let missing = if cfg!(windows) {
        (HealthStatus::Warning, Some("File search needs fd.".into()))
    } else {
        (
            HealthStatus::Missing,
            Some("File search falls back to find, which ignores .gitignore.".into()),
        )
    };
    program("fd", "File search in the file browser.", probe, missing)
}

fn config_check(file: Option<&str>, error: Option<&str>) -> HealthCheck {
    let purpose = "Settings, keybindings, and themes.";
    let mut result = match error {
        Some(error) => check("Config file", purpose, HealthStatus::Error, "Invalid").note(error),
        None if file.is_some_and(|file| Path::new(file).is_file()) => {
            check("Config file", purpose, HealthStatus::Ok, "Loaded")
        }
        None => check("Config file", purpose, HealthStatus::Ok, "Using defaults"),
    };
    result.path = file.map(str::to_string);
    result
}

async fn shell_check(shell: String) -> HealthCheck {
    let purpose = "What new panes run.";
    let argv = crate::shell::argv(&shell);
    let path = argv.first().and_then(|program| locate(program));
    let Some(path) = path else {
        return check("Default shell", purpose, HealthStatus::Error, "Not found")
            .note(format!("New panes can't start {shell}."));
    };
    let (value, launch_error) = shell_version(&shell, PROBE_TIMEOUT).await;
    let result = match launch_error {
        Some(error) => check("Default shell", purpose, HealthStatus::Error, "Can't run")
            .note(format!("New panes can't start {shell}: {error}.")),
        // Not every shell takes `--version`, so failing it says nothing.
        None => check("Default shell", purpose, HealthStatus::Ok, value),
    };
    HealthCheck {
        path: Some(display(&path)),
        ..result
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/health",
    tag = "Server",
    operation_id = "health",
    summary = "Check optional programs",
    responses(
        (status = 200, description = "Which optional programs the server found and whether they run", body = HealthReport),
    ),
))]
pub async fn handle(State(state): State<AppState>) -> Json<HealthReport> {
    let plan = plan(&state).await;
    let groups = join_all(plan.groups.into_iter().map(|(title, checks)| async move {
        let checks = join_all(checks.into_iter().map(|c| c.check)).await;
        HealthGroup { title, checks }
    }))
    .await;
    Json(HealthReport {
        groups,
        path: plan.path,
    })
}

/// `GET /api/health/stream`: the checks, then each result as it finishes, as
/// newline-delimited JSON. Dropping the response kills the probes.
pub async fn stream(State(state): State<AppState>) -> Response {
    let plan = plan(&state).await;
    let start = HealthEvent::Plan {
        groups: plan
            .groups
            .iter()
            .map(|(title, checks)| HealthGroupPlan {
                title: title.clone(),
                checks: checks.iter().map(|c| c.name.clone()).collect(),
            })
            .collect(),
        path: plan.path,
    };
    let pending: FuturesUnordered<_> = plan
        .groups
        .into_iter()
        .enumerate()
        .flat_map(|(group, (_, checks))| {
            checks
                .into_iter()
                .enumerate()
                .map(move |(index, c)| async move {
                    HealthEvent::Check {
                        group,
                        index,
                        check: c.check.await,
                    }
                })
        })
        .collect();
    let events = futures_util::stream::once(async { start }).chain(pending);
    let body = events.map(|event| {
        let mut line = serde_json::to_string(&event).expect("health events serialize");
        line.push('\n');
        Ok::<_, std::convert::Infallible>(line)
    });
    (
        [
            (header::CONTENT_TYPE, "application/x-ndjson"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Body::from_stream(body),
    )
        .into_response()
}

/// What `/api/health/stream` sends.
#[derive(Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum HealthEvent {
    /// First: every check, in order, before any has finished.
    Plan {
        groups: Vec<HealthGroupPlan>,
        path: Vec<String>,
    },
    /// The check at `index` in group `group`.
    Check {
        group: usize,
        index: usize,
        check: HealthCheck,
    },
}

#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct HealthGroupPlan {
    pub title: String,
    /// Check names.
    pub checks: Vec<String>,
}

/// A check not yet run, named so clients can list it while it runs.
struct Planned {
    name: String,
    check: Pin<Box<dyn Future<Output = HealthCheck> + Send>>,
}

/// `check` gets the name to report.
fn planned<F>(name: impl Into<String>, check: impl FnOnce(String) -> F) -> Planned
where
    F: Future<Output = HealthCheck> + Send + 'static,
{
    let name = name.into();
    Planned {
        check: Box::pin(check(name.clone())),
        name,
    }
}

/// A forge's CLI, for its pull requests on panes and tasks.
fn forge_cli(name: &str, forge: Forge, shell: String) -> Planned {
    planned(name, move |name| async move {
        let purpose = format!(
            "{} and CI status on panes in {} repos, and tasks' {}s there.",
            match forge {
                Forge::Gitlab => "Merge request",
                Forge::Github | Forge::Gitea => "Pull request",
            },
            forge.name(),
            forge.change(),
        );
        program(
            &name,
            &purpose,
            forge_cli_version(&shell, forge).await,
            (HealthStatus::Missing, None),
        )
    })
}

struct Plan {
    groups: Vec<(String, Vec<Planned>)>,
    path: Vec<String>,
}

/// Found and run as plan limits run it: with the pane shell's `PATH` if the server's lacks it.
async fn agent_check(
    name: String,
    program_name: &str,
    purpose: &str,
    shell: String,
) -> HealthCheck {
    let [path] = crate::agent_limits::programs_paths(
        &shell,
        [OsString::from(program_name)],
        crate::agent_limits::AskShell::Retry,
    )
    .await;
    program(
        &name,
        purpose,
        agent_version(program_name, path).await,
        (HealthStatus::Missing, None),
    )
}

/// One of the native editor's language servers, found as it finds them.
async fn language_server(
    name: String,
    server: LanguageServerConfig,
    purpose: String,
    shell: String,
) -> HealthCheck {
    let path = crate::native_editor::lsp::process::locate(&server, &shell)
        .await
        .map(|(path, _)| path);
    let missing =
        (!server.fallbacks.is_empty()).then(|| format!("Looked for {}.", server.program_names()));
    present(&name, &purpose, path, missing)
}

/// The language servers some language uses: name, config, and purpose.
fn language_servers() -> Vec<(String, LanguageServerConfig, String)> {
    let config = crate::native_editor::lsp::config::current();
    config
        .servers
        .iter()
        .filter_map(|(name, server)| {
            let languages: Vec<&str> = config
                .languages
                .iter()
                .filter(|l| l.language_servers.contains(name))
                .map(|l| l.name.as_str())
                .collect();
            (!languages.is_empty() && !server.command.is_empty()).then(|| {
                let mut purpose = format!("The native editor's {}.", languages.join(", "));
                if name == "typescript-language-server" && !config.typescript_7.is_empty() {
                    purpose.push_str(" Workspaces with TypeScript 7 run its own server instead.");
                }
                (name.clone(), server.clone(), purpose)
            })
        })
        .collect()
}

/// Every check, named, none started.
async fn plan(state: &AppState) -> Plan {
    let (shell, editor, vscode_kind, config_error, config_file) = {
        let state = state.read().await;
        let config = state.config();
        (
            state.shell().to_string(),
            config.editor,
            config.vscode.server,
            config.config_error.clone(),
            crate::config::config_path().map(|path| display(&path)),
        )
    };
    let vscode_name = match vscode_kind {
        VscodeServer::Code => "VS Code",
        VscodeServer::OpenvscodeServer => "openvscode-server",
    };

    let mut tools = vec![
        planned("Git", |name| async move {
            program(
                &name,
                "Git mode, worktrees, and the branch names on sessions.",
                version_of(locate("git")).await,
                (
                    HealthStatus::Warning,
                    Some("Git mode and worktrees won't work.".into()),
                ),
            )
        }),
        forge_cli("GitHub CLI", Forge::Github, shell.clone()),
        forge_cli("GitLab CLI", Forge::Gitlab, shell.clone()),
        forge_cli("Gitea CLI", Forge::Gitea, shell.clone()),
        planned("Tailscale", |name| async move {
            let path = crate::tailscale::PROGRAMS
                .iter()
                .find_map(|name| locate(name));
            program(
                &name,
                "The --tailscale option, for reaching oodi from your tailnet.",
                probe(path, &["version"], PROBE_TIMEOUT).await,
                (HealthStatus::Missing, None),
            )
        }),
    ];
    if cfg!(unix) {
        tools.push(planned("Multipass", |name| async move {
            program(
                &name,
                "Sandboxed sessions, in a Multipass VM.",
                version_of(crate::multipass::program()).await,
                (HealthStatus::Missing, None),
            )
        }));
        tools.push(planned("lsof", |name| async move {
            present(
                &name,
                "Finding a pane's foreground Neovim to open files in.",
                locate("lsof"),
                None,
            )
        }));
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        tools.push(planned(opener, |name| async move {
            present(
                &name,
                "Opening binary files from the file browser.",
                locate(opener),
                Some("Binary files won't open on the server's desktop.".into()),
            )
        }));
    }

    let agent = |name: &str, program_name: &'static str, purpose: &'static str| {
        let shell = shell.clone();
        planned(name, move |name| {
            agent_check(name, program_name, purpose, shell)
        })
    };
    let agents = vec![
        agent(
            "Claude Code",
            "claude",
            "Plan limits in the Agents view, and usage through oodi claude.",
        ),
        agent(
            "Codex",
            "codex",
            "Plan limits in the Agents view, and usage through oodi codex.",
        ),
        agent("Antigravity CLI", "agy", "Plan limits in the Agents view."),
        agent(
            "Grok Build",
            "grok",
            "Plan limits in the Agents view, and usage through oodi grok.",
        ),
    ];

    // Not run: some start serving instead of printing a version.
    let servers = language_servers()
        .into_iter()
        .map(|(name, server, purpose)| {
            let shell = shell.clone();
            planned(name, move |name| {
                language_server(name, server, purpose, shell)
            })
        })
        .collect();

    let groups = vec![
        (
            "Server".to_string(),
            vec![
                planned("Config file", |_| async move {
                    config_check(config_file.as_deref(), config_error.as_deref())
                }),
                planned("Default shell", |_| shell_check(shell.clone())),
            ],
        ),
        (
            "Surfaces".to_string(),
            vec![
                planned("Neovim", |_| async move {
                    neovim(
                        version_of(locate("nvim")).await,
                        editor == Editor::Neovim,
                        crate::ws::nvim::available(),
                    )
                }),
                planned(vscode_name, |name| async move {
                    unix_only(program(
                        &name,
                        "The built-in VS Code surface.",
                        version_of(crate::vscode::program(vscode_kind)).await,
                        optional_editor(editor == Editor::Vscode, &name),
                    ))
                }),
                planned("Chrome or Chromium", |name| async move {
                    unix_only(program(
                        &name,
                        "The built-in browser surface.",
                        version_of(crate::browser::program()).await,
                        (HealthStatus::Missing, None),
                    ))
                }),
            ],
        ),
        ("Agents".to_string(), agents),
        (
            "Search".to_string(),
            vec![
                planned("ripgrep", |_| async move {
                    ripgrep(version_of(locate("rg")).await, locate("grep").is_some())
                }),
                planned("fd", |_| async move {
                    fd(version_of(locate("fd").or_else(|| locate("fdfind"))).await)
                }),
                planned("fzf", |name| async move {
                    program(
                        &name,
                        "What oodi fzf runs when a menu won't do; also for your shell and Neovim plugins.",
                        version_of(crate::fzf::real_fzf()).await,
                        (
                            HealthStatus::Missing,
                            Some("oodi fzf can only show its menu.".into()),
                        ),
                    )
                }),
            ],
        ),
        ("Tools".to_string(), tools),
        ("Language servers".to_string(), servers),
    ];
    Plan {
        groups,
        path: std::env::var_os("PATH")
            .map(|path| {
                std::env::split_paths(&path)
                    .map(|dir| display(&dir))
                    .collect()
            })
            .unwrap_or_default(),
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn found(output: Option<&str>) -> Probe {
        Probe {
            path: Some(PathBuf::from("/bin/tool")),
            output: output.map(str::to_string),
            launch_error: None,
        }
    }

    #[test]
    fn programs_report_their_versions() {
        let missing = (HealthStatus::Missing, None);
        let result = program("x", "", found(Some("ripgrep 14.1.1\n")), missing);
        assert_eq!(result.status, HealthStatus::Ok);
        assert_eq!(result.value, "14.1.1");
        assert_eq!(result.path.as_deref(), Some("/bin/tool"));
    }

    #[test]
    fn a_program_that_fails_to_run_warns() {
        let result = program("x", "", found(None), (HealthStatus::Missing, None));
        assert_eq!(result.status, HealthStatus::Warning);
        assert!(result.note.is_some());
    }

    #[test]
    fn neovim_needs_a_supported_version() {
        let old = || found(Some("NVIM v0.11.4\nBuild type: Release"));
        assert_eq!(neovim(old(), false, false).status, HealthStatus::Warning);
        assert_eq!(neovim(old(), true, false).status, HealthStatus::Error);

        let new = || found(Some("NVIM v0.13.0-dev-123+gabc\n"));
        let result = neovim(new(), true, true);
        assert_eq!(result.status, HealthStatus::Ok);
        assert_eq!(result.value, "0.13.0");
        // Checked once at startup, so the surface isn't offered yet.
        let result = neovim(new(), false, false);
        assert_eq!(result.status, HealthStatus::Warning);
        assert!(result.note.unwrap().contains("Restart"));
    }

    #[test]
    fn only_the_configured_editor_is_an_error_when_absent() {
        let absent = neovim(Probe::default(), false, false);
        assert_eq!(absent.status, HealthStatus::Missing);
        assert_eq!(absent.value, "Not found");
        let absent = neovim(Probe::default(), true, false);
        assert_eq!(absent.status, HealthStatus::Error);
    }

    #[test]
    fn search_fallbacks_are_not_problems() {
        let result = ripgrep(Probe::default(), true);
        assert_eq!(result.status, HealthStatus::Missing);
        assert!(result.note.unwrap().contains("grep"));
        assert_eq!(
            ripgrep(Probe::default(), false).status,
            HealthStatus::Warning
        );
    }

    #[test]
    fn config_errors_are_reported() {
        let result = config_check(Some("/nonexistent/config.toml"), Some("bad key"));
        assert_eq!(result.status, HealthStatus::Error);
        assert_eq!(result.note.as_deref(), Some("bad key"));
        let result = config_check(Some("/nonexistent/config.toml"), None);
        assert_eq!(result.status, HealthStatus::Ok);
        assert_eq!(result.value, "Using defaults");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn probes_run_programs_and_give_up_on_hung_ones() {
        let mut dirs = Vec::new();
        let mut script = |body: &str| {
            let (dir, path) = test_script(body, 0o755);
            dirs.push(dir);
            Some(path)
        };
        let timeout = Duration::from_secs(30);

        let ok = probe(script("echo tool 1.2.3"), &["--version"], timeout).await;
        assert_eq!(ok.output.as_deref(), Some("tool 1.2.3\n"));
        let failed = probe(script("echo 1.2.3; exit 1"), &[], timeout).await;
        assert!(failed.path.is_some() && failed.output.is_none());
        let hung = probe(script("exec sleep 60"), &[], Duration::from_millis(50)).await;
        assert!(hung.path.is_some() && hung.output.is_none());
        assert!(probe(None, &[], timeout).await.path.is_none());
        for dir in dirs {
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn timeouts_kill_descendants() {
        // `cmd` waits on `ping`, which holds its redirected output open until it exits.
        let name = format!("oodi-health-{}.txt", uuid::Uuid::new_v4());
        let command = format!("ping -n 60 127.0.0.1 > {name}");
        let hung = probe(
            Some("cmd".into()),
            &["/c", &command],
            Duration::from_secs(2),
        )
        .await;
        assert!(hung.output.is_none() && hung.launch_error.is_none());
        let file = std::env::temp_dir().join(name);
        assert!(file.exists());
        for _ in 0..200 {
            if std::fs::remove_file(&file).is_ok() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("ping outlived its probe");
    }

    #[cfg(unix)]
    pub(crate) fn test_script(body: &str, mode: u32) -> (PathBuf, PathBuf) {
        let dir = std::env::temp_dir().join(format!("oodi-health-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tool");
        write_script(&path, &format!("#!/bin/sh\n{body}"), mode);
        (dir, path)
    }

    /// Writes a program a test runs. Written by a child: a write fd here
    /// could leak into a concurrent test's fork and make running the script
    /// fail with ETXTBSY.
    #[cfg(unix)]
    pub(crate) fn write_script(path: &Path, contents: &str, mode: u32) {
        use std::os::unix::fs::PermissionsExt;
        let written = std::process::Command::new("/bin/sh")
            .args(["-c", "printf '%s\\n' \"$2\" > \"$1\"", "sh"])
            .arg(path)
            .arg(contents)
            .status()
            .unwrap();
        assert!(written.success());
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    /// Polls `done` on a blocking thread until it holds, or for a minute, a
    /// bound only for failures. A blocking task also holds a paused clock still.
    #[cfg(unix)]
    async fn poll_blocking(done: impl Fn() -> bool + Send + 'static) -> bool {
        tokio::task::spawn_blocking(move || {
            let start = std::time::Instant::now();
            while !done() {
                if start.elapsed() > Duration::from_secs(60) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            true
        })
        .await
        .unwrap()
    }

    /// The pid of the child `spawns_child` started, once it has.
    #[cfg(unix)]
    pub(crate) async fn child_started(dir: &Path) -> libc::pid_t {
        let file = dir.join("tool.child");
        let polled = file.clone();
        assert!(
            poll_blocking(move || polled.exists()).await,
            "the script never started its child"
        );
        std::fs::read_to_string(file)
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    /// Runs `run`, whose timeout is on a paused clock, holding the clock
    /// still until the script's child started, so the timeout fires after
    /// that however slowly the script starts.
    #[cfg(unix)]
    pub(crate) async fn once_child_started<T>(dir: &Path, run: impl Future<Output = T>) -> T {
        tokio::join!(run, child_started(dir)).0
    }

    /// Drops `run` once the script's child started.
    #[cfg(unix)]
    pub(crate) async fn cancel_once_child_started<T>(dir: &Path, run: impl Future<Output = T>) {
        tokio::select! {
            _ = run => panic!("finished before its child started"),
            _ = child_started(dir) => {}
        }
    }

    /// Waits for the process whose pid `spawns_child` recorded to exit.
    #[cfg(unix)]
    pub(crate) async fn assert_child_exits(dir: &Path) {
        let pid = child_started(dir).await;
        // SAFETY: signal 0 only checks that the process exists.
        if !poll_blocking(move || unsafe { libc::kill(pid, 0) } != 0).await {
            // SAFETY: as above; this pid is the test's own stray child.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            panic!("child {pid} outlived its probe");
        }
    }

    /// Starts a child without `exec` and records its pid, whole, once it runs.
    /// The child outlives `assert_child_exits`' wait by far, so only a kill ends
    /// it in time.
    #[cfg(unix)]
    pub(crate) fn spawns_child(end: &str) -> String {
        format!("/bin/sleep 3600 &\necho $! > \"$0.pid\" && mv \"$0.pid\" \"$0.child\"\n{end}")
    }

    /// A timeout for runs on a paused clock: through `once_child_started`,
    /// it fires once the script's child started.
    #[cfg(unix)]
    pub(crate) const CHILD_STARTED: Duration = Duration::from_secs(2);

    #[cfg(unix)]
    #[tokio::test(start_paused = true)]
    async fn timeouts_kill_descendants() {
        for end in ["wait", "exit 0"] {
            // After `exit 0` the child still holds `stdout`, so the probe times out too.
            let (dir, path) = test_script(&spawns_child(end), 0o755);
            let hung = once_child_started(&dir, probe(Some(path), &[], CHILD_STARTED)).await;
            assert!(hung.output.is_none() && hung.launch_error.is_none());
            assert_child_exits(&dir).await;
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancelling_a_probe_kills_descendants() {
        let (dir, path) = test_script(&spawns_child("wait"), 0o755);
        let probed = probe(Some(path), &[], Duration::from_secs(30));
        cancel_once_child_started(&dir, probed).await;
        assert_child_exits(&dir).await;
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn agents_run_with_the_path_they_were_found_on() {
        let (dir, _) = test_script("echo \"tool $PATH\"", 0o755);
        let found = agent_version("tool", Some(dir.clone().into())).await;
        assert_eq!(found.path, Some(dir.join("tool")));
        assert_eq!(found.output, Some(format!("tool {}\n", dir.display())));
        let missing = agent_version("oodi-no-such-agent", Some(dir.clone().into())).await;
        assert!(missing.path.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn an_unlaunchable_shell_is_an_error() {
        let (dir, path) = test_script("exit 0", 0o644);
        let result = shell_check(display(&path)).await;
        assert_eq!(result.status, HealthStatus::Error);
        assert_eq!(result.value, "Can't run");
        assert!(result.note.unwrap().contains("ermission denied"));
        assert_eq!(result.path, Some(display(&path)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_shell_without_a_version_command_is_fine() {
        let (dir, path) = test_script("echo 'illegal option --version'; exit 2", 0o755);
        let result = shell_check(display(&path)).await;
        assert_eq!(result.status, HealthStatus::Ok);
        assert_eq!(result.value, "tool");
        assert_eq!(result.note, None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
