//! Epics with tasks: prompts' snapshots and diffs, log entries, and the
//! lifecycle's refusals.

use std::sync::Arc;

use tokio::sync::RwLock;
use uuid::Uuid;

use super::control::{self, EpicAction, EpicStatus, NewEpic};
use super::{folder, EpicId, Scratch};
use crate::tasks::control::TaskCaller;
use crate::tasks::tests::{manager, spec};
use crate::tasks::{Phase, Step, StepKind, TaskAction, TaskId};
use crate::AppState;

async fn app() -> (AppState, Scratch) {
    let scratch = Scratch::new();
    let mgr = manager();
    mgr.epics.set_dir(scratch.path().to_path_buf());
    (Arc::new(RwLock::new(mgr)), scratch)
}

async fn epic(state: &AppState, body: &str) -> EpicId {
    let new = NewEpic {
        title: "Ship it".into(),
        body: body.into(),
        repo: None,
    };
    control::create(state, new).await.unwrap().epic.epic.id
}

async fn task_in(state: &AppState, epic: Option<EpicId>) -> TaskId {
    let mgr = state.read().await;
    crate::tasks::submit_in(
        &mgr,
        crate::tasks::TaskRequest::Explicit(spec()),
        &[],
        true,
        epic,
    )
    .unwrap()
}

async fn write(state: &AppState, epic: EpicId, path: &str, text: &str) -> String {
    let dir = state.read().await.epics.dir(epic).unwrap();
    let file = dir.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
    folder::commit(&dir, "Edit").await.unwrap();
    folder::head(&dir).await.unwrap()
}

fn launched(kind: StepKind, pane: Uuid, commit: Option<&str>) -> Step {
    let mut step = Step::new(kind, Some(0), crate::tasks::tests::agent());
    step.pane_id = Some(pane);
    step.launched = true;
    step.epic_commit = commit.map(str::to_owned);
    step
}

#[tokio::test]
async fn prompts_quote_included_docs_in_link_order() {
    let (state, _scratch) = app().await;
    let id = epic(
        &state,
        "See [the spec](specs/api.md) and [design](design.md).",
    )
    .await;
    write(&state, id, "design.md", "# Design\nDecided X.\n").await;
    write(&state, id, "specs/api.md", "# The API\nLong spec.\n").await;
    write(&state, id, "notes.md", "# Notes\nUnlinked.\n").await;
    state
        .read()
        .await
        .epics
        .update(id, |e| e.by_reference.insert("specs/api.md".into()));
    let task = task_in(&state, Some(id)).await;
    let other = task_in(&state, Some(id)).await;
    let placed = state.read().await.tasks.placed(task).unwrap();
    let step = Step::new(StepKind::Implement, None, crate::tasks::tests::agent());
    let block = super::context::start(&state, &placed, &step)
        .await
        .block
        .unwrap();
    let dir = state.read().await.epics.dir(id).unwrap();
    assert!(block.starts_with("This task is part of epic E1: Ship it."));
    assert!(block.contains(&dir.display().to_string()));
    let at = |text: &str| {
        block
            .find(text)
            .unwrap_or_else(|| panic!("{text}: {block}"))
    };
    // The index, then what it links to, the log, and unlinked docs by name.
    assert!(at("<doc path=\"index.md\">") < at("<doc path=\"design.md\">"));
    assert!(at("<doc path=\"design.md\">") < at("<doc path=\"log.md\">"));
    assert!(at("<doc path=\"log.md\">") < at("<doc path=\"notes.md\">"));
    assert!(!block.contains("Long spec."));
    assert!(block.contains("- specs/api.md: # The API"));
    assert!(block.contains(&format!("- task {other}, Fix it: draft")));
    assert!(!block.contains(&format!("- task {task},")));
    let context = control::context(&state, id).await.unwrap();
    assert!(context.tokens > 0);
}

#[tokio::test]
async fn a_step_keeps_its_snapshot_across_a_restart() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "Version one.").await;
    let first = state.read().await.epics.head(id).unwrap();
    let task = task_in(&state, Some(id)).await;
    let pane = Uuid::new_v4();
    state.read().await.tasks.update(task, |t| {
        t.phase = Phase::Running;
        t.steps = vec![launched(StepKind::Implement, pane, Some(&first))];
    });
    write(&state, id, "index.md", "# Ship it\n\nVersion two.\n").await;
    // A restart: the step starts again with a new agent, quoting the same.
    state.read().await.tasks.update(task, |t| {
        t.steps[0].restart_from(None);
    });
    let placed = state.read().await.tasks.placed(task).unwrap();
    let step = &placed.steps[0];
    assert_eq!(step.epic_commit.as_deref(), Some(first.as_str()));
    let block = super::context::start(&state, &placed, step)
        .await
        .block
        .unwrap();
    assert!(block.contains("Version one."), "{block}");
    assert!(!block.contains("Version two."));
    // A step not yet launched quotes the head.
    let fresh = Step::new(StepKind::Implement, None, crate::tasks::tests::agent());
    let block = super::context::start(&state, &placed, &fresh)
        .await
        .block
        .unwrap();
    assert!(block.contains("Version two."));
    // Outside an epic, nothing.
    let alone = task_in(&state, None).await;
    let alone = state.read().await.tasks.placed(alone).unwrap();
    assert_eq!(
        super::context::start(&state, &alone, &fresh).await,
        Default::default()
    );
}

#[tokio::test]
async fn follow_ups_carry_only_what_changed() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "Version one.").await;
    let first = state.read().await.epics.head(id).unwrap();
    let task = task_in(&state, Some(id)).await;
    let pane = Uuid::new_v4();
    let fix = Step::new(StepKind::Fix, Some(0), crate::tasks::tests::agent());
    state.read().await.tasks.update(task, |t| {
        t.phase = Phase::Running;
        t.implementer_pane = Some(pane);
        t.steps = vec![
            launched(StepKind::Implement, pane, Some(&first)),
            launched(StepKind::Review, Uuid::new_v4(), Some(&first)),
            fix.clone(),
        ];
    });
    let placed = state.read().await.tasks.placed(task).unwrap();
    let follow_up = |commit: String| {
        let state = state.clone();
        let placed = placed.clone();
        let fix = fix.clone();
        async move { super::context::follow_up(&state, &placed, &fix, Some(&commit)).await }
    };
    // Nothing changed.
    assert_eq!(follow_up(first.clone()).await, Default::default());
    let second = write(&state, id, "index.md", "# Ship it\n\nVersion two.\n").await;
    let context = follow_up(second.clone()).await;
    assert!(context.block.is_none());
    let changes = context.changes.unwrap();
    assert!(changes.contains("-Version one."), "{changes}");
    assert!(changes.contains("+Version two."), "{changes}");
    // An agent that never had the context gets all of it.
    state
        .read()
        .await
        .tasks
        .update(task, |t| t.steps[0].epic_commit = None);
    let placed = state.read().await.tasks.placed(task).unwrap();
    let context = super::context::follow_up(&state, &placed, &fix, Some(&second)).await;
    assert!(context.block.unwrap().contains("Version two."));
    assert!(context.changes.is_none());
}

#[tokio::test]
async fn finished_tasks_are_logged_once() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "").await;
    let task = task_in(&state, Some(id)).await;
    let dependent = task_in(&state, Some(id)).await;
    let before = state.read().await.epics.head(id).unwrap();
    let mut implement = Step::new(StepKind::Implement, None, crate::tasks::tests::agent());
    implement.report = Some(crate::tasks::Report {
        kind: crate::tasks::ReportKind::Done,
        summary: "Chose X over Y.".into(),
        findings: None,
        by_user: false,
    });
    state.read().await.tasks.update(task, |t| {
        t.steps = vec![implement];
        t.phase = Phase::Canceled;
        t.finished_at = Some(0);
    });
    // Not yet finished.
    assert!(super::log::log_finished(&state).await.is_empty());
    let dir = state.read().await.epics.dir(id).unwrap();
    let log = std::fs::read_to_string(dir.join(folder::LOG)).unwrap();
    assert!(
        log.starts_with(&format!("## #{task} Fix it: canceled 1970-01-01")),
        "{log}"
    );
    assert!(log.contains("Chose X over Y."));
    assert!(!log.contains(&format!("#{dependent} ")));
    let after = state.read().await.epics.head(id).unwrap();
    assert_ne!(before, after, "committed");
    assert_eq!(
        state.read().await.tasks.get(task).unwrap().epic_logged,
        Some(id)
    );
    // Once.
    super::log::log_finished(&state).await;
    assert_eq!(state.read().await.epics.head(id).unwrap(), after);

    // A log that can't be written holds back the task's dependents.
    let failing = task_in(&state, Some(id)).await;
    std::fs::remove_file(dir.join(folder::LOG)).unwrap();
    std::fs::create_dir(dir.join(folder::LOG)).unwrap();
    state.read().await.tasks.update(failing, |t| {
        t.phase = Phase::Done;
    });
    let unlogged = super::log::log_finished(&state).await;
    assert!(unlogged.contains(&failing));
    assert_eq!(
        state.read().await.tasks.get(failing).unwrap().epic_logged,
        None
    );
}

#[tokio::test]
async fn lifecycle_refusals() {
    let (state, _scratch) = app().await;
    let caller = TaskCaller::default();
    let id = epic(&state, "").await;
    let act = |action: EpicAction| {
        let state = state.clone();
        async move { control::act(&state, caller, id, action).await }
    };
    let draft = task_in(&state, Some(id)).await;
    let status = |state: AppState| async move { control::detail(&state, id).await.unwrap().status };
    assert_eq!(status(state.clone()).await, EpicStatus::Open);
    assert!(act(EpicAction::Reopen)
        .await
        .unwrap_err()
        .contains("isn't closed"));
    let refused = act(EpicAction::Close {
        cancel_tasks: false,
    })
    .await
    .unwrap_err();
    assert!(refused.contains(&format!("task {draft}")), "{refused}");
    assert!(act(EpicAction::Delete).await.is_err());
    // Docs switch between included and by reference.
    assert!(act(EpicAction::Reference {
        doc: "../x.md".into()
    })
    .await
    .is_err());
    act(EpicAction::Reference {
        doc: "./notes.md".into(),
    })
    .await
    .unwrap();
    let epic = state.read().await.epics.get(id).unwrap();
    assert!(epic.by_reference.contains("notes.md"));
    act(EpicAction::Include {
        doc: "notes.md".into(),
    })
    .await
    .unwrap();

    // Closing with its tasks canceled; drafts too.
    let closed = act(EpicAction::Close { cancel_tasks: true })
        .await
        .unwrap()
        .unwrap();
    assert_eq!(closed.status, EpicStatus::Closed);
    let task = state.read().await.tasks.get(draft).unwrap();
    assert_eq!(task.phase, Phase::Canceled);
    // No task joins a closed epic.
    let joined = {
        let mgr = state.read().await;
        let other = crate::tasks::submit_in(
            &mgr,
            crate::tasks::TaskRequest::Explicit(spec()),
            &[],
            true,
            None,
        )
        .unwrap();
        let refused = mgr.tasks.set_epic(other, Some(id), &mgr.epics);
        assert!(refused.unwrap_err().contains("closed"));
        crate::tasks::submit_in(
            &mgr,
            crate::tasks::TaskRequest::Explicit(spec()),
            &[],
            true,
            Some(id),
        )
    };
    assert!(joined.is_err());
    act(EpicAction::Reopen).await.unwrap();
    assert_eq!(status(state.clone()).await, EpicStatus::Idle);
    // Tasks join and leave at any time.
    let other = task_in(&state, None).await;
    let join = TaskAction::SetEpic { epic: Some(id) };
    crate::tasks::act(&state, other, join).await.unwrap();
    assert_eq!(status(state.clone()).await, EpicStatus::Open);
    let leave = TaskAction::SetEpic { epic: None };
    crate::tasks::act(&state, other, leave).await.unwrap();
    assert_eq!(status(state.clone()).await, EpicStatus::Idle);
    assert!(
        crate::tasks::act(&state, other, TaskAction::SetEpic { epic: Some(99) })
            .await
            .is_err()
    );

    // Deleting trashes the folder; its tasks stay and leave it.
    let dir = state.read().await.epics.dir(id).unwrap();
    assert!(dir.exists());
    assert!(act(EpicAction::Delete).await.unwrap().is_none());
    assert!(!dir.exists());
    assert!(state.read().await.epics.get(id).is_none());
    assert_eq!(state.read().await.tasks.get(draft).unwrap().epic, None);
}

#[tokio::test]
async fn task_agents_drafts_join_their_tasks_epic() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "").await;
    let task = task_in(&state, Some(id)).await;
    let pane = Uuid::new_v4();
    state.read().await.tasks.update(task, |t| {
        t.phase = Phase::Running;
        t.implementer_pane = Some(pane);
    });
    let caller = TaskCaller {
        pane: Some(pane),
        peer: None,
    };
    let request = crate::tasks::TaskRequest::Explicit(spec());
    let draft = crate::tasks::control::create(&state, caller, request, &[], true, None)
        .await
        .ok()
        .unwrap();
    assert_eq!(draft.epic, Some(id));
}

#[tokio::test]
async fn drafts_keep_their_epic_when_edited_or_started() {
    let (state, _scratch) = app().await;
    let caller = TaskCaller::default();
    let id = epic(&state, "").await;
    let upstream = task_in(&state, Some(id)).await;
    let draft = {
        let mgr = state.read().await;
        let after = crate::tasks::Dependency {
            task: upstream,
            on_cancel: Default::default(),
        };
        crate::tasks::submit_in(
            &mgr,
            crate::tasks::TaskRequest::Explicit(spec()),
            &[after],
            true,
            Some(id),
        )
        .unwrap()
    };
    let get = |task: TaskId| {
        let state = state.clone();
        async move { state.read().await.tasks.get(task).unwrap() }
    };
    let edit = |title: &str, epic: Option<Option<EpicId>>| {
        let mut request = spec();
        request.title = title.into();
        TaskAction::UpdateDraft {
            request: Box::new(crate::tasks::TaskRequest::Explicit(request)),
            epic,
        }
    };
    let act = |task: TaskId, action: TaskAction| {
        let state = state.clone();
        async move { crate::tasks::control::act(&state, caller, task, action).await }
    };

    // An edit keeps the draft's epic unless it names another.
    act(draft, edit("Renamed", None)).await.unwrap();
    let task = get(draft).await;
    assert_eq!((task.title.as_str(), task.epic), ("Renamed", Some(id)));
    // A refused move changes nothing.
    assert!(act(draft, edit("Again", Some(Some(99)))).await.is_err());
    let task = get(draft).await;
    assert_eq!((task.title.as_str(), task.epic), ("Renamed", Some(id)));
    act(draft, edit("Out", Some(None))).await.unwrap();
    assert_eq!(get(draft).await.epic, None);
    act(draft, edit("In", Some(Some(id)))).await.unwrap();
    assert_eq!(get(draft).await.epic, Some(id));
    // As the CLI sends it: an absent epic keeps it, null leaves.
    let json = serde_json::to_value(edit("Kept", None)).unwrap();
    assert!(json.get("epic").is_none());
    let left: TaskAction = serde_json::from_value(
        serde_json::json!({"type": "update_draft", "request": json["request"], "epic": null}),
    )
    .unwrap();
    assert!(matches!(
        left,
        TaskAction::UpdateDraft {
            epic: Some(None),
            ..
        }
    ));

    // Started, it waits for its dependency, still in the epic.
    act(draft, TaskAction::Start { request: None })
        .await
        .unwrap();
    let task = get(draft).await;
    assert_eq!((task.phase, task.epic), (Phase::Blocked, Some(id)));

    // Start-all starts the rest the same way.
    control::act(&state, caller, id, EpicAction::StartAll)
        .await
        .unwrap();
    let task = get(upstream).await;
    assert!(!matches!(task.phase, Phase::Draft), "{:?}", task.phase);
    assert_eq!(task.epic, Some(id));
}
