//! An epic's planner: what its panes may do, its workspace, and what it
//! hears.

use std::sync::Arc;

use axum::http::HeaderMap;
use tokio::sync::RwLock;
use uuid::Uuid;

use super::control::{self, EpicAction, NewEpic};
use super::{EpicId, EpicState, Scratch};
use crate::tasks::control::{Role, TaskCaller, PANE_HEADER};
use crate::tasks::tests::{manager, spec};
use crate::tasks::{Phase, TaskAction, TaskId, TaskRequest};
use crate::workspaces::{Owner, Workspace, WorkspaceId, WorkspacePhase};
use crate::AppState;

/// A server with a session (its first pane is the planner's) and two epics.
async fn app() -> (AppState, Scratch, Uuid, EpicId, EpicId) {
    let scratch = Scratch::new();
    let mut mgr = manager();
    mgr.epics.set_dir(scratch.path().to_path_buf());
    let session = mgr.create_session(None).await;
    // The last session is never closed.
    mgr.create_session(Some("other".into())).await;
    let pane = mgr
        .sessions
        .iter()
        .find(|s| s.id == session)
        .unwrap()
        .windows[0]
        .panes[0]
        .id;
    let state: AppState = Arc::new(RwLock::new(mgr));
    let mine = epic(&state, "Mine").await;
    let other = epic(&state, "Other").await;
    (state, scratch, pane, mine, other)
}

async fn epic(state: &AppState, title: &str) -> EpicId {
    let new = NewEpic {
        title: title.into(),
        ..Default::default()
    };
    control::create(state, TaskCaller::default(), new)
        .await
        .unwrap()
        .epic
        .epic
        .id
}

/// Makes the window of `pane` epic `epic`'s planner's workspace.
async fn plan_in(state: &AppState, pane: Uuid, epic: EpicId) -> WorkspaceId {
    let mgr = state.read().await;
    let window = crate::workspaces::window_of(&mgr, pane).unwrap();
    let id = mgr.workspaces.transact(|saved| {
        saved.insert(|id| Workspace {
            phase: WorkspacePhase::Active,
            window_id: Some(window),
            shell_pane: Some(pane),
            ..Workspace::new(id, "planner".into(), "/r".into(), Some(Owner::Epic(epic)))
        })
    });
    mgr.epics
        .update(epic, |e| e.planner = Some(super::Planner::default()));
    id
}

fn from(pane: Uuid) -> TaskCaller {
    let mut headers = HeaderMap::new();
    headers.insert(PANE_HEADER, pane.to_string().parse().unwrap());
    TaskCaller::from_request(&headers, None)
}

fn request() -> TaskRequest {
    TaskRequest::Explicit(spec())
}

async fn draft(state: &AppState, epic: Option<EpicId>) -> TaskId {
    let caller = TaskCaller::default();
    control_create(state, caller, true, epic).await.unwrap()
}

async fn control_create(
    state: &AppState,
    caller: TaskCaller,
    draft: bool,
    epic: Option<EpicId>,
) -> Result<TaskId, String> {
    crate::tasks::control::create(state, caller, request(), &[], draft, epic)
        .await
        .map(|task| task.id)
        .map_err(|error| error.message())
}

async fn task_act(
    state: &AppState,
    caller: TaskCaller,
    id: TaskId,
    action: TaskAction,
) -> Result<(), String> {
    crate::tasks::control::act(state, caller, id, action)
        .await
        .map(drop)
}

async fn epic_act(
    state: &AppState,
    caller: TaskCaller,
    id: EpicId,
    action: EpicAction,
) -> Result<(), String> {
    control::act(state, caller, id, action).await.map(drop)
}

#[tokio::test]
async fn planners_draft_and_edit_in_their_epic_only() {
    let (state, _scratch, pane, mine, other) = app().await;
    plan_in(&state, pane, mine).await;
    let planner = from(pane);
    let role = crate::tasks::control::role_of(&state, planner).await;
    assert_eq!(role, Some(Role::Planner(mine)));

    // Drafts join its epic by default; other epics are refused.
    let id = control_create(&state, planner, true, None).await.unwrap();
    assert_eq!(state.read().await.tasks.get(id).unwrap().epic, Some(mine));
    control_create(&state, planner, true, Some(mine))
        .await
        .unwrap();
    let elsewhere = control_create(&state, planner, true, Some(other))
        .await
        .unwrap_err();
    assert!(elsewhere.contains("outside its epic"), "{elsewhere}");
    // Starting needs the epic's leave.
    let start = control_create(&state, planner, false, None)
        .await
        .unwrap_err();
    assert!(start.contains("doesn't let its planner start"), "{start}");

    // It edits its epic's drafts and their dependencies, never others'.
    let update = |epic| TaskAction::UpdateDraft {
        request: Box::new(request()),
        epic,
    };
    task_act(&state, planner, id, update(None)).await.unwrap();
    task_act(&state, planner, id, update(Some(Some(mine))))
        .await
        .unwrap();
    assert!(task_act(&state, planner, id, update(Some(None)))
        .await
        .is_err());
    let deps = TaskAction::SetDependencies {
        dependencies: Vec::new(),
    };
    task_act(&state, planner, id, deps.clone()).await.unwrap();
    let theirs = draft(&state, Some(other)).await;
    let refused = task_act(&state, planner, theirs, update(None))
        .await
        .unwrap_err();
    assert!(refused.contains("outside its epic"), "{refused}");
    let loose = draft(&state, None).await;
    assert!(task_act(&state, planner, loose, deps).await.is_err());

    // Never cancels, deletes, or moves tasks.
    for action in [
        TaskAction::Delete,
        TaskAction::Cancel {
            keep_workspace: false,
        },
        TaskAction::SetEpic { epic: None },
        TaskAction::Duplicate,
    ] {
        let refused = task_act(&state, planner, id, action).await.unwrap_err();
        assert!(refused.contains("planner"), "{refused}");
    }
    let start = TaskAction::Start {
        request: None,
        epic: None,
    };
    assert!(task_act(&state, planner, id, start.clone()).await.is_err());
    assert_eq!(
        state.read().await.tasks.get(id).unwrap().phase,
        Phase::Draft
    );

    // With the epic's leave, it starts its own.
    state
        .read()
        .await
        .epics
        .update(mine, |e| e.planner_starts = true);
    // Nor out of its epic as it starts it.
    let moving = TaskAction::Start {
        request: None,
        epic: Some(Some(other)),
    };
    let refused = task_act(&state, planner, id, moving.clone())
        .await
        .unwrap_err();
    assert!(refused.contains("planner"), "{refused}");
    let within = crate::tasks::Within {
        epic: mine,
        planner: true,
    };
    let refused = crate::tasks::act_within(&state, id, moving, Some(within))
        .await
        .unwrap_err();
    assert!(refused.contains("leave epic E1"), "{refused}");
    assert_eq!(
        state.read().await.tasks.get(id).unwrap().phase,
        Phase::Draft
    );
    task_act(&state, planner, id, start.clone()).await.unwrap();
    assert_ne!(
        state.read().await.tasks.get(id).unwrap().phase,
        Phase::Draft
    );
    assert!(task_act(&state, planner, theirs, start).await.is_err());
    control_create(&state, planner, false, None).await.unwrap();

    // Anyone else is unaffected.
    let user = TaskCaller::default();
    task_act(&state, user, theirs, TaskAction::Delete)
        .await
        .unwrap();
}

#[tokio::test]
async fn planners_edit_and_close_their_epic_only() {
    let (state, _scratch, pane, mine, other) = app().await;
    let ws = plan_in(&state, pane, mine).await;
    let planner = from(pane);
    let doc = |doc: &str| EpicAction::Reference { doc: doc.into() };
    epic_act(&state, planner, mine, doc("spec.md"))
        .await
        .unwrap();
    let refused = epic_act(&state, planner, other, doc("spec.md"))
        .await
        .unwrap_err();
    assert!(refused.contains("E1's planner"), "{refused}");
    let close = |cancel_tasks| EpicAction::Close {
        cancel_tasks,
        force: false,
    };
    for action in [
        EpicAction::CancelAll,
        EpicAction::Delete,
        EpicAction::StartAll,
        close(true),
        EpicAction::Close {
            cancel_tasks: false,
            force: true,
        },
        EpicAction::StartPlanner {
            repo: None,
            planner_starts: None,
        },
    ] {
        assert!(epic_act(&state, planner, mine, action).await.is_err());
    }
    assert!(epic_act(&state, planner, other, close(false))
        .await
        .is_err());

    // Closing waits for its started tasks, then cleans its workspace up.
    let task = draft(&state, Some(mine)).await;
    let set = |phase| {
        let state = state.clone();
        async move { state.read().await.tasks.update(task, |t| t.phase = phase) }
    };
    set(crate::tasks::Phase::Blocked).await;
    let refused = epic_act(&state, planner, mine, close(false))
        .await
        .unwrap_err();
    assert!(refused.contains(&format!("task {task}")), "{refused}");
    set(crate::tasks::Phase::Draft).await;
    let user = TaskCaller::default();
    task_act(&state, user, task, TaskAction::Delete)
        .await
        .unwrap();
    epic_act(&state, planner, mine, close(false)).await.unwrap();
    let mgr = state.read().await;
    let epic = mgr.epics.get(mine).unwrap();
    assert_eq!(epic.state, EpicState::Closed);
    assert_eq!(epic.planner, None);
    let ws = mgr.workspaces.get(ws).unwrap();
    assert!(ws.cleaned_up());
    assert_eq!(ws.owner, Some(Owner::Epic(mine)));
    assert!(super::planner::workspace(&mgr, mine).is_none());
    // Its pane is no planner's now.
    drop(mgr);
    assert_eq!(crate::tasks::control::role_of(&state, planner).await, None);

    // Reopened, it may have another; deleted, the old workspace goes.
    epic_act(&state, user, mine, EpicAction::Reopen)
        .await
        .unwrap();
    let refused = epic_act(
        &state,
        user,
        mine,
        EpicAction::StartPlanner {
            repo: None,
            planner_starts: None,
        },
    )
    .await
    .unwrap_err();
    assert!(refused.contains("no primary repository"), "{refused}");
    epic_act(&state, user, mine, EpicAction::Delete)
        .await
        .unwrap();
    assert!(state.read().await.workspaces.list().is_empty());
}

#[tokio::test]
async fn tasks_agents_and_planners_start_no_planners() {
    let (state, _scratch, pane, mine, _) = app().await;
    plan_in(&state, pane, mine).await;
    let new = NewEpic {
        title: "Nested".into(),
        repo: Some("/r".into()),
        planner: true,
        ..Default::default()
    };
    let refused = control::create(&state, from(pane), new)
        .await
        .unwrap_err()
        .message;
    assert!(
        refused.contains("can't start an epic's planner"),
        "{refused}"
    );
    let start = EpicAction::StartPlanner {
        repo: None,
        planner_starts: None,
    };
    let task = crate::tasks::create(&*state.read().await, spec()).unwrap();
    let mgr = state.read().await;
    let other = mgr.sessions.last().unwrap().windows[0].panes[0].id;
    mgr.tasks.update(task, |t| t.implementer_pane = Some(other));
    drop(mgr);
    let refused = epic_act(&state, from(other), mine, start)
        .await
        .unwrap_err();
    assert!(refused.contains(&format!("task {task}'s")), "{refused}");
    // A task's agent may still switch docs.
    let doc = EpicAction::Include { doc: "a.md".into() };
    epic_act(&state, from(other), mine, doc).await.unwrap();
}

#[tokio::test]
async fn delete_waits_for_the_planners_workspace() {
    let (state, _scratch, pane, mine, _) = app().await;
    let ws = plan_in(&state, pane, mine).await;
    let user = TaskCaller::default();
    let refused = epic_act(&state, user, mine, EpicAction::Delete)
        .await
        .unwrap_err();
    assert!(refused.contains(&format!("W{ws}")), "{refused}");
    // Owned by an open epic, it isn't cleaned up on its own.
    let cleanup = crate::workspaces::control::WorkspaceAction::CleanUp {
        force: true,
        keep_branch: false,
    };
    let refused = crate::workspaces::control::act(&state, ws, cleanup, Default::default())
        .await
        .err()
        .unwrap()
        .message();
    assert!(refused.contains("closes"), "{refused}");
}

#[tokio::test]
async fn planners_hear_of_finished_tasks_once_logged() {
    let (state, _scratch, pane, mine, _) = app().await;
    plan_in(&state, pane, mine).await;
    let task = draft(&state, Some(mine)).await;
    let quiet = draft(&state, None).await;
    let mgr = state.read().await;
    for id in [task, quiet] {
        mgr.tasks.update(id, |t| {
            t.phase = Phase::Canceled;
            t.title = "Split the work".into();
        });
    }
    drop(mgr);
    super::log::log_finished(&state).await;
    super::log::log_finished(&state).await;
    let planner = state.read().await.epics.get(mine).unwrap().planner.unwrap();
    let heard: Vec<TaskId> = planner.unheard.iter().map(|h| h.task).collect();
    assert_eq!(heard, [task]);
    // Deleted meanwhile, it's still told as logged.
    task_act(&state, TaskCaller::default(), task, TaskAction::Delete)
        .await
        .unwrap();
    let news = super::planner::news(&state, mine, &planner.unheard).await;
    assert!(
        news.contains(&format!("## #{task} Split the work: canceled")),
        "{news}"
    );
    assert!(news.contains("The epic's tasks now"), "{news}");

    // Off, nothing is queued.
    let other = draft(&state, Some(mine)).await;
    let mut mgr = state.write().await;
    let mut config = mgr.file_config().clone();
    config.epics.notify_planner = false;
    mgr.set_file_config(config);
    mgr.tasks.update(other, |t| t.phase = Phase::Canceled);
    drop(mgr);
    super::log::log_finished(&state).await;
    let planner = state.read().await.epics.get(mine).unwrap().planner.unwrap();
    assert_eq!(planner.unheard.len(), 1);
}

#[tokio::test]
async fn the_planners_prompt_has_its_job_and_the_context() {
    let (state, _scratch, _, mine, _) = app().await;
    let text = super::planner::prompt(&state, mine, "").await.unwrap();
    assert!(text.starts_with("You are the planner of oodi epic E1: Mine."));
    assert!(
        text.contains("oodi task create --epic E1 --draft"),
        "{text}"
    );
    assert!(text.contains("oodi epic close E1"), "{text}");
    assert!(text.contains("doesn't let you start tasks"), "{text}");
    assert!(text.contains("<doc path=\"index.md\">"), "{text}");
    assert!(text.contains("The epic has no tasks yet."), "{text}");
    state
        .read()
        .await
        .epics
        .update(mine, |e| e.planner_starts = true);
    let text = super::planner::prompt(&state, mine, "Lead.").await.unwrap();
    assert!(text.starts_with("Lead.\n\nYou are the planner"), "{text}");
    assert!(text.contains("lets you start tasks"), "{text}");
}

#[tokio::test]
async fn standalone_workspaces_become_planners() {
    let (state, _scratch, pane, mine, other) = app().await;
    let ws = {
        let mgr = state.read().await;
        let window = crate::workspaces::window_of(&mgr, pane).unwrap();
        mgr.workspaces.transact(|saved| {
            saved.insert(|id| Workspace {
                phase: WorkspacePhase::Active,
                window_id: Some(window),
                shell_pane: Some(pane),
                repo_root: Some("/r".into()),
                ..Workspace::new(id, "research".into(), "/r".into(), None)
            })
        })
    };
    // An agent there becomes the planner, briefed once idle.
    state.write().await.set_agent_status(
        pane,
        crate::session::AgentStatus {
            state: crate::session::AgentState::Working,
            agent: Some("claude".into()),
            ..Default::default()
        },
    );
    super::planner::adopt(&state, mine, ws).await.unwrap();
    let mgr = state.read().await;
    let adopted = mgr.workspaces.get(ws).unwrap();
    assert_eq!(adopted.owner, Some(Owner::Epic(mine)));
    assert_eq!(adopted.agent.as_ref().unwrap().pane_id, Some(pane));
    let epic = mgr.epics.get(mine).unwrap();
    assert_eq!(epic.repo.as_deref(), Some("/r"));
    assert!(!epic.planner.unwrap().briefed);
    drop(mgr);
    // One workspace per planner, one planner per workspace.
    assert!(super::planner::adopt(&state, other, ws).await.is_err());
    assert_eq!(
        crate::tasks::control::role_of(&state, from(pane)).await,
        Some(Role::Planner(mine))
    );
}

fn git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// Gives workspace `ws` a real worktree on its own branch.
async fn with_worktree(state: &AppState, scratch: &Scratch, ws: WorkspaceId) -> std::path::PathBuf {
    let root = crate::pane_git::real_path(scratch.path()).join("repo");
    std::fs::create_dir_all(&root).unwrap();
    git(&root, &["init", "-q", "-b", "main"]);
    git(&root, &["commit", "-q", "--allow-empty", "-m", "a"]);
    let worktree = root.with_file_name("repo-ws");
    let path = worktree.to_str().unwrap();
    git(&root, &["worktree", "add", "-q", "-b", "ws-1", path]);
    state.read().await.workspaces.update(ws, |w| {
        w.repo_root = Some(root.display().to_string());
        w.worktree = Some(path.to_string());
        w.branch = Some("ws-1".into());
        w.own_branch = true;
    });
    worktree
}

#[tokio::test]
async fn closing_changes_nothing_until_the_planners_workspace_can_go() {
    let (state, scratch, pane, mine, _) = app().await;
    let ws = plan_in(&state, pane, mine).await;
    let worktree = with_worktree(&state, &scratch, ws).await;
    let root = worktree.with_file_name("repo");
    git(&root, &["worktree", "lock", worktree.to_str().unwrap()]);
    let planner = from(pane);
    let close = |force| EpicAction::Close {
        cancel_tasks: true,
        force,
    };
    let user = TaskCaller::default();
    let task = draft(&state, Some(mine)).await;
    // Locked: nothing is canceled or closed, and the planner stays one.
    for force in [false, true] {
        let refused = epic_act(&state, user, mine, close(force))
            .await
            .unwrap_err();
        assert!(refused.contains("wasn't closed"), "{refused}");
        assert!(refused.contains("locked"), "{refused}");
    }
    {
        let mgr = state.read().await;
        let epic = mgr.epics.get(mine).unwrap();
        assert_eq!(epic.state, EpicState::Open);
        assert!(epic.planner.is_some());
        assert_eq!(mgr.tasks.get(task).unwrap().phase, Phase::Draft);
        assert!(!mgr.workspaces.get(ws).unwrap().cleaned_up());
    }
    assert_eq!(
        crate::tasks::control::role_of(&state, planner).await,
        Some(Role::Planner(mine))
    );
    git(&root, &["worktree", "unlock", worktree.to_str().unwrap()]);
    epic_act(&state, user, mine, close(false)).await.unwrap();
    let mgr = state.read().await;
    assert_eq!(mgr.epics.get(mine).unwrap().state, EpicState::Closed);
    assert_eq!(mgr.tasks.get(task).unwrap().phase, Phase::Canceled);
    assert!(mgr.workspaces.get(ws).unwrap().cleaned_up());
    assert!(!worktree.exists());
}

#[tokio::test]
async fn a_failed_cleanup_is_retried_by_closing_again() {
    let (state, _scratch, pane, mine, _) = app().await;
    let ws = plan_in(&state, pane, mine).await;
    // As left by a cleanup that failed after the epic closed.
    state.read().await.epics.update(mine, |e| {
        e.state = EpicState::Closed;
    });
    // Retrying its agent would start a planner for a closed epic.
    state.read().await.workspaces.update(ws, |w| {
        w.agent = Some(crate::workspaces::WorkspaceAgent {
            interface: crate::workspaces::WorkspaceInterface::Terminal,
            cli: crate::tasks::AgentCli::Claude,
            model: None,
            effort: None,
            prompt: None,
            pane_id: None,
            chat_id: None,
            error: Some("failed".into()),
            launched_at: None,
        });
    });
    let retry = crate::workspaces::control::WorkspaceAction::Retry;
    let refused = crate::workspaces::control::act(&state, ws, retry, Default::default())
        .await
        .err()
        .unwrap()
        .message();
    assert!(refused.contains("isn't open"), "{refused}");
    // Nor does a restart's resume start one.
    crate::workspaces::control::launch_agent_in(&state, ws, None).await;
    let agent = state
        .read()
        .await
        .workspaces
        .get(ws)
        .unwrap()
        .agent
        .unwrap();
    assert_eq!(agent.pane_id, None);
    let planner = from(pane);
    assert_eq!(
        crate::tasks::control::role_of(&state, planner).await,
        Some(Role::Planner(mine))
    );
    let close = EpicAction::Close {
        cancel_tasks: false,
        force: false,
    };
    epic_act(&state, planner, mine, close.clone())
        .await
        .unwrap();
    let mgr = state.read().await;
    assert!(mgr.workspaces.get(ws).unwrap().cleaned_up());
    assert_eq!(mgr.epics.get(mine).unwrap().planner, None);
    drop(mgr);
    let again = epic_act(&state, TaskCaller::default(), mine, close)
        .await
        .unwrap_err();
    assert!(again.contains("already closed"), "{again}");
}

#[tokio::test]
async fn planners_promote_no_workspaces() {
    let (state, _scratch, pane, mine, _) = app().await;
    plan_in(&state, pane, mine).await;
    let standalone = state.read().await.workspaces.transact(|saved| {
        saved.insert(|id| Workspace {
            phase: WorkspacePhase::Active,
            ..Workspace::new(id, "loose".into(), "/r".into(), None)
        })
    });
    let promote = crate::workspaces::control::WorkspaceAction::Promote {
        task: Box::new(request()),
    };
    let caller = crate::workspaces::control::Caller {
        pane: Some(pane),
        ..Default::default()
    };
    let refused = crate::workspaces::control::act(&state, standalone, promote, caller)
        .await
        .err()
        .unwrap()
        .message();
    assert!(refused.contains("E1's planner"), "{refused}");
    let mgr = state.read().await;
    assert_eq!(mgr.workspaces.get(standalone).unwrap().owner, None);
    assert!(mgr.tasks.list().is_empty());
}

#[tokio::test]
async fn a_refused_restart_changes_nothing() {
    let (state, _scratch, pane, mine, _) = app().await;
    let ws = plan_in(&state, pane, mine).await;
    let heard = super::Heard {
        task: 7,
        entry: "## #7 Done: merged\n".into(),
    };
    {
        let mut mgr = state.write().await;
        mgr.workspaces.update(ws, |w| {
            w.agent = Some(crate::workspaces::WorkspaceAgent {
                interface: crate::workspaces::WorkspaceInterface::Terminal,
                cli: crate::tasks::AgentCli::Claude,
                model: None,
                effort: None,
                prompt: None,
                pane_id: Some(pane),
                chat_id: None,
                error: None,
                launched_at: None,
            });
        });
        mgr.epics.update(mine, |e| {
            e.planner = Some(super::Planner {
                briefed: false,
                unheard: vec![heard.clone()],
            });
        });
        mgr.set_agent_status(
            pane,
            crate::session::AgentStatus {
                state: crate::session::AgentState::Working,
                agent: Some("claude".into()),
                ..Default::default()
            },
        );
    }
    let start = EpicAction::StartPlanner {
        repo: None,
        planner_starts: Some(true),
    };
    let refused = epic_act(&state, TaskCaller::default(), mine, start)
        .await
        .unwrap_err();
    assert!(refused.contains("runs in"), "{refused}");
    let epic = state.read().await.epics.get(mine).unwrap();
    assert!(!epic.planner_starts);
    let planner = epic.planner.unwrap();
    assert!(!planner.briefed);
    assert_eq!(planner.unheard, [heard]);
}

#[tokio::test]
async fn only_the_planners_agent_counts_as_it() {
    let (state, _scratch, pane, mine, _) = app().await;
    let ws = plan_in(&state, pane, mine).await;
    let mut mgr = state.write().await;
    let agent = |launched_at| crate::workspaces::WorkspaceAgent {
        interface: crate::workspaces::WorkspaceInterface::Terminal,
        cli: crate::tasks::AgentCli::Claude,
        model: None,
        effort: None,
        prompt: None,
        pane_id: Some(pane),
        chat_id: None,
        error: None,
        launched_at,
    };
    mgr.workspaces
        .update(ws, |w| w.agent = Some(agent(Some(crate::tasks::now()))));
    let runs = |mgr: &crate::session::manager::SessionManager| {
        super::planner::agent_pane(mgr, &mgr.workspaces.get(ws).unwrap())
    };
    // Just started, with nothing running yet, and nothing reporting.
    assert_eq!(runs(&mgr), None);
    let report = |agent: &str| crate::session::AgentStatus {
        state: crate::session::AgentState::Idle,
        agent: Some(agent.into()),
        ..Default::default()
    };
    // Another agent in its pane isn't it.
    mgr.set_agent_status(pane, report("codex"));
    assert_eq!(runs(&mgr), None);
    mgr.set_agent_status(pane, report("claude"));
    assert_eq!(runs(&mgr), Some(pane));
    // Long after its launch (seconds), it counts while it reports.
    let long_ago = crate::tasks::now() - 3600;
    mgr.workspaces
        .update(ws, |w| w.agent = Some(agent(Some(long_ago))));
    assert_eq!(runs(&mgr), Some(pane));
    // Unnamed, it counts only while a program runs in its pane.
    let unnamed = crate::session::AgentStatus {
        state: crate::session::AgentState::Idle,
        ..Default::default()
    };
    mgr.set_agent_status(pane, unnamed);
    assert_eq!(runs(&mgr), None);
    // A chat whose host hasn't attached yet counts only just after launch.
    mgr.find_pane_mut(pane).unwrap().chat = Some(crate::chat::store::PaneChat {
        id: uuid::Uuid::new_v4(),
        agent: crate::tasks::AgentCli::Claude,
        session_id: None,
    });
    let chat = |launched_at| crate::workspaces::WorkspaceAgent {
        interface: crate::workspaces::WorkspaceInterface::Chat,
        ..agent(launched_at)
    };
    mgr.workspaces
        .update(ws, |w| w.agent = Some(chat(Some(crate::tasks::now()))));
    assert_eq!(runs(&mgr), Some(pane));
    mgr.workspaces
        .update(ws, |w| w.agent = Some(chat(Some(long_ago))));
    assert_eq!(runs(&mgr), None);
}

#[tokio::test]
async fn planners_writes_are_checked_with_them() {
    let (state, _scratch, _, mine, other) = app().await;
    let within = crate::tasks::Within {
        epic: mine,
        planner: true,
    };
    let act = |id, action| crate::tasks::act_within(&state, id, action, Some(within));
    // Moved out of its epic meanwhile.
    let moved = draft(&state, Some(other)).await;
    let update = TaskAction::UpdateDraft {
        request: Box::new(request()),
        epic: None,
    };
    assert!(act(moved, update)
        .await
        .unwrap_err()
        .contains("isn't in epic E1"));
    // Started meanwhile and blocked: changing its dependencies would start it.
    let blocked = draft(&state, Some(mine)).await;
    state
        .read()
        .await
        .tasks
        .update(blocked, |t| t.phase = Phase::Blocked);
    let deps = TaskAction::SetDependencies {
        dependencies: Vec::new(),
    };
    let refused = act(blocked, deps.clone()).await.unwrap_err();
    assert!(
        refused.contains("doesn't let its planner start"),
        "{refused}"
    );
    state
        .read()
        .await
        .epics
        .update(mine, |e| e.planner_starts = true);
    act(blocked, deps).await.unwrap();
    // Never anything else.
    assert!(act(blocked, TaskAction::Delete).await.is_err());
}

#[tokio::test]
async fn tasks_agents_draft_in_their_epic_and_change_no_tasks() {
    let (state, _scratch, _, mine, other) = app().await;
    let (task, agent) = {
        let mgr = state.read().await;
        let task = crate::tasks::create(&mgr, spec()).unwrap();
        let agent = mgr.sessions.last().unwrap().windows[0].panes[0].id;
        mgr.tasks.update(task, |t| {
            t.implementer_pane = Some(agent);
            t.epic = Some(mine);
        });
        (task, agent)
    };
    let caller = from(agent);
    // Its drafts join its epic, never another.
    let id = control_create(&state, caller, true, None).await.unwrap();
    assert_eq!(state.read().await.tasks.get(id).unwrap().epic, Some(mine));
    let refused = control_create(&state, caller, true, Some(other))
        .await
        .unwrap_err();
    assert!(refused.contains("join its epic, E1"), "{refused}");
    // No planner anywhere, and still it changes no task.
    assert!(!super::planner::workspace(&*state.read().await, mine).is_some());
    for action in [
        TaskAction::UpdateDraft {
            request: Box::new(request()),
            epic: None,
        },
        TaskAction::SetDependencies {
            dependencies: Vec::new(),
        },
        TaskAction::Delete,
        TaskAction::SetEpic { epic: None },
    ] {
        let refused = task_act(&state, caller, id, action).await.unwrap_err();
        assert!(refused.contains(&format!("task {task}")), "{refused}");
    }
    let cancel = TaskAction::Cancel {
        keep_workspace: false,
    };
    assert!(task_act(&state, caller, task, cancel).await.is_err());
    // A task outside an epic drafts where it's asked to.
    state.read().await.tasks.update(task, |t| t.epic = None);
    let loose = control_create(&state, caller, true, Some(other))
        .await
        .unwrap();
    assert_eq!(
        state.read().await.tasks.get(loose).unwrap().epic,
        Some(other)
    );
}

#[tokio::test]
async fn planners_compact_their_docs_but_leave_accepting_to_the_user() {
    let (state, _scratch, pane, mine, other) = app().await;
    plan_in(&state, pane, mine).await;
    let planner = from(pane);
    let compact = || EpicAction::Compact { doc: None };
    let refused = epic_act(&state, planner, other, compact()).await;
    assert!(refused.unwrap_err().contains("can't compact the docs of"));
    epic_act(&state, planner, mine, compact()).await.unwrap();
    let number = state
        .read()
        .await
        .epics
        .get(mine)
        .unwrap()
        .compaction
        .unwrap()
        .number;
    let accept = EpicAction::Accept {
        number,
        head: "0123456789abcdef0123456789abcdef01234567".into(),
        current: None,
        resolutions: Default::default(),
    };
    let refused = epic_act(&state, planner, mine, accept).await;
    assert!(refused
        .unwrap_err()
        .contains("can't accept the compaction of"));
    let discard = || EpicAction::Discard { number };
    let refused = epic_act(&state, planner, mine, discard()).await;
    assert!(refused
        .unwrap_err()
        .contains("can't discard the compaction of"));
    epic_act(&state, TaskCaller::default(), mine, discard())
        .await
        .unwrap();
    assert!(state
        .read()
        .await
        .epics
        .get(mine)
        .unwrap()
        .compaction
        .is_none());
}
