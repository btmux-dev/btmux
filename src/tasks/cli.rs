//! `btmux task`: managing tasks, and what agents in a task's panes run.

use std::ffi::OsString;
use std::io::{IsTerminal, Read};
use std::time::Duration;

use reqwest::Method;

use super::api::AgentLaunch;
use super::control::TaskState;
use super::{
    AgentCli, AgentSpec, Dependency, Fixer, MergeMode, OnCancel, PlanReview, PlanStage, Questions,
    ReviewStage, Reviser, Task, TaskAction, TaskId, TaskRequest,
};
use crate::api_client::request;

#[derive(clap::Subcommand, Clone)]
pub enum TaskCommand {
    /// Create a task and print its number. Refused in the panes of an
    /// unfinished task, except with `--draft`.
    Create(Box<CreateArgs>),
    /// Replace a draft's title, description, and settings with these, as
    /// `create` takes them. Without `--repo`, the draft keeps its repository.
    Edit {
        id: TaskId,
        #[command(flatten)]
        request: Box<RequestArgs>,
        /// Move it into this epic (E3 or 3), or out of its epic with `none`.
        #[arg(long, value_parser = parse_epic_or_none)]
        epic: Option<EpicChoice>,
    },
    /// Start a draft. Refused in the panes of an unfinished task. With
    /// dependencies not yet merged, it waits, blocked, until they are.
    Start { id: TaskId },
    /// Replace the tasks a draft or blocked task waits for; none clears
    /// them. Refused for a blocked task in the panes of an unfinished task.
    Deps {
        id: TaskId,
        /// TASK[:unblock]: a task to wait for until it's merged. If it's
        /// canceled instead, this one is canceled too, or with `:unblock`
        /// starts anyway.
        #[arg(value_name = "TASK", value_parser = parse_dependency)]
        dependencies: Vec<Dependency>,
    },
    /// Turn a blocked task back into a draft.
    BackToDraft { id: TaskId },
    /// Save a new draft with a finished task's title, description, and
    /// settings as it ran, and print its number.
    Duplicate { id: TaskId },
    /// Print every task as JSON, without descriptions and reports.
    List {
        /// Only the tasks in this epic (E3 or 3).
        #[arg(long, value_parser = crate::epics::cli::parse_epic)]
        epic: Option<crate::epics::EpicId>,
    },
    /// Move a task into an epic, or out of its epic with `none`, at any
    /// time: its next step's prompt follows.
    SetEpic {
        id: TaskId,
        /// E3 or 3, or `none`.
        #[arg(value_parser = parse_epic_or_none)]
        epic: EpicChoice,
    },
    /// Manage task profiles: saved settings that `create --profile` takes.
    Profile {
        #[command(subcommand)]
        command: ProfileCommand,
    },
    /// Print a task as JSON, with its description, steps, and reports.
    Show { id: TaskId },
    /// Wait until a task needs the user, is ready, or is finished (or a
    /// `--state`), then print it as JSON. Exits 2 on timeout. A draft returns
    /// at once, in state `draft`.
    Wait {
        id: TaskId,
        /// Repeatable.
        #[arg(long = "state", value_enum)]
        states: Vec<TaskState>,
        /// Seconds, at most 3600.
        #[arg(long, default_value_t = 600)]
        timeout: u64,
    },
    /// Stop a task's agents, keeping its worktree, branch, and pull request.
    Cancel {
        id: TaskId,
        /// Hand its workspace back as a standalone one, which you clean up
        /// (`btmux workspace rm`), rather than the task.
        #[arg(long)]
        keep_workspace: bool,
    },
    /// Try again after an error.
    Retry { id: TaskId },
    /// Start the current step again with a new agent.
    RestartStep { id: TaskId },
    /// End the current step without its agent's report.
    MarkDone {
        id: TaskId,
        /// Stands in for the agent's summary.
        #[arg(long)]
        summary: Option<String>,
    },
    /// Remind the current step's agent to report.
    Nudge { id: TaskId },
    /// Dismiss the notice that the agent stopped without reporting or on an
    /// error, until it works again.
    Dismiss { id: TaskId },
    /// Have the implementer fix the pull request's failed checks.
    FixChecks { id: TaskId },
    /// Have the implementer resolve the pull request's conflicts with its base.
    ResolveConflicts { id: TaskId },
    /// Ask the forge to merge the pull request.
    Merge { id: TaskId },
    /// Switch between merging once checks pass (auto) and by you (manual).
    /// Manual takes back a merge btmux asked for.
    SetMerge {
        id: TaskId,
        #[arg(value_enum)]
        merge: super::MergeMode,
    },
    /// Add review stages after the others. A task ready to merge goes back to review.
    AddReview {
        id: TaskId,
        /// AGENT[,model=MODEL][,effort=EFFORT][,fixer=FIXER], where FIXER is
        /// reviewer (default) or implementer; or `self`, for the implementer
        /// to review its own work. One stage each.
        #[arg(value_name = "AGENT", required = true, value_parser = parse_stage)]
        stages: Vec<ReviewStage>,
    },
    /// Remove a review stage that hasn't started.
    RemoveReview {
        id: TaskId,
        /// The stage's number, from 1.
        #[arg(value_parser = clap::value_parser!(u64).range(1..=super::MAX_STAGES as u64))]
        stage: u64,
    },
    /// Remove the worktree, discarding changes in it, and its window.
    CleanUp {
        id: TaskId,
        /// Also delete the local branch, and the remote branch if merged.
        #[arg(long)]
        delete_branch: bool,
    },
    /// Remove a finished task or a draft from the list.
    Delete { id: TaskId },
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

#[derive(clap::Args, Clone)]
pub struct CreateArgs {
    #[command(flatten)]
    request: RequestArgs,
    /// Save it without starting it, for the user to review and start (`btmux
    /// task start`) or amend (`btmux task edit`). A draft with `--profile`
    /// takes the profile's settings when it starts.
    #[arg(long)]
    draft: bool,
    /// TASK[:unblock]: start only once that task is merged. If it's canceled
    /// instead, this one is canceled too, or with `:unblock` starts anyway.
    /// Repeatable.
    #[arg(long = "after", value_name = "TASK", value_parser = parse_dependency)]
    after: Vec<Dependency>,
    /// Join this epic (E3 or 3), whose docs its agents' prompts quote. A
    /// draft created in a task's pane joins that task's epic by default.
    #[arg(long, value_parser = crate::epics::cli::parse_epic)]
    epic: Option<crate::epics::EpicId>,
}

/// An epic to move a task into, or none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EpicChoice(pub Option<crate::epics::EpicId>);

fn parse_epic_or_none(text: &str) -> Result<EpicChoice, String> {
    if text.eq_ignore_ascii_case("none") {
        return Ok(EpicChoice(None));
    }
    crate::epics::parse_id(text).map(|id| EpicChoice(Some(id)))
}

/// A task's title, description, repository, and settings.
#[derive(clap::Args, Clone)]
pub struct RequestArgs {
    /// A short name.
    title: String,
    /// What should be accomplished; agents read it as written. Read from
    /// stdin if `-`, or if omitted and stdin isn't a terminal.
    body: Option<String>,
    /// A directory in a Git repository, or a URL to clone. By default the
    /// profile's, else the current directory.
    #[arg(long)]
    repo: Option<String>,
    /// The branch to start from and merge into; by default the profile's,
    /// else the remote's default branch.
    #[arg(long)]
    base: Option<String>,
    /// Take the agents, stages, questions, and merging from a saved task
    /// profile (see `btmux task profile`).
    #[arg(long, conflicts_with_all = SETTINGS)]
    profile: Option<String>,
    #[command(flatten)]
    settings: SettingsArgs,
}

/// The flags of `SettingsArgs` a profile replaces; `--permissions` overrides it.
pub(crate) const SETTINGS: [&str; 9] = [
    "plan",
    "plan_review",
    "implementer",
    "stages",
    "auto_merge",
    "planner_questions",
    "implementer_questions",
    "reviewer_questions",
    "interface",
];

/// A task's agents, stages, questions, and merging.
#[derive(clap::Args, Clone)]
pub(crate) struct SettingsArgs {
    /// Plan first: AGENT[,model=MODEL][,effort=EFFORT], where AGENT is
    /// claude, codex, agy, or grok.
    #[arg(long, value_name = "AGENT", value_parser = parse_agent)]
    plan: Option<AgentSpec>,
    /// A review of the plan: AGENT[,model=MODEL][,effort=EFFORT][,reviser=REVISER],
    /// where REVISER is reviewer (default) or planner.
    #[arg(long, value_name = "AGENT", requires = "plan", value_parser = parse_plan_review)]
    plan_review: Option<PlanReview>,
    /// AGENT[,model=MODEL][,effort=EFFORT], where AGENT is claude, codex,
    /// agy, or grok; or `planner`, for the planner to implement its plan.
    #[arg(long, value_name = "AGENT", default_value = "claude", value_parser = parse_implementer)]
    implementer: Implementer,
    /// A review stage: AGENT[,model=MODEL][,effort=EFFORT][,fixer=FIXER],
    /// where FIXER is reviewer (default) or implementer; or `self`, for the
    /// implementer to review its own work. Repeatable.
    #[arg(long = "review", value_name = "AGENT", value_parser = parse_stage)]
    stages: Vec<ReviewStage>,
    /// Merge once checks pass, rather than when the user says so.
    #[arg(long)]
    auto_merge: bool,
    /// Whether the planner asks the user questions or decides itself.
    #[arg(long, value_enum, default_value_t = Questions::Ask)]
    planner_questions: Questions,
    /// Whether the implementer asks the user questions or decides itself.
    #[arg(long, value_enum, default_value_t = Questions::Ask)]
    implementer_questions: Questions,
    /// Whether reviewers ask the user questions or decide themselves.
    #[arg(long, value_enum, default_value_t = Questions::Decide)]
    reviewer_questions: Questions,
    /// Run agents in terminals (tui) or as chats; by default `[tasks]
    /// interface`.
    #[arg(long, value_enum)]
    interface: Option<super::Interface>,
    /// When agents ask before acting: ask (every tool call stalls the step
    /// until answered), accept-edits, auto, or bypass (no sandbox, on the
    /// host); by default the profile's, else `[tasks] permissions`.
    #[arg(long, value_enum)]
    permissions: Option<super::Permissions>,
}

impl SettingsArgs {
    /// The settings' fields in a task or profile.
    pub(crate) fn permissions(&self) -> Option<super::Permissions> {
        self.permissions
    }

    pub(crate) fn json(&self) -> serde_json::Map<String, serde_json::Value> {
        let value = serde_json::json!({
            "plan": self.plan.clone().map(|planner| PlanStage {
                planner,
                review: self.plan_review.clone(),
            }),
            "implementer": self.implementer.0,
            "stages": self.stages,
            "merge": if self.auto_merge { MergeMode::Auto } else { MergeMode::Manual },
            "planner_questions": self.planner_questions,
            "implementer_questions": self.implementer_questions,
            "reviewer_questions": self.reviewer_questions,
            "interface": self.interface,
            "permissions": self.permissions,
        });
        match value {
            serde_json::Value::Object(map) => map,
            _ => unreachable!(),
        }
    }
}

#[derive(clap::Subcommand, Clone)]
pub enum ProfileCommand {
    /// Print every task profile as JSON.
    List,
    /// Print a task profile as JSON.
    Show { name: String },
    /// Save a task's settings under a name, replacing a profile of that name.
    Save(Box<SaveProfileArgs>),
    /// Delete a task profile.
    Delete { name: String },
}

#[derive(clap::Args, Clone)]
pub struct SaveProfileArgs {
    name: String,
    /// A directory in a Git repository, or a URL to clone, for its tasks.
    #[arg(long)]
    repo: Option<String>,
    /// The branch its tasks start from and merge into.
    #[arg(long)]
    base: Option<String>,
    #[command(flatten)]
    settings: SettingsArgs,
}

/// `None` for the planner.
#[derive(Clone)]
struct Implementer(Option<AgentSpec>);

/// `AGENT[,model=M][,effort=E][,KEY=V]`, with `KEY=V` only if `key` names it.
fn parse_spec(spec: &str, key: Option<&str>) -> Result<(AgentSpec, Option<String>), String> {
    let mut parts = spec.split(',');
    let cli = parts.next().unwrap_or_default();
    let mut agent = AgentSpec {
        cli: <AgentCli as clap::ValueEnum>::from_str(cli, false)
            .map_err(|_| format!("unknown agent {cli:?}: use claude, codex, agy, or grok"))?,
        model: None,
        effort: None,
    };
    let mut extra = None;
    for part in parts {
        match part.split_once('=') {
            Some(("model", value)) => agent.model = Some(value.into()),
            Some(("effort", value)) => agent.effort = Some(value.into()),
            Some((name, value)) if Some(name) == key => extra = Some(value.to_string()),
            _ => return Err(format!("unexpected {part:?}")),
        }
    }
    Ok((agent, extra))
}

pub(crate) fn parse_agent(spec: &str) -> Result<AgentSpec, String> {
    parse_spec(spec, None).map(|(agent, _)| agent)
}

fn parse_implementer(spec: &str) -> Result<Implementer, String> {
    if spec == "planner" {
        return Ok(Implementer(None));
    }
    parse_agent(spec).map(|agent| Implementer(Some(agent)))
}

fn parse_plan_review(spec: &str) -> Result<PlanReview, String> {
    let (reviewer, reviser) = parse_spec(spec, Some("reviser"))?;
    let reviser = match reviser {
        Some(value) => <Reviser as clap::ValueEnum>::from_str(&value, false)
            .map_err(|_| format!("unknown reviser {value:?}"))?,
        None => Reviser::default(),
    };
    Ok(PlanReview { reviewer, reviser })
}

/// `TASK[:unblock|:cancel]`, with or without a `#`.
fn parse_dependency(spec: &str) -> Result<Dependency, String> {
    let (task, rule) = spec.split_once(':').unwrap_or((spec, "cancel"));
    let task = task
        .trim_start_matches('#')
        .parse()
        .map_err(|_| format!("not a task number: {task:?}"))?;
    let on_cancel = <OnCancel as clap::ValueEnum>::from_str(rule, false)
        .map_err(|_| format!("unknown rule {rule:?}: use unblock or cancel"))?;
    Ok(Dependency { task, on_cancel })
}

fn parse_stage(spec: &str) -> Result<ReviewStage, String> {
    if spec == "self" {
        return Ok(ReviewStage {
            reviewer: None,
            fixer: Fixer::Implementer,
        });
    }
    let (agent, fixer) = parse_spec(spec, Some("fixer"))?;
    let fixer = match fixer {
        Some(value) => <Fixer as clap::ValueEnum>::from_str(&value, false)
            .map_err(|_| format!("unknown fixer {value:?}"))?,
        None => Fixer::default(),
    };
    Ok(ReviewStage {
        reviewer: Some(agent),
        fixer,
    })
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
    let (id, action) = match command {
        TaskCommand::Create(args) => return create(profile, args).await,
        TaskCommand::Edit { id, request, epic } => return edit(profile, *id, request, *epic).await,
        TaskCommand::SetEpic { id, epic } => (id, TaskAction::SetEpic { epic: epic.0 }),
        TaskCommand::Start { id } => (id, TaskAction::Start { request: None }),
        TaskCommand::Deps { id, dependencies } => {
            let dependencies = dependencies.clone();
            (id, TaskAction::SetDependencies { dependencies })
        }
        TaskCommand::BackToDraft { id } => (id, TaskAction::BackToDraft),
        TaskCommand::Duplicate { id } => (id, TaskAction::Duplicate),
        TaskCommand::List { epic } => {
            let path = match epic {
                Some(epic) => format!("/api/tasks?epic={epic}"),
                None => "/api/tasks".into(),
            };
            return print(profile, &path).await;
        }
        TaskCommand::Profile { command } => return profile_command(profile, command).await,
        TaskCommand::Show { id } => return print(profile, &format!("/api/tasks/{id}")).await,
        TaskCommand::Wait {
            id,
            states,
            timeout,
        } => return wait(profile, *id, states, *timeout).await,
        TaskCommand::Report { report } => return self::report(profile, report).await,
        TaskCommand::RunAgent => return run_agent(profile).await,
        TaskCommand::Cancel { id, keep_workspace } => (
            id,
            TaskAction::Cancel {
                keep_workspace: *keep_workspace,
            },
        ),
        TaskCommand::Retry { id } => (id, TaskAction::Retry),
        TaskCommand::RestartStep { id } => (id, TaskAction::RestartStep),
        TaskCommand::MarkDone { id, summary } => {
            let summary = summary.clone();
            (id, TaskAction::MarkDone { summary })
        }
        TaskCommand::Nudge { id } => (id, TaskAction::Nudge),
        TaskCommand::Dismiss { id } => (id, TaskAction::Dismiss),
        TaskCommand::FixChecks { id } => (id, TaskAction::FixChecks),
        TaskCommand::ResolveConflicts { id } => (id, TaskAction::ResolveConflicts),
        TaskCommand::Merge { id } => (id, TaskAction::Merge),
        TaskCommand::SetMerge { id, merge } => (id, TaskAction::SetMerge { merge: *merge }),
        TaskCommand::AddReview { id, stages } => {
            let stages = stages.clone();
            (id, TaskAction::AddStages { stages })
        }
        TaskCommand::RemoveReview { id, stage } => {
            let index = (*stage - 1) as usize;
            (
                id,
                TaskAction::RemoveStage {
                    index,
                    expected_stages: None,
                },
            )
        }
        TaskCommand::CleanUp { id, delete_branch } => {
            let keep_branch = !delete_branch;
            (id, TaskAction::CleanUp { keep_branch })
        }
        TaskCommand::Delete { id } => (id, TaskAction::Delete),
    };
    // Merging and cleaning up wait for the forge and Git.
    let timeout = Duration::from_secs(300);
    let path = format!("/api/tasks/{id}/action");
    let body = serde_json::to_value(action).unwrap();
    match request(profile, Method::POST, &path, Some(body), timeout).await {
        // The task an action created.
        Ok(reply) => {
            if let Some(id) = serde_json::from_str::<serde_json::Value>(&reply)
                .ok()
                .and_then(|task| task["id"].as_u64())
            {
                println!("{id}");
            }
            0
        }
        Err(error) => fail(&error),
    }
}

/// Prints the reply to a GET request.
async fn print(profile: Option<&str>, path: &str) -> i32 {
    match request(profile, Method::GET, path, None, Duration::from_secs(10)).await {
        Ok(body) => {
            println!("{body}");
            0
        }
        Err(error) => fail(&error),
    }
}

/// `repo` as the server can resolve it: a URL as is, a path made absolute.
pub(crate) fn absolute_repo(repo: &str) -> Result<String, String> {
    if super::git::is_url(repo) || repo == "~" || repo.starts_with("~/") {
        return Ok(repo.into());
    }
    std::path::absolute(repo)
        .map_err(|e| format!("{repo}: {e}"))?
        .into_os_string()
        .into_string()
        .map_err(|_| format!("{repo} isn't valid UTF-8"))
}

fn profile_path(name: &str) -> Result<String, String> {
    Ok(format!(
        "/api/task-profiles/{}",
        crate::forge::encode_component(super::profiles::check_name(name)?)
    ))
}

async fn profile_command(profile: Option<&str>, command: &ProfileCommand) -> i32 {
    let timeout = Duration::from_secs(10);
    match command {
        ProfileCommand::List => print(profile, "/api/task-profiles").await,
        ProfileCommand::Show { name } => match profile_path(name) {
            Ok(path) => print(profile, &path).await,
            Err(error) => fail(&error),
        },
        ProfileCommand::Delete { name } => {
            let path = match profile_path(name) {
                Ok(path) => path,
                Err(error) => return fail(&error),
            };
            match request(profile, Method::DELETE, &path, None, timeout).await {
                Ok(_) => 0,
                Err(error) => fail(&error),
            }
        }
        ProfileCommand::Save(args) => {
            let repo = match args.repo.as_deref().map(absolute_repo).transpose() {
                Ok(repo) => repo,
                Err(error) => return fail(&error),
            };
            let mut body = args.settings.json();
            body.insert("name".into(), args.name.clone().into());
            body.insert("repo".into(), repo.into());
            body.insert("base".into(), args.base.clone().into());
            let body = serde_json::Value::Object(body);
            match request(
                profile,
                Method::POST,
                "/api/task-profiles",
                Some(body),
                timeout,
            )
            .await
            {
                Ok(_) => 0,
                Err(error) => fail(&error),
            }
        }
    }
}

/// The repository a draft names, and its fallback, as `request` holds them.
type DraftRepo = (Option<String>, Option<String>);

/// The request `args` describe. Without `--repo`, `kept` is used if given,
/// else the current directory.
fn request_json(
    args: &RequestArgs,
    kept: Option<DraftRepo>,
) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    let body = match &args.body {
        None if std::io::stdin().is_terminal() => String::new(),
        body => text_or_stdin(body)?,
    };
    let repo = args.repo.as_deref().map(absolute_repo).transpose()?;
    let (kept_repo, kept_fallback) = kept.unwrap_or_else(|| (None, absolute_repo(".").ok()));
    let mut spec = if let Some(name) = &args.profile {
        let mut spec = serde_json::Map::new();
        spec.insert("profile".into(), name.clone().into());
        match repo.or(kept_repo) {
            Some(repo) => spec.insert("repo".into(), repo.into()),
            None => spec.insert("fallback_repo".into(), kept_fallback.into()),
        };
        if let Some(permissions) = args.settings.permissions {
            spec.insert("permissions".into(), serde_json::json!(permissions));
        }
        spec
    } else {
        let repo = match repo.or(kept_repo).or(kept_fallback) {
            Some(repo) => repo,
            None => absolute_repo(".")?,
        };
        let mut spec = args.settings.json();
        spec.insert("repo".into(), repo.into());
        spec
    };
    spec.insert("title".into(), args.title.clone().into());
    spec.insert("body".into(), body.into());
    spec.insert("base".into(), args.base.clone().into());
    Ok(spec)
}

async fn create(profile: Option<&str>, args: &CreateArgs) -> i32 {
    let mut spec = match request_json(&args.request, None) {
        Ok(spec) => spec,
        Err(error) => return fail(&error),
    };
    if args.draft {
        spec.insert("draft".into(), true.into());
    }
    if !args.after.is_empty() {
        spec.insert("dependencies".into(), serde_json::json!(args.after));
    }
    if let Some(epic) = args.epic {
        spec.insert("epic".into(), epic.into());
    }
    match request(
        profile,
        Method::POST,
        "/api/tasks",
        Some(serde_json::Value::Object(spec)),
        Duration::from_secs(30),
    )
    .await
    {
        Ok(reply) => match serde_json::from_str::<serde_json::Value>(&reply)
            .ok()
            .and_then(|task| task["id"].as_u64())
        {
            Some(id) => {
                println!("{id}");
                0
            }
            None => fail("the server did not return a task number"),
        },
        Err(error) => fail(&error),
    }
}

async fn edit(
    profile: Option<&str>,
    id: TaskId,
    args: &RequestArgs,
    epic: Option<EpicChoice>,
) -> i32 {
    let timeout = Duration::from_secs(10);
    let kept = if args.repo.is_none() {
        let draft = match request(
            profile,
            Method::GET,
            &format!("/api/tasks/{id}"),
            None,
            timeout,
        )
        .await
        {
            Ok(body) => match serde_json::from_str::<Task>(&body) {
                Ok(draft) => draft,
                Err(error) => return fail(&error.to_string()),
            },
            Err(error) => return fail(&error),
        };
        let Some(request) = draft.request else {
            return fail("The task isn't a draft");
        };
        Some(match request {
            TaskRequest::Profile(spec) if args.profile.is_some() => (spec.repo, spec.fallback_repo),
            _ => (Some(draft.repo), None),
        })
    } else {
        None
    };
    let request_body = match request_json(args, kept) {
        Ok(spec) => serde_json::Value::Object(spec),
        Err(error) => return fail(&error),
    };
    let action = TaskAction::UpdateDraft {
        request: match serde_json::from_value(request_body) {
            Ok(request) => Box::new(request),
            Err(error) => return fail(&error.to_string()),
        },
    };
    let path = format!("/api/tasks/{id}/action");
    let body = serde_json::to_value(action).unwrap();
    if let Err(error) = request(profile, Method::POST, &path, Some(body), timeout).await {
        return fail(&error);
    }
    let Some(EpicChoice(epic)) = epic else {
        return 0;
    };
    let body = serde_json::to_value(TaskAction::SetEpic { epic }).unwrap();
    match request(profile, Method::POST, &path, Some(body), timeout).await {
        Ok(_) => 0,
        Err(error) => fail(&error),
    }
}

async fn wait(profile: Option<&str>, id: TaskId, states: &[TaskState], timeout: u64) -> i32 {
    let timeout = Duration::from_secs(timeout).min(crate::automation::MAX_WAIT);
    let mut path = format!("/api/tasks/{id}/wait?timeout_ms={}", timeout.as_millis());
    if !states.is_empty() {
        let names: Vec<_> = states
            .iter()
            .filter_map(clap::ValueEnum::to_possible_value)
            .map(|value| value.get_name().to_owned())
            .collect();
        path.push_str(&format!("&states={}", names.join(",")));
    }
    let limit = timeout + Duration::from_secs(10);
    match request(profile, Method::GET, &path, None, limit).await {
        Ok(body) => {
            let Some(timed_out) = serde_json::from_str::<serde_json::Value>(&body)
                .ok()
                .and_then(|outcome| outcome["timed_out"].as_bool())
            else {
                return fail("the server did not return a task wait result");
            };
            println!("{body}");
            if timed_out {
                2
            } else {
                0
            }
        }
        Err(error) => fail(&error),
    }
}

pub(crate) fn pane() -> Result<uuid::Uuid, String> {
    std::env::var("BTMUX_PANE_ID")
        .ok()
        .and_then(|id| uuid::Uuid::parse_str(&id).ok())
        .ok_or_else(|| "not in a btmux pane".into())
}

pub(crate) fn text_or_stdin(text: &Option<String>) -> Result<String, String> {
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

pub(crate) fn fail(error: &str) -> i32 {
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
    crate::pty::discard_typeahead();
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
    if let Some(chat) = launch.chat {
        let args = crate::chat::host::Args {
            agent: Some(chat.agent),
            model: chat.model,
            effort: chat.effort,
            resume: chat.resume,
            chat: chat.chat,
            permissions: None,
            add_dirs: chat.add_dirs,
            prompt: chat.prompt.into_iter().collect(),
        };
        return crate::chat::host::run(profile, args).await;
    }
    let args: Vec<OsString> = launch.args.into_iter().map(OsString::from).collect();
    crate::agent_launch::exec(launch.cli.into(), &args)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_and_stages_parse() {
        let agent = parse_agent("codex,model=gpt,effort=high").unwrap();
        assert_eq!(agent.cli, AgentCli::Codex);
        assert_eq!(agent.model.as_deref(), Some("gpt"));
        assert_eq!(agent.effort.as_deref(), Some("high"));
        for bad in ["gemini", "", "claude,fixer=reviewer", "claude,opus"] {
            assert!(parse_agent(bad).is_err(), "{bad}");
        }

        let stage = parse_stage("claude").unwrap();
        assert_eq!(stage.fixer, Fixer::Reviewer);
        let stage = parse_stage("agy,fixer=implementer").unwrap();
        assert_eq!(stage.reviewer.unwrap().cli, AgentCli::Agy);
        assert_eq!(stage.fixer, Fixer::Implementer);
        assert_eq!(parse_stage("self").unwrap().reviewer, None);
        assert!(parse_stage("self,fixer=reviewer").is_err());
        assert!(parse_stage("claude,fixer=nobody").is_err());
        assert!(parse_stage("claude,reviser=planner").is_err());
    }

    #[test]
    fn plans_parse() {
        let review = parse_plan_review("codex,effort=high,reviser=planner").unwrap();
        assert_eq!(review.reviewer.cli, AgentCli::Codex);
        assert_eq!(review.reviser, Reviser::Planner);
        assert_eq!(
            parse_plan_review("claude").unwrap().reviser,
            Reviser::Reviewer
        );
        assert!(parse_plan_review("claude,fixer=implementer").is_err());
        assert!(parse_implementer("planner").unwrap().0.is_none());
        let agent = parse_implementer("agy,model=m").unwrap().0.unwrap();
        assert_eq!(agent.model.as_deref(), Some("m"));
    }

    #[derive(clap::Parser)]
    struct Cli {
        #[command(subcommand)]
        command: TaskCommand,
    }

    fn parse(args: &[&str]) -> Result<TaskCommand, clap::Error> {
        use clap::Parser;
        Cli::try_parse_from(std::iter::once("task").chain(args.iter().copied()))
            .map(|cli| cli.command)
    }

    #[test]
    fn profiles_replace_the_settings_flags() {
        let Ok(TaskCommand::Create(args)) = parse(&["create", "t", "--profile", "p"]) else {
            panic!("no create");
        };
        assert_eq!(args.request.profile.as_deref(), Some("p"));
        assert!(!args.draft);
        let Ok(TaskCommand::Create(args)) = parse(&["create", "t", "--draft"]) else {
            panic!("no draft");
        };
        assert!(args.draft);
        assert!(parse(&["edit", "1", "t", "--profile", "p"]).is_ok());
        assert!(parse(&["edit", "1", "t", "--profile", "p", "--auto-merge"]).is_err());
        assert!(parse(&["edit", "1", "t", "--draft"]).is_err());
        assert!(parse(&["create", "t", "--profile", "p", "--base", "dev"]).is_ok());
        // A profile's task may still choose its approval mode.
        let Ok(TaskCommand::Create(args)) =
            parse(&["create", "t", "--profile", "p", "--permissions", "bypass"])
        else {
            panic!("no create");
        };
        assert_eq!(
            args.request.settings.permissions,
            Some(super::super::Permissions::Bypass)
        );
        assert!(parse(&["create", "t", "--permissions", "yolo"]).is_err());
        for flag in ["--review=codex", "--auto-merge", "--implementer=codex"] {
            assert!(
                parse(&["create", "t", "--profile", "p", flag]).is_err(),
                "{flag}"
            );
        }
        let Ok(TaskCommand::Profile {
            command: ProfileCommand::Save(args),
        }) = parse(&["profile", "save", "p", "--review=self", "--auto-merge"])
        else {
            panic!("no save");
        };
        let settings = args.settings.json();
        assert_eq!(settings["merge"], "auto");
        assert_eq!(settings["stages"][0]["reviewer"], serde_json::Value::Null);
        assert_eq!(settings["implementer"]["cli"], "claude");
        let Ok(TaskCommand::SetMerge { id: 3, merge }) = parse(&["set-merge", "3", "auto"]) else {
            panic!("no set-merge");
        };
        assert_eq!(merge, super::super::MergeMode::Auto);
        assert!(parse(&["set-merge", "3", "later"]).is_err());
    }

    #[test]
    fn tasks_take_epics() {
        let Ok(TaskCommand::SetEpic { id: 3, epic }) = parse(&["set-epic", "3", "E2"]) else {
            panic!("no set-epic");
        };
        assert_eq!(epic, EpicChoice(Some(2)));
        let Ok(TaskCommand::SetEpic { epic, .. }) = parse(&["set-epic", "3", "none"]) else {
            panic!("no set-epic none");
        };
        assert_eq!(epic, EpicChoice(None));
        assert!(parse(&["set-epic", "3", "F2"]).is_err());
        let Ok(TaskCommand::Create(args)) = parse(&["create", "t", "--epic", "e4"]) else {
            panic!("no create");
        };
        assert_eq!(args.epic, Some(4));
        let Ok(TaskCommand::List { epic }) = parse(&["list", "--epic", "5"]) else {
            panic!("no list");
        };
        assert_eq!(epic, Some(5));
        let Ok(TaskCommand::Edit { epic, .. }) = parse(&["edit", "1", "t", "--epic", "none"])
        else {
            panic!("no edit");
        };
        assert_eq!(epic, Some(EpicChoice(None)));
        assert!(parse(&["list", "--epic", "none"]).is_err());
    }

    #[test]
    fn profile_paths_encode_names_without_normalizing_them() {
        for invalid in ["", " . ", ".."] {
            assert!(profile_path(invalid).is_err());
        }
        let path = profile_path(" Release / café ").unwrap();
        let url = reqwest::Url::parse(&format!("http://localhost{path}")).unwrap();
        assert_eq!(url.path(), "/api/task-profiles/Release%20%2F%20caf%C3%A9");
    }

    #[test]
    fn repositories_are_absolute_or_urls() {
        let cwd = std::env::current_dir().unwrap();
        assert_eq!(absolute_repo(".").unwrap(), cwd.to_str().unwrap());
        for repo in ["~/src/x", "git@github.com:a/b.git", "https://x.test/a/b"] {
            assert_eq!(absolute_repo(repo).unwrap(), repo);
        }
    }
}
