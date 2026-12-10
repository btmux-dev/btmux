//! `btmux agent-host`: runs an agent headless in a pane, as a chat. It owns
//! the chat's events (numbering them), prints them to the pane, takes answers
//! from stdin, and keeps the server's copy current over a socket it reopens
//! after drops and upgrades.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::Write as _;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::{client::IntoClientRequest, Message};

use super::drivers::{self, Driver, Options, Out, Permissions};
use super::event::{
    now_millis, AgentCli, Answer, ChatEvent, HostCommand, HostMessage, HostSettings, SeqEvent,
    ServerToHost,
};
use super::render::Printer;
use super::transcript::{Transcript, BUDGET};

/// One line from an agent; longer ones are dropped.
const MAX_LINE: usize = 64 * 1024 * 1024;
/// Events per frame to the server.
const BATCH_BYTES: usize = 4 * 1024 * 1024;
const WELCOME_TIMEOUT: Duration = Duration::from_secs(5);
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);
/// How long background work that ended between turns waits for the turn the
/// agent may start once it does, so the chat goes from waiting to working
/// without showing done in between.
const RESUME_GRACE: Duration = Duration::from_secs(2);

#[derive(clap::Args, Clone, Debug, Default)]
pub struct Args {
    /// Without it, the server says how to start (a chat it started here).
    #[arg(long, value_enum)]
    pub agent: Option<AgentCli>,
    #[arg(long)]
    pub model: Option<String>,
    #[arg(long)]
    pub effort: Option<String>,
    /// The agent's session to resume.
    #[arg(long)]
    pub resume: Option<String>,
    /// The chat this continues.
    #[arg(long)]
    pub chat: Option<uuid::Uuid>,
    /// Overrides `[chat] permissions`.
    #[arg(long, value_enum)]
    pub permissions: Option<Permissions>,
    /// A directory outside the current one the agent may also work in.
    /// Repeatable.
    #[arg(long = "add-dir", value_name = "DIR")]
    pub add_dirs: Vec<String>,
    /// The first prompt.
    #[arg(last = true)]
    pub prompt: Vec<String>,
}

/// From the link to the host.
pub(super) enum LinkIn {
    Welcome {
        last_seq: u64,
        interrupted: bool,
        settings: Option<HostSettings>,
        replay: oneshot::Sender<Vec<SeqEvent>>,
    },
    Command {
        command: HostCommand,
        automated: bool,
    },
    /// The server says the pane is gone.
    Gone,
}

/// From the host to the link.
pub(super) enum LinkOut {
    Events(Vec<SeqEvent>),
    /// Sends `Bye`, then says when it was sent.
    Bye(bool, oneshot::Sender<()>),
}

pub async fn run(profile: Option<&str>, args: Args) -> i32 {
    match Host::start(profile, args).await {
        Ok(code) => code,
        Err(error) => {
            eprintln!("btmux: {error}");
            1
        }
    }
}

struct Host {
    agent: AgentCli,
    driver: Box<dyn Driver>,
    transcript: Transcript,
    printer: Printer,
    link: Option<mpsc::UnboundedSender<LinkOut>>,
    hello: Option<watch::Sender<HostMessage>>,
    writes: mpsc::UnboundedSender<String>,
    /// Answers typed for the oldest question, by question id.
    typed: BTreeMap<String, String>,
    session: Option<String>,
    /// Numbering began without the server's `last_seq`, which its first
    /// welcome gives.
    alone: bool,
    /// An emptied `Background`, held until a turn starts or the deadline.
    held: Option<(ChatEvent, tokio::time::Instant)>,
}

enum Exit {
    Stop,
    Tui,
    Agent(String),
    Hangup,
}

impl Host {
    async fn start(profile: Option<&str>, args: Args) -> Result<i32, String> {
        let pane = std::env::var("BTMUX_PANE_ID")
            .ok()
            .and_then(|pane| uuid::Uuid::parse_str(&pane).ok());
        let args = match (args.agent, pane) {
            (Some(_), _) => args,
            (None, Some(pane)) => launch(profile, pane).await?,
            (None, None) => return Err("--agent is needed outside btmux".into()),
        };
        let agent = args.agent.unwrap_or_default();
        let chat_id = args.chat.unwrap_or_else(uuid::Uuid::new_v4);
        let (link_in_tx, mut link_in) = mpsc::unbounded_channel();
        let (link_out, link_out_rx) = mpsc::unbounded_channel();
        let (hello, hello_rx) = watch::channel(HostMessage::Hello {
            chat_id,
            agent,
            session_id: args.resume.clone(),
            last_seq: 0,
        });
        let linked = match (pane, crate::send_notification::server(profile)) {
            (Some(pane), Ok((url, token))) => {
                tokio::spawn(link(url, token, pane, hello_rx, link_in_tx, link_out_rx));
                true
            }
            _ => false,
        };
        if !linked {
            eprintln!("btmux: not in a btmux pane, so the chat shows only here");
        }
        // The server's settings and where its copy ends, before any event.
        let mut settings = None;
        let mut server_seq = 0;
        let mut previous_interrupted = false;
        let mut alone = false;
        if linked {
            match tokio::time::timeout(WELCOME_TIMEOUT, link_in.recv()).await {
                Ok(Some(LinkIn::Welcome {
                    last_seq,
                    settings: given,
                    replay,
                    interrupted,
                })) => {
                    server_seq = last_seq;
                    settings = given;
                    previous_interrupted = interrupted;
                    let _ = replay.send(Vec::new());
                }
                Ok(Some(LinkIn::Gone)) => return Err("this pane is gone".into()),
                _ => {
                    alone = true;
                    eprintln!("btmux: the server didn't answer; continuing");
                }
            }
        }
        let settings = settings.unwrap_or_default();
        let signals = Signals::new();
        check_version(agent).await?;
        let cwd = std::env::current_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_else(|_| ".".into());
        let driver = drivers::driver(
            agent,
            Options {
                model: args.model.clone(),
                effort: args.effort.clone(),
                resume: args.resume.clone(),
                cwd,
                permissions: args.permissions.unwrap_or(settings.permissions),
                extra_args: settings.extra_args,
                prompt_suggestions: settings.prompt_suggestions,
                add_dirs: args.add_dirs.clone(),
            },
        );
        let argv: Vec<OsString> = driver.args().into_iter().map(OsString::from).collect();
        let mut child = crate::agent_launch::piped(agent.into(), &argv)?
            .spawn()
            .map_err(|e| format!("cannot run {}: {e}", agent.program()))?;
        #[cfg(windows)]
        let tree = crate::health::ProcessTree::new(&child);
        let group = child.id();
        let stdin = child.stdin.take().ok_or("no agent stdin")?;
        let stdout = child.stdout.take().ok_or("no agent stdout")?;
        let stderr = child.stderr.take().ok_or("no agent stderr")?;
        let (writes, writes_rx) = mpsc::unbounded_channel();
        tokio::spawn(write_lines(stdin, writes_rx));
        let mut transcript = Transcript::new(BUDGET);
        // A new host of an existing chat goes on from the server's events.
        transcript.skip_to(server_seq);
        let mut host = Host {
            agent,
            driver,
            transcript,
            printer: Printer::default(),
            link: linked.then_some(link_out),
            hello: linked.then_some(hello),
            writes,
            typed: BTreeMap::new(),
            session: args.resume.clone(),
            alone,
            held: None,
        };
        let mut out = Out::default();
        if previous_interrupted {
            out.event(ChatEvent::TurnEnded {
                reason: super::event::TurnEnd::Interrupted,
                usage: None,
                message: None,
            });
        }
        host.driver.start(&mut out);
        if !args.prompt.is_empty() {
            let text = args.prompt.join(" ");
            host.apply(out);
            host.command(
                HostCommand::Prompt {
                    text,
                    images: vec![],
                },
                true,
            );
        } else {
            host.apply(out);
        }
        let exit = host
            .serve(stdout, stderr, &mut link_in, &mut child, signals)
            .await;
        stop_agent(&mut child, group).await;
        #[cfg(windows)]
        drop(tree);
        match exit {
            Exit::Stop => {
                host.bye(false).await;
                Ok(0)
            }
            Exit::Hangup => Ok(0),
            Exit::Agent(status) => {
                let message = format!("{} exited ({status}).", host.agent.program());
                host.work_ended();
                let mut out = Out::default();
                if host.driver.running() {
                    out.event(ChatEvent::TurnEnded {
                        reason: super::event::TurnEnd::Error,
                        usage: None,
                        message: Some(message.clone()),
                    });
                } else {
                    out.event(ChatEvent::Error { message });
                }
                host.apply(out);
                // Let the link send it; no `Bye`, so the chat can resume.
                tokio::time::sleep(Duration::from_millis(300)).await;
                Ok(1)
            }
            Exit::Tui => {
                let session = host.driver.session_id().or(host.session.clone());
                host.bye(true).await;
                let Some(session) = session else {
                    return Err("the agent has no session to continue".into());
                };
                let args: Vec<OsString> = drivers::tui_resume_args(host.agent, &session)
                    .into_iter()
                    .map(OsString::from)
                    .collect();
                let agent = host.agent;
                drop(host);
                print!("\r\n");
                let _ = std::io::stdout().flush();
                Ok(crate::agent_launch::exec(agent.into(), &args))
            }
        }
    }

    async fn serve(
        &mut self,
        stdout: tokio::process::ChildStdout,
        stderr: tokio::process::ChildStderr,
        link_in: &mut mpsc::UnboundedReceiver<LinkIn>,
        child: &mut tokio::process::Child,
        mut interrupts: Signals,
    ) -> Exit {
        let mut stdout = BufReader::new(stdout);
        let mut stderr = BufReader::new(stderr).lines();
        let mut stdin = BufReader::new(tokio::io::stdin()).lines();
        let mut stdin_open = true;
        let mut stderr_open = true;
        let mut line = LineBuf::default();
        let mut last_interrupt: Option<std::time::Instant> = None;
        loop {
            tokio::select! {
                read = read_line(&mut stdout, &mut line, MAX_LINE) => match read {
                    Ok(true) => {
                        let Ok(message) = serde_json::from_slice(&line.line) else {
                            continue;
                        };
                        let mut out = Out::default();
                        self.driver.receive(message, &mut out);
                        self.apply(out);
                    }
                    Ok(false) => {}
                    Err(_) => {
                        let status = child.try_wait().map_or_else(
                            |e| e.to_string(),
                            |status| status.map_or_else(|| "protocol stream closed".into(), |s| s.to_string()),
                        );
                        return Exit::Agent(status);
                    }
                },
                text = stderr.next_line(), if stderr_open => match text {
                    Ok(Some(text)) => {
                        let text: String = text.chars().filter(|c| !c.is_control()).collect();
                        self.print(&format!("\x1b[2m{text}\x1b[0m\r\n"));
                    }
                    _ => stderr_open = false,
                },
                _ = held_until(&self.held) => self.release_held(),
                _ = deadline(self.driver.deadline()) => {
                    let mut out = Out::default();
                    self.driver.wake(&mut out);
                    self.apply(out);
                }
                message = link_in.recv(), if self.link.is_some() => match message {
                    Some(LinkIn::Welcome { last_seq, replay, .. }) => {
                        // The first welcome, late: the server took this host
                        // for one reconnecting, keeping an old agent's work.
                        let late = self.alone;
                        let mut events = self.replay(last_seq);
                        events.extend(self.restate_background(late));
                        let _ = replay.send(events);
                    }
                    Some(LinkIn::Command { command: HostCommand::Stop, .. }) => return Exit::Stop,
                    Some(LinkIn::Command { command: HostCommand::ContinueInTui, .. }) => {
                        if self.session.as_deref().is_some_and(super::sockets::valid_session) {
                            return Exit::Tui;
                        }
                        let mut out = Out::default();
                        out.event(ChatEvent::Error { message: "The agent has no session to continue.".into() });
                        self.apply(out);
                    }
                    Some(LinkIn::Command { command, automated }) => self.command(command, automated),
                    Some(LinkIn::Gone) => return Exit::Hangup,
                    None => self.link = None,
                },
                typed = stdin.next_line(), if stdin_open => match typed {
                    Ok(Some(typed)) => self.typed(typed.trim()),
                    _ => stdin_open = false,
                },
                signal = interrupts.next() => match signal {
                    Signal::Interrupt => {
                        if self.driver.running() {
                            self.command(HostCommand::Interrupt, false);
                        } else if last_interrupt.is_some_and(|at| at.elapsed() < Duration::from_secs(2)) {
                            return Exit::Stop;
                        } else {
                            last_interrupt = Some(std::time::Instant::now());
                            self.print("\r\n\x1b[2mPress Ctrl-C again to end the chat.\x1b[0m\r\n");
                        }
                    }
                    Signal::Hangup => return Exit::Hangup,
                },
            }
        }
    }

    fn command(&mut self, command: HostCommand, automated: bool) {
        let mut out = Out::default();
        if let Err(message) = self.driver.command(command, &mut out) {
            out.event(ChatEvent::Error { message });
        }
        for event in &mut out.events {
            if let ChatEvent::UserMessage {
                automated: value, ..
            } = event
            {
                *value = automated;
            }
        }
        self.apply(out);
    }

    /// A line typed in the pane: an answer to the oldest request, else a prompt.
    fn typed(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        let pending = self.transcript.state().pending.first().cloned();
        let Some(pending) = pending else {
            self.typed.clear();
            self.command(
                HostCommand::Prompt {
                    text: text.into(),
                    images: vec![],
                },
                false,
            );
            return;
        };
        let number = text.parse::<usize>().ok().filter(|n| *n > 0);
        match pending.event {
            ChatEvent::Permission {
                request_id,
                options,
                ..
            } => {
                let Some(option) = number.and_then(|n| options.get(n - 1)) else {
                    self.print(&format!(
                        "\x1b[33mType a number from 1 to {}.\x1b[0m\r\n",
                        options.len()
                    ));
                    return;
                };
                self.command(
                    HostCommand::Answer {
                        request_id,
                        answer: Answer {
                            option_id: Some(option.id.clone()),
                            ..Answer::default()
                        },
                    },
                    false,
                );
            }
            ChatEvent::Question {
                request_id,
                questions,
            } => {
                let Some(question) = questions.iter().find(|q| !self.typed.contains_key(&q.id))
                else {
                    return;
                };
                let answer = number
                    .and_then(|n| question.options.get(n - 1))
                    .map_or_else(|| text.to_string(), |option| option.label.clone());
                self.typed.insert(question.id.clone(), answer);
                if self.typed.len() < questions.len() {
                    return;
                }
                let answers = std::mem::take(&mut self.typed);
                self.command(
                    HostCommand::Answer {
                        request_id,
                        answer: Answer {
                            answers,
                            ..Answer::default()
                        },
                    },
                    false,
                );
            }
            _ => {}
        }
    }

    /// Numbers `out`'s events, keeps, prints, and sends them, and writes its lines.
    fn apply(&mut self, out: Out) {
        for line in out.writes {
            let _ = self.writes.send(line.to_string());
        }
        let events = self.hold(out.events);
        if events.is_empty() {
            return;
        }
        let sent = self.record(events);
        self.send(sent);
    }

    /// Holds background work emptied between turns until the next turn
    /// starts, after which it goes, or `RESUME_GRACE` passes.
    fn hold(&mut self, events: Vec<ChatEvent>) -> Vec<ChatEvent> {
        let state = self.transcript.state();
        let mut running = state.running;
        let mut background = !state.background.is_empty();
        let mut kept = Vec::with_capacity(events.len() + 1);
        for event in events {
            match &event {
                ChatEvent::TurnStarted => running = true,
                ChatEvent::TurnEnded { .. } => running = false,
                ChatEvent::Background { tasks } if tasks.is_empty() && background && !running => {
                    let deadline = tokio::time::Instant::now() + RESUME_GRACE;
                    self.held = Some((event, deadline));
                    continue;
                }
                ChatEvent::Background { tasks } => {
                    background = !tasks.is_empty();
                    self.held = None;
                }
                _ => {}
            }
            let started = matches!(event, ChatEvent::TurnStarted);
            kept.push(event);
            if started {
                kept.extend(self.held.take().map(|(held, _)| held));
            }
        }
        kept
    }

    /// No turn started in time: the work ended.
    fn release_held(&mut self) {
        if let Some((event, _)) = self.held.take() {
            let sent = self.record(vec![event]);
            self.send(sent);
        }
    }

    /// The agent is gone, and its background work with it.
    fn work_ended(&mut self) {
        self.held = None;
        if !self.transcript.state().background.is_empty() {
            let sent = self.record(vec![ChatEvent::Background { tasks: Vec::new() }]);
            self.send(sent);
        }
    }

    /// The background work again, for a server that may have lost it (its
    /// copy is from a file after an upgrade), or, `always`, have another's.
    fn restate_background(&mut self, always: bool) -> Vec<SeqEvent> {
        let tasks = &self.transcript.state().background;
        if (tasks.is_empty() && !always) || self.held.is_some() {
            return Vec::new();
        }
        let tasks = tasks.clone();
        self.record(vec![ChatEvent::Background { tasks }])
    }

    fn send(&self, sent: Vec<SeqEvent>) {
        if let Some(link) = &self.link {
            let _ = link.send(LinkOut::Events(sent));
        }
    }

    /// Numbers, keeps, and prints events, returning them to send.
    fn record(&mut self, events: Vec<ChatEvent>) -> Vec<SeqEvent> {
        let mut sent = Vec::with_capacity(events.len());
        for event in events {
            let event = self.transcript.prepare(event);
            if let ChatEvent::RequestDone { request_id, .. } = &event {
                if self
                    .transcript
                    .state()
                    .pending
                    .first()
                    .and_then(super::transcript::request_id_of)
                    == Some(request_id)
                {
                    self.typed.clear();
                }
            }
            let text = self.printer.render(&event);
            if !text.is_empty() {
                self.print(&text);
            }
            let event = SeqEvent {
                seq: self.transcript.last_seq() + 1,
                at: now_millis(),
                event,
            };
            self.transcript.push(event.clone());
            sent.push(event);
        }
        let session = self.driver.session_id();
        if session != self.session {
            self.session = session.clone();
            if let Some(hello) = &self.hello {
                hello.send_modify(|hello| {
                    if let HostMessage::Hello { session_id, .. } = hello {
                        *session_id = session;
                    }
                });
            }
        }
        if let Some(hello) = &self.hello {
            let last = self.transcript.last_seq();
            hello.send_modify(|hello| {
                if let HostMessage::Hello { last_seq, .. } = hello {
                    *last_seq = last;
                }
            });
        }
        sent
    }

    /// Sends what the server lacks after a (re)connect.
    fn replay(&mut self, server_seq: u64) -> Vec<SeqEvent> {
        if std::mem::take(&mut self.alone) && server_seq > 0 {
            // Ours go after the server's copy of a resumed chat.
            let ours: Vec<_> = self.transcript.since(0).cloned().collect();
            self.transcript = Transcript::new(BUDGET);
            self.transcript.skip_to(server_seq);
            for mut event in ours {
                event.seq += server_seq;
                self.transcript.push(event);
            }
            return self.transcript.since(server_seq).cloned().collect();
        }
        if server_seq > self.transcript.last_seq() {
            // The server's copy runs ahead (this host started without it).
            self.transcript.skip_to(server_seq);
            return Vec::new();
        }
        self.transcript.since(server_seq).cloned().collect()
    }

    async fn bye(&mut self, tui: bool) {
        if let Some(link) = self.link.take() {
            let (done, sent) = oneshot::channel();
            if link.send(LinkOut::Bye(tui, done)).is_ok() {
                let _ = tokio::time::timeout(Duration::from_secs(2), sent).await;
            }
        }
    }

    fn print(&self, text: &str) {
        if cfg!(test) {
            return;
        }
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
    }
}

/// Resolves at the held event's deadline; never without one.
async fn held_until(held: &Option<(ChatEvent, tokio::time::Instant)>) {
    match held {
        Some((_, deadline)) => tokio::time::sleep_until(*deadline).await,
        None => std::future::pending().await,
    }
}

/// Resolves at the driver's deadline; never without one.
async fn deadline(at: Option<std::time::Instant>) {
    match at {
        Some(at) => tokio::time::sleep_until(at.into()).await,
        None => std::future::pending().await,
    }
}

/// What the server started this host for.
async fn launch(profile: Option<&str>, pane: uuid::Uuid) -> Result<Args, String> {
    let (url, token) = crate::send_notification::server(profile)?;
    let response = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())?
        .get(format!("{url}/api/panes/{pane}/chat-launch"))
        .bearer_auth(token)
        .send()
        .await
        .map_err(|e| format!("cannot reach btmux: {e}"))?;
    if !response.status().is_success() {
        let body = response.text().await.unwrap_or_default();
        return Err(format!("no chat to start: {body}"));
    }
    let body = response.text().await.map_err(|e| e.to_string())?;
    let launch: super::store::Launch = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    Ok(Args {
        agent: Some(launch.agent),
        model: launch.model,
        effort: launch.effort,
        resume: launch.resume,
        chat: launch.chat,
        permissions: None,
        add_dirs: launch.add_dirs,
        prompt: launch.prompt.into_iter().collect(),
    })
}

async fn write_lines(
    mut stdin: tokio::process::ChildStdin,
    mut lines: mpsc::UnboundedReceiver<String>,
) {
    while let Some(mut line) = lines.recv().await {
        line.push('\n');
        if stdin.write_all(line.as_bytes()).await.is_err() || stdin.flush().await.is_err() {
            break;
        }
    }
}

/// A line read in pieces, kept across reads that `select!` cancels.
#[derive(Default)]
struct LineBuf {
    line: Vec<u8>,
    too_long: bool,
    done: bool,
}

/// Reads one line into `buf.line` without its newline: `Ok(true)` for a line,
/// `Ok(false)` for one longer than `max` (dropped), an error at EOF. Cancel
/// safe: what was read stays in `buf`.
async fn read_line(
    reader: &mut (impl AsyncBufRead + Unpin),
    buf: &mut LineBuf,
    max: usize,
) -> std::io::Result<bool> {
    if buf.done {
        buf.line.clear();
        buf.too_long = false;
        buf.done = false;
    }
    loop {
        let buffer = reader.fill_buf().await?;
        if buffer.is_empty() {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        let (taken, done) = match buffer.iter().position(|b| *b == b'\n') {
            Some(at) => (at + 1, true),
            None => (buffer.len(), false),
        };
        let content = &buffer[..if done { taken - 1 } else { taken }];
        if !buf.too_long && buf.line.len() + content.len() <= max {
            buf.line.extend_from_slice(content);
        } else {
            buf.too_long = true;
            buf.line.clear();
        }
        reader.consume(taken);
        if done {
            buf.done = true;
            return Ok(!buf.too_long);
        }
    }
}

/// Refuses agents older than the protocol btmux was checked against.
async fn check_version(agent: AgentCli) -> Result<(), String> {
    let program = crate::agent_launch::program(agent.into(), &|name| std::env::var_os(name));
    let output = crate::agent_limits::run_to_end(
        std::path::Path::new(&program),
        None,
        &["--version"],
        VERSION_TIMEOUT,
    )
    .await?;
    if !output.status.success() {
        return Err(format!(
            "{} --version failed ({})",
            agent.program(),
            output.status
        ));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let min = drivers::min_version(agent);
    match crate::system_info::version(&text) {
        Some(version) if !crate::agent_limits::version_at_least(version, min) => Err(format!(
            "{} {version} is too old for btmux chats; {} or newer is needed",
            agent.program(),
            min.map(|n| n.to_string()).join(".")
        )),
        Some(_) => Ok(()),
        None => Err(format!("cannot tell the version of {}", agent.program())),
    }
}

/// Ends the agent's process group: politely, then not.
async fn stop_agent(child: &mut tokio::process::Child, _group: Option<u32>) {
    #[cfg(unix)]
    if let Some(pid) = _group {
        // SAFETY: signals the group the child leads.
        unsafe { libc::killpg(pid as libc::pid_t, libc::SIGTERM) };
        if tokio::time::timeout(Duration::from_secs(2), child.wait())
            .await
            .is_ok()
        {
            unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
            return;
        }
        unsafe { libc::killpg(pid as libc::pid_t, libc::SIGKILL) };
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
}

enum Signal {
    Interrupt,
    #[cfg_attr(not(unix), expect(dead_code))]
    Hangup,
}

struct Signals {
    #[cfg(unix)]
    interrupt: tokio::signal::unix::Signal,
    #[cfg(unix)]
    hangup: tokio::signal::unix::Signal,
    #[cfg(unix)]
    terminate: tokio::signal::unix::Signal,
}

impl Signals {
    fn new() -> Self {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{signal, SignalKind};
            Self {
                interrupt: signal(SignalKind::interrupt()).expect("SIGINT handler"),
                hangup: signal(SignalKind::hangup()).expect("SIGHUP handler"),
                terminate: signal(SignalKind::terminate()).expect("SIGTERM handler"),
            }
        }
        #[cfg(not(unix))]
        Self {}
    }

    async fn next(&mut self) -> Signal {
        #[cfg(unix)]
        tokio::select! {
            _ = self.interrupt.recv() => Signal::Interrupt,
            _ = self.hangup.recv() => Signal::Hangup,
            _ = self.terminate.recv() => Signal::Hangup,
        }
        #[cfg(not(unix))]
        match tokio::signal::ctrl_c().await {
            Ok(()) => Signal::Interrupt,
            Err(_) => std::future::pending().await,
        }
    }
}

/// The socket to the server: (re)connects with backoff, says hello, passes
/// commands in and events out. Events sent while it is down are dropped;
/// the host resends from where the server's copy ends.
pub(super) async fn link(
    url: String,
    token: String,
    pane: uuid::Uuid,
    hello: watch::Receiver<HostMessage>,
    to_host: mpsc::UnboundedSender<LinkIn>,
    mut from_host: mpsc::UnboundedReceiver<LinkOut>,
) {
    let ws_url = format!(
        "{}/ws/panes/{pane}/agent-host",
        url.replacen("http", "ws", 1)
    );
    let mut backoff = Duration::from_millis(250);
    loop {
        let mut request = match ws_url.as_str().into_client_request() {
            Ok(request) => request,
            Err(_) => return,
        };
        let Ok(authorization) = format!("Bearer {token}").parse() else {
            return;
        };
        request.headers_mut().insert("authorization", authorization);
        request.headers_mut().insert(
            "x-btmux-pane",
            pane.to_string().parse().expect("uuid header"),
        );
        let config = tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
            .max_message_size(Some(super::sockets::MAX_CLIENT_MESSAGE))
            .max_frame_size(Some(super::sockets::MAX_CLIENT_MESSAGE));
        let socket = match tokio::time::timeout(
            Duration::from_secs(10),
            tokio_tungstenite::connect_async_with_config(request, Some(config), false),
        )
        .await
        {
            Ok(Ok((socket, _))) => Some(socket),
            Ok(Err(tokio_tungstenite::tungstenite::Error::Http(response)))
                if matches!(response.status().as_u16(), 403 | 404) =>
            {
                let _ = to_host.send(LinkIn::Gone);
                return;
            }
            _ => None,
        };
        if let Some(mut socket) = socket {
            let greeting = serde_json::to_string(&*hello.borrow()).unwrap_or_default();
            if socket.send(Message::text(greeting)).await.is_ok() {
                backoff = Duration::from_millis(250);
                let mut ready = false;
                let welcome_deadline = tokio::time::sleep(WELCOME_TIMEOUT);
                tokio::pin!(welcome_deadline);
                loop {
                    tokio::select! {
                        _ = &mut welcome_deadline, if !ready => break,
                        message = socket.next() => {
                            let text = match message {
                                Some(Ok(Message::Text(text))) => text,
                                Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                                Some(Ok(_)) => continue,
                            };
                            let Ok(message) = serde_json::from_str::<ServerToHost>(&text) else {
                                continue;
                            };
                            let message = match message {
                                ServerToHost::Welcome { last_seq, settings, interrupted } => {
                                    let (replay, events) = oneshot::channel();
                                    if to_host.send(LinkIn::Welcome { last_seq, settings, replay, interrupted }).is_err() {
                                        return;
                                    }
                                    let Ok(Ok(events)) = tokio::time::timeout(WELCOME_TIMEOUT, events).await else {
                                        break;
                                    };
                                    if send_events(&mut socket, events).await.is_err() {
                                        break;
                                    }
                                    ready = true;
                                    continue;
                                }
                                ServerToHost::Command { command, automated } => LinkIn::Command { command, automated },
                            };
                            if to_host.send(message).is_err() {
                                return;
                            }
                        }
                        out = from_host.recv() => match out {
                            Some(LinkOut::Events(events)) => {
                                if ready && send_events(&mut socket, events).await.is_err() {
                                    break;
                                }
                            }
                            Some(LinkOut::Bye(tui, done)) => {
                                let bye = serde_json::to_string(&HostMessage::Bye { tui }).unwrap_or_default();
                                let _ = socket.send(Message::text(bye)).await;
                                let _ = socket.close(None).await;
                                let _ = done.send(());
                                return;
                            }
                            None => {
                                let _ = socket.close(None).await;
                                return;
                            }
                        },
                    }
                }
            }
        }
        // Drop what the host sent while down; it resends after the welcome.
        let deadline = tokio::time::sleep(backoff);
        tokio::pin!(deadline);
        loop {
            tokio::select! {
                _ = &mut deadline => break,
                out = from_host.recv() => match out {
                    Some(LinkOut::Events(_)) => {}
                    Some(LinkOut::Bye(_, done)) => {
                        let _ = done.send(());
                        return;
                    }
                    None => return,
                },
            }
        }
        backoff = (backoff * 2).min(Duration::from_secs(5));
    }
}

/// Sends events in frames of at most `BATCH_BYTES` (one bigger event alone).
async fn send_events<S>(socket: &mut S, events: Vec<SeqEvent>) -> Result<(), ()>
where
    S: futures_util::Sink<Message> + Unpin,
{
    const START: &str = r#"{"type":"events","events":["#;
    let mut batch = String::from(START);
    for event in events {
        let text = serde_json::to_string(&event).map_err(|_| ())?;
        if batch.len() > START.len() && batch.len() + text.len() + 3 > BATCH_BYTES {
            batch.push_str("]}");
            let frame = std::mem::replace(&mut batch, String::from(START));
            socket.send(Message::text(frame)).await.map_err(|_| ())?;
        }
        if batch.len() > START.len() {
            batch.push(',');
        }
        batch.push_str(&text);
    }
    if batch.len() > START.len() {
        batch.push_str("]}");
        socket.send(Message::text(batch)).await.map_err(|_| ())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> Host {
        host_for(AgentCli::Claude)
    }

    fn host_for(agent: AgentCli) -> Host {
        let (writes, _) = mpsc::unbounded_channel();
        Host {
            agent,
            driver: drivers::driver(agent, Options::default()),
            transcript: Transcript::new(BUDGET),
            printer: Printer::default(),
            link: None,
            hello: None,
            writes,
            typed: BTreeMap::new(),
            session: None,
            alone: true,
            held: None,
        }
    }

    #[test]
    fn events_numbered_before_a_late_welcome_go_after_the_server_copy() {
        let mut host = host();
        for seq in 1..=2 {
            host.transcript.push(SeqEvent {
                seq,
                at: 0,
                event: ChatEvent::TurnStarted,
            });
        }
        let sent: Vec<_> = host.replay(5).iter().map(|event| event.seq).collect();
        assert_eq!(sent, [6, 7]);
        assert_eq!(host.transcript.last_seq(), 7);
        // Its agent's work, none, replaces what an old one's server copy had.
        let restated = host.restate_background(true);
        assert!(matches!(&restated[..],
            [SeqEvent { seq: 8, event: ChatEvent::Background { tasks }, .. }] if tasks.is_empty()));
        assert!(host.restate_background(false).is_empty());
        // Later welcomes resend as usual.
        let sent: Vec<_> = host.replay(6).iter().map(|event| event.seq).collect();
        assert_eq!(sent, [7, 8]);
    }

    /// The states a Codex chat shows through a recording, and the host.
    fn codex_states(fixture: &str) -> (Host, Vec<(crate::session::AgentState, Option<String>)>) {
        use crate::chat::store::Shown;
        let mut host = host_for(AgentCli::Codex);
        let mut out = Out::default();
        host.driver.start(&mut out);
        let mut seen = Vec::new();
        let mut prompted = false;
        for (incoming, line) in drivers::fixtures::load(fixture) {
            if incoming {
                let mut out = Out::default();
                host.driver.receive(line, &mut out);
                host.apply(out);
            } else if line["method"] == "turn/start" && !prompted {
                prompted = true;
                host.command(
                    HostCommand::Prompt {
                        text: "go".into(),
                        images: vec![],
                    },
                    false,
                );
            }
            let shown = Shown::of(host.transcript.state());
            let entry = (shown.state, shown.background);
            if seen.last() != Some(&entry) {
                seen.push(entry);
            }
        }
        (host, seen)
    }

    #[test]
    fn codex_waits_on_background_work_and_a_turn_it_wakes_for() {
        use crate::chat::store::Shown;
        use crate::session::AgentState::{Done, Idle, Waiting, Working};
        let agent = Some("1 agent".to_string());
        let (host, seen) = codex_states("codex-background-wake.jsonl");
        assert_eq!(
            seen,
            [
                (Idle, None),
                (Working, None),
                (Working, agent.clone()),
                (Waiting, agent.clone()),
                (Working, None),
                (Done, None)
            ]
        );
        assert!(host.held.is_none());

        // Without a turn, the work's end shows once the grace is over.
        let (mut host, seen) = codex_states("codex-background-terminal.jsonl");
        let shell = Some("1 shell".to_string());
        assert_eq!(seen, [(Idle, None), (Working, None), (Waiting, shell)]);
        assert!(host.held.is_some());
        host.release_held();
        assert_eq!(Shown::of(host.transcript.state()).state, Done);
    }

    #[test]
    fn ended_background_work_waits_for_the_turn_it_starts() {
        use crate::chat::store::Shown;
        use crate::session::AgentState::{Done, Waiting, Working};
        let mut host = host();
        host.command(
            HostCommand::Prompt {
                text: "go".into(),
                images: vec![],
            },
            false,
        );
        let mut seen = Vec::new();
        let mut show = |host: &Host| {
            let shown = Shown::of(host.transcript.state());
            let entry = (shown.state, shown.background);
            if seen.last() != Some(&entry) {
                seen.push(entry);
            }
        };
        for (incoming, line) in drivers::fixtures::load("claude-background-bash.jsonl") {
            if incoming {
                let mut out = Out::default();
                host.driver.receive(line, &mut out);
                host.apply(out);
                show(&host);
            }
        }
        let shell = Some("1 shell".to_string());
        // Waiting, then working again, never done in between.
        assert_eq!(
            seen,
            [
                (Working, None),
                (Working, shell.clone()),
                (Waiting, shell.clone()),
                (Working, None),
                (Done, None)
            ]
        );
        assert!(host.held.is_none());

        // Without a turn, the work's end shows once the grace is over.
        let task = super::super::event::BackgroundTask {
            id: "b1".into(),
            kind: super::super::event::BackgroundKind::Shell,
            description: "make".into(),
        };
        for tasks in [vec![task.clone()], vec![]] {
            let mut out = Out::default();
            out.event(ChatEvent::Background { tasks });
            host.apply(out);
        }
        assert!(host.held.is_some());
        assert_eq!(Shown::of(host.transcript.state()).state, Waiting);
        // A reconnect doesn't restate work that ended.
        assert!(host.restate_background(false).is_empty());
        host.release_held();
        assert_eq!(Shown::of(host.transcript.state()).state, Done);
        assert!(host.transcript.state().background.is_empty());

        // An agent that exits takes its work along, held or not.
        for hold in [false, true] {
            let mut out = Out::default();
            out.event(ChatEvent::Background {
                tasks: vec![task.clone()],
            });
            if hold {
                out.event(ChatEvent::Background { tasks: vec![] });
            }
            host.apply(out);
            host.work_ended();
            assert!(host.held.is_none());
            assert!(host.transcript.state().background.is_empty());
        }
    }

    #[test]
    fn grok_waits_on_background_shells_until_its_wake_turn() {
        use crate::chat::store::Shown;
        use crate::session::AgentState::{Done, Waiting, Working};
        let mut host = host_for(AgentCli::Grok);
        let mut out = Out::default();
        host.driver.start(&mut out);
        let mut seen = Vec::new();
        for (incoming, line) in drivers::fixtures::load("grok-background-shell.jsonl") {
            if incoming {
                let mut out = Out::default();
                host.driver.receive(line, &mut out);
                host.apply(out);
            } else if line["method"] == "session/prompt" {
                host.command(
                    HostCommand::Prompt {
                        text: "go".into(),
                        images: vec![],
                    },
                    false,
                );
            }
            let shown = Shown::of(host.transcript.state());
            let entry = (shown.state, shown.background);
            if seen.last() != Some(&entry) {
                seen.push(entry);
            }
        }
        let shell = Some("1 shell".to_string());
        assert_eq!(
            seen,
            [
                (crate::session::AgentState::Idle, None),
                (Working, None),
                (Working, shell.clone()),
                (Waiting, shell),
                (Working, None),
                (Done, None)
            ]
        );
        assert!(host.held.is_none());
    }

    #[tokio::test]
    async fn long_lines_are_dropped_and_reading_goes_on() {
        let input = format!("{}\nshort\n", "x".repeat(100));
        let mut reader = BufReader::with_capacity(16, input.as_bytes());
        let mut line = LineBuf::default();
        assert!(!read_line(&mut reader, &mut line, 50).await.unwrap());
        assert!(read_line(&mut reader, &mut line, 50).await.unwrap());
        assert_eq!(line.line, b"short");
        assert!(read_line(&mut reader, &mut line, 50).await.is_err());
    }

    #[tokio::test]
    async fn a_canceled_read_keeps_its_part() {
        let (mut tx, rx) = tokio::io::duplex(64);
        let mut reader = BufReader::new(rx);
        let mut line = LineBuf::default();
        tokio::io::AsyncWriteExt::write_all(&mut tx, b"{\"a\":")
            .await
            .unwrap();
        let read = read_line(&mut reader, &mut line, 50);
        assert!(tokio::time::timeout(Duration::from_millis(50), read)
            .await
            .is_err());
        tokio::io::AsyncWriteExt::write_all(&mut tx, b"1}\n")
            .await
            .unwrap();
        assert!(read_line(&mut reader, &mut line, 50).await.unwrap());
        assert_eq!(line.line, b"{\"a\":1}");
    }
}
