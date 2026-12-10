//! `btmux workspace`: creating, listing, and cleaning up workspaces, and
//! starting a workspace's terminal agent in its pane.

use std::ffi::OsString;
use std::io::IsTerminal;
use std::time::Duration;

use reqwest::Method;

use super::{WorkspaceId, WorkspaceInterface};
use crate::api_client::{request, request_with_status};
use crate::tasks::api::AgentLaunch;
use crate::tasks::cli::{absolute_repo, fail, pane, parse_agent, text_or_stdin};
use crate::tasks::AgentSpec;

#[derive(clap::Subcommand, Clone)]
pub enum WorkspaceCommand {
    /// Create a workspace and print its number: a worktree on a new branch
    /// (`ws-N`), a named branch, or a detached checkout of `--ref`, with a
    /// window in the repository's session and an agent given PROMPT.
    /// Refused in the panes of an unfinished task.
    New(Box<NewArgs>),
    /// Print every workspace as JSON.
    List,
    /// Print a workspace as JSON.
    Show {
        /// The workspace's number (`12` or `W12`); by default this pane's.
        #[arg(value_parser = parse_id)]
        id: Option<WorkspaceId>,
    },
    /// Open a window on the workspace's worktree again if its own was
    /// closed, and print the workspace as JSON.
    Open {
        /// The workspace's number; by default this pane's.
        #[arg(value_parser = parse_id)]
        id: Option<WorkspaceId>,
    },
    /// Clean a workspace up: stop its agents, close its panes, and remove
    /// its worktree, window, and branch (only one btmux created). Refused,
    /// with what would be lost, while it has uncommitted changes, commits
    /// that no other branch, tag, or remote branch has, on the branch it
    /// deletes or a detached HEAD, or programs running (but this command).
    Rm {
        /// The workspace's number; by default this pane's.
        #[arg(value_parser = parse_id)]
        id: Option<WorkspaceId>,
        /// Clean up anyway, losing what the refusal lists.
        #[arg(long)]
        force: bool,
        /// Keep the branch, so its commits don't refuse it.
        #[arg(long)]
        keep_branch: bool,
    },
    /// Make a workspace a task's and print the task's number. The task
    /// works on the workspace's branch from its base, skipping setup, and
    /// its first step goes to the workspace's agent if that is an idle
    /// Claude Code or Codex chat and the task runs chats, switched to the task's approval mode, else
    /// to a new agent. Takes `btmux task create`'s settings. Refused for a
    /// detached checkout until its worktree is on a branch.
    Promote(Box<PromoteArgs>),
    /// Remove a cleaned-up workspace from the list.
    Delete {
        /// The workspace's number; by default this pane's.
        #[arg(value_parser = parse_id)]
        id: Option<WorkspaceId>,
    },
    /// Start the terminal agent this pane's workspace starts with.
    #[command(hide = true)]
    RunAgent,
}

#[derive(clap::Args, Clone)]
pub struct NewArgs {
    /// The agent's first prompt, sent as written. Read from stdin if `-`,
    /// or if omitted and stdin isn't a terminal.
    prompt: Option<String>,
    /// A directory in a Git repository, or a URL to clone; by default the
    /// current directory.
    #[arg(long)]
    repo: Option<String>,
    /// The branch to start from; by default the remote's default branch.
    #[arg(long)]
    base: Option<String>,
    /// Check out this tag, branch, or commit detached, with no branch.
    #[arg(long = "ref", value_name = "REF", conflicts_with_all = ["base", "branch"])]
    git_ref: Option<String>,
    /// The branch: a local one to work on (never deleted on cleanup), else
    /// the remote's, through a local branch tracking it that btmux makes
    /// (and cleanup deletes, keeping the remote's), else a new one; by
    /// default a new `ws-N`.
    #[arg(long)]
    branch: Option<String>,
    /// AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex,
    /// agy, or grok; by default `[chat] default-agent`.
    #[arg(long, value_name = "AGENT", value_parser = parse_agent)]
    agent: Option<AgentSpec>,
    /// Run the agent as a chat, in a terminal, or not at all; by default
    /// `[workspaces] interface`, else `[tasks] interface`'s.
    #[arg(long, value_enum)]
    interface: Option<WorkspaceInterface>,
    /// A short name; by default the prompt's first line, else the branch.
    #[arg(long)]
    title: Option<String>,
}

#[derive(clap::Args, Clone)]
pub struct PromoteArgs {
    /// The workspace's number; by default this pane's.
    #[arg(value_parser = parse_id)]
    id: Option<WorkspaceId>,
    /// The task's title; by default the workspace's.
    #[arg(long)]
    title: Option<String>,
    /// What should be accomplished; agents read it as written. Read from
    /// stdin if `-`.
    #[arg(long)]
    body: Option<String>,
    /// For a workspace that started as a detached checkout: the branch its
    /// pull request goes to; by default the remote's default branch. Others
    /// keep the base they started from.
    #[arg(long)]
    base: Option<String>,
    /// Take the agents, stages, questions, and merging from a saved task
    /// profile (see `btmux task profile`).
    #[arg(long, conflicts_with_all = crate::tasks::cli::SETTINGS)]
    profile: Option<String>,
    #[command(flatten)]
    settings: crate::tasks::cli::SettingsArgs,
}

impl PromoteArgs {
    /// The task's request: its settings or profile, without a repository.
    fn request(&self) -> Result<serde_json::Value, String> {
        let mut spec = match &self.profile {
            Some(name) => {
                let mut spec = serde_json::Map::new();
                spec.insert("profile".into(), name.clone().into());
                if let Some(permissions) = self.settings.permissions() {
                    spec.insert("permissions".into(), serde_json::json!(permissions));
                }
                spec
            }
            None => self.settings.json(),
        };
        let body = match &self.body {
            Some(_) => text_or_stdin(&self.body)?,
            None => String::new(),
        };
        spec.insert(
            "title".into(),
            self.title.clone().unwrap_or_default().into(),
        );
        spec.insert("body".into(), body.into());
        spec.insert("base".into(), self.base.clone().into());
        Ok(serde_json::Value::Object(spec))
    }
}

/// `12` or `W12`.
pub(crate) fn parse_id(text: &str) -> Result<WorkspaceId, String> {
    text.trim_start_matches(['W', 'w'])
        .parse()
        .map_err(|_| format!("not a workspace number: {text:?}"))
}

const TIMEOUT: Duration = Duration::from_secs(10);

pub async fn run(profile: Option<&str>, command: &WorkspaceCommand) -> i32 {
    let (id, action) = match command {
        WorkspaceCommand::New(args) => return create(profile, args).await,
        WorkspaceCommand::List => return print(profile, "/api/workspaces").await,
        WorkspaceCommand::RunAgent => return run_agent(profile).await,
        WorkspaceCommand::Show { id } => match this_or(profile, *id).await {
            Ok(id) => return print(profile, &format!("/api/workspaces/{id}")).await,
            Err(error) => return fail(&error),
        },
        WorkspaceCommand::Open { id } => (id, serde_json::json!({"type": "open"})),
        WorkspaceCommand::Rm {
            id,
            force,
            keep_branch,
        } => (
            id,
            serde_json::json!({"type": "clean_up", "force": force, "keep_branch": keep_branch}),
        ),
        WorkspaceCommand::Delete { id } => (id, serde_json::json!({"type": "delete"})),
        WorkspaceCommand::Promote(args) => match args.request() {
            Ok(task) => (
                &args.id,
                serde_json::json!({"type": "promote", "task": task}),
            ),
            Err(error) => return fail(&error),
        },
    };
    let id = match this_or(profile, *id).await {
        Ok(id) => id,
        Err(error) => return fail(&error),
    };
    // Cleaning up waits for Git and agents to stop.
    let path = format!("/api/workspaces/{id}/action");
    let timeout = Duration::from_secs(300);
    match request_with_status(profile, Method::POST, &path, Some(action.clone()), timeout).await {
        Ok((status, body)) if status.is_success() => {
            if action["type"] == "open" {
                println!("{body}");
            }
            if action["type"] == "promote" {
                match serde_json::from_str::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|ws| ws["owner"].as_u64())
                {
                    Some(task) => println!("{task}"),
                    None => return fail("the server did not return the task's number"),
                }
            }
            0
        }
        Ok((_, body)) => fail(&refusal(&body)),
        Err(error) => fail(&error),
    }
}

/// A refusal's message, with what it lists, else the reply as it is.
fn refusal(body: &str) -> String {
    let Ok(error) = serde_json::from_str::<super::control::WorkspaceError>(body) else {
        return body.to_string();
    };
    let mut text = error.error;
    for reason in &error.reasons {
        if let super::control::CleanupReason::Changes { files, count } = reason {
            for file in files {
                text.push_str(&format!("\n  {file}"));
            }
            if *count as usize > files.len() {
                text.push_str(&format!("\n  … {} more", *count as usize - files.len()));
            }
        }
    }
    text
}

/// `id`, else the workspace of the pane this runs in.
async fn this_or(profile: Option<&str>, id: Option<WorkspaceId>) -> Result<WorkspaceId, String> {
    if let Some(id) = id {
        return Ok(id);
    }
    let pane = pane().map_err(|_| "name a workspace; this isn't a btmux pane".to_string())?;
    let path = format!("/api/panes/{pane}/workspace");
    let body = match request_with_status(profile, Method::GET, &path, None, TIMEOUT).await? {
        (status, body) if status.is_success() => body,
        (reqwest::StatusCode::NOT_FOUND, _) => {
            return Err("name a workspace; this pane is in none".into())
        }
        (_, body) => return Err(body),
    };
    serde_json::from_str::<serde_json::Value>(&body)
        .ok()
        .and_then(|ws| ws["id"].as_u64())
        .ok_or_else(|| "the server did not return a workspace".into())
}

async fn print(profile: Option<&str>, path: &str) -> i32 {
    match request(profile, Method::GET, path, None, TIMEOUT).await {
        Ok(body) => {
            println!("{body}");
            0
        }
        Err(error) => fail(&error),
    }
}

async fn create(profile: Option<&str>, args: &NewArgs) -> i32 {
    let prompt = match &args.prompt {
        None if std::io::stdin().is_terminal() => String::new(),
        prompt => match text_or_stdin(prompt) {
            Ok(prompt) => prompt,
            Err(error) => return fail(&error),
        },
    };
    let repo = match absolute_repo(args.repo.as_deref().unwrap_or(".")) {
        Ok(repo) => repo,
        Err(error) => return fail(&error),
    };
    let body = serde_json::json!({
        "repo": repo,
        "title": args.title,
        "prompt": (!prompt.trim().is_empty()).then_some(prompt),
        "base": args.base,
        "ref": args.git_ref,
        "branch": args.branch,
        "interface": args.interface,
        "agent": args.agent.as_ref().map(|a| a.cli),
        "model": args.agent.as_ref().and_then(|a| a.model.clone()),
        "effort": args.agent.as_ref().and_then(|a| a.effort.clone()),
    });
    match request(
        profile,
        Method::POST,
        "/api/workspaces",
        Some(body),
        TIMEOUT,
    )
    .await
    {
        Ok(reply) => match serde_json::from_str::<serde_json::Value>(&reply)
            .ok()
            .and_then(|ws| ws["id"].as_u64())
        {
            Some(id) => {
                println!("{id}");
                0
            }
            None => fail("the server did not return a workspace number"),
        },
        Err(error) => fail(&error),
    }
}

async fn run_agent(profile: Option<&str>) -> i32 {
    crate::pty::discard_typeahead();
    let pane = match pane() {
        Ok(pane) => pane,
        Err(error) => return fail(&error),
    };
    let path = format!("/api/panes/{pane}/workspace-agent");
    let launch = match request(profile, Method::GET, &path, None, TIMEOUT).await {
        Ok(body) => match serde_json::from_str::<AgentLaunch>(&body) {
            Ok(launch) => launch,
            Err(error) => return fail(&format!("unexpected reply: {error}")),
        },
        Err(error) => return fail(&error),
    };
    let args: Vec<OsString> = launch.args.into_iter().map(OsString::from).collect();
    crate::agent_launch::exec(launch.cli.into(), &args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(clap::Parser)]
    struct Cli {
        #[command(subcommand)]
        command: WorkspaceCommand,
    }

    fn parse(args: &[&str]) -> Result<WorkspaceCommand, clap::Error> {
        use clap::Parser;
        Cli::try_parse_from(std::iter::once("workspace").chain(args.iter().copied()))
            .map(|cli| cli.command)
    }

    #[test]
    fn commands_parse() {
        let Ok(WorkspaceCommand::New(args)) = parse(&[
            "new",
            "Why?",
            "--agent",
            "codex,model=m",
            "--interface",
            "terminal",
            "--branch",
            "fix",
        ]) else {
            panic!("no new");
        };
        assert_eq!(args.prompt.as_deref(), Some("Why?"));
        assert_eq!(args.agent.unwrap().model.as_deref(), Some("m"));
        assert_eq!(args.interface, Some(WorkspaceInterface::Terminal));
        assert!(parse(&["new", "--ref", "v1", "--branch", "b"]).is_err());
        assert!(parse(&["new", "--ref", "v1", "--base", "main"]).is_err());
        assert!(parse(&["new", "--interface", "tui"]).is_err());
        let Ok(WorkspaceCommand::Rm {
            id: Some(12),
            force: true,
            keep_branch: false,
        }) = parse(&["rm", "W12", "--force"])
        else {
            panic!("no rm");
        };
        assert!(matches!(
            parse(&["show"]),
            Ok(WorkspaceCommand::Show { id: None })
        ));
        assert!(parse(&["open", "x"]).is_err());
    }

    #[test]
    fn refusals_list_the_changed_files() {
        let body = serde_json::json!({
            "error": "W1 wasn't cleaned up",
            "reasons": [{"kind": "changes", "count": 3, "files": ["a", "b"]}],
        });
        assert_eq!(
            refusal(&body.to_string()),
            "W1 wasn't cleaned up\n  a\n  b\n  … 1 more"
        );
        assert_eq!(refusal("plain"), "plain");
    }
}
