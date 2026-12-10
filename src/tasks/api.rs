//! The routes that manage tasks, for automation, and those `btmux task` uses
//! from a task's panes: what agent to run, and its report when a step is done.
//! The latter two are guest routes, so sandboxed panes can use them.

use axum::{
    extract::{ConnectInfo, Path, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::control::{self, CreateError, NewTask, TaskCaller, TaskState, TaskSummary};
use super::profiles::{ProfileError, TaskProfile};
use super::{prompts, AgentCli, AgentSpec, Permissions, ReportKind, TaskAction, TaskId};
use crate::config::TasksConfig;
use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/tasks", get(list_tasks).post(create_task))
        .route("/api/tasks/{task_id}", get(get_task))
        .route("/api/tasks/{task_id}/wait", get(wait_for_task))
        .route("/api/tasks/{task_id}/action", post(task_action))
        .route("/api/task-profiles", get(list_profiles).post(save_profile))
        .route(
            "/api/task-profiles/{name}",
            get(get_profile).delete(delete_profile),
        )
        .route("/api/panes/{pane_id}/task-agent", get(agent))
        .route(
            "/api/panes/{pane_id}/task-report",
            post(report).layer(axum::extract::DefaultBodyLimit::max(
                2 * super::MAX_REPORT + 4096,
            )),
        )
}

fn no_task(id: TaskId) -> Response {
    (StatusCode::NOT_FOUND, format!("No task #{id}")).into_response()
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/tasks",
    tag = "Tasks",
    operation_id = "list-tasks",
    summary = "List tasks",
    params(ListQuery),
    responses(
        (status = 200, description = "Every task, oldest first", body = Vec<TaskSummary>),
    ),
))]
pub(crate) async fn list_tasks(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Response {
    let tasks = state.read().await.tasks.list_placed();
    let tasks = tasks
        .iter()
        .filter(|task| query.epic.is_none_or(|epic| task.epic == Some(epic)))
        .map(TaskSummary::from);
    Json(tasks.collect::<Vec<_>>()).into_response()
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::IntoParams))]
#[cfg_attr(test, into_params(parameter_in = Query))]
pub(crate) struct ListQuery {
    /// Only the tasks in this epic.
    epic: Option<crate::epics::EpicId>,
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/tasks",
    tag = "Tasks",
    operation_id = "create-a-task",
    summary = "Create a task",
    description = "Queues a task for agents to carry out. Supply the settings or the name of a saved task profile. With `draft`, saves it without starting it: a draft keeps the request as given and resolves its profile when started, with the `start` action. With `dependencies`, a started task stays blocked until those tasks are merged. Refused from the panes of an unfinished task, except for drafts, so a task's agents can't start more.",
    request_body = NewTask,
    responses(
        (status = 200, description = "The new task", body = TaskSummary),
        (status = 400, description = "An invalid task", body = String, content_type = "text/plain"),
        (status = 409, description = "The caller is in a task's pane", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn create_task(
    State(state): State<AppState>,
    peer: Option<axum::Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    Json(task): Json<NewTask>,
) -> Response {
    let caller = TaskCaller::from_request(
        &headers,
        peer.map(|axum::Extension(ConnectInfo(addr))| addr),
    );
    match control::create(
        &state,
        caller,
        task.request,
        &task.dependencies,
        task.draft,
        task.epic,
    )
    .await
    {
        Ok(task) => Json(task).into_response(),
        Err(CreateError::TaskPane(error)) => (StatusCode::CONFLICT, error).into_response(),
        Err(CreateError::Invalid(error)) => (StatusCode::BAD_REQUEST, error).into_response(),
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/tasks/{task_id}",
    tag = "Tasks",
    operation_id = "get-a-task",
    summary = "Get a task",
    description = "A task with its description, steps, and their reports.",
    params(
        ("task_id" = u64, Path, description = "Task number"),
    ),
    responses(
        (status = 200, description = "The task", body = control::TaskDetail),
        (status = 404, description = "No such task", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn get_task(State(state): State<AppState>, Path(id): Path<TaskId>) -> Response {
    let task = control::TaskDetail::of(&state.read().await.tasks, id);
    task.map_or_else(|| no_task(id), |task| Json(task).into_response())
}

#[derive(Deserialize)]
#[cfg_attr(test, derive(utoipa::IntoParams))]
#[cfg_attr(test, into_params(parameter_in = Query))]
pub(crate) struct TaskWaitQuery {
    /// Comma-separated task states; default `attention,ready,finished`.
    states: Option<String>,
    /// Milliseconds: 10 minutes by default, at most an hour.
    timeout_ms: Option<u64>,
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/tasks/{task_id}/wait",
    tag = "Tasks",
    operation_id = "wait-for-a-task",
    summary = "Wait for a task",
    description = "Waits until the task needs the user, is ready, or is finished. A draft returns at once, as nothing changes it until someone starts it.",
    params(
        ("task_id" = u64, Path, description = "Task number"),
        TaskWaitQuery,
    ),
    responses(
        (status = 200, description = "The task once it reaches a state, or the wait times out", body = super::control::TaskWait),
        (status = 400, description = "An unknown state, or no states", body = String, content_type = "text/plain"),
        (status = 404, description = "No such task, or it was deleted meanwhile", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn wait_for_task(
    State(state): State<AppState>,
    Path(id): Path<TaskId>,
    Query(query): Query<TaskWaitQuery>,
) -> Response {
    let states = match query.states.as_deref().map(TaskState::parse_list) {
        Some(Ok(states)) => states,
        Some(Err(error)) => return (StatusCode::BAD_REQUEST, error).into_response(),
        None => control::SETTLED.to_vec(),
    };
    let timeout = crate::automation::wait_duration(query.timeout_ms);
    match control::wait(&state, id, &states, timeout).await {
        Some(outcome) => Json(outcome).into_response(),
        None => no_task(id),
    }
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/tasks/{task_id}/action",
    tag = "Tasks",
    operation_id = "act-on-a-task",
    summary = "Act on a task",
    description = "Cancels, retries, or merges a task, adds or removes review stages, amends or starts a draft, changes the tasks a draft or blocked task waits for, duplicates a finished task as a draft, or does anything else its buttons in the app do. Starting a draft, or changing a blocked task's dependencies, is refused from the panes of an unfinished task.",
    params(
        ("task_id" = u64, Path, description = "Task number"),
    ),
    responses(
        (status = 200, description = "The draft `duplicate` created", body = TaskSummary),
        (status = 204, description = "Done; a merge may only be queued"),
        (status = 404, description = "No such task", body = String, content_type = "text/plain"),
        (status = 409, description = "The task's state doesn't allow it now, or Git or the forge failed", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn task_action(
    State(state): State<AppState>,
    Path(id): Path<TaskId>,
    peer: Option<axum::Extension<ConnectInfo<std::net::SocketAddr>>>,
    headers: HeaderMap,
    Json(action): Json<TaskAction>,
) -> Response {
    if state.read().await.tasks.get(id).is_none() {
        return no_task(id);
    }
    let caller = TaskCaller::from_request(
        &headers,
        peer.map(|axum::Extension(ConnectInfo(addr))| addr),
    );
    match control::act(&state, caller, id, action).await {
        Ok(None) => StatusCode::NO_CONTENT.into_response(),
        Ok(Some(created)) => Json(created).into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}

fn no_profile(name: &str) -> Response {
    (
        StatusCode::NOT_FOUND,
        format!("No task profile named {:?}", name.trim()),
    )
        .into_response()
}

fn profile_error(error: ProfileError) -> Response {
    let status = match error {
        ProfileError::Invalid(_) => StatusCode::BAD_REQUEST,
        ProfileError::Missing(_) => StatusCode::NOT_FOUND,
        ProfileError::Write(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (status, error.to_string()).into_response()
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/task-profiles",
    tag = "Tasks",
    operation_id = "list-task-profiles",
    summary = "List task profiles",
    description = "Saved task settings that new tasks can start from, by name.",
    responses(
        (status = 200, description = "Every task profile", body = Vec<TaskProfile>),
    ),
))]
pub(crate) async fn list_profiles(State(state): State<AppState>) -> Response {
    Json(state.read().await.tasks.profiles.list()).into_response()
}

#[cfg_attr(test, utoipa::path(
    post,
    path = "/api/task-profiles",
    tag = "Tasks",
    operation_id = "save-a-task-profile",
    summary = "Save a task profile",
    description = "Saves a task's settings under a name, replacing a profile of the same name. A task created with `profile` takes them.",
    request_body = TaskProfile,
    responses(
        (status = 200, description = "The profile as saved", body = TaskProfile),
        (status = 400, description = "An invalid profile", body = String, content_type = "text/plain"),
        (status = 500, description = "The profile could not be written", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn save_profile(
    State(state): State<AppState>,
    Json(profile): Json<TaskProfile>,
) -> Response {
    match state.read().await.tasks.profiles.save(&profile) {
        Ok(profile) => Json(profile).into_response(),
        Err(error) => profile_error(error),
    }
}

#[cfg_attr(test, utoipa::path(
    get,
    path = "/api/task-profiles/{name}",
    tag = "Tasks",
    operation_id = "get-a-task-profile",
    summary = "Get a task profile",
    params(
        ("name" = String, Path, description = "The profile's name"),
    ),
    responses(
        (status = 200, description = "The profile", body = TaskProfile),
        (status = 404, description = "No such profile", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn get_profile(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    match state.read().await.tasks.profiles.get(&name) {
        Some(profile) => Json(profile).into_response(),
        None => no_profile(&name),
    }
}

#[cfg_attr(test, utoipa::path(
    delete,
    path = "/api/task-profiles/{name}",
    tag = "Tasks",
    operation_id = "delete-a-task-profile",
    summary = "Delete a task profile",
    description = "Tasks created with it keep their settings.",
    params(
        ("name" = String, Path, description = "The profile's name"),
    ),
    responses(
        (status = 204, description = "Deleted"),
        (status = 404, description = "No such profile", body = String, content_type = "text/plain"),
        (status = 500, description = "The profile could not be deleted from disk", body = String, content_type = "text/plain"),
    ),
))]
pub(crate) async fn delete_profile(
    State(state): State<AppState>,
    Path(name): Path<String>,
) -> Response {
    match state.read().await.tasks.profiles.delete(&name) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => profile_error(error),
    }
}

/// The agent CLI a step runs, with its arguments.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct AgentLaunch {
    pub cli: AgentCli,
    pub args: Vec<String>,
    /// A chat to host instead, with `interface: chat`.
    #[serde(default)]
    pub chat: Option<crate::chat::store::Launch>,
}

/// The flags for an approval mode in each CLI's TUI.
fn permission_args(cli: AgentCli, permissions: Permissions) -> &'static [&'static str] {
    match (cli, permissions) {
        // The CLI lists `manual` for Ask; `default` is what Claude reports.
        (AgentCli::Claude, Permissions::Ask) => &["--permission-mode", "default"],
        (AgentCli::Claude, Permissions::AcceptEdits) => &["--permission-mode", "acceptEdits"],
        (AgentCli::Claude, Permissions::Auto) => &["--permission-mode", "auto"],
        (AgentCli::Claude, Permissions::Bypass) => &["--permission-mode", "bypassPermissions"],
        // Codex no longer takes `untrusted`: read-only asks before edits too.
        (AgentCli::Codex, Permissions::Ask) => &["-a", "on-request", "-s", "read-only"],
        (AgentCli::Codex, Permissions::AcceptEdits) => {
            &["-a", "on-request", "-s", "workspace-write"]
        }
        (AgentCli::Codex, Permissions::Auto) => &["--approve-for-me"],
        (AgentCli::Codex, Permissions::Bypass) => &["--dangerously-bypass-approvals-and-sandbox"],
        // No `--mode` selects agy's default mode: see `agy_session`.
        (AgentCli::Agy, Permissions::Ask) => &[],
        (AgentCli::Agy, Permissions::AcceptEdits) => &["--mode", "accept-edits"],
        (AgentCli::Agy, Permissions::Auto) => &["--mode", "auto"],
        (AgentCli::Agy, Permissions::Bypass) => &["--dangerously-skip-permissions"],
        (AgentCli::Grok, Permissions::Ask) => &["--permission-mode", "default"],
        (AgentCli::Grok, Permissions::AcceptEdits) => &["--permission-mode", "acceptEdits"],
        (AgentCli::Grok, Permissions::Auto) => &["--permission-mode", "auto"],
        (AgentCli::Grok, Permissions::Bypass) => &["--permission-mode", "bypassPermissions"],
    }
}

/// An approval flag in a CLI's `[tasks] *-args`, which would clash with the
/// flags `permission_args` adds.
pub(crate) fn approval_flag(cli: AgentCli, args: &[String]) -> Option<&str> {
    let named = |arg: &str, flags: &[&str]| {
        flags.iter().any(|flag| {
            arg == *flag
                || arg
                    .strip_prefix(flag)
                    .is_some_and(|rest| rest.starts_with('=') || !flag.starts_with("--"))
        })
    };
    // Codex config keys that set the mode, as `-c KEY=VALUE`.
    let mode_key = |value: &str| {
        let key = value.split('=').next().unwrap_or_default().trim();
        matches!(
            key,
            "approval_policy" | "sandbox_mode" | "approvals_reviewer"
        )
    };
    let mut args = args.iter().map(String::as_str).peekable();
    while let Some(arg) = args.next() {
        let clashes = match cli {
            AgentCli::Claude => named(
                arg,
                &["--permission-mode", "--dangerously-skip-permissions"],
            ),
            AgentCli::Codex => {
                named(
                    arg,
                    &[
                        "-a",
                        "--ask-for-approval",
                        "-s",
                        "--sandbox",
                        "--approve-for-me",
                        "--dangerously-bypass-approvals-and-sandbox",
                        "--yolo",
                        "--full-auto",
                    ],
                ) || match arg {
                    "-c" | "--config" => args.peek().is_some_and(|value| mode_key(value)),
                    _ => arg
                        .strip_prefix("--config=")
                        .or_else(|| arg.strip_prefix("-c").filter(|v| !v.is_empty()))
                        .is_some_and(mode_key),
                }
            }
            AgentCli::Agy => named(arg, &["--mode", "--dangerously-skip-permissions"]),
            AgentCli::Grok => named(
                arg,
                &[
                    "--permission-mode",
                    "--always-approve",
                    "--yolo",
                    "--dangerously-skip-permissions",
                ],
            ),
        };
        if clashes {
            return Some(arg);
        }
    }
    None
}

/// agy's `--settings` for a session: the worktree's trust (see `trust.rs`)
/// and, for Ask, agy's default mode, `agentMode: ""`, which no `--mode`
/// selects. agy takes the last `--settings` only, so the user's own inline
/// JSON gets the mode, and otherwise replaces btmux's.
fn agy_session(
    args: &mut Vec<String>,
    permissions: Permissions,
    trust: Option<String>,
) -> Result<(), String> {
    let ask = permissions == Permissions::Ask;
    let own = args
        .iter()
        .position(|a| a == "--settings" || a.starts_with("--settings="));
    let Some(index) = own else {
        let mut session = trust
            .and_then(|trust| serde_json::from_str::<serde_json::Map<_, _>>(&trust).ok())
            .unwrap_or_default();
        if ask {
            session.insert("agentMode".into(), "".into());
        }
        if !session.is_empty() {
            args.extend([
                "--settings".into(),
                serde_json::Value::Object(session).to_string(),
            ]);
        }
        return Ok(());
    };
    if !ask {
        return Ok(());
    }
    let (at, value) = match args[index].strip_prefix("--settings=") {
        Some(value) => (index, value.to_string()),
        None => (index + 1, args.get(index + 1).cloned().unwrap_or_default()),
    };
    let mut settings = serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(&value)
        .map_err(|_| {
        "[tasks] agy-args gives --settings a file, so btmux can't set agy's default mode \
             for this Ask task: give the settings as a JSON object instead"
            .to_string()
    })?;
    settings.insert("agentMode".into(), "".into());
    let settings = serde_json::Value::Object(settings).to_string();
    args[at] = if at == index {
        format!("--settings={settings}")
    } else {
        settings
    };
    Ok(())
}

/// The configured arguments, the approval mode, directories outside the
/// worktree the agent may work in (`add_dirs`, such as its epic's folder),
/// the model and effort, then the prompt. `agy_trust` is a `--settings`
/// value for agy (see `trust.rs`).
pub fn launch_args(
    config: &TasksConfig,
    agent: &AgentSpec,
    permissions: Permissions,
    prompt: String,
    agy_trust: Option<String>,
    add_dirs: &[String],
) -> Result<Vec<String>, String> {
    let model = agent.model.clone();
    let effort = agent.effort.clone();
    // Each of the four CLIs takes `--add-dir`.
    let mode = permission_args(agent.cli, permissions)
        .iter()
        .map(|a| a.to_string())
        .chain(
            add_dirs
                .iter()
                .flat_map(|dir| ["--add-dir".to_string(), dir.clone()]),
        );
    match agent.cli {
        AgentCli::Claude | AgentCli::Agy => {
            let mut args = if agent.cli == AgentCli::Claude {
                config.claude_args.clone()
            } else {
                let mut args = config.agy_args.clone();
                agy_session(&mut args, permissions, agy_trust)?;
                args
            };
            args.extend(mode);
            if let Some(model) = model {
                args.extend(["--model".into(), model]);
            }
            if let Some(effort) = effort {
                args.extend(["--effort".into(), effort]);
            }
            if agent.cli == AgentCli::Claude {
                args.extend(["--".into(), prompt]);
            } else {
                args.extend(["--prompt-interactive".into(), prompt]);
            }
            Ok(args)
        }
        AgentCli::Codex => {
            let mut args = config.codex_args.clone();
            args.extend(mode);
            if let Some(model) = model {
                args.extend(["--model".into(), model]);
            }
            if let Some(effort) = effort {
                // JSON's quoting is also TOML's.
                let effort = serde_json::to_string(&effort).unwrap();
                args.extend(["-c".into(), format!("model_reasoning_effort={effort}")]);
            }
            args.extend(["--".into(), prompt]);
            Ok(args)
        }
        AgentCli::Grok => {
            let mut args = config.grok_args.clone();
            args.extend(mode);
            if let Some(model) = model {
                args.extend(["--model".into(), model]);
            }
            // A model without efforts ignores it.
            if let Some(effort) = effort {
                args.extend(["--reasoning-effort".into(), effort]);
            }
            args.extend(["--".into(), prompt]);
            Ok(args)
        }
    }
}

async fn agent(State(state): State<AppState>, Path(pane_id): Path<Uuid>) -> Response {
    let (task, index, config) = {
        let mgr = state.read().await;
        let Some((task, index)) = mgr
            .tasks
            .step_of_pane(pane_id)
            .and_then(|(task, index)| Some((mgr.tasks.placed(task.id)?, index)))
        else {
            return (
                StatusCode::NOT_FOUND,
                "No task step runs in this pane".to_string(),
            )
                .into_response();
        };
        (task, index, mgr.tasks_config().clone())
    };
    let step = &task.steps[index];
    let agy_settings = match (task.worktree(), dirs::home_dir()) {
        (Some(worktree), Some(home))
            if step.agent.cli == AgentCli::Agy && config.trust_worktrees =>
        {
            let worktree = std::path::PathBuf::from(worktree);
            tokio::task::spawn_blocking(move || super::trust::agy_settings(&home, &worktree))
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    let epic = match crate::epics::context::start(&state, &task, step).await {
        Ok(epic) => epic,
        Err(error) => return (StatusCode::CONFLICT, error).into_response(),
    };
    let mut prompt = prompts::start(&task, step, &epic);
    // The folder of the epic it quotes, which follow-ups check it has.
    let epic_dir = {
        let mgr = state.read().await;
        mgr.tasks.update(task.id, |t| {
            if let Some(s) = t
                .steps
                .get_mut(index)
                .filter(|s| s.pane_id == Some(pane_id))
            {
                s.new_agent = true;
            }
        });
        step.quoted.as_ref().and_then(|q| mgr.epics.dir(q.epic))
    }
    .filter(|dir| dir.is_dir());
    let add_dirs: Vec<String> = epic_dir
        .iter()
        .map(|dir| dir.to_string_lossy().into_owned())
        .collect();
    if task.interface == super::Interface::Chat {
        // An interrupted step resumes its chat; a restarted one has none.
        let resumed = step
            .chat
            .as_ref()
            .filter(|chat| step.restarted && chat.agent == step.agent.cli)
            .and_then(|chat| Some((chat.id, chat.session_id.clone()?)));
        return Json(AgentLaunch {
            cli: step.agent.cli,
            args: Vec::new(),
            chat: Some(crate::chat::store::Launch {
                agent: step.agent.cli,
                model: step.agent.model.clone(),
                effort: step.agent.effort.clone(),
                resume: resumed.as_ref().map(|(_, session)| session.clone()),
                chat: Some(resumed.map_or_else(Uuid::new_v4, |(id, _)| id)),
                prompt: Some(prompt),
                add_dirs,
            }),
        })
        .into_response();
    }
    // Past what one argument may hold, through a file in the epic's folder.
    let fits = crate::epics::context::fits_argument(&prompt, cfg!(windows));
    if let Some(dir) = epic_dir.filter(|_| !fits) {
        match crate::epics::context::prompt_file(
            &dir,
            &format!("task-{}-step-{}", task.id, index + 1),
            &format!("an agent of btmux task {}", task.id),
            &prompt,
        )
        .await
        {
            Ok(short) => prompt = short,
            Err(error) => return (StatusCode::CONFLICT, error).into_response(),
        }
    }
    match launch_args(
        &config,
        &step.agent,
        task.permissions,
        prompt,
        agy_settings,
        &add_dirs,
    ) {
        Ok(args) => Json(AgentLaunch {
            cli: step.agent.cli,
            args,
            chat: None,
        })
        .into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}

#[derive(Deserialize)]
struct ReportRequest {
    kind: ReportKind,
    #[serde(default)]
    summary: String,
    findings: Option<String>,
    step: Option<usize>,
}

#[derive(Serialize)]
struct ReportReply {
    task: u64,
    message: String,
}

async fn report(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    Json(body): Json<ReportRequest>,
) -> Response {
    // Not between a reminder's paste and its Enter.
    let prompting = super::prompt_lock(&state, pane_id).await;
    let _submitting = super::submitted(&prompting).await;
    let mgr = state.read().await;
    match super::report(
        &mgr,
        pane_id,
        body.kind,
        &body.summary,
        body.findings.as_deref(),
        body.step,
    ) {
        Ok(task) => Json(ReportReply {
            task,
            message: format!(
                "Reported to task {task}. This step is done: stop here, without further changes."
            ),
        })
        .into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn task_details_say_where_it_works() {
        use super::super::tests::{manager, spec};
        let mgr = manager();
        let id = super::super::create(&mgr, spec()).unwrap();
        let draft = super::super::create(&mgr, spec()).unwrap();
        mgr.tasks
            .update(draft, |t| t.requested_base = Some("dev".into()));
        mgr.tasks.set_workspace(id, |w| {
            w.repo_root = Some("/src/repo".into());
            w.repo_name = Some("repo".into());
            w.base = Some("main".into());
            w.base_commit = Some("abc".into());
            w.branch = Some("task-1".into());
            w.worktree = Some("/src/repo-task-1".into());
            w.phase = crate::workspaces::WorkspacePhase::CleanedUp;
        });
        let state: AppState = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        let detail = async |id| {
            let response = get_task(State(state.clone()), Path(id)).await;
            assert_eq!(response.status(), StatusCode::OK);
            let body = axum::body::to_bytes(response.into_body(), 1 << 20)
                .await
                .unwrap();
            serde_json::from_slice::<serde_json::Value>(&body).unwrap()
        };
        let task = detail(id).await;
        assert_eq!(task["id"], id);
        assert_eq!(task["repo_root"], "/src/repo");
        assert_eq!(task["repo_name"], "repo");
        assert_eq!(task["base"], "main");
        assert_eq!(task["base_commit"], "abc");
        assert_eq!(task["branch"], "task-1");
        assert_eq!(task["worktree"], "/src/repo-task-1");
        assert_eq!(task["cleaned_up"], true);
        assert_eq!(task["workspace"], 1);
        // Before setup: what it asked for.
        let draft = detail(draft).await;
        assert_eq!(draft["base"], "dev");
        assert_eq!(draft["branch"], serde_json::Value::Null);
        assert_eq!(draft["cleaned_up"], false);
    }

    fn launch(
        config: &TasksConfig,
        agent: &AgentSpec,
        permissions: Permissions,
        prompt: String,
        trust: Option<String>,
    ) -> Vec<String> {
        launch_args(config, agent, permissions, prompt, trust, &[]).unwrap()
    }

    #[test]
    fn launches_each_cli_with_its_flags_and_the_prompt_last() {
        let config = TasksConfig::default();
        let spec = |cli| AgentSpec {
            cli,
            model: Some("m".into()),
            effort: Some("high".into()),
        };
        assert_eq!(
            launch(
                &config,
                &spec(AgentCli::Claude),
                Permissions::Auto,
                "p".into(),
                None
            ),
            [
                "--permission-mode",
                "auto",
                "--model",
                "m",
                "--effort",
                "high",
                "--",
                "p"
            ]
        );
        assert_eq!(
            launch(
                &config,
                &spec(AgentCli::Codex),
                Permissions::Auto,
                "p".into(),
                None
            ),
            [
                "--approve-for-me",
                "--model",
                "m",
                "-c",
                "model_reasoning_effort=\"high\"",
                "--",
                "p"
            ]
        );
        assert_eq!(
            launch(
                &config,
                &spec(AgentCli::Agy),
                Permissions::Auto,
                "p".into(),
                None
            ),
            [
                "--mode",
                "auto",
                "--model",
                "m",
                "--effort",
                "high",
                "--prompt-interactive",
                "p"
            ]
        );
        let quoted = AgentSpec {
            cli: AgentCli::Codex,
            model: None,
            effort: Some("a\"b\\c".into()),
        };
        let args = launch(&config, &quoted, Permissions::Auto, "p".into(), None);
        let parsed: toml::Table = toml::from_str(&args[2]).unwrap();
        assert_eq!(
            parsed["model_reasoning_effort"].as_str(),
            quoted.effort.as_deref()
        );
        let bare = AgentSpec {
            cli: AgentCli::Claude,
            model: None,
            effort: None,
        };
        assert_eq!(
            launch(&config, &bare, Permissions::Auto, "p".into(), None),
            ["--permission-mode", "auto", "--", "p"]
        );
        // The mode follows the configured arguments, which are only for extras.
        let config = TasksConfig {
            codex_args: vec!["--search".into()],
            ..TasksConfig::default()
        };
        let mode = |cli, permissions| {
            let agent = AgentSpec {
                cli,
                model: None,
                effort: None,
            };
            let mut args = launch(&config, &agent, permissions, "p".into(), None);
            args.truncate(args.len() - 2);
            args
        };
        assert_eq!(
            mode(AgentCli::Claude, Permissions::Ask),
            ["--permission-mode", "default"]
        );
        assert_eq!(
            mode(AgentCli::Claude, Permissions::Bypass),
            ["--permission-mode", "bypassPermissions"]
        );
        assert_eq!(
            mode(AgentCli::Codex, Permissions::Ask),
            ["--search", "-a", "on-request", "-s", "read-only"]
        );
        assert_eq!(
            mode(AgentCli::Codex, Permissions::AcceptEdits),
            ["--search", "-a", "on-request", "-s", "workspace-write"]
        );
        assert_eq!(
            mode(AgentCli::Codex, Permissions::Bypass),
            ["--search", "--dangerously-bypass-approvals-and-sandbox"]
        );
        // No `--mode` selects agy's default, which it no longer starts in.
        assert_eq!(
            mode(AgentCli::Agy, Permissions::Ask),
            ["--settings", "{\"agentMode\":\"\"}"]
        );
        assert_eq!(
            mode(AgentCli::Agy, Permissions::AcceptEdits),
            ["--mode", "accept-edits"]
        );
        assert_eq!(
            mode(AgentCli::Agy, Permissions::Bypass),
            ["--dangerously-skip-permissions"]
        );
    }

    #[test]
    fn session_trust_goes_to_agy_unless_its_args_set_settings() {
        let mut config = TasksConfig::default();
        let agy = AgentSpec {
            cli: AgentCli::Agy,
            model: None,
            effort: None,
        };
        let trust = || Some("{\"trustedWorkspaces\":[\"/w\"]}".to_string());
        assert_eq!(
            launch(&config, &agy, Permissions::Auto, "p".into(), trust()),
            [
                "--settings",
                "{\"trustedWorkspaces\":[\"/w\"]}",
                "--mode",
                "auto",
                "--prompt-interactive",
                "p"
            ]
        );
        config.agy_args = vec!["--settings".into(), "/mine.json".into()];
        assert_eq!(
            launch(&config, &agy, Permissions::Auto, "p".into(), trust()),
            [
                "--settings",
                "/mine.json",
                "--mode",
                "auto",
                "--prompt-interactive",
                "p"
            ]
        );
        config.agy_args = vec!["--settings=/mine.json".into()];
        assert_eq!(
            launch(&config, &agy, Permissions::Auto, "p".into(), trust()),
            [
                "--settings=/mine.json",
                "--mode",
                "auto",
                "--prompt-interactive",
                "p"
            ]
        );
        // Ask is a setting, in the one `--settings` agy reads: with the trust,
        // or in the user's own JSON. A settings file can't take it.
        assert!(
            launch_args(&config, &agy, Permissions::Ask, "p".into(), trust(), &[])
                .unwrap_err()
                .contains("JSON object")
        );
        config.agy_args = vec![];
        let settings = |args: Vec<String>| -> serde_json::Value {
            let at = args
                .iter()
                .position(|a| a.starts_with("--settings"))
                .unwrap();
            let value = match args[at].strip_prefix("--settings=") {
                Some(value) => value.to_string(),
                None => args[at + 1].clone(),
            };
            serde_json::from_str(&value).unwrap()
        };
        assert_eq!(
            settings(launch(&config, &agy, Permissions::Ask, "p".into(), trust())),
            serde_json::json!({"trustedWorkspaces": ["/w"], "agentMode": ""})
        );
        for own in [
            vec![
                "--settings".to_string(),
                "{\"model\":\"m\",\"agentMode\":\"auto\"}".into(),
            ],
            vec!["--settings={\"model\":\"m\"}".to_string()],
        ] {
            config.agy_args = own;
            assert_eq!(
                settings(launch(&config, &agy, Permissions::Ask, "p".into(), trust())),
                serde_json::json!({"model": "m", "agentMode": ""})
            );
        }
    }

    #[test]
    fn approval_flags_in_args_are_found() {
        let found = |cli, args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            approval_flag(cli, &args).map(str::to_owned)
        };
        for (cli, args) in [
            (AgentCli::Claude, &["--permission-mode", "auto"][..]),
            (AgentCli::Claude, &["--permission-mode=plan"]),
            (AgentCli::Claude, &["--dangerously-skip-permissions"]),
            (AgentCli::Codex, &["--approve-for-me"]),
            (AgentCli::Codex, &["--yolo"]),
            (AgentCli::Codex, &["-a", "never"]),
            (AgentCli::Codex, &["-anever"]),
            (AgentCli::Codex, &["--sandbox=read-only"]),
            (AgentCli::Codex, &["-c", "approval_policy=\"never\""]),
            (AgentCli::Codex, &["--config=sandbox_mode=read-only"]),
            (AgentCli::Agy, &["--mode", "auto"]),
            (AgentCli::Agy, &["--dangerously-skip-permissions"]),
            (AgentCli::Grok, &["--permission-mode", "auto"]),
            (AgentCli::Grok, &["--yolo"]),
            (AgentCli::Grok, &["--always-approve"]),
        ] {
            assert!(found(cli, args).is_some(), "{args:?}");
        }
        for (cli, args) in [
            (AgentCli::Claude, &["--allowedTools", "Bash"][..]),
            (AgentCli::Codex, &["--search", "-c", "model_verbosity=low"]),
            (
                AgentCli::Codex,
                &["-c", "sandbox_workspace_write.network_access=true"],
            ),
            (AgentCli::Agy, &["--settings", "{}"]),
            (AgentCli::Grok, &["--no-memory", "--sandbox", "enabled"]),
        ] {
            assert_eq!(found(cli, args), None, "{args:?}");
        }
    }

    #[test]
    fn grok_takes_the_mode_model_and_effort_as_flags() {
        let config = TasksConfig {
            grok_args: vec!["--no-memory".into()],
            ..TasksConfig::default()
        };
        let grok = AgentSpec {
            cli: AgentCli::Grok,
            model: Some("grok-4.7".into()),
            effort: Some("high".into()),
        };
        assert_eq!(
            launch(&config, &grok, Permissions::AcceptEdits, "-p".into(), None),
            [
                "--no-memory",
                "--permission-mode",
                "acceptEdits",
                "--model",
                "grok-4.7",
                "--reasoning-effort",
                "high",
                "--",
                "-p"
            ]
        );
    }
}
