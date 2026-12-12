//! Sandboxed sessions: shells in one shared Multipass instance, with host
//! directories mounted at the same paths so cwds mean the same on both sides.
//! A pane runs `oodi guest-shell`, which creates, starts, and sets up the
//! instance, printing progress in the pane, then execs `multipass exec`.
//! Guests reach the server through a listener on the bridge address, with a
//! token scoped to guest panes (`auth::guest_route`).

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    net::IpAddr,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

use axum::{http::StatusCode, response::IntoResponse, Json};
use serde::{Deserialize, Serialize};

use crate::config::MultipassConfig;
use crate::tasks::AgentCli;

/// Where the guest's oodi lives, for hooks and `oodi` commands.
pub const GUEST_BIN: &str = "/usr/local/bin/oodi";

#[derive(
    Serialize,
    Deserialize,
    Clone,
    Copy,
    Debug,
    Default,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Hash,
    clap::ValueEnum,
)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub enum GuestShell {
    #[default]
    Bash,
    Zsh,
    Fish,
}

impl GuestShell {
    /// The guest shell named like the shell `program`.
    pub fn of(program: &str) -> Option<Self> {
        let argv = crate::shell::argv(program);
        let name = Path::new(argv.first()?).file_name()?.to_str()?;
        match name.trim_end_matches(".exe") {
            "bash" => Some(Self::Bash),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Bash => "bash",
            Self::Zsh => "zsh",
            Self::Fish => "fish",
        }
    }
}

pub fn program() -> Option<PathBuf> {
    crate::vscode::find_on_path("multipass").or_else(|| {
        // A service's PATH lacks /usr/local/bin and /snap/bin.
        [
            "/usr/local/bin/multipass",
            "/snap/bin/multipass",
            "/opt/homebrew/bin/multipass",
        ]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
    })
}

/// Whether sandboxed sessions can run here.
pub fn available() -> bool {
    cfg!(unix) && program().is_some()
}

static PROFILE: OnceLock<Option<String>> = OnceLock::new();

pub fn set_profile(profile: Option<String>) {
    let _ = PROFILE.set(profile);
}

/// The shared instance: `instance`, else `oodi-sandbox` with the profile.
pub fn instance_name(config: &MultipassConfig) -> String {
    if let Some(name) = &config.instance {
        return name.clone();
    }
    match PROFILE.get().cloned().flatten() {
        Some(profile) => format!("oodi-sandbox-{profile}"),
        None => "oodi-sandbox".into(),
    }
}

/// A directory to mount, canonical. Refuses the home directory and its
/// ancestors, which would hand the guest everything isolation hides.
pub fn check_mount(path: &str) -> Result<String, String> {
    let expanded = crate::config::expand_home(path);
    if !expanded.is_absolute() {
        return Err(format!("{path}: use an absolute path"));
    }
    let canonical = expanded
        .canonicalize()
        .map_err(|e| format!("{path}: {e}"))?;
    if !canonical.is_dir() {
        return Err(format!("{path}: not a directory"));
    }
    let home = dirs::home_dir().and_then(|home| home.canonicalize().ok());
    if canonical.parent().is_none() || home.is_some_and(|home| home.starts_with(&canonical)) {
        return Err(format!(
            "{}: mount a project directory, not your home directory or above it",
            canonical.display()
        ));
    }
    let canonical = canonical.to_string_lossy().into_owned();
    if canonical.contains(':') {
        return Err(format!("{canonical}: Multipass can't mount paths with ':'"));
    }
    Ok(canonical)
}

/// Checked, deduplicated mounts, plus the git dir each worktree root keeps
/// outside its mount (a linked worktree's repository, a submodule's), without
/// which Git in the guest finds no repository.
pub fn mounts(requested: &[String]) -> Result<Vec<String>, String> {
    let mut mounts: Vec<String> = Vec::new();
    for mount in requested {
        let mount = check_mount(mount.trim())?;
        if !mounts.contains(&mount) {
            mounts.push(mount);
        }
    }
    if mounts.is_empty() {
        return Err("choose a directory to mount".into());
    }
    for mount in mounts.clone() {
        let Some(git_dir) = external_git_dir(Path::new(&mount)) else {
            continue;
        };
        if !mounts.iter().any(|m| Path::new(&git_dir).starts_with(m)) {
            mounts.push(check_mount(&git_dir)?);
        }
    }
    Ok(mounts)
}

/// `mounts` plus `dir`, with the git dir it needs, unless a mount has it.
pub fn with_mount(mounts: &[String], dir: &Path) -> Result<Option<Vec<String>>, String> {
    let dir = check_mount(&dir.to_string_lossy())?;
    if mounts
        .iter()
        .any(|mount| Path::new(&dir).starts_with(mount))
    {
        return Ok(None);
    }
    let mut requested = mounts.to_vec();
    requested.push(dir);
    self::mounts(&requested).map(Some)
}

/// The git dir a worktree root at `dir` names in its `.git` file.
fn external_git_dir(dir: &Path) -> Option<String> {
    if !dir.join(".git").is_file() {
        return None;
    }
    let (git, _) = crate::pane_git::worktree_of(dir)?;
    (Path::new(&git.worktree_root) == dir).then_some(git.repo_id)
}

/// A pane's guest.
#[derive(Debug)]
pub struct Guest {
    pub instance: String,
    /// Grows as worktrees are added to the session.
    pub mounts: std::sync::RwLock<Vec<String>>,
    pub shell: GuestShell,
    pub config: MultipassConfig,
}

impl Guest {
    /// Whether an OSC 7 host names the guest.
    pub fn is_host(&self, host: &str) -> bool {
        let label = |name: &str| {
            name.split('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase()
        };
        host.is_empty()
            || host.eq_ignore_ascii_case("localhost")
            || label(host) == label(&self.instance)
    }

    /// Whether a guest path is a mounted host path.
    pub fn mounted(&self, path: &str) -> bool {
        self.mounts
            .read()
            .unwrap()
            .iter()
            .any(|mount| Path::new(path).starts_with(mount))
    }

    pub fn add_mounts(&self, added: &[String]) {
        let mut mounts = self.mounts.write().unwrap();
        for mount in added {
            if !mounts.contains(mount) {
                mounts.push(mount.clone());
            }
        }
    }

    /// `oodi guest-shell` arguments for a shell in `cwd`. Unless `exact`, as
    /// for a guest caller's directory, one outside the mounts is the first mount.
    pub fn wrapper_args(&self, cwd: Option<&str>, exact: bool) -> Vec<String> {
        let mut args = vec![
            "guest-shell".to_string(),
            "--instance".into(),
            self.instance.clone(),
            "--shell".into(),
            self.shell.name().into(),
            "--cpus".into(),
            self.config.cpus.to_string(),
            "--memory".into(),
            self.config.memory.clone(),
            "--disk".into(),
            self.config.disk.clone(),
        ];
        if let Some(image) = &self.config.image {
            args.extend(["--image".into(), image.clone()]);
        }
        if let Some(cloud_init) = &self.config.cloud_init {
            args.extend(["--cloud-init".into(), cloud_init.clone()]);
        }
        let mounts = self.mounts.read().unwrap();
        for mount in mounts.iter() {
            args.extend(["--mount".into(), mount.clone()]);
        }
        for path in &self.config.copy {
            args.extend(["--copy".into(), path.clone()]);
        }
        let cwd = cwd
            .filter(|cwd| exact || self.mounted(cwd))
            .or(mounts.first().map(String::as_str));
        if let Some(cwd) = cwd {
            args.extend(["--cwd".into(), cwd.to_string()]);
        }
        args
    }
}

#[derive(clap::Args, Clone, Debug)]
pub struct GuestShellArgs {
    #[arg(long)]
    instance: String,
    #[arg(long, value_enum)]
    shell: GuestShell,
    #[arg(long = "mount")]
    mounts: Vec<String>,
    #[arg(long)]
    cwd: Option<String>,
    /// Unset: oodi's agent image (`agent_image`).
    #[arg(long)]
    image: Option<String>,
    #[arg(long)]
    cpus: u32,
    #[arg(long)]
    memory: String,
    #[arg(long)]
    disk: String,
    #[arg(long)]
    cloud_init: Option<String>,
    #[arg(long = "copy")]
    copies: Vec<String>,
    /// A popup's command line, run instead of the shell.
    #[arg(long)]
    run: Option<String>,
    /// A popup's program and arguments, run instead of the shell.
    #[arg(last = true)]
    exec: Vec<String>,
}

impl GuestShellArgs {
    fn is_popup(&self) -> bool {
        self.run.is_some() || !self.exec.is_empty()
    }
}

/// Installs tools agents expect, the shells, and Neovim (`extras/image`).
const PROVISION: &str = include_str!("../extras/image/provision.sh");
/// Installs the agents (`extras/image`).
const INSTALL_AGENTS: &str = include_str!("../extras/image/install-agents.sh");

const FIRSTBOOT_DISABLED: &str = "An oodi sandbox: its server runs on the host.\n";

/// The default cloud-init: the shared provisioning scripts, run from `runcmd`
/// so their output reaches the log `LogTail` shows. Base64 keeps them out of
/// YAML's indentation rules.
fn cloud_init() -> String {
    use base64::Engine;
    let mut out = String::from("#cloud-config\nwrite_files:\n");
    // On the agent image, this keeps oodi-firstboot.service from running a
    // server in the guest: the sandbox's oodi runs on the host.
    let disabled = base64::engine::general_purpose::STANDARD.encode(FIRSTBOOT_DISABLED);
    out.push_str(&format!(
        "  - path: /etc/oodi/firstboot.disabled\n    permissions: \"0644\"\n    encoding: b64\n    content: {disabled}\n"
    ));
    let scripts = [
        ("provision.sh", PROVISION),
        ("install-agents.sh", INSTALL_AGENTS),
    ];
    for (name, script) in scripts {
        let encoded = base64::engine::general_purpose::STANDARD.encode(script);
        out.push_str(&format!(
            "  - path: /usr/local/lib/oodi/{name}\n    permissions: \"0755\"\n    encoding: b64\n    content: {encoded}\n"
        ));
    }
    // runcmd is one sh script, which otherwise goes on after a failure.
    out.push_str("runcmd:\n  - set -e\n");
    for (name, _) in scripts {
        out.push_str(&format!("  - bash /usr/local/lib/oodi/{name}\n"));
    }
    out
}

/// Shell integration: OSC 7 with the guest's hostname, which the server maps
/// back to host paths under mounts, and OSC 133 marks, from which it tells
/// the shell's prompt from a running program (`Probe`).
const BASH_INTEGRATION: &str = r#"# oodi: cwd and prompt marks in oodi panes.
case ":$PATH:" in *":$HOME/.local/bin:"*) ;; *) PATH="$HOME/.local/bin:$PATH" ;; esac
if [ -n "$BASH_VERSION" ] && [ "$TERM_PROGRAM" = oodi ]; then
  __oodi_prompt() {
    local s=$? p=${PWD//%/%25}
    printf '\e]7;file://%s%s\a\e]133;A\a' "$HOSTNAME" "${p// /%20}"
    return $s
  }
  PROMPT_COMMAND="__oodi_prompt${PROMPT_COMMAND:+;$PROMPT_COMMAND}"
  PS0='\e]133;C\a'"${PS0:-}"
fi
"#;

const ZSH_INTEGRATION: &str = r#"# oodi: cwd and prompt marks in oodi panes.
if [[ $TERM_PROGRAM == oodi ]]; then
  path=(~/.local/bin $path)
  __oodi_precmd() {
    local p=${PWD//\%/%25}
    printf '\e]7;file://%s%s\a\e]133;A\a' "$HOST" "${p// /%20}"
  }
  __oodi_preexec() { printf '\e]133;C\a' }
  autoload -Uz add-zsh-hook
  add-zsh-hook precmd __oodi_precmd
  add-zsh-hook preexec __oodi_preexec
fi
"#;

const FISH_INTEGRATION: &str = r#"# oodi: cwd and prompt marks in oodi panes.
if test "$TERM_PROGRAM" = oodi
    fish_add_path -g ~/.local/bin
    function __oodi_prompt --on-event fish_prompt
        set -l p (string replace -a % %25 -- $PWD | string replace -a ' ' %20)
        printf '\e]7;file://%s%s\a\e]133;A\a' $hostname "$p"
    end
    function __oodi_preexec --on-event fish_preexec
        printf '\e]133;C\a'
    end
end
"#;

/// Installs the shell integration and makes sure `shell` exists. Idempotent.
fn integration_script(shell: GuestShell) -> String {
    format!(
        r#"set -e
mkdir -p /etc/oodi /etc/fish/conf.d
cat > /etc/profile.d/oodi.sh <<'OODI_EOF'
{BASH_INTEGRATION}OODI_EOF
cat > /etc/oodi/oodi.zsh <<'OODI_EOF'
{ZSH_INTEGRATION}OODI_EOF
cat > /etc/fish/conf.d/oodi-guest.fish <<'OODI_EOF'
{FISH_INTEGRATION}OODI_EOF
if [ -f /etc/zsh/zshrc ] && ! grep -q oodi.zsh /etc/zsh/zshrc; then
  echo '[ -r /etc/oodi/oodi.zsh ] && . /etc/oodi/oodi.zsh' >> /etc/zsh/zshrc
fi
if ! command -v {shell} >/dev/null; then
  echo "oodi: installing {shell}"
  apt-get install -y -qq {shell} >/dev/null
  if [ -f /etc/zsh/zshrc ] && ! grep -q oodi.zsh /etc/zsh/zshrc; then
    echo '[ -r /etc/oodi/oodi.zsh ] && . /etc/oodi/oodi.zsh' >> /etc/zsh/zshrc
  fi
fi
# Skip zsh's new-user wizard.
[ -e /home/ubuntu/.zshrc ] || install -o ubuntu -g ubuntu -m 644 /dev/null /home/ubuntu/.zshrc
"#,
        shell = shell.name()
    )
}

fn multipass() -> Result<Command, String> {
    let program = program().ok_or("Multipass is not installed (https://multipass.run)")?;
    Ok(Command::new(program))
}

fn run(args: &[&str]) -> Result<String, String> {
    let output = multipass()?
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let error = match stderr.trim() {
            "" => output.status.to_string(),
            stderr => stderr.to_string(),
        };
        Err(format!("multipass {}: {error}", args[0]))
    }
}

/// cloud-init's status (`done`, `running`, `error`, …), read from its output:
/// it exits 2 when done with warnings.
fn cloud_init_status(instance: &str, wait: bool) -> Option<String> {
    let mut args = vec!["exec", instance, "-n", "--", "cloud-init", "status"];
    if wait {
        args.push("--wait");
    }
    let output = multipass()
        .ok()?
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    parse_cloud_init_status(&String::from_utf8_lossy(&output.stdout))
}

fn parse_cloud_init_status(output: &str) -> Option<String> {
    output
        .lines()
        .find_map(|line| line.trim_start_matches('.').strip_prefix("status:"))
        .map(|status| status.trim().to_string())
}

/// Copy a host file into the instance, owner-only. Streamed, since snap
/// Multipass can't read the host's /tmp or hidden directories.
/// Remove the guest file `path`.
pub fn remove_in(instance: &str, path: &str) -> Result<(), String> {
    run(&["exec", instance, "--", "rm", "-f", "--", path]).map(|_| ())
}

pub fn copy_in(instance: &str, host: &Path, guest: &str) -> Result<(), String> {
    let file = std::fs::File::open(host).map_err(|e| format!("{}: {e}", host.display()))?;
    write_in(instance, guest, file.into())
}

/// Write `input` to the guest file `path` (a relative one in the guest's
/// home), owner-only.
fn write_in(instance: &str, path: &str, input: Stdio) -> Result<(), String> {
    const SCRIPT: &str = r#"umask 077 && cd && mkdir -p "$(dirname "$1")" && cat > "$1""#;
    let output = multipass()?
        .args(["exec", instance, "-n", "--", "sh", "-c", SCRIPT, "sh", path])
        .stdin(input)
        .output()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "cannot write {path} in {instance}: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

/// `bytes` as a child's stdin.
fn stdin_of(bytes: &[u8]) -> Result<Stdio, String> {
    use std::io::Write;
    let (reader, mut writer) = std::io::pipe().map_err(|e| e.to_string())?;
    // From a thread, as the bytes may not fit the pipe's buffer; a reader that
    // goes away ends the write.
    let bytes = bytes.to_vec();
    std::thread::spawn(move || {
        let _ = writer.write_all(&bytes);
    });
    Ok(reader.into())
}

/// A failed `multipass launch`.
#[derive(Debug)]
struct LaunchFailure {
    error: String,
    /// Multipass reached the instance and waited for cloud-init: the VM
    /// booted, and a failure is a slow or failed initialization.
    initializing: bool,
}

impl From<String> for LaunchFailure {
    fn from(error: String) -> Self {
        Self {
            error,
            initializing: false,
        }
    }
}

impl From<LaunchFailure> for String {
    fn from(failure: LaunchFailure) -> Self {
        failure.error
    }
}

/// `multipass launch`, showing its progress until it waits for cloud-init, then
/// cloud-init's log, where the minutes go.
fn launch(instance: &str, args: &[&str], input: Stdio) -> Result<(), LaunchFailure> {
    use std::io::{Read, Write};
    let started = Instant::now();
    let mut child = multipass()?
        .args(args)
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    let waiting = Arc::new(AtomicBool::new(false));
    let mut stdout = child.stdout.take().unwrap();
    let forward = {
        let waiting = waiting.clone();
        std::thread::spawn(move || {
            const MARKER: &[u8] = b"Waiting for initialization";
            let mut recent = Vec::new();
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = stdout.read(&mut buf) {
                if waiting.load(Ordering::Relaxed) {
                    continue;
                }
                recent.extend_from_slice(&buf[..n]);
                if recent.windows(MARKER.len()).any(|w| w == MARKER) {
                    // Clear its spinner's line; the log takes over.
                    eprint!("\r\x1b[2K");
                    waiting.store(true, Ordering::Relaxed);
                    continue;
                }
                recent.drain(..recent.len().saturating_sub(MARKER.len()));
                let _ = std::io::stderr().write_all(&buf[..n]);
            }
        })
    };
    let mut stderr = child.stderr.take().unwrap();
    let errors = std::thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });
    let tail = LogTail::start(instance, waiting.clone());
    let status = child.wait().map_err(|e| e.to_string())?;
    tail.stop(!status.success());
    let _ = forward.join();
    let errors = errors.join().unwrap_or_default();
    if !status.success() {
        let error = errors.trim();
        return Err(LaunchFailure {
            error: if error.is_empty() {
                format!("multipass launch failed ({status})")
            } else {
                format!("multipass launch: {error}")
            },
            // Multipass says so only once SSH answers.
            initializing: waiting.load(Ordering::Relaxed),
        });
    }
    say(&format!(
        "{instance} is ready after {}s",
        started.elapsed().as_secs()
    ));
    Ok(())
}

/// The cloud-init log's last lines, redrawn in place below the cursor.
struct LogTail {
    /// Set when stopping, with whether to keep the lines shown.
    stop: Arc<Mutex<Option<bool>>>,
    tail: Arc<Mutex<Option<std::process::Child>>>,
    thread: std::thread::JoinHandle<()>,
}

const LOG_LINES: usize = 10;
const CLOUD_INIT_LOG: &str = "/var/log/cloud-init-output.log";

impl LogTail {
    /// Starts showing once `ready` is set.
    fn start(instance: &str, ready: Arc<AtomicBool>) -> Self {
        let stop = Arc::new(Mutex::new(None));
        let tail: Arc<Mutex<Option<std::process::Child>>> = Arc::default();
        let instance = instance.to_string();
        let thread = {
            let (stop, tail) = (stop.clone(), tail.clone());
            std::thread::spawn(move || {
                let mut window = LogWindow::default();
                let mut seen = 0;
                // Exec fails until the instance is up, and its log may not exist yet.
                while stop.lock().unwrap().is_none() {
                    if ready.load(Ordering::Relaxed) {
                        seen += follow(&instance, seen, &stop, &tail, &mut window);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                if *stop.lock().unwrap() == Some(false) {
                    window.clear();
                }
            })
        };
        Self { stop, tail, thread }
    }

    fn stop(self, keep: bool) {
        *self.stop.lock().unwrap() = Some(keep);
        if let Some(mut tail) = self.tail.lock().unwrap().take() {
            let _ = tail.kill();
        }
        let _ = self.thread.join();
    }
}

/// Show the log from line `seen + 1` until cloud-init finishes or `stop` is
/// set; returns the lines read.
fn follow(
    instance: &str,
    seen: usize,
    stop: &Mutex<Option<bool>>,
    tail: &Mutex<Option<std::process::Child>>,
    window: &mut LogWindow,
) -> usize {
    use std::io::BufRead;
    let Ok(command) = multipass() else {
        return 0;
    };
    // The guest's tail outlives a killed exec, so it ends with cloud-init.
    let script = format!(
        "tail -F -n +{} {CLOUD_INIT_LOG} 2>/dev/null & t=$!; \
         cloud-init status --wait >/dev/null 2>&1; sleep 1; kill $t",
        seen + 1
    );
    let Ok(mut child) = { command }
        .args(["exec", instance, "-n", "--", "sh", "-c", &script])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return 0;
    };
    let stdout = child.stdout.take().unwrap();
    *tail.lock().unwrap() = Some(child);
    // `stop` takes the child after setting the flag, so one of us kills it.
    if stop.lock().unwrap().is_some() {
        if let Some(mut child) = tail.lock().unwrap().take() {
            let _ = child.kill();
        }
    }
    let mut read = 0;
    for line in std::io::BufReader::new(stdout).split(b'\n') {
        let Ok(line) = line else { break };
        read += 1;
        window.push(&String::from_utf8_lossy(&line));
    }
    if let Some(mut child) = tail.lock().unwrap().take() {
        let _ = child.wait();
    }
    read
}

/// A log line as shown: what a CR-redrawn progress bar ended with, without
/// CSI sequences or control characters; `None` if blank.
fn clean_log_line(line: &str) -> Option<String> {
    let line = line.rsplit('\r').next().unwrap_or_default();
    let mut clean = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            // Parameters and intermediates, then a final byte in @..~.
            while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {}
        } else if !c.is_control() {
            clean.push(c);
        }
    }
    (!clean.trim().is_empty()).then_some(clean)
}

#[derive(Default)]
struct LogWindow {
    lines: std::collections::VecDeque<String>,
    shown: usize,
}

impl LogWindow {
    fn push(&mut self, line: &str) {
        let Some(line) = clean_log_line(line) else {
            return;
        };
        let (columns, rows) = size();
        // Cursor-up stops at the top, so the window must fit.
        let height = LOG_LINES.min(rows.saturating_sub(3)).max(1);
        self.lines.push_back(line);
        while self.lines.len() > height {
            self.lines.pop_front();
        }
        let width = columns.saturating_sub(4).max(10);
        let mut out = self.rewind();
        for line in &self.lines {
            let line: String = line.chars().take(width).collect();
            out.push_str(&format!("\x1b[2K\x1b[2m  │ {line}\x1b[0m\n"));
        }
        self.shown = self.lines.len();
        eprint!("{out}");
    }

    fn clear(&mut self) {
        eprint!("{}\x1b[J", self.rewind());
        self.shown = 0;
    }

    /// Back to the first line shown.
    fn rewind(&self) -> String {
        match self.shown {
            0 => String::new(),
            n => format!("\x1b[{n}F"),
        }
    }
}

/// The pane's columns and rows.
fn size() -> (usize, usize) {
    #[cfg(unix)]
    {
        let mut size: libc::winsize = unsafe { std::mem::zeroed() };
        if unsafe { libc::ioctl(libc::STDERR_FILENO, libc::TIOCGWINSZ, &mut size) } == 0
            && size.ws_col > 0
            && size.ws_row > 0
        {
            return (size.ws_col.into(), size.ws_row.into());
        }
    }
    (80, 24)
}

/// Run with the pane's terminal, so progress shows.
fn run_visible(args: &[&str]) -> Result<(), String> {
    let status = multipass()?
        .args(args)
        .status()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("multipass {} failed ({status})", args[0]))
    }
}

#[derive(Deserialize)]
struct Info {
    info: std::collections::HashMap<String, InstanceInfo>,
}

#[derive(Deserialize)]
struct InstanceInfo {
    state: String,
    #[serde(default)]
    mounts: std::collections::HashMap<String, MountInfo>,
    #[serde(default)]
    image_release: Option<String>,
    /// Numbers, or strings of them, or empty while stopped.
    #[serde(default)]
    cpu_count: serde_json::Value,
    #[serde(default)]
    memory: SizeInfo,
    #[serde(default)]
    disks: std::collections::HashMap<String, SizeInfo>,
}

#[derive(Deserialize, Default)]
struct SizeInfo {
    #[serde(default)]
    used: serde_json::Value,
    #[serde(default)]
    total: serde_json::Value,
}

impl SizeInfo {
    fn usage(&self) -> Option<crate::system_info::Usage> {
        Some(crate::system_info::Usage {
            used: number(&self.used)?,
            total: number(&self.total)?,
        })
    }
}

fn number(value: &serde_json::Value) -> Option<u64> {
    match value {
        serde_json::Value::Number(n) => n.as_u64(),
        serde_json::Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

#[derive(Deserialize)]
struct MountInfo {
    source_path: String,
}

/// The instance's state and mounts, or `None` if it doesn't exist.
fn info(instance: &str) -> Result<Option<InstanceInfo>, String> {
    let output = multipass()?
        .args(["info", instance, "--format", "json"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    parse_info(instance, &output)
}

/// [`info`] for the server: killed after `INFO_TIMEOUT`, or when dropped.
async fn info_bounded(instance: &str) -> Result<Option<InstanceInfo>, String> {
    let output = bounded(&["info", instance, "--format", "json"], INFO_TIMEOUT).await?;
    parse_info(instance, &output)
}

fn parse_info(
    instance: &str,
    output: &std::process::Output,
) -> Result<Option<InstanceInfo>, String> {
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        if stderr.contains("does not exist") {
            return Ok(None);
        }
        return Err(format!("multipass info: {}", stderr.trim()));
    }
    let mut info: Info = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("cannot read multipass info: {e}"))?;
    Ok(info.info.remove(instance))
}

/// The host's address on the instance's network: its default gateway.
fn gateway(instance: &str) -> Result<IpAddr, String> {
    let route = run(&[
        "exec", instance, "-n", "--", "ip", "-4", "route", "show", "default",
    ])?;
    route
        .split_whitespace()
        .skip_while(|word| *word != "via")
        .nth(1)
        .and_then(|ip| ip.parse().ok())
        .ok_or_else(|| format!("no default route in {instance}: {}", route.trim()))
}

fn lock_file(instance: &str) -> Result<std::fs::File, String> {
    let dir = dirs::cache_dir()
        .ok_or("cannot resolve the cache directory")?
        .join("oodi");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::File::create(dir.join(format!("multipass-{instance}.lock"))).map_err(|e| e.to_string())
}

/// Serializes setup across panes starting at once, and instance actions.
fn lock(instance: &str) -> Result<std::fs::File, String> {
    let file = lock_file(instance)?;
    if file.try_lock().is_err() {
        say(&format!("waiting for another pane to set up {instance}"));
        file.lock().map_err(|e| e.to_string())?;
    }
    Ok(file)
}

/// [`lock`], unless it's held.
fn try_lock(instance: &str) -> Result<Option<std::fs::File>, String> {
    let file = lock_file(instance)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(error.to_string()),
    }
}

fn say(message: &str) {
    eprintln!("\x1b[2moodi: {message}\x1b[0m");
}

/// `multipass launch` of a new instance from `image`.
fn create(args: &GuestShellArgs, image: &str) -> Result<(), LaunchFailure> {
    let instance = args.instance.as_str();
    // On stdin: snap Multipass can't read the host's /tmp or hidden
    // directories.
    let (cloud_init, input) = match args.cloud_init.as_deref() {
        Some(url) if url.starts_with("http://") || url.starts_with("https://") => {
            (url, Stdio::null())
        }
        Some(path) => {
            let path = crate::config::expand_home(path);
            let file =
                std::fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            ("-", file.into())
        }
        None => ("-", stdin_of(cloud_init().as_bytes())?),
    };
    let cpus = args.cpus.to_string();
    launch(
        instance,
        &[
            "launch",
            image,
            "--name",
            instance,
            "--cpus",
            &cpus,
            "--memory",
            &args.memory,
            "--disk",
            &args.disk,
            "--cloud-init",
            cloud_init,
            "--timeout",
            "1800",
        ],
        input,
    )
}

/// The image `[multipass] image` defaults to without the agent image.
const STOCK_IMAGE: &str = "26.04";

/// The image a new instance launches, unless oodi picks its agent image
/// (`None`): `[multipass] image`, else the stock one under a custom
/// cloud-init, whose user-data may not write firstboot.disabled, without
/// which the agent image runs a server of its own.
fn configured_image(args: &GuestShellArgs) -> Option<&str> {
    match (&args.image, &args.cloud_init) {
        (Some(image), _) => Some(image),
        (None, Some(_)) => Some(STOCK_IMAGE),
        (None, None) => None,
    }
}

/// Whether a failed launch of `image` is retried on the stock image: only
/// oodi's own choice of the agent image, and only before the VM booted, as
/// a slow cloud-init keeps its instance.
fn retries_stock(args: &GuestShellArgs, image: &str, failure: &LaunchFailure) -> bool {
    args.image.is_none()
        && args.cloud_init.is_none()
        && image != STOCK_IMAGE
        && !failure.initializing
}

/// The first Multipass that launches `https://` images on macOS.
const MIN_URL_IMAGE_VERSION: (u32, u32) = (1, 16);

/// Where releases are, overridable for tests.
fn releases() -> String {
    std::env::var("OODI_AGENT_IMAGE_RELEASES")
        .unwrap_or_else(|_| "https://github.com/oodi-dev/oodi/releases".into())
}

/// The published agent image for the host's architecture (the guest's): this
/// version's release asset, else the latest release's, else the stock image.
/// Says which in the pane.
fn agent_image() -> String {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "amd64",
        _ => return STOCK_IMAGE.into(),
    };
    // Linux Multipass has long launched URLs; macOS from 1.16.
    if cfg!(target_os = "macos") {
        let version = run(&["version"]).unwrap_or_default();
        let version = parse_multipass_version(&version);
        if version.is_none_or(|v| v < MIN_URL_IMAGE_VERSION) {
            let (major, minor) = MIN_URL_IMAGE_VERSION;
            say(&format!(
                "Multipass {} can't launch oodi's agent image ({major}.{minor} or newer can); using the stock {STOCK_IMAGE} image, which takes a few minutes longer",
                version.map_or("of this version".into(), |(a, b)| format!("{a}.{b}"))
            ));
            return STOCK_IMAGE.into();
        }
    }
    let name = format!("oodi-agent-ubuntu-26.04-{arch}.qcow2");
    let base = releases();
    let candidates = [
        format!("{base}/download/v{}/{name}", crate::config::VERSION),
        format!("{base}/latest/download/{name}"),
    ];
    let runtime = tokio::runtime::Handle::current();
    for url in &candidates {
        match runtime.block_on(published(&base, url)) {
            Ok(Some(url)) => {
                say(&format!("launching oodi's agent image, {url}"));
                return url;
            }
            Ok(None) => {}
            Err(error) => {
                say(&format!(
                    "can't reach oodi's agent image ({error}); using the stock {STOCK_IMAGE} image"
                ));
                return STOCK_IMAGE.into();
            }
        }
    }
    say(&format!(
        "no release has oodi's agent image yet; using the stock {STOCK_IMAGE} image"
    ));
    STOCK_IMAGE.into()
}

/// `url`, or the release URL it redirects to (`latest` names a version), if
/// it exists; `None` if it doesn't.
async fn published(base: &str, url: &str) -> Result<Option<String>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("oodi/{}", crate::config::VERSION))
        .build()
        .map_err(|e| e.to_string())?;
    let mut url = url.to_string();
    for _ in 0..5 {
        let response = client.head(&url).send().await.map_err(|e| e.to_string())?;
        let status = response.status();
        if status.is_success() {
            return Ok(Some(url));
        }
        if status == reqwest::StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let location = status
            .is_redirection()
            .then(|| response.headers().get(reqwest::header::LOCATION))
            .flatten()
            .and_then(|location| location.to_str().ok())
            .and_then(|location| response.url().join(location).ok());
        let Some(location) = location else {
            return Err(format!("{url}: {status}"));
        };
        // Another release keeps the stable URL Multipass caches by; the
        // asset's storage URL is signed and short-lived.
        if !location.as_str().starts_with(&format!("{base}/")) {
            return Ok(Some(url));
        }
        url = location.into();
    }
    Err(format!("{url}: too many redirects"))
}

/// Major and minor from `multipass version`'s first line
/// (`multipass   1.17.2+mac`).
fn parse_multipass_version(output: &str) -> Option<(u32, u32)> {
    let version = output.lines().next()?.split_whitespace().nth(1)?;
    let mut parts = version.split(['.', '+', '-']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

/// Create or start the instance, mount, and install oodi and the shell
/// integration.
fn prepare(args: &GuestShellArgs) -> Result<(), String> {
    let instance = args.instance.as_str();
    let _lock = lock(instance)?;
    let mut created = false;
    let current = match info(instance)? {
        Some(current) => current,
        None => {
            say(&format!(
                "creating the Multipass instance {instance}; the first one downloads an image and takes a few minutes"
            ));
            let image = match configured_image(args) {
                Some(image) => {
                    if args.image.is_none() {
                        say(&format!(
                            "your [multipass] cloud-init runs on the stock {STOCK_IMAGE} image; set image to use oodi's agent image"
                        ));
                    }
                    image.to_string()
                }
                None => agent_image(),
            };
            match create(args, &image) {
                // A download or boot that failed: anything there is this
                // attempt's, as the lock is held and there was none.
                Err(failure) if retries_stock(args, &image, &failure) => {
                    if info(instance)?.is_some() {
                        say(&format!("deleting {instance}, which didn't start"));
                        run(&["delete", "--purge", instance])?;
                    }
                    say(&format!(
                        "couldn't launch oodi's agent image ({}); using the stock {STOCK_IMAGE} image, which takes a few minutes longer",
                        failure.error
                    ));
                    create(args, STOCK_IMAGE)?;
                }
                result => result?,
            }
            created = true;
            info(instance)?.ok_or("the new instance is missing")?
        }
    };
    if current.state == "Deleted" {
        say(&format!("recovering {instance}, which was deleted"));
        run(&["recover", instance])?;
    }
    if current.state != "Running" {
        say(&format!("starting {instance}"));
        run_visible(&["start", instance])?;
    }
    // SSH can briefly fail right after a start. Each check is bounded, so a
    // hung one can't hold the setup lock past the deadline.
    let runtime = tokio::runtime::Handle::current();
    let deadline = Instant::now() + READY_TIMEOUT;
    for attempt in 0.. {
        match runtime.block_on(exec_true(instance)) {
            Ok(()) => break,
            Err(error) if Instant::now() >= deadline => {
                // A VM that crashed (or failed to resume) can stay "Running".
                return Err(if current.state == "Running" {
                    format!(
                        "{instance} doesn't answer ({error}). Multipass says it is running, so it may have crashed: \
                         force stop it from the status bar's sandbox button (or run \
                         `multipass stop --force {instance}`) and open a sandboxed pane again"
                    )
                } else {
                    error
                });
            }
            Err(_) => {
                if attempt == 0 {
                    say(&format!("waiting for {instance} to answer"));
                }
                std::thread::sleep(std::time::Duration::from_secs(2))
            }
        }
    }
    // Still initializing when another server or a timed-out launch left it.
    let mut status = cloud_init_status(instance, false);
    if !created && status.as_deref() != Some("done") {
        let tail = LogTail::start(instance, Arc::new(AtomicBool::new(true)));
        status = cloud_init_status(instance, true);
        tail.stop(status.as_deref() != Some("done"));
    }
    if status.as_deref() != Some("done") {
        say(&format!(
            "cloud-init ended with status {}; see {CLOUD_INIT_LOG} in {instance}",
            status.as_deref().unwrap_or("unknown")
        ));
    }
    let mounted: HashSet<(&str, &str)> = current
        .mounts
        .iter()
        .map(|(target, mount)| (target.as_str(), mount.source_path.as_str()))
        .collect();
    for mount in &args.mounts {
        if !mounted.contains(&(mount.as_str(), mount.as_str())) {
            say(&format!("mounting {mount}"));
            run(&["mount", mount, &format!("{instance}:{mount}")])?;
        }
    }
    install_oodi(instance)?;
    let script = integration_script(args.shell);
    let status = multipass()?
        .args(["exec", instance, "-n", "--", "sudo", "bash", "-c", &script])
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    if !status.success() {
        return Err(format!("setting up {instance} failed ({status})"));
    }
    if !args.copies.is_empty() {
        if let Some(home) = dirs::home_dir() {
            if let Err(error) = copy_home_files(instance, &home, &args.copies) {
                say(&format!("cannot copy your files: {error}"));
            }
        }
    }
    if created {
        say("log in to each agent once in a sandboxed pane; the login stays in the instance");
    }
    Ok(())
}

/// `copy` entries as paths relative to `home`, skipping (and reporting) any
/// outside it or missing.
fn home_paths(home: &Path, entries: &[String]) -> Vec<String> {
    let mut paths = Vec::new();
    for entry in entries {
        let relative = match entry.strip_prefix("~/") {
            Some(rest) => Some(PathBuf::from(rest)),
            None => Path::new(entry)
                .strip_prefix(home)
                .ok()
                .map(Path::to_path_buf),
        };
        let relative = relative.filter(|path| {
            !path.as_os_str().is_empty()
                && path
                    .components()
                    .all(|c| matches!(c, std::path::Component::Normal(_)))
        });
        let Some(relative) = relative else {
            say(&format!(
                "not copying {entry}: it isn't in your home directory"
            ));
            continue;
        };
        if !home.join(&relative).exists() {
            say(&format!("not copying {entry}: it doesn't exist"));
            continue;
        }
        let relative = relative.to_string_lossy().into_owned();
        if !paths.contains(&relative) {
            paths.push(relative);
        }
    }
    paths
}

/// The most `copy` sends.
const MAX_COPY_BYTES: usize = 64 << 20;

/// A tar of `paths` in `home`, following symlinks (dotfile managers link
/// into a store). ustar has no access times, so unchanged files give the
/// same bytes.
fn home_archive(home: &Path, paths: &[String]) -> Result<Vec<u8>, String> {
    let output = Command::new("tar")
        .args(["-c", "-h", "--format=ustar", "-f", "-", "-C"])
        .arg(home)
        .arg("--")
        .args(paths)
        // No AppleDouble files from macOS's tar.
        .env("COPYFILE_DISABLE", "1")
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("cannot run tar: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "tar: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    if output.stdout.len() > MAX_COPY_BYTES {
        return Err(format!("they take more than {} MiB", MAX_COPY_BYTES >> 20));
    }
    Ok(output.stdout)
}

/// Where the guest records the last copy's hash.
const COPIED: &str = ".cache/oodi/copied";

/// Copy `entries` from `home` to the guest's home, unless unchanged since
/// the last copy.
fn copy_home_files(instance: &str, home: &Path, entries: &[String]) -> Result<(), String> {
    let paths = home_paths(home, entries);
    if paths.is_empty() {
        return Ok(());
    }
    let archive = home_archive(home, &paths)?;
    let hash = git2::Oid::hash_object(git2::ObjectType::Blob, &archive)
        .map_err(|e| e.to_string())?
        .to_string();
    let copied = run(&[
        "exec",
        instance,
        "-n",
        "--",
        "sh",
        "-c",
        &format!("cat ~/{COPIED} 2>/dev/null; true"),
    ])?;
    if copied.trim() == hash {
        return Ok(());
    }
    say(&format!("copying {}", paths.join(", ")));
    // Writable, since store files are read-only and the next copy replaces them.
    let script = format!(
        r#"cd && tar -x -m -f - && chmod -R u+w -- "$@" && mkdir -p "$(dirname {COPIED})" && echo {hash} > {COPIED}"#
    );
    let mut child = multipass()?
        .args(["exec", instance, "-n", "--", "sh", "-c", &script, "sh"])
        .args(&paths)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        use std::io::Write;
        stdin.write_all(&archive)
    });
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let written = writer.join().unwrap_or(Ok(()));
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    written.map_err(|e| e.to_string())
}

/// Records the host version a guest binary was installed for, which differs
/// from its own when no release matched.
const INSTALLED_FOR: &str = "/usr/local/lib/oodi/installed-for";

/// Put this oodi version at `GUEST_BIN`, then install its agent hooks.
fn install_oodi(instance: &str) -> Result<(), String> {
    // One exec in the usual case: the binary's version, the host version it
    // was installed for, and the one its hooks were set up for.
    let probe = format!(
        "v=$({GUEST_BIN} version 2>/dev/null | tail -n 1); i=$(cat {INSTALLED_FOR} 2>/dev/null); \
         h=$(cd && cat {HOOKS_FOR} 2>/dev/null); printf '%s\\n%s\\n%s\\n' \"$v\" \"$i\" \"$h\""
    );
    let probed = run(&["exec", instance, "-n", "--", "sh", "-c", &probe]).unwrap_or_default();
    let (version, installed_for, hooks_for) = parse_probe(&probed);
    let current = crate::config::VERSION;
    // The agent image bakes this binary but not the hooks.
    if version != current && installed_for != current {
        install_binary(instance)?;
    } else if hooks_for == current {
        return Ok(());
    }
    let failed = run(&[
        "exec",
        instance,
        "-n",
        "--",
        "sh",
        "-c",
        &hooks_script(GUEST_BIN, crate::config::VERSION),
    ])?;
    if !failed.trim().is_empty() {
        say(&format!(
            "couldn't set up agent hooks: {}",
            failed.trim().trim_start_matches("oodi: ")
        ));
    }
    Ok(())
}

/// The guest binary's version, the host version it was installed for, and
/// the one its hooks were set up for, from `install_oodi`'s probe.
fn parse_probe(probed: &str) -> (&str, &str, &str) {
    let mut lines = probed.lines().map(str::trim);
    let version = lines
        .next()
        .and_then(|line| line.split_whitespace().last())
        .unwrap_or_default();
    (
        version,
        lines.next().unwrap_or_default(),
        lines.next().unwrap_or_default(),
    )
}

/// Where the guest records the oodi version whose hooks it set up.
const HOOKS_FOR: &str = ".cache/oodi/hooks-for";

/// Sets up agent hooks and fish's integration with `bin`, unless done for
/// `version`. An older release, installed when this version has none, has
/// only the install-*-hooks commands. A failed setup says why on stdout and
/// is retried next time.
fn hooks_script(bin: &str, version: &str) -> String {
    format!(
        r#"cd && [ "$(cat {HOOKS_FOR} 2>/dev/null)" = "{version}" ] && exit 0
failed=
if {bin} skill --help >/dev/null 2>&1; then
  out=$({bin} skill setup --agent claude --agent codex 2>&1 >/dev/null) || {{ printf '%s\n' "$out"; failed=1; }}
else
  {{ {bin} install-claude-code-hooks; {bin} install-codex-hooks; }} >/dev/null 2>&1
fi
command -v fish >/dev/null && {bin} install-fish-integration >/dev/null
[ -n "$failed" ] || {{ mkdir -p "$(dirname {HOOKS_FOR})" && echo {version} > {HOOKS_FOR}; }}
true"#
    )
}

/// Downloads (or, from a Linux host, copies) this oodi version to `GUEST_BIN`.
fn install_binary(instance: &str) -> Result<(), String> {
    let arch = match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        "x86_64" => "x86_64",
        arch => return Err(format!("no oodi release for {arch} guests")),
    };
    // In the guest's home, where `write_in` puts it.
    let staged = ".cache/oodi-install";
    let runs = || {
        let script = format!("cd && chmod +x {staged} && ./{staged} version");
        run(&["exec", instance, "-n", "--", "sh", "-c", &script])
            .is_ok_and(|v| v.split_whitespace().last() == Some(crate::config::VERSION))
    };
    // Guests share the host's architecture, so a Linux host's binary may run
    // there, unless it links against the host's libraries (Nix).
    let local = cfg!(target_os = "linux")
        .then(crate::pty::server_exe)
        .flatten()
        .map(|exe| exe.to_string_lossy().into_owned());
    let copied = local.is_some_and(|exe| {
        say(&format!(
            "copying oodi {} into {instance}",
            crate::config::VERSION
        ));
        let ok = copy_in(instance, Path::new(&exe), staged).is_ok() && runs();
        if !ok {
            say("the copy doesn't run there");
        }
        ok
    });
    if !copied {
        say(&format!(
            "downloading oodi {} into {instance}",
            crate::config::VERSION
        ));
        let asset = format!("oodi-{arch}-unknown-linux-gnu");
        let base = "https://github.com/oodi-dev/oodi/releases";
        let script = format!(
            "cd && mkdir -p .cache && {{ curl -fsSL -o {staged} {base}/download/v{version}/{asset} \\
             || {{ echo 'oodi: no release for this version; using the latest' >&2; \\
             curl -fsSL -o {staged} {base}/latest/download/{asset}; }}; }}",
            version = crate::config::VERSION
        );
        run(&["exec", instance, "-n", "--", "sh", "-c", &script])?;
    }
    let script = format!(
        "cd && sudo install -m 755 {staged} {GUEST_BIN} && rm {staged} \\
         && sudo mkdir -p {dir} && echo {version} | sudo tee {INSTALLED_FOR} >/dev/null",
        dir = Path::new(INSTALLED_FOR).parent().unwrap().display(),
        version = crate::config::VERSION
    );
    run(&["exec", instance, "-n", "--", "sh", "-c", &script])?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub struct BridgeRequest {
    address: IpAddr,
}

#[derive(Serialize, Deserialize)]
pub struct BridgeResponse {
    url: String,
    token: String,
}

/// Ask the server for its guest address and token.
async fn bridge(instance: &str) -> Result<BridgeResponse, String> {
    let instance = instance.to_string();
    let address = tokio::task::spawn_blocking(move || gateway(&instance))
        .await
        .map_err(|e| e.to_string())??;
    let body = crate::api_client::request(
        None,
        reqwest::Method::POST,
        "/api/multipass/bridge",
        Some(serde_json::json!(BridgeRequest { address })),
        std::time::Duration::from_secs(10),
    )
    .await?;
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

/// The guest token's file, in the guest's home.
const GUEST_TOKEN: &str = ".config/oodi/guest-token";

/// `oodi guest-shell`: prepare the instance, then run the guest's shell,
/// again after the instance stops or is deleted, so sessions survive that.
pub async fn guest_shell(args: GuestShellArgs) -> i32 {
    let Ok(pane) = std::env::var("OODI_PANE_ID") else {
        return fail("OODI_PANE_ID is unset");
    };
    loop {
        // Until the shell runs, nothing reads typed keys.
        let entered = {
            let _quiet = NoEcho::new();
            enter(&args, &pane).await
        };
        let command = match entered {
            Ok(command) => command,
            Err(error) => return fail(&error),
        };
        let code = match run_shell(command) {
            Ok(code) => code,
            Err(error) => return fail(&error),
        };
        // A shell that exits cleanly closes the pane without the check; a
        // popup closes when its program exits.
        if code == 0 || args.is_popup() {
            return code;
        }
        let instance = args.instance.clone();
        let gone = tokio::task::spawn_blocking(move || instance_gone(&instance))
            .await
            .ok()
            .flatten();
        let Some((why, verb)) = gone else {
            return code;
        };
        // Modes the shell's programs may have left on.
        eprint!(
            "\x1b[0m\x1b[?1049l\x1b[?25h\x1b[?2004l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l"
        );
        eprint!("\r\n\x1b[33moodi: {why}.\x1b[0m Press Enter to {verb} it again.\r\n");
        discard_input();
        let mut line = String::new();
        if !matches!(std::io::stdin().read_line(&mut line), Ok(1..)) {
            return code;
        }
    }
}

/// Prepare the instance and the guest token: the command entering the shell.
async fn enter(args: &GuestShellArgs, pane: &str) -> Result<Command, String> {
    {
        let args = args.clone();
        tokio::task::spawn_blocking(move || prepare(&args))
            .await
            .map_err(|e| e.to_string())??;
    }
    let bridge = bridge(&args.instance).await?;
    // In a file, not arguments, which other users see in process lists.
    write_in(
        &args.instance,
        GUEST_TOKEN,
        stdin_of(bridge.token.as_bytes())?,
    )?;
    let mut command = multipass()?;
    command.args(["exec", &args.instance]);
    match &args.cwd {
        Some(cwd) => command.args(["-d", cwd]),
        None => command.arg("-n"),
    };
    command.args(["--", "env"]);
    for var in [
        "TERM",
        "COLORTERM",
        "TERM_PROGRAM",
        "TERM_PROGRAM_VERSION",
        "LANG",
    ] {
        if let Ok(value) = std::env::var(var) {
            command.arg(format!("{var}={value}"));
        }
    }
    command.args([
        format!("OODI_PANE_ID={pane}"),
        format!("OODI_API_URL={}", bridge.url),
        format!(
            "OODI_OTEL_ENDPOINT={}/api/panes/{pane}/telemetry",
            bridge.url
        ),
        format!("OODI_BIN={GUEST_BIN}"),
    ]);
    if let Ok(popup) = std::env::var("OODI_POPUP_ID") {
        command.arg(format!("OODI_POPUP_ID={popup}"));
    }
    command.args([
        "sh",
        "-c",
        &format!(
            r#"OODI_AUTH_TOKEN=$(cat ~/{GUEST_TOKEN}) && export OODI_AUTH_TOKEN && exec "$@""#
        ),
        "sh",
    ]);
    // Interactive login shells, for the PATH the guest's panes have.
    match (&args.run, args.exec.as_slice()) {
        (Some(line), _) => command.args([args.shell.name(), "-l", "-i", "-c", line]),
        (None, []) => command.args([args.shell.name(), "-l"]),
        (None, argv) => command
            .args(["bash", "-l", "-i", "-c", r#"exec "$@""#, "bash"])
            .args(argv),
    };
    Ok(command)
}

/// Run the guest's shell to its end: its exit status.
#[cfg(unix)]
fn run_shell(mut command: Command) -> Result<i32, String> {
    use std::os::unix::process::ExitStatusExt;
    // SAFETY: tcgetattr/tcsetattr and signal take no pointers we keep.
    let mut termios: libc::termios = unsafe { std::mem::zeroed() };
    let saved = unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut termios) } == 0;
    let mut child = command
        .spawn()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    // The terminal's signals are the guest's while it runs.
    let ignored = [libc::SIGINT, libc::SIGQUIT, libc::SIGTSTP];
    let previous: Vec<_> = ignored
        .iter()
        .map(|&signal| unsafe { libc::signal(signal, libc::SIG_IGN) })
        .collect();
    let status = child.wait();
    for (&signal, handler) in ignored.iter().zip(previous) {
        unsafe { libc::signal(signal, handler) };
    }
    if saved {
        unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &termios) };
    }
    let status = status.map_err(|e| e.to_string())?;
    Ok(status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap_or(0)))
}

#[cfg(not(unix))]
fn run_shell(_: Command) -> Result<i32, String> {
    Err("sandboxed sessions need a Unix host".into())
}

/// Why the shell ended with the instance, and how to bring it back; `None`
/// while the instance still answers.
fn instance_gone(instance: &str) -> Option<(String, &'static str)> {
    // Bounded, so a hung check can't leave the pane waiting forever.
    if tokio::runtime::Handle::current()
        .block_on(exec_true(instance))
        .is_ok()
    {
        return None;
    }
    // Let a stop or delete finish.
    std::thread::sleep(Duration::from_secs(1));
    Some(match info(instance) {
        Ok(Some(info)) if info.state != "Deleted" => (
            format!("{instance} is {}", info.state.to_lowercase()),
            "start",
        ),
        Ok(_) => (format!("{instance} was deleted"), "create"),
        Err(error) => (error, "start"),
    })
}

/// Drop keys typed before a prompt, so only an answer to it counts.
fn discard_input() {
    #[cfg(unix)]
    // SAFETY: takes no pointers.
    unsafe {
        libc::tcflush(libc::STDIN_FILENO, libc::TCIFLUSH);
    }
}

/// Terminal echo off while it lives, so keys typed during setup don't look
/// like a shell's.
struct NoEcho {
    #[cfg(unix)]
    saved: Option<libc::termios>,
}

impl NoEcho {
    fn new() -> Self {
        #[cfg(unix)]
        {
            // SAFETY: tcgetattr/tcsetattr write only `termios`, which we own.
            let mut termios: libc::termios = unsafe { std::mem::zeroed() };
            if unsafe { libc::tcgetattr(libc::STDIN_FILENO, &mut termios) } != 0 {
                return Self { saved: None };
            }
            let saved = termios;
            termios.c_lflag &= !libc::ECHO;
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &termios) };
            Self { saved: Some(saved) }
        }
        #[cfg(not(unix))]
        Self {}
    }
}

impl Drop for NoEcho {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some(saved) = &self.saved {
            // Discards what was typed unseen, so it doesn't reach the shell.
            // SAFETY: as in `new`.
            unsafe { libc::tcsetattr(libc::STDIN_FILENO, libc::TCSAFLUSH, saved) };
        }
    }
}

/// Show the error until a key is pressed, then exit, closing the pane.
fn fail(error: &str) -> i32 {
    eprintln!("\x1b[31moodi: {error}\x1b[0m\r\nPress Enter to close this pane.");
    discard_input();
    let mut line = String::new();
    let _ = std::io::stdin().read_line(&mut line);
    1
}

/// The instance, for the status bar.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InstanceStatus {
    pub instance: String,
    /// Multipass's state (`Running`, `Stopped`, …); `None` until created.
    pub state: Option<String>,
    pub release: Option<String>,
    pub cpus: Option<u32>,
    pub memory: Option<crate::system_info::Usage>,
    pub disk: Option<crate::system_info::Usage>,
    /// Sandboxed panes with a shell, which stopping it interrupts.
    pub panes: usize,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum InstanceAction {
    Start,
    Stop,
    /// `stop --force`: kills the VM, for one that doesn't answer. Also
    /// discards a suspended VM's state.
    #[serde(rename = "force-stop")]
    ForceStop,
    Restart,
    /// `delete --purge`.
    Delete,
}

async fn instance_status(instance: String, panes: usize) -> Result<InstanceStatus, String> {
    let info = info_bounded(&instance).await?;
    Ok(InstanceStatus {
        state: info.as_ref().map(|info| info.state.clone()),
        release: info
            .as_ref()
            .and_then(|info| info.image_release.clone())
            .filter(|release| !release.is_empty()),
        cpus: info
            .as_ref()
            .and_then(|info| number(&info.cpu_count))
            .and_then(|n| n.try_into().ok()),
        memory: info.as_ref().and_then(|info| info.memory.usage()),
        disk: info.as_ref().and_then(|info| {
            let disks: Vec<_> = info.disks.values().filter_map(SizeInfo::usage).collect();
            (!disks.is_empty()).then(|| crate::system_info::Usage {
                used: disks.iter().map(|d| d.used).sum(),
                total: disks.iter().map(|d| d.total).sum(),
            })
        }),
        instance,
        panes,
    })
}

/// How the sandbox is doing, for the status bar's dot.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum HealthLevel {
    /// Running and answering commands.
    Ok,
    /// Starting, stopping, or another transitional state.
    Busy,
    /// Stopped, suspended, or not created.
    Down,
    /// Not answering while Multipass says it runs, or Multipass failed.
    Failing,
}

#[derive(Serialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct SandboxHealth {
    pub instance: String,
    pub level: HealthLevel,
    /// What the status bar says, such as "running" or "not answering: …".
    pub summary: String,
    /// Installed chat agents for each guest shell that answered.
    pub chat_agents: BTreeMap<GuestShell, Vec<AgentCli>>,
}

const HEALTH_TICK: Duration = Duration::from_secs(5);
/// Between checks of an unchanged instance; each runs `multipass exec`.
const HEARTBEAT: Duration = Duration::from_secs(20);
/// Between probes of the guest's chat agents; each starts a login shell there.
const AGENTS_RECHECK: Duration = Duration::from_secs(300);
const EXEC_TIMEOUT: Duration = Duration::from_secs(10);
const INFO_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a pane waits for a started instance to answer.
const READY_TIMEOUT: Duration = Duration::from_secs(60);

static HEALTH: Mutex<Option<SandboxHealth>> = Mutex::new(None);
static RECHECK: tokio::sync::Notify = tokio::sync::Notify::const_new();

/// The last heartbeat, while a session uses the sandbox; for new control sockets.
pub fn health() -> Option<SandboxHealth> {
    HEALTH.lock().unwrap().clone()
}

/// Checks the sandbox while a session uses it and a tab is connected, and
/// broadcasts `ServerMessage::Sandbox` when its health changes.
pub fn spawn_heartbeat(state: crate::AppState) {
    tokio::spawn(async move {
        let mut last = None;
        let mut agents = GuestAgents::default();
        loop {
            tokio::select! {
                _ = tokio::time::sleep(HEALTH_TICK) => {}
                _ = RECHECK.notified() => {
                    last = None;
                    // A pane's setup may have installed agents.
                    agents.probed_at = None;
                }
            }
            let (instance, shells, clients) = {
                let mgr = state.read().await;
                (
                    mgr.guest_instance(),
                    mgr.guest_shell_kinds(),
                    mgr.client_count(),
                )
            };
            let Some(instance) = instance else {
                last = None;
                publish_health(&state, None).await;
                continue;
            };
            let due = match &last {
                Some((checked, checked_shells, at)) => {
                    *checked != instance
                        || *checked_shells != shells
                        || Instant::now() - *at >= HEARTBEAT
                }
                None => true,
            };
            if clients == 0 || !due {
                continue;
            }
            // Async, with its processes killed on drop, so a hung `multipass`
            // never holds up shutdown.
            let mut health = check_health(&instance).await;
            if health.level == HealthLevel::Ok {
                health.chat_agents = agents.get(&instance, &shells).await;
            } else {
                agents = GuestAgents::default();
            }
            last = Some((instance, shells, Instant::now()));
            publish_health(&state, Some(health)).await;
        }
    });
}

async fn publish_health(state: &crate::AppState, health: Option<SandboxHealth>) {
    {
        let mut published = HEALTH.lock().unwrap();
        if *published == health {
            return;
        }
        published.clone_from(&health);
    }
    let message = crate::ws::control::ServerMessage::Sandbox { health };
    let json = serde_json::to_string(&message).unwrap();
    let _ = state.read().await.events().send(json);
}

async fn check_health(instance: &str) -> SandboxHealth {
    let (level, summary) = match info_bounded(instance).await {
        Err(error) => (HealthLevel::Failing, error),
        Ok(None) => (HealthLevel::Down, "not created".into()),
        Ok(Some(info)) => match info.state.as_str() {
            // One retry: SSH to an idle instance can fail once. A pane
            // setting it up doesn't count as busy here: one stuck waiting for
            // a crashed VM must not hide Force stop.
            "Running" => {
                let mut answer = exec_true(instance).await;
                if answer.is_err() {
                    tokio::time::sleep(Duration::from_secs(2)).await;
                    answer = exec_true(instance).await;
                }
                match answer {
                    Ok(()) => (HealthLevel::Ok, "running".into()),
                    Err(error) => (HealthLevel::Failing, format!("not answering: {error}")),
                }
            }
            "Stopped" | "Suspended" => (HealthLevel::Down, info.state.to_lowercase()),
            "Deleted" => (HealthLevel::Down, "deleted".into()),
            other => (HealthLevel::Busy, other.to_lowercase()),
        },
    };
    SandboxHealth {
        instance: instance.to_string(),
        level,
        summary,
        chat_agents: BTreeMap::new(),
    }
}

/// The running guest's chat agents per shell. Probed again only for shells
/// not yet answered, or every `AGENTS_RECHECK`, as agents rarely change.
#[derive(Default)]
struct GuestAgents {
    instance: String,
    found: BTreeMap<GuestShell, Vec<AgentCli>>,
    probed_at: Option<Instant>,
}

impl GuestAgents {
    async fn get(
        &mut self,
        instance: &str,
        shells: &BTreeSet<GuestShell>,
    ) -> BTreeMap<GuestShell, Vec<AgentCli>> {
        if self.instance != instance {
            *self = Self {
                instance: instance.to_string(),
                ..Self::default()
            };
        }
        self.found.retain(|shell, _| shells.contains(shell));
        let stale = self
            .probed_at
            .is_none_or(|at| at.elapsed() >= AGENTS_RECHECK);
        let due: Vec<GuestShell> = shells
            .iter()
            .copied()
            .filter(|shell| stale || !self.found.contains_key(shell))
            .collect();
        if !due.is_empty() {
            let probes = due
                .into_iter()
                .map(|shell| async move { (shell, installed_chat_agents(instance, shell).await) });
            for (shell, agents) in futures_util::future::join_all(probes).await {
                if let Some(agents) = agents {
                    self.found.insert(shell, agents);
                }
            }
            if stale {
                self.probed_at = Some(Instant::now());
            }
        }
        self.found.clone()
    }
}

/// Read the interactive login shell's PATH without running any agent.
async fn installed_chat_agents(instance: &str, shell: GuestShell) -> Option<Vec<AgentCli>> {
    const READY: &str = "oodi-chat-agents";
    const MARKER: &str = "oodi-chat-agent:";
    let programs = crate::chat::agents::ALL.map(AgentCli::program).join(" ");
    let script = format!(
        r#"exec /bin/sh -c 'echo {READY}; for agent in {programs}; do
            path=$(command -v "$agent") && [ -f "$path" ] && [ -x "$path" ] && echo "{MARKER}$agent"
        done; exit 0'"#
    );
    let output = bounded(
        &[
            "exec",
            instance,
            "-n",
            "--",
            "env",
            "TERM=xterm-256color",
            "TERM_PROGRAM=oodi",
            shell.name(),
            "-l",
            "-i",
            "-c",
            &script,
        ],
        EXEC_TIMEOUT,
    )
    .await
    .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut lines = stdout.lines();
    (output.status.success() && lines.any(|line| line == READY)).then(|| {
        crate::chat::agents::ALL
            .into_iter()
            .filter(|agent| {
                lines
                    .clone()
                    .filter_map(|line| line.strip_prefix(MARKER))
                    .any(|name| name == agent.program())
            })
            .collect()
    })
}

/// `multipass exec … true`, killed after `EXEC_TIMEOUT`.
async fn exec_true(instance: &str) -> Result<(), String> {
    let output = bounded(&["exec", instance, "-n", "--", "true"], EXEC_TIMEOUT).await?;
    if output.status.success() {
        return Ok(());
    }
    Err(match String::from_utf8_lossy(&output.stderr).trim() {
        "" => output.status.to_string(),
        stderr => stderr.to_string(),
    })
}

/// Runs `multipass` with `args` to its end, killed after `timeout` or when
/// the future is dropped.
async fn bounded(args: &[&str], timeout: Duration) -> Result<std::process::Output, String> {
    let program = program().ok_or("Multipass is not installed (https://multipass.run)")?;
    let child = tokio::process::Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| format!("cannot run multipass: {e}"))?;
    match tokio::time::timeout(timeout, child.wait_with_output()).await {
        Ok(output) => output.map_err(|e| e.to_string()),
        Err(_) => Err(format!(
            "multipass {} didn't answer in {} s",
            args[0],
            timeout.as_secs()
        )),
    }
}

/// `GET /api/multipass`.
pub async fn api_status(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
) -> axum::response::Response {
    let (instance, panes) = {
        let mgr = state.read().await;
        (
            instance_name(&mgr.config().multipass_config),
            mgr.guest_shells(),
        )
    };
    respond(instance_status(instance, panes).await)
}

/// `POST /api/multipass/{action}`. Sandboxed panes offer to start or create
/// the instance again when it goes away.
pub async fn api_action(
    axum::extract::State(state): axum::extract::State<crate::AppState>,
    axum::extract::Path(action): axum::extract::Path<InstanceAction>,
) -> axum::response::Response {
    let instance = instance_name(&state.read().await.config().multipass_config);
    let done = {
        let instance = instance.clone();
        tokio::task::spawn_blocking(move || {
            // Not while a pane sets it up, except Force stop: it recovers an
            // instance a pane may be stuck waiting for, and that pane then
            // fails its checks.
            let _lock = match action {
                InstanceAction::ForceStop => None,
                _ => Some(
                    try_lock(&instance)?
                        .ok_or_else(|| format!("a sandboxed pane is setting up {instance}"))?,
                ),
            };
            let args: &[&str] = match action {
                InstanceAction::Start => &["start", &instance],
                InstanceAction::Stop => &["stop", &instance],
                InstanceAction::ForceStop => &["stop", "--force", &instance],
                InstanceAction::Restart => &["restart", &instance],
                InstanceAction::Delete => &["delete", "--purge", &instance],
            };
            run(args).map(drop)
        })
        .await
    };
    match done {
        Ok(Ok(())) => RECHECK.notify_one(),
        Ok(Err(error)) => return (StatusCode::CONFLICT, error).into_response(),
        Err(error) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string()).into_response()
        }
    }
    let panes = state.read().await.guest_shells();
    respond(instance_status(instance, panes).await)
}

fn respond(result: Result<InstanceStatus, String>) -> axum::response::Response {
    match result {
        Ok(status) => Json(status).into_response(),
        Err(error) => (StatusCode::BAD_GATEWAY, error).into_response(),
    }
}

/// The server's half: a listener on each bridge address guests asked for.
struct Bridge {
    auth: std::sync::Arc<crate::auth::Auth>,
    port: u16,
    /// The main listener's address.
    main: Option<IpAddr>,
    /// The main listener takes every address.
    unspecified: bool,
    app: Mutex<Option<axum::Router>>,
    /// Held across binding, so concurrent requests bind once.
    bound: tokio::sync::Mutex<HashSet<IpAddr>>,
}

static BRIDGE: OnceLock<Bridge> = OnceLock::new();

pub fn configure_bridge(auth: std::sync::Arc<crate::auth::Auth>, host: &str, port: u16) {
    let main = match host.trim_matches(['[', ']']) {
        "localhost" => Some(IpAddr::from([127, 0, 0, 1])),
        host => host.parse::<IpAddr>().ok(),
    };
    let _ = BRIDGE.set(Bridge {
        auth,
        port,
        main,
        unspecified: main.is_some_and(|ip| ip.is_unspecified()),
        app: Mutex::new(None),
        bound: Default::default(),
    });
}

/// The app the bridge listeners serve, with its auth layer.
pub fn set_app(app: axum::Router) {
    if let Some(bridge) = BRIDGE.get() {
        *bridge.app.lock().unwrap() = Some(app);
    }
}

/// Listen on `address`, a private address of this host, for guests.
async fn listen(address: IpAddr) -> Result<String, String> {
    let bridge = BRIDGE.get().ok_or("the bridge isn't configured")?;
    // The main listener may already serve it (tests' loopback guests).
    let served = bridge.unspecified || bridge.main == Some(address);
    let private = match address {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    };
    if !served && !private {
        return Err(format!("{address} isn't a private address"));
    }
    let authority = match address {
        IpAddr::V4(ip) => format!("{ip}:{}", bridge.port),
        IpAddr::V6(ip) => format!("[{ip}]:{}", bridge.port),
    };
    let url = format!("http://{authority}");
    bridge.auth.allow(&url)?;
    if served {
        return Ok(url);
    }
    let mut bound = bridge.bound.lock().await;
    if bound.contains(&address) {
        return Ok(url);
    }
    let app = bridge
        .app
        .lock()
        .unwrap()
        .clone()
        .ok_or("the server is starting")?;
    let listener = match tokio::net::TcpListener::bind(&authority).await {
        Ok(listener) => listener,
        Err(e) => return Err(format!("cannot listen on {authority}: {e}")),
    };
    bound.insert(address);
    tracing::info!("listening for Multipass guests on {authority}");
    tokio::spawn(async move {
        let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
        if let Err(error) = axum::serve(listener, app).await {
            tracing::warn!("guest listener on {authority} stopped: {error}");
        }
    });
    Ok(url)
}

/// `POST /api/multipass/bridge`, from `oodi guest-shell` with the host token.
pub async fn api_bridge(Json(request): Json<BridgeRequest>) -> axum::response::Response {
    let Some(token) = crate::auth::guest_token() else {
        return (StatusCode::SERVICE_UNAVAILABLE, "no guest token").into_response();
    };
    match listen(request.address).await {
        Ok(url) => {
            RECHECK.notify_one();
            Json(BridgeResponse {
                url,
                token: token.to_string(),
            })
            .into_response()
        }
        Err(error) => (StatusCode::BAD_REQUEST, error).into_response(),
    }
}

/// Listen again for running guests after a restart or upgrade, whose shells
/// keep the address they were given.
pub fn restore_bridge(instance: String) {
    tokio::spawn(async move {
        let address = tokio::task::spawn_blocking(move || {
            let running = info(&instance).ok().flatten()?.state == "Running";
            running.then(|| gateway(&instance).ok()).flatten()
        })
        .await
        .ok()
        .flatten();
        if let Some(address) = address {
            if let Err(error) = listen(address).await {
                tracing::warn!("cannot listen for Multipass guests: {error}");
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guest(mounts: &[&str]) -> Guest {
        Guest {
            instance: "oodi-sandbox".into(),
            mounts: std::sync::RwLock::new(mounts.iter().map(|m| m.to_string()).collect()),
            shell: GuestShell::Fish,
            config: MultipassConfig::default(),
        }
    }

    /// The scripts a cloud-init writes, by path, decoded; panics unless it is
    /// valid YAML that runs each from `runcmd`.
    fn written_scripts(cloud_init: &str) -> BTreeMap<String, String> {
        use base64::Engine;
        assert!(cloud_init.starts_with("#cloud-config\n"));
        let doc: serde_yaml::Value = serde_yaml::from_str(cloud_init).unwrap();
        let runcmd: Vec<&str> = doc["runcmd"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|cmd| cmd.as_str().unwrap())
            .collect();
        // cloud-init runs `runcmd` as one sh script, which would go on past
        // a failed command and end with the last one's status.
        assert_eq!(runcmd.first(), Some(&"set -e"));
        let mut scripts = BTreeMap::new();
        for file in doc["write_files"].as_sequence().unwrap() {
            let path = file["path"].as_str().unwrap();
            assert_eq!(file["encoding"].as_str(), Some("b64"));
            let content = base64::engine::general_purpose::STANDARD
                .decode(file["content"].as_str().unwrap())
                .unwrap();
            if path.ends_with(".sh") && path.starts_with("/usr/local/lib/oodi/") {
                assert_eq!(file["permissions"].as_str(), Some("0755"));
                assert!(runcmd.contains(&format!("bash {path}").as_str()), "{path}");
            }
            scripts.insert(path.to_string(), String::from_utf8(content).unwrap());
        }
        scripts
    }

    #[test]
    fn cloud_init_carries_the_shared_scripts() {
        let scripts = written_scripts(&cloud_init());
        assert_eq!(scripts.len(), 3);
        // The agent image's first-boot server stays off in sandboxes.
        assert_eq!(scripts["/etc/oodi/firstboot.disabled"], FIRSTBOOT_DISABLED);
        assert_eq!(scripts["/usr/local/lib/oodi/provision.sh"], PROVISION);
        assert_eq!(
            scripts["/usr/local/lib/oodi/install-agents.sh"],
            INSTALL_AGENTS
        );
    }

    #[cfg(unix)]
    #[test]
    fn vm_cloud_init_carries_the_shared_scripts() {
        let vm = Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/vm.sh");
        let output = Command::new("bash")
            .arg(vm)
            .arg("cloud-init")
            .output()
            .unwrap();
        assert!(output.status.success());
        let scripts = written_scripts(std::str::from_utf8(&output.stdout).unwrap());
        assert_eq!(scripts["/usr/local/lib/oodi/provision.sh"], PROVISION);
        assert_eq!(
            scripts["/usr/local/lib/oodi/install-agents.sh"],
            INSTALL_AGENTS
        );
        assert!(scripts.contains_key("/etc/profile.d/oodi-vm.sh"));
        assert!(scripts.contains_key("/etc/oodi/firstboot.disabled"));
    }

    /// Hooks are set up once per version, also when the binary was already
    /// there (the agent image), and again after a failure.
    #[cfg(unix)]
    #[test]
    fn sets_up_hooks_once_per_version() {
        let dir = std::env::temp_dir().join(format!("oodi-hooks-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let bin = dir.join("oodi");
        let calls = dir.join("calls");
        let fail = dir.join("fail");
        std::fs::write(
            &bin,
            format!(
                "#!/bin/sh\necho \"$*\" >> {calls}\n[ \"$2\" = setup ] && [ -e {fail} ] && {{ echo broken >&2; exit 1; }}\nexit 0\n",
                calls = calls.display(),
                fail = fail.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        let home = dir.join("home");
        std::fs::create_dir(&home).unwrap();
        let run = |version: &str| {
            let output = Command::new("sh")
                .arg("-c")
                .arg(hooks_script(bin.to_str().unwrap(), version))
                .env("HOME", &home)
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap();
            assert!(output.status.success());
            String::from_utf8(output.stdout).unwrap()
        };
        let setups = || {
            std::fs::read_to_string(&calls)
                .unwrap_or_default()
                .lines()
                .filter(|line| line.starts_with("skill setup"))
                .count()
        };
        std::fs::write(&fail, "").unwrap();
        assert_eq!(run("1.0").trim(), "broken");
        std::fs::remove_file(&fail).unwrap();
        assert_eq!(run("1.0"), "");
        assert_eq!(run("1.0"), "");
        assert_eq!(setups(), 2);
        run("1.1");
        assert_eq!(setups(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Only oodi's own choice of the agent image falls back, and only before
    /// the VM booted; a custom cloud-init never gets the agent image.
    #[test]
    fn retries_only_its_own_image_before_boot() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            args: GuestShellArgs,
        }
        let args = |image: Option<&str>, cloud_init: Option<&str>| {
            let mut guest = guest(&["/src/app"]);
            guest.config.image = image.map(Into::into);
            guest.config.cloud_init = cloud_init.map(Into::into);
            let argv = guest.wrapper_args(None, true);
            Cli::try_parse_from(
                std::iter::once("guest-shell".to_string()).chain(argv[1..].iter().cloned()),
            )
            .unwrap()
            .args
        };
        let url = "https://example.com/oodi-agent.qcow2";
        let failed = |initializing| LaunchFailure {
            error: "launch failed".into(),
            initializing,
        };
        let automatic = args(None, None);
        assert_eq!(configured_image(&automatic), None);
        assert!(retries_stock(&automatic, url, &failed(false)));
        assert!(
            !retries_stock(&automatic, url, &failed(true)),
            "a slow cloud-init keeps its instance"
        );
        assert!(!retries_stock(&automatic, STOCK_IMAGE, &failed(false)));
        let chosen = args(Some(url), Some("~/cloud-init.yaml"));
        assert_eq!(configured_image(&chosen), Some(url));
        assert!(!retries_stock(&chosen, url, &failed(false)));
        // Not the agent image, whose server it may not turn off.
        let custom = args(None, Some("~/cloud-init.yaml"));
        assert_eq!(configured_image(&custom), Some(STOCK_IMAGE));
        assert!(!retries_stock(&custom, url, &failed(false)));
    }

    #[test]
    fn parses_multipass_versions() {
        let output = "multipass   1.17.2+mac\nmultipassd  1.17.2+mac\n";
        assert_eq!(parse_multipass_version(output), Some((1, 17)));
        assert_eq!(parse_multipass_version("multipass 1.9.0"), Some((1, 9)));
        assert!(Some((1, 9)) < Some(MIN_URL_IMAGE_VERSION));
        assert_eq!(parse_multipass_version(""), None);
    }

    /// `latest` resolves to its release's URL, never the asset's storage.
    #[tokio::test]
    async fn finds_published_images() {
        use axum::{http::header::LOCATION, routing::any};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let redirect =
            |to: &'static str| move || async move { (StatusCode::FOUND, [(LOCATION, to)]) };
        let app = axum::Router::new()
            .route(
                "/releases/latest/download/a.qcow2",
                any(redirect("/releases/download/v1/a.qcow2")),
            )
            .route("/releases/download/v1/a.qcow2", any(redirect("/storage/a")))
            .route("/releases/download/v2/b.qcow2", any(|| async { "" }))
            .route(
                "/releases/download/v3/c.qcow2",
                any(|| async { StatusCode::FORBIDDEN }),
            );
        tokio::spawn(async move { axum::serve(listener, app).await });
        let base = format!("http://{address}/releases");
        let found = |path: &str| {
            let (base, url) = (base.clone(), format!("{base}/{path}"));
            async move { published(&base, &url).await }
        };
        assert_eq!(
            found("latest/download/a.qcow2").await,
            Ok(Some(format!("{base}/download/v1/a.qcow2")))
        );
        assert_eq!(
            found("download/v2/b.qcow2").await,
            Ok(Some(format!("{base}/download/v2/b.qcow2")))
        );
        assert_eq!(found("download/v9/a.qcow2").await, Ok(None));
        assert!(found("download/v3/c.qcow2").await.is_err());
    }

    #[test]
    fn parses_the_guest_probe() {
        assert_eq!(
            parse_probe("oodi 0.0.248\n0.0.248\n0.0.248\n"),
            ("0.0.248", "0.0.248", "0.0.248")
        );
        // No binary, nothing recorded.
        assert_eq!(parse_probe("\n\n\n"), ("", "", ""));
        assert_eq!(parse_probe(""), ("", "", ""));
        // A release installed for a version without one.
        assert_eq!(
            parse_probe("oodi 0.0.247\n0.0.248\n\n"),
            ("0.0.247", "0.0.248", "")
        );
    }

    #[test]
    fn reads_cloud_init_status() {
        // `--wait` prints dots before it.
        assert_eq!(
            parse_cloud_init_status("....\nstatus: done\n").as_deref(),
            Some("done")
        );
        assert_eq!(
            parse_cloud_init_status("...status: error").as_deref(),
            Some("error")
        );
        assert_eq!(
            parse_cloud_init_status("status: running").as_deref(),
            Some("running")
        );
        assert_eq!(parse_cloud_init_status(""), None);
    }

    #[test]
    fn cleans_log_lines() {
        assert_eq!(
            clean_log_line("Get:1 x [10 kB]").as_deref(),
            Some("Get:1 x [10 kB]")
        );
        assert_eq!(
            clean_log_line("10%\r50%\r100% done").as_deref(),
            Some("100% done")
        );
        assert_eq!(
            clean_log_line("\x1b[1;32mok\x1b[0m\x07").as_deref(),
            Some("ok")
        );
        assert_eq!(clean_log_line("  \t"), None);
    }

    #[test]
    fn names_guest_shells() {
        assert_eq!(GuestShell::of("/usr/bin/fish"), Some(GuestShell::Fish));
        assert_eq!(GuestShell::of("/bin/zsh"), Some(GuestShell::Zsh));
        assert_eq!(GuestShell::of("/bin/bash"), Some(GuestShell::Bash));
        assert_eq!(GuestShell::of("nu"), None);
    }

    #[test]
    fn maps_guest_cwds_under_mounts() {
        let guest = guest(&["/src/app"]);
        assert!(guest.is_host("oodi-sandbox"));
        assert!(guest.is_host("OODI-SANDBOX.localdomain"));
        assert!(!guest.is_host("elsewhere"));
        assert!(guest.mounted("/src/app/lib"));
        assert!(!guest.mounted("/src/application"));
        assert!(!guest.mounted("/home/ubuntu"));
    }

    #[test]
    fn wrapper_starts_in_a_mount() {
        let guest = guest(&["/src/app"]);
        let args = guest.wrapper_args(Some("/src/app/lib"), false);
        assert!(args.ends_with(&["--cwd".into(), "/src/app/lib".into()]));
        let args = guest.wrapper_args(Some("/etc"), false);
        assert!(args.ends_with(&["--cwd".into(), "/src/app".into()]));
        let args = guest.wrapper_args(Some("/etc"), true);
        assert!(args.ends_with(&["--cwd".into(), "/etc".into()]));
        assert!(args.windows(2).any(|w| w == ["--shell", "fish"]));
    }

    #[test]
    fn popups_pass_their_command_to_the_wrapper() {
        use clap::Parser;
        #[derive(Parser)]
        struct Cli {
            #[command(flatten)]
            args: GuestShellArgs,
        }
        let guest = guest(&["/src/app"]);
        let parse = |command: crate::popup::PopupCommand| {
            let args = guest.wrapper_args(None, true);
            let argv = args[1..].iter().cloned().chain(command.guest_args());
            Cli::try_parse_from(std::iter::once("guest-shell".into()).chain(argv))
                .unwrap()
                .args
        };
        let args = parse(crate::popup::PopupCommand::Exec(vec![
            "lazygit".into(),
            "--cwd".into(),
            "-x".into(),
        ]));
        assert_eq!(args.exec, ["lazygit", "--cwd", "-x"]);
        assert_eq!(args.cwd.as_deref(), Some("/src/app"));
        let args = parse(crate::popup::PopupCommand::Shell("--version | less".into()));
        assert_eq!(args.run.as_deref(), Some("--version | less"));
        assert!(args.is_popup());
        assert!(!parse(crate::popup::PopupCommand::Exec(vec![])).is_popup());
    }

    #[cfg(unix)]
    #[test]
    fn mounts_the_repository_a_linked_worktree_needs() {
        let parent = std::env::temp_dir().join(format!("oodi-mounts-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&parent).unwrap();
        let parent = parent.canonicalize().unwrap();
        let git = |dir: &Path, args: &[&str]| {
            let status = Command::new("git")
                .args([
                    "-c",
                    "user.name=oodi",
                    "-c",
                    "user.email=oodi@example.invalid",
                ])
                .args(args)
                .current_dir(dir)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success());
        };
        let repo = parent.join("repo");
        let feat = parent.join("repo-feat");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "init"]);
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "feat",
                feat.to_str().unwrap(),
            ],
        );
        let path = |p: &Path| p.to_string_lossy().into_owned();

        assert_eq!(
            mounts(&[path(&feat)]).unwrap(),
            [path(&feat), path(&repo.join(".git"))]
        );
        // The main worktree, a repository already mounted, and a subdirectory
        // (whose repository lies outside it either way) need nothing more.
        assert_eq!(mounts(&[path(&repo)]).unwrap(), [path(&repo)]);
        assert_eq!(
            mounts(&[path(&feat), path(&repo)]).unwrap(),
            [path(&feat), path(&repo)]
        );
        std::fs::create_dir(feat.join("sub")).unwrap();
        assert_eq!(
            mounts(&[path(&feat.join("sub"))]).unwrap(),
            [path(&feat.join("sub"))]
        );
        assert!(mounts(&[]).is_err());

        // A worktree made from a sandboxed session.
        let other = parent.join("repo-other");
        git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "other",
                other.to_str().unwrap(),
            ],
        );
        let sandbox = mounts(&[path(&feat)]).unwrap();
        assert_eq!(with_mount(&sandbox, &feat.join("sub")).unwrap(), None);
        assert_eq!(
            with_mount(&sandbox, &other).unwrap().unwrap(),
            [path(&feat), path(&repo.join(".git")), path(&other)]
        );
        std::fs::remove_dir_all(parent).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn copies_home_files_following_links() {
        let root = std::env::temp_dir().join(format!("oodi-copy-{}", uuid::Uuid::new_v4()));
        let home = root.join("home");
        let store = root.join("store");
        std::fs::create_dir_all(home.join(".config/fish")).unwrap();
        std::fs::create_dir_all(&store).unwrap();
        std::fs::write(home.join(".config/fish/config.fish"), "set -g x 1\n").unwrap();
        std::fs::write(store.join("starship.toml"), "format = '$all'\n").unwrap();
        std::os::unix::fs::symlink(
            store.join("starship.toml"),
            home.join(".config/starship.toml"),
        )
        .unwrap();
        let entries = [
            "~/.config/fish".to_string(),
            home.join(".config/starship.toml")
                .to_string_lossy()
                .into_owned(),
            "~/.config/fish".into(),
            "~/missing".into(),
            "/etc/hosts".into(),
            "~/../escape".into(),
        ];
        let paths = home_paths(&home, &entries);
        assert_eq!(paths, [".config/fish", ".config/starship.toml"]);

        let archive = home_archive(&home, &paths).unwrap();
        assert_eq!(archive, home_archive(&home, &paths).unwrap(), "stable");
        let out = root.join("out");
        std::fs::create_dir(&out).unwrap();
        let mut tar = Command::new("tar")
            .args(["-x", "-f", "-", "-C"])
            .arg(&out)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        use std::io::Write;
        tar.stdin.take().unwrap().write_all(&archive).unwrap();
        assert!(tar.wait().unwrap().success());
        assert_eq!(
            std::fs::read_to_string(out.join(".config/fish/config.fish")).unwrap(),
            "set -g x 1\n"
        );
        let link = out.join(".config/starship.toml");
        assert!(!link.symlink_metadata().unwrap().is_symlink());
        assert_eq!(std::fs::read_to_string(link).unwrap(), "format = '$all'\n");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_home_and_its_ancestors() {
        let home = dirs::home_dir().unwrap();
        assert!(check_mount(&home.to_string_lossy()).is_err());
        assert!(check_mount("~").is_err());
        assert!(check_mount("/").is_err());
        assert!(check_mount("relative").is_err());
        let dir = std::env::temp_dir().join(format!("oodi-mount-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        assert!(check_mount(&dir.to_string_lossy()).is_ok());
        std::fs::remove_dir(dir).unwrap();
    }
}
