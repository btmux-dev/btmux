use rmcp::handler::server::tool::Extension;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ErrorData, ServerHandler};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::OodiMcpServer;
use crate::api;
use crate::automation;
use crate::pty::screen::MAX_CAPTURE_HISTORY;
use crate::tasks::{self, control, TaskAction, TaskId};
use crate::ws::control::broadcast_state;

fn parse_uuid(s: &str, field: &str) -> Result<Uuid, ErrorData> {
    Uuid::parse_str(s)
        .map_err(|_| ErrorData::invalid_params(format!("{field} is not a valid UUID: {s}"), None))
}

fn ok_json<T: Serialize>(value: T) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::success(vec![ContentBlock::json(value)?]))
}

fn ok_text(text: impl Into<String>) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::success(vec![ContentBlock::text(
        text.into(),
    )]))
}

/// A request that's well-formed but didn't succeed for a reason the caller
/// should see (not found, guard violation, ...). Per `rmcp`'s own
/// documented convention (`CallToolResult::error`'s doc comment): this is
/// rendered to the agent, unlike `Err(ErrorData)` which MCP clients render
/// opaquely. Reserve `Err(ErrorData::invalid_params(...))` for malformed
/// requests the caller could have validated itself (bad UUID, bad enum).
fn tool_error(msg: impl Into<String>) -> Result<CallToolResult, ErrorData> {
    Ok(CallToolResult::error(vec![ContentBlock::text(msg.into())]))
}

fn automation_error(error: automation::Error) -> Result<CallToolResult, ErrorData> {
    match error {
        automation::Error::Invalid(message) => Err(ErrorData::invalid_params(message, None)),
        error => tool_error(error.to_string()),
    }
}

#[derive(Deserialize, JsonSchema)]
struct CleanUpWorkspaceParams {
    /// The workspace's number.
    workspace_id: crate::workspaces::WorkspaceId,
    /// Clean up anyway, losing what a refusal would list.
    force: Option<bool>,
    /// Keep the branch, so its commits don't refuse it.
    keep_branch: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct EpicParams {
    /// The epic's number (E3 is 3).
    epic_id: crate::epics::EpicId,
}

#[derive(Deserialize, JsonSchema)]
struct CompactEpicParams {
    /// The epic's number (E3 is 3).
    epic_id: crate::epics::EpicId,
    /// The doc to compact, such as `log.md`; omitted, every included doc.
    doc: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct CloseEpicParams {
    /// The epic's number (E3 is 3).
    epic_id: crate::epics::EpicId,
    /// Cancel its unfinished tasks, drafts too, first, rather than being refused.
    cancel_tasks: Option<bool>,
    /// Clean up its planner's workspace even with uncommitted changes,
    /// unpushed commits, or programs running there.
    force: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct StartEpicPlannerParams {
    /// The epic's number (E3 is 3).
    epic_id: crate::epics::EpicId,
    /// Its primary repository (a directory or a URL), if it has none yet.
    repo: Option<String>,
    /// Let the planner start the tasks it creates; unset keeps the epic's setting.
    planner_starts: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct PromoteWorkspaceParams {
    /// The workspace's number.
    workspace_id: crate::workspaces::WorkspaceId,
    /// The task, as create_task takes it without `draft` and `dependencies`; `repo` is the workspace's, `title` defaults to the workspace's, and `base` counts only for a workspace that started as a detached checkout.
    task: tasks::TaskRequest,
}

#[derive(Deserialize, JsonSchema)]
struct GetSessionParams {
    session_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct CreateSessionParams {
    name: Option<String>,
    cwd: Option<String>,
    window_name: Option<String>,
    /// Host directories to mount at the same paths; run the session's shells
    /// sandboxed in the shared Multipass instance.
    sandbox_mounts: Option<Vec<String>>,
    /// The sandbox's shell: "bash", "zsh", or "fish".
    sandbox_shell: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct CreateWindowParams {
    session_id: String,
    name: Option<String>,
    cwd: Option<String>,
    /// A command line to run instead of the shell, started now. The pane closes when it exits, unless keep_open.
    command: Option<String>,
    /// Keep the pane, with its output, after its program exits. Default false.
    keep_open: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct CreateWorktreeParams {
    /// A pane in the repo; the window opens in its session.
    pane_id: String,
    /// An existing local or remote branch, or a new one from the pane's HEAD.
    branch: String,
    /// Make the new window active. Default true.
    select: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct RemoveWorktreeParams {
    /// A pane in the worktree.
    pane_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct TaskRefParams {
    /// The task's number.
    task_id: TaskId,
}

#[derive(Deserialize, JsonSchema)]
struct TaskProfileRefParams {
    /// The profile's name.
    name: String,
}

#[derive(Deserialize, JsonSchema)]
struct WaitForTaskParams {
    /// The task's number.
    task_id: TaskId,
    /// Default attention, ready, and finished.
    states: Option<Vec<control::TaskState>>,
    /// Default 600000 (10 minutes), at most 3600000.
    timeout_ms: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum TaskActionName {
    /// Stop its agents, keeping the worktree, branch, and pull request; with `keep_workspace`, hand its workspace back as a standalone one.
    Cancel,
    /// Try again after an error.
    Retry,
    /// Start the current step again with a new agent.
    RestartStep,
    /// End the current step without its agent's report.
    MarkDone,
    /// Remind the current step's agent to report.
    Nudge,
    /// Dismiss the notice that the agent stopped without reporting or on an error, until it works again.
    Dismiss,
    /// Have the implementer fix the pull request's failed checks.
    FixChecks,
    /// Have the implementer resolve the pull request's conflicts with its base.
    ResolveConflicts,
    /// Ask GitHub to merge the pull request.
    Merge,
    /// Set `merge`: auto merges once checks pass; manual leaves it to the user, taking back a merge oodi asked for.
    SetMerge,
    /// Add `stages` after the task's review stages; a task ready to merge goes back to review.
    AddStages,
    /// Remove the review stage at `stage_index`, which mustn't have started.
    RemoveStage,
    /// Remove the worktree, discarding changes in it, and its window.
    CleanUp,
    /// Remove a finished task or a draft from the list.
    Delete,
    /// Replace a draft's request with `request`, which takes create_task's fields.
    UpdateDraft,
    /// Start a draft. Start one only when the user asked for it. Refused while its epic is closed. With dependencies not yet merged, it waits, blocked.
    Start,
    /// Replace a draft's or blocked task's dependencies with `dependencies`.
    SetDependencies,
    /// Turn a blocked task back into a draft.
    BackToDraft,
    /// Save a new draft with a finished task's settings as it ran; returns it.
    Duplicate,
    /// Move the task into the epic `epic_id`, or out of its epic without it; its next step's prompt follows.
    SetEpic,
}

#[derive(Deserialize, JsonSchema)]
struct TaskActionParams {
    /// The task's number.
    task_id: TaskId,
    action: TaskActionName,
    /// For mark_done: stands in for the agent's summary.
    summary: Option<String>,
    /// For clean_up: also delete the local branch, and the remote branch if merged. Default false.
    delete_branch: Option<bool>,
    /// For cancel: keep its workspace (worktree, branch, and window) as a standalone one, which the user cleans up, rather than the task. Default false.
    keep_workspace: Option<bool>,
    /// For add_stages: the review stages to add, as in create_task.
    stages: Option<Vec<tasks::ReviewStage>>,
    /// For remove_stage: the stage's index from 0, as steps' `stage` gives it.
    stage_index: Option<usize>,
    /// For remove_stage: the stage list the caller selected from, if available.
    expected_stages: Option<Vec<tasks::ReviewStage>>,
    /// For update_draft or start: the draft's new request, as in create_task without `draft` and `dependencies`.
    request: Option<tasks::TaskRequest>,
    /// For set_merge: auto or manual.
    merge: Option<tasks::MergeMode>,
    /// For set_dependencies: every task to wait for, as in create_task; empty for none.
    dependencies: Option<Vec<tasks::Dependency>>,
    /// For set_epic: the epic to join (E3 is 3); omit it to leave the task's epic.
    epic_id: Option<crate::epics::EpicId>,
}

#[derive(Deserialize, JsonSchema)]
struct SplitPaneParams {
    session_id: String,
    pane_id: String,
    /// One of: left, right, up, down.
    direction: String,
    /// A command line to run instead of the shell, started now. The pane closes when it exits, unless keep_open.
    command: Option<String>,
    /// Keep the pane, with its output, after its program exits. Default false.
    keep_open: Option<bool>,
}

#[derive(Deserialize, JsonSchema)]
struct WaitForExitParams {
    pane_id: String,
    /// Default 600000 (10 minutes), at most 3600000.
    timeout_ms: Option<u64>,
}

/// A command line for the pane's shell.
fn shell_launch(
    command: Option<String>,
    keep_open: Option<bool>,
) -> Result<crate::pane_exit::Launch, ErrorData> {
    let command = command.map(crate::popup::PopupCommand::Shell);
    crate::pane_exit::launch_of(command, None, keep_open.unwrap_or(false))
        .map_err(|e| ErrorData::invalid_params(e, None))
}

#[derive(Deserialize, JsonSchema)]
struct PaneRefParams {
    session_id: String,
    pane_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct SessionRefParams {
    session_id: String,
}

#[derive(Deserialize, JsonSchema)]
struct SendKeysParams {
    pane_id: String,
    /// Sent verbatim, before `keys`. No implicit Enter.
    text: Option<String>,
    /// tmux-style key names sent after `text`, e.g. ["Enter"], ["C-c"], ["Escape"], ["Up"], ["M-x"], ["F5"].
    keys: Option<Vec<String>>,
}

#[derive(Deserialize, JsonSchema)]
struct ReadPaneOutputParams {
    pane_id: String,
    /// Include scrollback above the screen. Default false (screen only).
    scrollback: Option<bool>,
    /// Return only the last N lines.
    lines: Option<usize>,
}

#[derive(Deserialize, JsonSchema)]
struct WaitForAgentParams {
    pane_id: String,
    /// Agent states to wait for: idle, working, waiting, blocked, done, unknown. Default ["idle", "done", "blocked"].
    states: Option<Vec<String>>,
    /// Default 600000 (10 minutes), at most 3600000.
    timeout_ms: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct SendPromptParams {
    pane_id: String,
    /// Prompt text; may span lines. Submitted with Enter.
    prompt: String,
    /// Wait for the agent to finish its turn. Default true.
    wait: Option<bool>,
    /// Default 600000 (10 minutes), at most 3600000.
    timeout_ms: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct ReadChatParams {
    pane_id: String,
    /// Only events after this seq (a previous read's last_seq).
    since: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct RunCommandParams {
    pane_id: String,
    command: String,
    /// Milliseconds of no new output before the command is considered settled. Default 400.
    idle_ms: Option<u64>,
    /// Overall cap in milliseconds regardless of idle state. Default 15000.
    timeout_ms: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct EditorDiagnosticsParams {
    /// Only files under this absolute path (a file or directory).
    path: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct OpenInEditorParams {
    pane_id: String,
    /// Absolute path of the file.
    path: String,
    /// 1-based line to put the cursor on.
    line: Option<u32>,
}

#[tool_router(vis = "pub(crate)")]
impl OodiMcpServer {
    #[tool(
        description = "List the files open in oodi's native editor (in any pane or browser tab), with whether each has unsaved changes or changed on disk, its language, and its language servers' state."
    )]
    async fn editor_buffers(&self) -> Result<CallToolResult, ErrorData> {
        ok_json(crate::native_editor::buffers())
    }

    #[tool(
        description = "Diagnostics (errors, warnings) the native editor's language servers report for its open files, optionally only under `path`. Lines and columns are 1-based. Only open files are checked; open one with open_in_editor first."
    )]
    async fn editor_diagnostics(
        &self,
        Parameters(EditorDiagnosticsParams { path }): Parameters<EditorDiagnosticsParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let under = path.map(std::path::PathBuf::from);
        ok_json(crate::native_editor::hub().diagnostics(under.as_deref()))
    }

    #[tool(
        description = "Open a file in the native editor over a pane (every browser tab shows it), with the cursor on `line`, and start its language servers."
    )]
    async fn open_in_editor(
        &self,
        Parameters(OpenInEditorParams {
            pane_id,
            path,
            line,
        }): Parameters<OpenInEditorParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        if !std::path::Path::new(&path).is_absolute() {
            return Err(ErrorData::invalid_params("path must be absolute", None));
        }
        if let Err(error) = crate::native_editor::load(&path).await {
            return tool_error(error);
        }
        let op = crate::session::EditorViewOp::Open { path, line };
        match crate::native_editor::view(&self.state, pane_id, op).await {
            Ok(()) => ok_json(serde_json::json!({ "opened": true })),
            Err(error) => tool_error(error),
        }
    }

    #[tool(
        description = "List all sessions: id, name, runtime, and owner (set on system sessions oodi keeps for an epic, which can't be renamed)."
    )]
    async fn list_sessions(&self) -> Result<CallToolResult, ErrorData> {
        let mgr = self.state.read().await;
        ok_json(mgr.session_summaries())
    }

    #[tool(description = "Get full detail (windows, panes, layout) for one session.")]
    async fn get_session(
        &self,
        Parameters(GetSessionParams { session_id }): Parameters<GetSessionParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let session_id = parse_uuid(&session_id, "session_id")?;
        let mgr = self.state.read().await;
        match mgr.snapshot_by_id(session_id) {
            Some(snapshot) => ok_json(snapshot),
            None => tool_error(format!("session {session_id} not found")),
        }
    }

    #[tool(
        description = "Create a new session, optionally with a name, starting cwd, and initial window name. With sandbox_mounts, its shells run in the shared Multipass instance, which sees only those host directories (at the same paths); the first pane sets the instance up."
    )]
    async fn create_session(
        &self,
        Parameters(CreateSessionParams {
            name,
            cwd,
            window_name,
            sandbox_mounts,
            sandbox_shell,
        }): Parameters<CreateSessionParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let cwd = cwd.map(std::path::PathBuf::from);
        let runtime = match sandbox_mounts {
            None => crate::session::Runtime::Local,
            Some(mounts) => {
                let shell = match sandbox_shell.as_deref() {
                    None => self.state.read().await.config().multipass_shell,
                    Some(shell) => match crate::multipass::GuestShell::of(shell) {
                        Some(shell) => shell,
                        None => return tool_error(format!("unknown sandbox shell {shell:?}")),
                    },
                };
                crate::session::Runtime::Multipass { mounts, shell }
            }
        };
        // Validation reads the filesystem, so not under the lock.
        let runtime = match runtime.validated().await {
            Ok(runtime) => runtime,
            Err(error) => return tool_error(error),
        };
        let mut mgr = self.state.write().await;
        let id = mgr.create_session_in(name, cwd, window_name, runtime).await;
        let session = mgr.sessions.iter().find(|s| s.id == id).unwrap();
        let name = session.name.clone();
        let pane_id = session.windows[0].panes[0].id;
        broadcast_state(&mgr);
        ok_json(serde_json::json!({"id": id, "name": name, "pane_id": pane_id}))
    }

    #[tool(
        description = "Create a new window in a session, optionally with a name and starting cwd. With command, the pane runs it instead of the shell, starting at once; use wait_for_exit for its exit status."
    )]
    async fn create_window(
        &self,
        Parameters(CreateWindowParams {
            session_id,
            name,
            cwd,
            command,
            keep_open,
        }): Parameters<CreateWindowParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let session_id = parse_uuid(&session_id, "session_id")?;
        let launch = shell_launch(command, keep_open)?;
        let cwd = cwd.map(std::path::PathBuf::from);
        let mut mgr = self.state.write().await;
        let pane_id = match mgr
            .create_window_with(session_id, name, cwd, true, launch)
            .await
        {
            Ok(Some(pane_id)) => pane_id,
            Ok(None) => return tool_error(format!("session {session_id} not found")),
            Err(error) => return automation_error(error),
        };
        broadcast_state(&mgr);
        ok_json(serde_json::json!({"session_id": session_id, "pane_id": pane_id}))
    }

    #[tool(
        description = "Create a git worktree for a branch beside the repo's main worktree (the `worktree-path` setting) and open a window there in the pane's session. Returns the new pane's ID and the worktree path."
    )]
    async fn create_worktree(
        &self,
        Parameters(CreateWorktreeParams {
            pane_id,
            branch,
            select,
        }): Parameters<CreateWorktreeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        match crate::worktree::create(&self.state, pane_id, &branch, select.unwrap_or(true)).await {
            Ok(created) => ok_json(created),
            Err(error) => automation_error(error),
        }
    }

    #[tool(
        description = "Remove the linked git worktree a pane is in and close every pane in it. Refuses the main worktree, uncommitted changes, a locked worktree, and panes running a program. The branch is kept."
    )]
    async fn remove_worktree(
        &self,
        Parameters(RemoveWorktreeParams { pane_id }): Parameters<RemoveWorktreeParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        match crate::worktree::remove(&self.state, pane_id).await {
            Ok(removed) => ok_json(removed),
            Err(error) => automation_error(error),
        }
    }

    #[tool(
        description = "Split a pane, returning the new pane's ID. direction is where the new pane goes: left, right, up, or down. With command, the new pane runs it instead of the shell, starting at once; use wait_for_exit for its exit status."
    )]
    async fn split_pane(
        &self,
        Parameters(SplitPaneParams {
            session_id,
            pane_id,
            direction,
            command,
            keep_open,
        }): Parameters<SplitPaneParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let launch = shell_launch(command, keep_open)?;
        if !["left", "right", "up", "down"].contains(&direction.as_str()) {
            return Err(ErrorData::invalid_params(
                format!("direction must be one of left/right/up/down, got '{direction}'"),
                None,
            ));
        }
        let session_id = parse_uuid(&session_id, "session_id")?;
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        let mut mgr = self.state.write().await;
        match api::pane_in_active_window(&mgr, session_id, pane_id) {
            None => return tool_error(format!("session {session_id} not found")),
            Some(false) => {
                return tool_error(format!(
                    "pane {pane_id} is not in session {session_id}'s active window"
                ))
            }
            Some(true) => {}
        }
        let pane_id = match mgr
            .split_pane_with(pane_id, &direction, None, true, launch)
            .await
        {
            Ok(Some(pane_id)) => pane_id,
            Ok(None) => return tool_error(format!("pane {pane_id} not found")),
            Err(error) => return automation_error(error),
        };
        broadcast_state(&mgr);
        ok_json(serde_json::json!({"pane_id": pane_id}))
    }

    #[tool(
        description = "Wait until a pane's program (its command, or its shell) exits, and return its exit status: 128 + N if signal N ended it, null if the pane closed before it reported one. timed_out=true means it was still running. A kept pane reports once its output ended, so read_pane_output after it sees all of it. Works for a kept pane, and for one that closed in the last 5 minutes (at most the last 256 closed)."
    )]
    async fn wait_for_exit(
        &self,
        Parameters(WaitForExitParams {
            pane_id,
            timeout_ms,
        }): Parameters<WaitForExitParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        match crate::pane_exit::wait(&self.state, pane_id, automation::wait_duration(timeout_ms))
            .await
        {
            Ok(exit) => ok_json(exit),
            Err(automation::Error::PaneNotFound(_)) => {
                tool_error(format!("no pane {pane_id}, or it closed too long ago"))
            }
            Err(error) => automation_error(error),
        }
    }

    #[tool(description = "Kill a pane.")]
    async fn kill_pane(
        &self,
        Parameters(PaneRefParams {
            session_id,
            pane_id,
        }): Parameters<PaneRefParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let session_id = parse_uuid(&session_id, "session_id")?;
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        let mut mgr = self.state.write().await;
        match api::pane_in_active_window(&mgr, session_id, pane_id) {
            None => return tool_error(format!("session {session_id} not found")),
            Some(false) => {
                return tool_error(format!(
                    "pane {pane_id} is not in session {session_id}'s active window"
                ))
            }
            Some(true) => {}
        }
        mgr.kill_pane(session_id, pane_id);
        broadcast_state(&mgr);
        ok_text("ok")
    }

    #[tool(
        description = "Close the active window of a session. Fails if it's the session's last window."
    )]
    async fn close_window(
        &self,
        Parameters(SessionRefParams { session_id }): Parameters<SessionRefParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let session_id = parse_uuid(&session_id, "session_id")?;
        let mut mgr = self.state.write().await;
        let Some(session) = mgr.sessions.iter().find(|s| s.id == session_id) else {
            return tool_error(format!("session {session_id} not found"));
        };
        if session.windows.len() <= 1 {
            return tool_error("cannot close the last window in a session");
        }
        mgr.close_window(session_id);
        broadcast_state(&mgr);
        ok_text("ok")
    }

    #[tool(description = "Kill a session. Fails if it's the last remaining session.")]
    async fn kill_session(
        &self,
        Parameters(SessionRefParams { session_id }): Parameters<SessionRefParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let session_id = parse_uuid(&session_id, "session_id")?;
        let mut mgr = self.state.write().await;
        if !api::session_exists(&mgr, session_id) {
            return tool_error(format!("session {session_id} not found"));
        }
        if mgr.sessions.len() <= 1 {
            return tool_error("cannot kill the last remaining session");
        }
        mgr.kill_session(session_id);
        broadcast_state(&mgr);
        ok_text("ok")
    }

    #[tool(
        description = "Type into a pane: `text` verbatim (no implicit Enter), then tmux-style `keys` such as [\"Enter\"] or [\"C-c\"]. For agent prompts use send_prompt; for shell commands use run_command."
    )]
    async fn send_keys(
        &self,
        Parameters(SendKeysParams {
            pane_id,
            text,
            keys,
        }): Parameters<SendKeysParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        match automation::send_keys(
            &self.state,
            pane_id,
            &text.unwrap_or_default(),
            &keys.unwrap_or_default(),
            None,
        )
        .await
        {
            Ok(newly_spawned) => ok_json(serde_json::json!({"newly_spawned": newly_spawned})),
            Err(error) => automation_error(error),
        }
    }

    #[tool(
        description = "Read a pane as rendered text, like `tmux capture-pane -pJ`: the visible screen, or with scrollback=true the retained history above it too. Wrapped lines are joined; no ANSI escapes."
    )]
    async fn read_pane_output(
        &self,
        Parameters(ReadPaneOutputParams {
            pane_id,
            scrollback,
            lines,
        }): Parameters<ReadPaneOutputParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        let history = if scrollback.unwrap_or(false) {
            MAX_CAPTURE_HISTORY
        } else {
            0
        };
        match automation::capture_pane(&self.state, pane_id, history, lines).await {
            Ok(text) => ok_text(text),
            Err(error) => automation_error(error),
        }
    }

    #[tool(
        description = "List panes running a coding agent (Claude Code, Codex, Gemini CLI, ...) across all sessions, with each agent's state: working, waiting (its turn ended, but background shells or monitors will resume it), blocked (waiting for approval or input), done (finished a turn nobody has looked at yet), idle, or unknown."
    )]
    async fn list_agents(&self) -> Result<CallToolResult, ErrorData> {
        ok_json(self.state.read().await.agent_panes())
    }

    #[tool(
        description = "Wait until a pane's agent reaches one of `states` (default idle, done, or blocked) or exits; status is null once it has exited. A pane with no agent yet is waited on, so this can follow launching one. Returns immediately if the agent is already in such a state; to wait for a reply to a new prompt, use send_prompt."
    )]
    async fn wait_for_agent(
        &self,
        Parameters(WaitForAgentParams {
            pane_id,
            states,
            timeout_ms,
        }): Parameters<WaitForAgentParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        let states = match states {
            Some(names) => {
                automation::parse_states(&names).map_err(|e| ErrorData::invalid_params(e, None))?
            }
            None => automation::SETTLED.to_vec(),
        };
        match automation::wait_for_agent(
            &self.state,
            pane_id,
            &states,
            automation::wait_duration(timeout_ms),
        )
        .await
        {
            Ok(outcome) => ok_json(outcome),
            Err(error) => automation_error(error),
        }
    }

    #[tool(
        description = "Submit a prompt to the agent in a pane: pastes it, then presses Enter. By default waits until the agent starts and then settles (idle, done, blocked, or waiting on background work) and returns its status and rendered screen; started=false means no turn was seen starting. With wait=false, returns {submitted: true} once Enter is sent. Refuses while the agent is blocked or a dialog is on screen, since typing would answer it; while its state is unknown or detection has stalled; and, when waiting, while it is working or waiting on background work, since the turn that ends would not be this one. A dialog seen just before the Enter leaves the prompt pasted but not submitted."
    )]
    async fn send_prompt(
        &self,
        Parameters(SendPromptParams {
            pane_id,
            prompt,
            wait,
            timeout_ms,
        }): Parameters<SendPromptParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        match automation::send_prompt(
            &self.state,
            pane_id,
            &prompt,
            wait.unwrap_or(true),
            automation::wait_duration(timeout_ms),
        )
        .await
        {
            Ok(Some(outcome)) => ok_json(outcome),
            Ok(None) => ok_json(serde_json::json!({"submitted": true})),
            Err(error) => automation_error(error),
        }
    }

    #[tool(
        description = "Start a chat: Claude Code, Codex, Antigravity CLI, or Grok Build (agent claude, codex, agy, or grok) run headless in a new pane, splitting pane_id or as a window in session_id (or, with window, in pane_id's session), shown in the browser as a chat. Returns its pane_id and chat_id. Send it messages with send_prompt, which waits for the reply as for any agent, and read it with read_chat."
    )]
    async fn create_chat(
        &self,
        Parameters(chat): Parameters<crate::chat::api::NewChat>,
    ) -> Result<CallToolResult, ErrorData> {
        match crate::chat::api::create(&self.state, chat).await {
            Ok(created) => ok_json(created),
            Err(error) => automation_error(error),
        }
    }

    #[tool(
        description = "Read a pane's chat (a pane running an agent as a chat): whether its agent runs (live), its state (running, pending permission requests and questions, how the last turn ended), and its events after `since` (messages, thinking, tool calls with their output, plans, requests, turn ends), at most the newest 500. Pass the returned last_seq as `since` to read only what came after."
    )]
    async fn read_chat(
        &self,
        Parameters(ReadChatParams { pane_id, since }): Parameters<ReadChatParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        match crate::chat::api::read(&self.state, pane_id, since).await {
            Ok(chat) => ok_json(chat),
            Err(error) => automation_error(error),
        }
    }

    #[tool(
        description = "Queue a task for agents to carry out: an optional planner plans it, an implementer agent works on it in a new worktree and window, review stages check it in order, and it ends in a pull request. With `profile`, the task takes a saved profile's settings (see list_task_profiles). You can supply repo and base to override the profile, or fallback_repo for profiles without a repository. With `draft: true`, it's saved without starting, for the user to review, amend, and start (task_action update_draft and start); prefer a draft unless the user clearly asked for the task to start. With `dependencies`, a started task stays blocked until those tasks are merged; each link's on_cancel says whether a cancellation of that task cancels this one too (cancel, default) or lets it start anyway (unblock). Returns the task, whose id the other task tools take. Follow a started task with wait_for_task. Refused from the panes of an unfinished task, except for drafts: a task's agents can't start tasks."
    )]
    async fn create_task(
        &self,
        Extension(request): Extension<axum::http::request::Parts>,
        Parameters(task): Parameters<control::NewTask>,
    ) -> Result<CallToolResult, ErrorData> {
        let peer = request
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let caller = control::TaskCaller::from_request(&request.headers, peer);
        match control::create(
            &self.state,
            caller,
            task.request,
            &task.dependencies,
            task.draft,
            task.epic,
        )
        .await
        {
            Ok(task) => ok_json(task),
            Err(error) => tool_error(error.message()),
        }
    }

    #[tool(
        description = "List task profiles: saved task settings (repository, base branch, planner, implementer, review stages, questions, merging) that create_task's `profile` takes by name."
    )]
    async fn list_task_profiles(&self) -> Result<CallToolResult, ErrorData> {
        ok_json(self.state.read().await.tasks.profiles.list())
    }

    #[tool(
        description = "Save a task profile, replacing one of the same name. Fields are as in create_task, without title and body; repo and base are optional. Save or replace profiles only when the user asked for it."
    )]
    async fn save_task_profile(
        &self,
        Parameters(profile): Parameters<tasks::profiles::TaskProfile>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.state.read().await.tasks.profiles.save(&profile) {
            Ok(profile) => ok_json(profile),
            Err(error) => tool_error(error.to_string()),
        }
    }

    #[tool(description = "Delete a task profile. Delete only when the user asked for it.")]
    async fn delete_task_profile(
        &self,
        Parameters(TaskProfileRefParams { name }): Parameters<TaskProfileRefParams>,
    ) -> Result<CallToolResult, ErrorData> {
        match self.state.read().await.tasks.profiles.delete(&name) {
            Ok(()) => ok_text("ok"),
            Err(error) => tool_error(error.to_string()),
        }
    }

    #[tool(
        description = "List tasks, without descriptions and step reports. state is draft (saved, not started), blocked (started, waiting for its dependencies to be merged), running, attention (waiting for the user; attention says why), ready (waiting for a merge or cleanup), or finished (done or canceled)."
    )]
    async fn list_tasks(&self) -> Result<CallToolResult, ErrorData> {
        let tasks = self.state.read().await.tasks.list_placed();
        ok_json(
            tasks
                .iter()
                .map(control::TaskSummary::from)
                .collect::<Vec<_>>(),
        )
    }

    #[tool(
        description = "Get a task with its description, steps, and the agents' reports. Times are Unix seconds."
    )]
    async fn get_task(
        &self,
        Parameters(TaskRefParams { task_id }): Parameters<TaskRefParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let task = crate::tasks::control::TaskDetail::of(&self.state.read().await.tasks, task_id);
        match task {
            Some(task) => ok_json(task),
            None => tool_error(format!("no task {task_id}")),
        }
    }

    #[tool(
        description = "Wait until a task is in one of `states` and return it, at once if it already is or is a draft, which waits for the user to start it. timed_out=true means it wasn't yet."
    )]
    async fn wait_for_task(
        &self,
        Parameters(WaitForTaskParams {
            task_id,
            states,
            timeout_ms,
        }): Parameters<WaitForTaskParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let states = states.unwrap_or_else(|| control::SETTLED.to_vec());
        if states.is_empty() {
            return Err(ErrorData::invalid_params("no task states given", None));
        }
        let timeout = automation::wait_duration(timeout_ms);
        match control::wait(&self.state, task_id, &states, timeout).await {
            Some(outcome) => ok_json(outcome),
            None => tool_error(format!("no task {task_id}")),
        }
    }

    #[tool(
        description = "Cancel, retry, merge, or clean up a task, switch it between automatic and manual merging, add or remove review stages, act on its current step, amend or start a draft, change the tasks a draft or blocked task waits for, move a blocked task back to a draft, or duplicate a finished task as a new draft. merge only asks the forge, which may queue it; wait_for_task tells when the task is finished. Merge, set_merge to auto, clean up, delete, or start only when the user asked for it."
    )]
    async fn task_action(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(TaskActionParams {
            task_id,
            action,
            summary,
            delete_branch,
            keep_workspace,
            stages,
            stage_index,
            expected_stages,
            request: draft,
            merge,
            dependencies,
            epic_id,
        }): Parameters<TaskActionParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let action = match action {
            TaskActionName::Cancel => TaskAction::Cancel {
                keep_workspace: keep_workspace.unwrap_or(false),
            },
            TaskActionName::Retry => TaskAction::Retry,
            TaskActionName::RestartStep => TaskAction::RestartStep,
            TaskActionName::MarkDone => TaskAction::MarkDone { summary },
            TaskActionName::Nudge => TaskAction::Nudge,
            TaskActionName::Dismiss => TaskAction::Dismiss,
            TaskActionName::FixChecks => TaskAction::FixChecks,
            TaskActionName::ResolveConflicts => TaskAction::ResolveConflicts,
            TaskActionName::Merge => TaskAction::Merge,
            TaskActionName::SetMerge => TaskAction::SetMerge {
                merge: merge
                    .ok_or_else(|| ErrorData::invalid_params("set_merge needs merge", None))?,
            },
            TaskActionName::AddStages => TaskAction::AddStages {
                stages: stages
                    .ok_or_else(|| ErrorData::invalid_params("add_stages needs stages", None))?,
            },
            TaskActionName::RemoveStage => TaskAction::RemoveStage {
                index: stage_index.ok_or_else(|| {
                    ErrorData::invalid_params("remove_stage needs stage_index", None)
                })?,
                expected_stages,
            },
            TaskActionName::CleanUp => TaskAction::CleanUp {
                keep_branch: !delete_branch.unwrap_or(false),
            },
            TaskActionName::Delete => TaskAction::Delete,
            TaskActionName::UpdateDraft => TaskAction::UpdateDraft {
                request: Box::new(draft.ok_or_else(|| {
                    ErrorData::invalid_params("update_draft needs request", None)
                })?),
                epic: None,
            },
            TaskActionName::Start => TaskAction::Start {
                request: draft.map(Box::new),
                epic: None,
            },
            TaskActionName::SetDependencies => TaskAction::SetDependencies {
                dependencies: dependencies.ok_or_else(|| {
                    ErrorData::invalid_params("set_dependencies needs dependencies", None)
                })?,
            },
            TaskActionName::BackToDraft => TaskAction::BackToDraft,
            TaskActionName::Duplicate => TaskAction::Duplicate,
            TaskActionName::SetEpic => TaskAction::SetEpic { epic: epic_id },
        };
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let caller = control::TaskCaller::from_request(&parts.headers, peer);
        match control::act(&self.state, caller, task_id, action).await {
            Ok(None) => ok_text("ok"),
            Ok(Some(created)) => ok_json(created),
            Err(error) => tool_error(error),
        }
    }

    #[tool(
        description = "Create a workspace: an isolated Git worktree on a new branch (ws-N by default, or `branch`), an existing local branch (which cleanup never deletes), origin's branch (through a local tracking branch cleanup deletes, keeping origin's), or a detached checkout of `ref`, with a window in the repository's session and, unless interface is none, an agent started with `prompt` as written. Unlike a task, its agent isn't told to report or open a pull request: use it to investigate, explore, or reproduce. Setup runs after the reply; list_workspaces shows its phase. Refused from the panes of an unfinished task. Create one only when the user asked for it."
    )]
    async fn create_workspace(
        &self,
        Extension(request): Extension<axum::http::request::Parts>,
        Parameters(new): Parameters<crate::workspaces::control::NewWorkspace>,
    ) -> Result<CallToolResult, ErrorData> {
        let peer = request
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let caller = control::TaskCaller::from_request(&request.headers, peer);
        match crate::workspaces::control::create(&self.state, caller, new).await {
            Ok(ws) => ok_json(ws),
            Err(error) => tool_error(error.message()),
        }
    }

    #[tool(
        description = "List workspaces: standalone ones and tasks' (owner is the task's id), cleaned-up ones included until deleted. phase is setup, active, error, or cleaned_up; git is the last check of uncommitted files (changed), commits since it started (ahead), commits on no remote (unpushed), and whether its branch was merged; stale means merged and clean long enough to clean up safely."
    )]
    async fn list_workspaces(&self) -> Result<CallToolResult, ErrorData> {
        let mgr = self.state.read().await;
        let list: Vec<_> = mgr
            .workspaces
            .list()
            .into_iter()
            .map(|ws| crate::workspaces::control::WorkspaceSummary::of(&mgr, ws))
            .collect();
        ok_json(list)
    }

    #[tool(
        description = "Create an epic: a group of tasks toward one outcome, sharing a folder of Markdown docs in oodi's state (a Git repository) that every prompt of its tasks' agents quotes. The body becomes the folder's index.md. Tasks join it with create_task's `epic`. With `planner`, an agent in a workspace in `repo` splits the goal into draft tasks (started by it only with `planner_starts`); `from_workspace` makes a standalone workspace's agent the planner instead. Returns the epic, with its folder (`dir`). Create one only when the user asked for it."
    )]
    async fn create_epic(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(new): Parameters<crate::epics::control::NewEpic>,
    ) -> Result<CallToolResult, ErrorData> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let caller = control::TaskCaller::from_request(&parts.headers, peer);
        match crate::epics::control::create(&self.state, caller, new).await {
            Ok(epic) => ok_json(epic),
            Err(error) => tool_error(error),
        }
    }

    #[tool(
        description = "List epics with their status (open while a task is unfinished, idle once all finished, closed), their tasks counted by phase (progress), their tasks' ids, and their docs with estimated token counts (tokens sums the included ones, which every prompt quotes)."
    )]
    async fn list_epics(&self) -> Result<CallToolResult, ErrorData> {
        ok_json(crate::epics::control::list(&self.state).await)
    }

    #[tool(
        description = "Show an epic with its tasks (as list_tasks gives them), its docs folder (dir), and its docs in the order prompts quote them."
    )]
    async fn show_epic(
        &self,
        Parameters(EpicParams { epic_id }): Parameters<EpicParams>,
    ) -> Result<CallToolResult, ErrorData> {
        match crate::epics::control::detail(&self.state, epic_id).await {
            Some(epic) => ok_json(epic),
            None => tool_error(format!("No epic E{epic_id}")),
        }
    }

    #[tool(
        description = "The context an epic's tasks' agents get in their prompts, as a new agent gets it now: the included docs in full in link order, the by-reference docs by path and first line, and its tasks; with the estimated tokens of the included docs and the folder's commit."
    )]
    async fn epic_context(
        &self,
        Parameters(EpicParams { epic_id }): Parameters<EpicParams>,
    ) -> Result<CallToolResult, ErrorData> {
        match crate::epics::control::context(&self.state, epic_id).await {
            Ok(context) => ok_json(context),
            Err(error) => tool_error(error),
        }
    }

    #[tool(
        description = "Start compacting an epic's docs: an agent rewrites one doc, or every included doc, shorter (keeping decisions, interfaces, and open questions; log.md becomes one summary entry), in a worktree of its folder, as a chat in a window of the epic's system session (named \"Epic #N\"). Nothing changes until the user reviews the diff on the epic's page and accepts it. One compaction at a time. Compact only when the user asked for it, or when they agreed the context is too large."
    )]
    async fn compact_epic(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(CompactEpicParams { epic_id, doc }): Parameters<CompactEpicParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let caller = control::TaskCaller::from_request(&parts.headers, peer);
        let action = crate::epics::control::EpicAction::Compact { doc };
        match crate::epics::control::act(&self.state, caller, epic_id, action).await {
            Ok(Some(epic)) => ok_json(epic),
            Ok(None) => ok_text("compacting"),
            Err(error) => tool_error(error),
        }
    }

    #[tool(
        description = "Close an epic once its goal is met, keeping its docs. Refused while a started task is unfinished (blocked, running, or ready), unless cancel_tasks cancels them, drafts too, first; otherwise drafts stay drafts and can't start until the epic is reopened. Its planner's workspace is cleaned up, which is refused while it has uncommitted changes, unpushed commits, or programs running but the planner, unless force. Close only when the user asked for it, or as the epic's planner once its goal is met."
    )]
    async fn close_epic(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(CloseEpicParams {
            epic_id,
            cancel_tasks,
            force,
        }): Parameters<CloseEpicParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let caller = control::TaskCaller::from_request(&parts.headers, peer);
        let action = crate::epics::control::EpicAction::Close {
            cancel_tasks: cancel_tasks.unwrap_or(false),
            force: force.unwrap_or(false),
        };
        match crate::epics::control::act(&self.state, caller, epic_id, action).await {
            Ok(Some(epic)) => ok_json(epic),
            Ok(None) => ok_text("closed"),
            Err(error) => tool_error(error),
        }
    }

    #[tool(
        description = "Start an open epic's planner: an agent in a workspace in its primary repository that splits the goal into draft tasks (started by it only with planner_starts), keeps the docs current, and hears when tasks finish. With a planner's workspace already there, starts a new agent in it if none runs. Refused from the panes of tasks' agents and planners. Start one only when the user asked for it."
    )]
    async fn start_epic_planner(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(StartEpicPlannerParams {
            epic_id,
            repo,
            planner_starts,
        }): Parameters<StartEpicPlannerParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let caller = control::TaskCaller::from_request(&parts.headers, peer);
        let action = crate::epics::control::EpicAction::StartPlanner {
            repo,
            planner_starts,
        };
        match crate::epics::control::act(&self.state, caller, epic_id, action).await {
            Ok(Some(epic)) => ok_json(epic),
            Ok(None) => ok_text("started"),
            Err(error) => tool_error(error),
        }
    }

    #[tool(
        description = "Clean up a standalone workspace: stop its agents, close its panes, and remove its worktree, window, and branch (only one oodi created). Refused, listing what would be lost, while it has uncommitted changes, commits no other branch, tag, or remote branch has on the branch it deletes (none with keep_branch) or on a detached HEAD, programs running in its panes, or Git can't tell; force cleans up anyway. Clean up only when the user asked for it, and force only when they accepted the loss."
    )]
    async fn clean_up_workspace(
        &self,
        Parameters(CleanUpWorkspaceParams {
            workspace_id,
            force,
            keep_branch,
        }): Parameters<CleanUpWorkspaceParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let action = crate::workspaces::control::WorkspaceAction::CleanUp {
            force: force.unwrap_or(false),
            keep_branch: keep_branch.unwrap_or(false),
        };
        match crate::workspaces::control::act(&self.state, workspace_id, action, Default::default())
            .await
        {
            Ok(_) => ok_text("cleaned up"),
            Err(crate::workspaces::control::ActError::Refused(refusal))
                if !refusal.reasons.is_empty() =>
            {
                Ok(CallToolResult::error(vec![ContentBlock::json(refusal)?]))
            }
            Err(error) => tool_error(error.message()),
        }
    }

    #[tool(
        description = "Promote a standalone workspace to a task, which then owns it: the task skips setup and works on the workspace's branch from its base, its first step goes to the workspace's agent if that is an idle Claude Code or Codex chat and the task runs chats, switched to the task's approval mode (keeping its context), else to a new agent, and it ends in a pull request as tasks do. Refused for a detached checkout until its worktree is on a branch, and from the panes of an unfinished task. Returns the workspace, whose owner names the new task; follow it with wait_for_task. Promote only when the user asked for it."
    )]
    async fn promote_workspace(
        &self,
        Extension(parts): Extension<axum::http::request::Parts>,
        Parameters(PromoteWorkspaceParams { workspace_id, task }): Parameters<
            PromoteWorkspaceParams,
        >,
    ) -> Result<CallToolResult, ErrorData> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|peer| peer.0);
        let caller = crate::workspaces::control::Caller::of_task_caller(
            control::TaskCaller::from_request(&parts.headers, peer),
        );
        let action = crate::workspaces::control::WorkspaceAction::Promote {
            task: Box::new(task),
        };
        match crate::workspaces::control::act(&self.state, workspace_id, action, caller).await {
            Ok(ws) => ok_json(ws),
            Err(error) => tool_error(error.message()),
        }
    }

    #[tool(
        description = "Describe the machine oodi and its shells run on, fastfetch-style: user, host name, OS, hardware model, kernel, uptime, default shell, CPU, memory, swap, disks, local IPv4 addresses, load average, process count, and locale. Sizes are in bytes, uptime in seconds."
    )]
    async fn system_info(&self) -> Result<CallToolResult, ErrorData> {
        ok_json(crate::system_info::report(&self.state).await)
    }

    #[tool(
        description = "Send a command to a pane and wait for its output to settle (or timeout_ms to elapse), returning the cleaned output produced since sending. Appends Enter automatically. Note: timed_out=false means the pane went quiet for idle_ms, not that the command necessarily finished -- a command that runs silently (e.g. a long sleep) will also look 'settled'. If you need to be sure a command finished, look for its actual completion signal in the output, or follow up with read_pane_output later."
    )]
    async fn run_command(
        &self,
        Parameters(RunCommandParams {
            pane_id,
            command,
            idle_ms,
            timeout_ms,
        }): Parameters<RunCommandParams>,
    ) -> Result<CallToolResult, ErrorData> {
        let pane_id = parse_uuid(&pane_id, "pane_id")?;
        match super::run_command::run_command(&self.state, pane_id, &command, idle_ms, timeout_ms)
            .await
        {
            Ok(outcome) => ok_json(serde_json::json!({
                "output": outcome.output,
                "timed_out": outcome.timed_out,
            })),
            Err(msg) => tool_error(msg),
        }
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for OodiMcpServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_instructions("Control oodi (browser-based tmux) sessions, windows, and panes.")
    }
}
