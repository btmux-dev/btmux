//! `btmux task`: what agents in a task's panes run.

use std::ffi::OsString;
use std::io::Read;
use std::time::Duration;

use reqwest::Method;

use super::api::AgentLaunch;
use super::AgentCli;
use crate::api_client::request;

#[derive(clap::Subcommand, Clone)]
pub enum TaskCommand {
    /// End this pane's task step: `done` with a summary, or (for a reviewer
    /// whose findings the implementer fixes) `findings`. Text is read from
    /// stdin when not given.
    Report {
        #[command(subcommand)]
        report: ReportCommand,
    },
    /// Start the agent this pane's task step runs.
    #[command(hide = true)]
    RunAgent,
}

#[derive(clap::Subcommand, Clone)]
pub enum ReportCommand {
    /// The step is done. SUMMARY says what was done and why; after the
    /// implementation, it becomes the pull request's description.
    Done {
        /// Read from stdin if omitted or `-`.
        summary: Option<String>,
        /// The step's number, as in its prompt; refused once another is
        /// underway.
        #[arg(long)]
        step: Option<usize>,
    },
    /// The review found problems for the implementer to fix.
    Findings {
        /// Numbered findings; read from stdin if omitted or `-`.
        findings: Option<String>,
        /// A one-line summary.
        #[arg(long)]
        summary: Option<String>,
        /// The step's number, as in its prompt; refused once another is
        /// underway.
        #[arg(long)]
        step: Option<usize>,
    },
}

pub async fn run(profile: Option<&str>, command: &TaskCommand) -> i32 {
    match command {
        TaskCommand::Report { report } => self::report(profile, report).await,
        TaskCommand::RunAgent => run_agent(profile).await,
    }
}

fn pane() -> Result<uuid::Uuid, String> {
    std::env::var("BTMUX_PANE_ID")
        .ok()
        .and_then(|id| uuid::Uuid::parse_str(&id).ok())
        .ok_or_else(|| "not in a btmux pane".into())
}

fn text_or_stdin(text: &Option<String>) -> Result<String, String> {
    match text.as_deref() {
        Some(text) if text != "-" => Ok(text.to_string()),
        _ => {
            let mut text = String::new();
            std::io::stdin()
                .read_to_string(&mut text)
                .map_err(|e| format!("reading stdin: {e}"))?;
            Ok(text)
        }
    }
}

fn fail(error: &str) -> i32 {
    eprintln!("btmux: {error}");
    1
}

async fn report(profile: Option<&str>, report: &ReportCommand) -> i32 {
    let pane = match pane() {
        Ok(pane) => pane,
        Err(error) => return fail(&error),
    };
    let body = match report {
        ReportCommand::Done { summary, step } => match text_or_stdin(summary) {
            Ok(summary) => {
                serde_json::json!({ "kind": "done", "summary": summary, "step": step })
            }
            Err(error) => return fail(&error),
        },
        ReportCommand::Findings {
            findings,
            summary,
            step,
        } => match text_or_stdin(findings) {
            Ok(findings) => serde_json::json!({
                "kind": "findings",
                "summary": summary.clone().unwrap_or_default(),
                "findings": findings,
                "step": step,
            }),
            Err(error) => return fail(&error),
        },
    };
    let path = format!("/api/panes/{pane}/task-report");
    match request(
        profile,
        Method::POST,
        &path,
        Some(body),
        Duration::from_secs(10),
    )
    .await
    {
        Ok(reply) => {
            let message = serde_json::from_str::<serde_json::Value>(&reply)
                .ok()
                .and_then(|v| v["message"].as_str().map(str::to_owned))
                .unwrap_or(reply);
            println!("{message}");
            0
        }
        Err(error) => fail(&error),
    }
}

async fn run_agent(profile: Option<&str>) -> i32 {
    let pane = match pane() {
        Ok(pane) => pane,
        Err(error) => return fail(&error),
    };
    let path = format!("/api/panes/{pane}/task-agent");
    let launch = match request(profile, Method::GET, &path, None, Duration::from_secs(10)).await {
        Ok(body) => match serde_json::from_str::<AgentLaunch>(&body) {
            Ok(launch) => launch,
            Err(error) => return fail(&format!("unexpected reply: {error}")),
        },
        Err(error) => return fail(&error),
    };
    let args: Vec<OsString> = launch.args.into_iter().map(OsString::from).collect();
    let agent = match launch.cli {
        AgentCli::Claude => crate::agent_launch::Agent::Claude,
        AgentCli::Codex => crate::agent_launch::Agent::Codex,
        AgentCli::Agy => crate::agent_launch::Agent::Agy,
    };
    crate::agent_launch::exec(agent, &args)
}
