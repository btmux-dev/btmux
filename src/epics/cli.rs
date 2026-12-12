//! `oodi epic`: groups of tasks sharing context docs.

use std::time::Duration;

use reqwest::Method;

use super::control::EpicAction;
use super::EpicId;
use crate::api_client::request;
use crate::tasks::cli::{fail, text_or_stdin};

/// `E3` or `3`.
pub fn parse_epic(text: &str) -> Result<EpicId, String> {
    super::parse_id(text)
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq)]
pub enum EpicCommand {
    /// Create an epic and print its number. Its description becomes
    /// `index.md` in its docs folder.
    Create {
        /// A short name.
        title: String,
        /// The goal, read from stdin if `-`, or if omitted and stdin isn't a
        /// terminal.
        body: Option<String>,
        /// The goal, as the second argument gives it.
        #[arg(long = "body", value_name = "TEXT", conflicts_with = "body")]
        body_flag: Option<String>,
        /// The primary repository (a directory or a URL to clone), where
        /// its planner works.
        #[arg(long)]
        repo: Option<String>,
        /// Start its planner: an agent in a new workspace in `--repo` that
        /// splits the goal into draft tasks and keeps the docs current.
        #[arg(long, requires = "repo", conflicts_with = "from_workspace")]
        planner: bool,
        /// Let its planner start the tasks it creates, rather than leave them
        /// drafts for you to start.
        #[arg(long)]
        planner_starts: bool,
        /// Make this standalone workspace (`W12` or `12`) its planner's: its
        /// agent becomes the planner, keeping its conversation, and its
        /// repository the epic's.
        #[arg(long, value_name = "WORKSPACE", value_parser = crate::workspaces::cli::parse_id, conflicts_with = "repo")]
        from_workspace: Option<crate::workspaces::WorkspaceId>,
    },
    /// Print every epic as JSON, with where it stands, its progress, and
    /// its docs' token counts.
    List,
    /// Print an epic as JSON, with its tasks and docs.
    Show {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
    },
    /// Print the path of an epic's docs folder.
    Docs {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
    },
    /// Print the context prompts quote, as a new agent of its tasks gets it,
    /// then its estimated token count on stderr.
    Context {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
    },
    /// Quote a doc in full in prompts (the default).
    Include {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
        /// Its path in the folder, such as `design.md`.
        doc: String,
    },
    /// List a doc in prompts by path and first line only, for agents to
    /// read when they need it.
    Reference {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
        /// Its path in the folder, such as `specs/api.md`.
        doc: String,
    },
    /// Have an agent rewrite a doc, or every included doc, shorter, in a
    /// worktree of the folder, as a chat in a window of the epic's
    /// session. Nothing changes until you accept it.
    Compact {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
        /// The doc, such as `log.md`; omitted, every included doc.
        doc: Option<String>,
    },
    /// Merge the epic's compaction into its folder as one commit, keeping
    /// edits made meanwhile. Review it first on the epic's page, or with
    /// `git -C "$(oodi epic docs E3)" show compact-N`.
    Accept {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
        /// Accept only if its commit is still this one, the one you reviewed.
        #[arg(long, value_name = "COMMIT")]
        head: Option<String>,
        /// For a doc edited meanwhile in lines the compaction changed: keep
        /// the folder's, dropping its compaction.
        #[arg(long = "current", value_name = "DOC")]
        current: Vec<String>,
        /// For a doc edited meanwhile in lines the compaction changed: take
        /// the compaction's, dropping those edits.
        #[arg(long = "compacted", value_name = "DOC")]
        compacted: Vec<String>,
    },
    /// Delete the epic's compaction: its agent, window, worktree, and branch.
    Discard {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
    },
    /// Start every draft in the epic; dependencies still hold.
    StartAll {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
    },
    /// Cancel every unfinished task in the epic, drafts too.
    CancelAll {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
    },
    /// Close an epic, keeping its docs, and clean up its planner's
    /// workspace. Drafts stay drafts, startable once it's reopened. Refused
    /// while a started task is unfinished, or the workspace has uncommitted
    /// changes, unpushed commits, or programs running but the planner.
    Close {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
        /// Cancel unfinished tasks, drafts too, first.
        #[arg(long)]
        cancel_tasks: bool,
        /// Clean up the planner's workspace whatever it would lose.
        #[arg(long)]
        force: bool,
    },
    /// Manage an epic's planner.
    Planner {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
        #[command(subcommand)]
        command: PlannerCommand,
    },
    /// Open a closed epic again, so its drafts can start.
    Reopen {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
    },
    /// Move an epic's docs folder to the trash and forget it, killing its
    /// session with every window in it; its tasks stay and leave it.
    /// Refused while a task is unfinished.
    Delete {
        #[arg(value_parser = parse_epic)]
        id: EpicId,
    },
}

#[derive(clap::Subcommand, Clone, Debug, PartialEq)]
pub enum PlannerCommand {
    /// Start the epic's planner in a new workspace in its primary
    /// repository, or a new planner agent in its workspace if the last one
    /// is gone.
    Start {
        /// The primary repository, if the epic has none or to change it.
        #[arg(long)]
        repo: Option<String>,
        /// Let the planner start the tasks it creates.
        #[arg(long, conflicts_with = "no_planner_starts")]
        planner_starts: bool,
        /// Leave the tasks it creates drafts for you to start (the default).
        #[arg(long)]
        no_planner_starts: bool,
    },
}

/// What `create` sends.
struct New<'a> {
    title: &'a str,
    body: Option<&'a String>,
    repo: Option<&'a str>,
    planner: bool,
    planner_starts: bool,
    from_workspace: Option<crate::workspaces::WorkspaceId>,
}

pub async fn run(profile: Option<&str>, command: &EpicCommand) -> i32 {
    let (id, action) = match command {
        EpicCommand::Create {
            title,
            body,
            body_flag,
            repo,
            planner,
            planner_starts,
            from_workspace,
        } => {
            let new = New {
                title,
                body: body.as_ref().or(body_flag.as_ref()),
                repo: repo.as_deref(),
                planner: *planner,
                planner_starts: *planner_starts,
                from_workspace: *from_workspace,
            };
            return create(profile, new).await;
        }
        EpicCommand::List => return print(profile, "/api/epics").await,
        EpicCommand::Show { id } => return print(profile, &format!("/api/epics/{id}")).await,
        EpicCommand::Docs { id } => return docs(profile, *id).await,
        EpicCommand::Context { id } => return context(profile, *id).await,
        EpicCommand::Include { id, doc } => (id, EpicAction::Include { doc: doc.clone() }),
        EpicCommand::Reference { id, doc } => (id, EpicAction::Reference { doc: doc.clone() }),
        EpicCommand::Compact { id, doc } => (id, EpicAction::Compact { doc: doc.clone() }),
        EpicCommand::Accept {
            id,
            head,
            current,
            compacted,
        } => {
            use super::folder::Resolution;
            let review = match compaction(profile, *id).await {
                Ok(review) => review,
                Err(error) => return fail(&error),
            };
            let shown = review["head"].as_str().unwrap_or_default().to_string();
            // As given, unless it abbreviates the one shown.
            let head = match head {
                Some(head) if head.len() < 4 || !shown.starts_with(head.as_str()) => head.clone(),
                _ => shown,
            };
            let resolutions = current
                .iter()
                .map(|doc| (doc.clone(), Resolution::Current))
                .chain(
                    compacted
                        .iter()
                        .map(|doc| (doc.clone(), Resolution::Compacted)),
                )
                .collect();
            (
                id,
                EpicAction::Accept {
                    number: review["number"].as_u64().unwrap_or_default(),
                    head,
                    current: review["conflicts_at"].as_str().map(str::to_owned),
                    resolutions,
                },
            )
        }
        EpicCommand::Discard { id } => match compaction(profile, *id).await {
            Ok(review) => (
                id,
                EpicAction::Discard {
                    number: review["number"].as_u64().unwrap_or_default(),
                },
            ),
            Err(error) => return fail(&error),
        },
        EpicCommand::StartAll { id } => (id, EpicAction::StartAll),
        EpicCommand::CancelAll { id } => (id, EpicAction::CancelAll),
        EpicCommand::Close {
            id,
            cancel_tasks,
            force,
        } => (
            id,
            EpicAction::Close {
                cancel_tasks: *cancel_tasks,
                force: *force,
            },
        ),
        EpicCommand::Planner {
            id,
            command:
                PlannerCommand::Start {
                    repo,
                    planner_starts,
                    no_planner_starts,
                },
        } => {
            let repo = match repo.as_deref().map(crate::tasks::cli::absolute_repo) {
                Some(Err(error)) => return fail(&error),
                repo => repo.transpose().ok().flatten(),
            };
            let starts = match (planner_starts, no_planner_starts) {
                (true, _) => Some(true),
                (_, true) => Some(false),
                _ => None,
            };
            (
                id,
                EpicAction::StartPlanner {
                    repo,
                    planner_starts: starts,
                },
            )
        }
        EpicCommand::Reopen { id } => (id, EpicAction::Reopen),
        EpicCommand::Delete { id } => (id, EpicAction::Delete),
    };
    let path = format!("/api/epics/{id}/action");
    let body = serde_json::to_value(action).unwrap();
    // Canceling waits for each task's agents to stop.
    match request(
        profile,
        Method::POST,
        &path,
        Some(body),
        Duration::from_secs(300),
    )
    .await
    {
        Ok(reply) => {
            if let EpicCommand::Compact { id, .. } = command {
                let branch = serde_json::from_str::<serde_json::Value>(&reply)
                    .ok()
                    .and_then(|epic| epic["compaction"]["number"].as_u64())
                    .map(super::compact::branch)
                    .unwrap_or_else(|| "its branch".into());
                println!(
                    "Compacting on {branch}, in window \"E{id} {branch}\" of the epic's session; \
                     accept or discard it once its agent is done."
                );
            }
            0
        }
        Err(error) => fail(&error),
    }
}

/// Epic `id`'s compaction, as its review shows it.
async fn compaction(profile: Option<&str>, id: EpicId) -> Result<serde_json::Value, String> {
    let review = get(profile, &format!("/api/epics/{id}/compaction")).await?;
    Ok(review["compaction"].clone())
}

async fn get(profile: Option<&str>, path: &str) -> Result<serde_json::Value, String> {
    let body = request(profile, Method::GET, path, None, Duration::from_secs(30)).await?;
    serde_json::from_str(&body).map_err(|e| format!("unexpected reply: {e}"))
}

async fn print(profile: Option<&str>, path: &str) -> i32 {
    match request(profile, Method::GET, path, None, Duration::from_secs(30)).await {
        Ok(body) => {
            println!("{body}");
            0
        }
        Err(error) => fail(&error),
    }
}

async fn create(profile: Option<&str>, new: New<'_>) -> i32 {
    use std::io::IsTerminal;
    let New {
        title,
        body,
        repo,
        planner,
        planner_starts,
        from_workspace,
    } = new;
    let body = match body {
        None if std::io::stdin().is_terminal() => String::new(),
        body => match text_or_stdin(&body.cloned()) {
            Ok(body) => body,
            Err(error) => return fail(&error),
        },
    };
    let repo = match repo.map(crate::tasks::cli::absolute_repo).transpose() {
        Ok(repo) => repo,
        Err(error) => return fail(&error),
    };
    let new = serde_json::json!({
        "title": title,
        "body": body,
        "repo": repo,
        "planner": planner,
        "planner_starts": planner_starts,
        "from_workspace": from_workspace,
    });
    // Cloning a primary repository given by URL takes a while.
    match request(
        profile,
        Method::POST,
        "/api/epics",
        Some(new),
        Duration::from_secs(120),
    )
    .await
    {
        Ok(reply) => match serde_json::from_str::<serde_json::Value>(&reply)
            .ok()
            .and_then(|epic| epic["id"].as_u64())
        {
            Some(id) => {
                println!("E{id}");
                0
            }
            None => fail("the server did not return an epic number"),
        },
        Err(error) => fail(&error),
    }
}

async fn docs(profile: Option<&str>, id: EpicId) -> i32 {
    match get(profile, &format!("/api/epics/{id}")).await {
        Ok(epic) => match epic["dir"].as_str() {
            Some(dir) => {
                println!("{dir}");
                0
            }
            None => fail("the epic has no docs folder"),
        },
        Err(error) => fail(&error),
    }
}

async fn context(profile: Option<&str>, id: EpicId) -> i32 {
    match get(profile, &format!("/api/epics/{id}/context")).await {
        Ok(context) => {
            print!("{}", context["text"].as_str().unwrap_or_default());
            let tokens = context["tokens"].as_u64().unwrap_or(0);
            eprintln!(
                "~{tokens} tokens of included docs, as of commit {}",
                context["commit"].as_str().unwrap_or("?"),
            );
            let warn = context["warn_tokens"].as_u64().unwrap_or(0);
            if warn > 0 && tokens > warn {
                eprintln!(
                    "warning: over [epics] context-warn-tokens ({warn}): \
                     list some docs by reference with `oodi epic reference`"
                );
            }
            0
        }
        Err(error) => fail(&error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    #[derive(clap::Parser, Debug)]
    struct Cli {
        #[command(subcommand)]
        command: EpicCommand,
    }

    fn parse(args: &[&str]) -> Result<EpicCommand, clap::Error> {
        Cli::try_parse_from(std::iter::once("epic").chain(args.iter().copied()))
            .map(|cli| cli.command)
    }

    #[test]
    fn commands_take_epic_numbers_with_or_without_their_letter() {
        assert_eq!(parse(&["show", "E3"]).unwrap(), EpicCommand::Show { id: 3 });
        assert_eq!(parse(&["docs", "4"]).unwrap(), EpicCommand::Docs { id: 4 });
        assert_eq!(
            parse(&["close", "e5", "--cancel-tasks"]).unwrap(),
            EpicCommand::Close {
                id: 5,
                cancel_tasks: true,
                force: false,
            }
        );
        assert_eq!(
            parse(&["reference", "E2", "specs/api.md"]).unwrap(),
            EpicCommand::Reference {
                id: 2,
                doc: "specs/api.md".into()
            }
        );
        assert_eq!(
            parse(&["create", "Ship it", "-", "--repo", "/r"]).unwrap(),
            EpicCommand::Create {
                title: "Ship it".into(),
                body: Some("-".into()),
                body_flag: None,
                repo: Some("/r".into()),
                planner: false,
                planner_starts: false,
                from_workspace: None,
            }
        );
        assert_eq!(
            parse(&["create", "Ship it", "--body", "The goal"]).unwrap(),
            EpicCommand::Create {
                title: "Ship it".into(),
                body: None,
                body_flag: Some("The goal".into()),
                repo: None,
                planner: false,
                planner_starts: false,
                from_workspace: None,
            }
        );
        assert!(parse(&["create", "Ship it", "goal", "--body", "goal"]).is_err());
        let Ok(EpicCommand::Create {
            planner: true,
            planner_starts: true,
            ..
        }) = parse(&[
            "create",
            "Ship it",
            "--repo",
            "/r",
            "--planner",
            "--planner-starts",
        ])
        else {
            panic!("no planner");
        };
        assert!(
            parse(&["create", "Ship it", "--planner"]).is_err(),
            "needs a repo"
        );
        let Ok(EpicCommand::Create {
            from_workspace: Some(12),
            ..
        }) = parse(&["create", "Ship it", "--from-workspace", "W12"])
        else {
            panic!("no workspace");
        };
        assert!(parse(&["create", "T", "--from-workspace", "W1", "--repo", "/r"]).is_err());
        assert_eq!(
            parse(&["planner", "E3", "start", "--planner-starts"]).unwrap(),
            EpicCommand::Planner {
                id: 3,
                command: PlannerCommand::Start {
                    repo: None,
                    planner_starts: true,
                    no_planner_starts: false,
                },
            }
        );
        assert!(parse(&["planner", "E3"]).is_err());
        assert_eq!(
            parse(&[
                "accept",
                "E1",
                "--current",
                "a.md",
                "--compacted",
                "log.md",
                "--head",
                "abc123"
            ])
            .unwrap(),
            EpicCommand::Accept {
                id: 1,
                head: Some("abc123".into()),
                current: vec!["a.md".into()],
                compacted: vec!["log.md".into()],
            }
        );
        assert!(parse(&["show", "W3"]).is_err());
        assert!(parse(&["start-all"]).is_err());
        for command in [
            "list",
            "context E1",
            "include E1 a.md",
            "start-all E1",
            "cancel-all E1",
            "reopen E1",
            "delete E1",
            "compact E1",
            "compact E1 log.md",
            "discard E1",
        ] {
            let args: Vec<&str> = command.split(' ').collect();
            assert!(parse(&args).is_ok(), "{command}");
        }
    }
}
