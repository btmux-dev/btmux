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
    let start = TaskAction::Start { request: None };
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

    // Closing waits for its tasks, then cleans its workspace up.
    let task = draft(&state, Some(mine)).await;
    let refused = epic_act(&state, planner, mine, close(false))
        .await
        .unwrap_err();
    assert!(refused.contains(&format!("task {task}")), "{refused}");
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
    let refused = control::create(&state, from(pane), new).await.unwrap_err();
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
    assert_eq!(planner.unheard, [task]);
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
    assert_eq!(planner.unheard, [task]);
}

#[tokio::test]
async fn the_planners_prompt_has_its_job_and_the_context() {
    let (state, _scratch, _, mine, _) = app().await;
    let text = super::planner::prompt(&state, mine, "").await.unwrap();
    assert!(text.starts_with("You are the planner of btmux epic E1: Mine."));
    assert!(
        text.contains("btmux task create --epic E1 --draft"),
        "{text}"
    );
    assert!(text.contains("btmux epic close E1"), "{text}");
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
