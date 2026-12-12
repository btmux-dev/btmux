//! Epics with tasks: prompts' snapshots and diffs, log entries, and the
//! lifecycle's refusals.

use std::sync::Arc;

use tokio::sync::RwLock;
use uuid::Uuid;

use super::context::Quoted;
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
        planner: false,
        planner_starts: false,
        from_workspace: None,
    };
    control::create(state, TaskCaller::default(), new)
        .await
        .unwrap()
        .epic
        .epic
        .id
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

fn launched(kind: StepKind, pane: Uuid, quoted: Option<&Quoted>) -> Step {
    let mut step = Step::new(kind, Some(0), crate::tasks::tests::agent());
    step.pane_id = Some(pane);
    step.launched = true;
    step.new_agent = !kind.follows_up();
    step.quoted = quoted.cloned();
    step
}

async fn quote(state: &AppState, id: EpicId) -> Quoted {
    super::context::quote_now(state, id).await.unwrap()
}

async fn reference(state: &AppState, id: EpicId, doc: &str, on: bool) {
    let action = if on {
        EpicAction::Reference { doc: doc.into() }
    } else {
        EpicAction::Include { doc: doc.into() }
    };
    control::act(state, TaskCaller::default(), id, action)
        .await
        .unwrap();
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
    let mut step = step;
    step.quoted = super::context::quote_for(&state, &placed, &step)
        .await
        .unwrap();
    let block = super::context::start(&state, &placed, &step)
        .await
        .unwrap()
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
    // The index, then what it links to, and unlinked docs by name.
    assert!(at("<doc path=\"index.md\">") < at("<doc path=\"design.md\">"));
    assert!(at("<doc path=\"design.md\">") < at("<doc path=\"notes.md\">"));
    assert!(!block.contains("Long spec."));
    assert!(block.contains("- specs/api.md: # The API"));
    // A new epic lists its log by reference, with a fixed description.
    assert!(!block.contains("<doc path=\"log.md\">"));
    assert!(block.contains("- log.md: what finished tasks did and reported, no entries yet"));
    assert!(block.contains(&format!("- task {other}, Fix it: draft")));
    assert!(!block.contains(&format!("- task {task},")));
    let context = control::context(&state, id).await.unwrap();
    assert!(context.tokens > 0);
    // The step records what it quoted in full.
    assert_eq!(step.quoted.unwrap().tokens, Some(context.tokens));
}

#[tokio::test]
async fn new_docs_and_reverts_commit_and_recount() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "Goal.").await;
    let act = |action: EpicAction| control::act(&state, TaskCaller::default(), id, action);
    let tokens = |state: AppState| async move {
        let mgr = state.read().await;
        mgr.epics.view(mgr.epics.get(id).unwrap()).tokens
    };
    let before = tokens(state.clone()).await;
    let first = state.read().await.epics.head(id).unwrap();
    // People's edits pending meanwhile get their own commit first.
    let dir = state.read().await.epics.dir(id).unwrap();
    std::fs::write(dir.join("index.md"), "# Ship it\n\nGoal, and more.\n").unwrap();
    act(EpicAction::NewDoc {
        doc: "specs/api.md".into(),
    })
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("specs/api.md")).unwrap(),
        "# api\n"
    );
    let log = crate::file_git::git_head_log(&dir, 10).await.unwrap();
    let summaries: Vec<&str> = log.commits.iter().map(|c| c.summary.as_str()).collect();
    assert_eq!(
        summaries,
        ["Add specs/api.md", "Edit index.md", "Create the epic"]
    );
    // Committed with its heading, not empty.
    let committed = folder::docs_at(&dir, &log.commits[0].id).await.unwrap();
    assert_eq!(committed["specs/api.md"], "# api\n");
    let after = tokens(state.clone()).await;
    assert!(after > before);
    for refused in [
        "specs/api.md",
        ".git/x.md",
        "a/.hidden.md",
        "../x.md",
        "x.txt",
    ] {
        assert!(
            act(EpicAction::NewDoc {
                doc: refused.into()
            })
            .await
            .is_err(),
            "{refused}"
        );
    }

    // Reverting the edit keeps the doc added after it.
    let edit = log.commits[1].id.clone();
    act(EpicAction::Revert { commit: edit }).await.unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("index.md")).unwrap(),
        "# Ship it\n\nGoal.\n"
    );
    assert!(dir.join("specs/api.md").exists());
    assert!(tokens(state.clone()).await < after);
    // Not the first commit, nor one from elsewhere.
    let refused = act(EpicAction::Revert { commit: first }).await;
    assert!(refused.unwrap_err().contains("first commit"));
    let refused = act(EpicAction::Revert {
        commit: "0123456789abcdef".into(),
    })
    .await;
    assert!(refused.unwrap_err().contains("No commit"));
    assert!(act(EpicAction::Revert {
        commit: "--all".into()
    })
    .await
    .is_err());

    // A revert later edits conflict with changes nothing.
    let added = log.commits[0].id.clone();
    std::fs::write(dir.join("specs/api.md"), "# API\nv3\n").unwrap();
    let refused = act(EpicAction::Revert { commit: added }).await;
    assert!(refused.unwrap_err().contains("conflict"));
    assert_eq!(
        std::fs::read_to_string(dir.join("specs/api.md")).unwrap(),
        "# API\nv3\n"
    );
}

#[tokio::test]
async fn new_docs_stay_in_the_folder_and_in_git() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "Goal.").await;
    let act = |action: EpicAction| control::act(&state, TaskCaller::default(), id, action);
    let new_doc = |doc: &str| act(EpicAction::NewDoc { doc: doc.into() });
    let dir = state.read().await.epics.dir(id).unwrap();
    // Other separators name the same doc.
    new_doc("notes\\design.md").await.unwrap();
    assert!(dir.join("notes/design.md").is_file());
    assert!(new_doc(".\\notes/design.md").await.is_err());

    // Ignored docs are refused before anything is written.
    std::fs::write(dir.join(".gitignore"), ".prompts/\n*.secret.md\ndrafts/\n").unwrap();
    let refused = new_doc("a/b.secret.md").await.unwrap_err();
    assert!(refused.contains("ignored"), "{refused}");
    assert!(!dir.join("a").exists());
    assert!(new_doc("drafts/x.md").await.is_err());
    assert!(!dir.join("drafts/x.md").exists());

    // Never through a symlink out of the folder.
    #[cfg(unix)]
    {
        let outside = Scratch::new();
        std::os::unix::fs::symlink(outside.path(), dir.join("out")).unwrap();
        for doc in ["out/x.md", "out/sub/x.md"] {
            assert!(new_doc(doc).await.is_err(), "{doc}");
        }
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        std::fs::remove_file(dir.join("out")).unwrap();
    }

    // Nothing runs while a Git operation is in progress, not even the
    // commit of pending edits, and oodi aborts no revert it didn't start.
    let head = state.read().await.epics.head(id).unwrap();
    let edit = crate::file_git::git_head_log(&dir, 10)
        .await
        .unwrap()
        .commits[0]
        .id
        .clone();
    std::fs::write(dir.join("index.md"), "# Ship it\n\nPending.\n").unwrap();
    for (name, what) in [("MERGE_HEAD", "a merge"), ("REVERT_HEAD", "a revert")] {
        std::fs::write(dir.join(".git").join(name), format!("{head}\n")).unwrap();
        let refused = new_doc("later.md").await.unwrap_err();
        assert!(refused.contains(what), "{refused}");
        let refused = act(EpicAction::Revert {
            commit: edit.clone(),
        })
        .await
        .unwrap_err();
        assert!(refused.contains(what), "{refused}");
        assert!(dir.join(".git").join(name).exists());
        assert!(!super::watch::commit_pending(&state.read().await.epics, id).await);
        std::fs::remove_file(dir.join(".git").join(name)).unwrap();
    }
    assert!(!dir.join("later.md").exists());
    assert_eq!(state.read().await.epics.head(id), Some(head));
    new_doc("later.md").await.unwrap();
    let log = crate::file_git::git_head_log(&dir, 10).await.unwrap();
    let summaries: Vec<&str> = log.commits.iter().map(|c| c.summary.as_str()).collect();
    // The pending edit is committed first, once nothing is in progress.
    assert_eq!(summaries[0], "Add later.md");
    assert!(summaries[1].starts_with("Edit index.md"), "{summaries:?}");
}

#[tokio::test]
async fn a_step_keeps_its_snapshot_across_a_restart() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "Version one. See [the spec](spec.md).").await;
    write(&state, id, "spec.md", "# Spec\nAll of it.\n").await;
    let first = quote(&state, id).await;
    let task = task_in(&state, Some(id)).await;
    let pane = Uuid::new_v4();
    state.read().await.tasks.update(task, |t| {
        t.phase = Phase::Running;
        t.steps = vec![launched(StepKind::Implement, pane, Some(&first))];
    });
    // Its docs, what they include, and the task's epic all change.
    write(&state, id, "index.md", "# Ship it\n\nVersion two.\n").await;
    reference(&state, id, "spec.md", true).await;
    let other = epic(&state, "Another epic.").await;
    {
        let mgr = state.read().await;
        mgr.tasks.set_epic(task, Some(other), &mgr.epics).unwrap();
    }
    // A restart: the step starts again with a new agent, quoting the same,
    // as saved.
    state.read().await.tasks.update(task, |t| {
        t.steps[0].restart_from(None);
        *t = serde_json::from_value(serde_json::to_value(&*t).unwrap()).unwrap();
    });
    let placed = state.read().await.tasks.placed(task).unwrap();
    let step = &placed.steps[0];
    assert_eq!(step.quoted.as_ref(), Some(&first));
    let block = super::context::start(&state, &placed, step)
        .await
        .unwrap()
        .block
        .unwrap();
    assert!(block.contains(&format!("epic E{id}:")), "{block}");
    assert!(block.contains("Version one."), "{block}");
    assert!(block.contains("All of it."), "{block}");
    assert!(!block.contains("Version two."));
    // A step not yet launched quotes its task's epic as it is now.
    let fresh = Step::new(StepKind::Implement, None, crate::tasks::tests::agent());
    let now = super::context::quote_for(&state, &placed, &fresh)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(now, quote(&state, other).await);
    // A recorded commit that can't be read fails rather than quote another.
    let mut lost = step.clone();
    lost.quoted.as_mut().unwrap().commit = "0".repeat(40);
    let error = super::context::start(&state, &placed, &lost)
        .await
        .unwrap_err();
    assert!(error.contains("Can't read"), "{error}");
    // Outside an epic, nothing.
    let alone = task_in(&state, None).await;
    let alone = state.read().await.tasks.placed(alone).unwrap();
    assert_eq!(
        super::context::quote_for(&state, &alone, &fresh).await,
        Ok(None)
    );
    assert_eq!(
        super::context::start(&state, &alone, &fresh).await,
        Ok(Default::default())
    );
}

#[tokio::test]
async fn follow_ups_carry_only_what_changed() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "Version one. See [the spec](spec.md).").await;
    write(&state, id, "spec.md", "# Spec\nSecret one.\n").await;
    reference(&state, id, "spec.md", true).await;
    let first = quote(&state, id).await;
    let task = task_in(&state, Some(id)).await;
    let pane = Uuid::new_v4();
    let fix = Step::new(StepKind::Fix, Some(0), crate::tasks::tests::agent());
    let set_steps = |quoted: Option<Quoted>| {
        let state = state.clone();
        let fix = fix.clone();
        async move {
            state.read().await.tasks.update(task, |t| {
                t.phase = Phase::Running;
                t.implementer_pane = Some(pane);
                t.steps = vec![
                    launched(StepKind::Implement, pane, quoted.as_ref()),
                    launched(StepKind::Review, Uuid::new_v4(), quoted.as_ref()),
                    fix.clone(),
                ];
            });
        }
    };
    set_steps(Some(first.clone())).await;
    let follow_up = |now: Option<Quoted>| {
        let state = state.clone();
        let fix = fix.clone();
        async move {
            let placed = state.read().await.tasks.placed(task).unwrap();
            super::context::follow_up(&state, &placed, &fix, now.as_ref())
                .await
                .unwrap()
        }
    };
    // Nothing changed.
    assert_eq!(follow_up(Some(first.clone())).await, Default::default());
    // A doc it has in full changed: its diff.
    write(
        &state,
        id,
        "index.md",
        "# Ship it\n\nVersion two. See [the spec](spec.md).\n",
    )
    .await;
    let context = follow_up(Some(quote(&state, id).await)).await;
    assert!(context.block.is_none());
    let changes = context.changes.unwrap();
    assert!(changes.contains("-Version one."), "{changes}");
    assert!(changes.contains("+Version two."), "{changes}");
    // A doc listed by reference changed: its path and first line only.
    write(&state, id, "spec.md", "# Spec\nSecret two.\n").await;
    let changes = follow_up(Some(quote(&state, id).await))
        .await
        .changes
        .unwrap();
    assert!(!changes.contains("Secret"), "{changes}");
    assert!(changes.contains("- spec.md: # Spec"), "{changes}");
    // Included in full without a new commit: all of it.
    let seen = quote(&state, id).await;
    set_steps(Some(seen.clone())).await;
    reference(&state, id, "spec.md", false).await;
    let now = quote(&state, id).await;
    assert_eq!(now.commit, seen.commit);
    let changes = follow_up(Some(now.clone())).await.changes.unwrap();
    assert!(
        changes.contains("<doc path=\"spec.md\">\n# Spec\nSecret two.\n</doc>"),
        "{changes}"
    );
    // Back to by reference, again without a commit: listed.
    set_steps(Some(now)).await;
    reference(&state, id, "spec.md", true).await;
    let changes = follow_up(Some(quote(&state, id).await))
        .await
        .changes
        .unwrap();
    assert!(changes.contains("- spec.md: # Spec"), "{changes}");
    assert!(!changes.contains("Secret"), "{changes}");
    // An agent that never had the context gets all of it.
    set_steps(None).await;
    let context = follow_up(Some(quote(&state, id).await)).await;
    assert!(context.block.unwrap().contains("Version two."));
    assert!(context.changes.is_none());
    // So does one whose task moved to another epic.
    set_steps(Some(seen)).await;
    let other = epic(&state, "Another goal.").await;
    let context = follow_up(Some(quote(&state, other).await)).await;
    assert!(context.block.unwrap().contains("Another goal."));
    // One whose task left its epic is told so.
    let context = follow_up(None).await;
    assert!(context.changes.unwrap().contains("no longer part of epic"));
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
    let running = task_in(&state, Some(id)).await;
    state.read().await.tasks.update(running, |t| {
        t.phase = Phase::Running;
    });
    let status = |state: AppState| async move { control::detail(&state, id).await.unwrap().status };
    assert_eq!(status(state.clone()).await, EpicStatus::Open);
    assert!(act(EpicAction::Reopen)
        .await
        .unwrap_err()
        .contains("isn't closed"));
    // Started tasks refuse a close; drafts don't.
    let refused = act(EpicAction::Close {
        cancel_tasks: false,
        force: false,
    })
    .await
    .unwrap_err();
    assert!(refused.contains(&format!("task {running}")), "{refused}");
    assert!(!refused.contains(&format!("task {draft}")), "{refused}");
    let refused = act(EpicAction::Delete).await.unwrap_err();
    assert!(refused.contains(&format!("task {draft}")), "{refused}");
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
    let closed = act(EpicAction::Close {
        cancel_tasks: true,
        force: false,
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(closed.status, EpicStatus::Closed);
    let task = state.read().await.tasks.get(draft).unwrap();
    assert_eq!(task.phase, Phase::Canceled);
    let task = state.read().await.tasks.get(running).unwrap();
    assert!(task.phase.finished(), "{:?}", task.phase);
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
async fn closing_keeps_drafts_parked_until_reopened() {
    let (state, _scratch) = app().await;
    let caller = TaskCaller::default();
    let id = epic(&state, "").await;
    let merged = task_in(&state, Some(id)).await;
    state.read().await.tasks.update(merged, |t| {
        t.phase = Phase::Merged;
    });
    let draft = task_in(&state, Some(id)).await;
    let act = |action: EpicAction| {
        let state = state.clone();
        async move { control::act(&state, caller, id, action).await }
    };
    let task_act = |action: TaskAction| {
        let state = state.clone();
        async move { crate::tasks::control::act(&state, caller, draft, action).await }
    };
    let start = || TaskAction::Start {
        request: None,
        epic: None,
    };

    let closed = act(EpicAction::Close {
        cancel_tasks: false,
        force: false,
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(closed.status, EpicStatus::Closed);
    assert_eq!((closed.progress.merged, closed.progress.draft), (1, 1));
    let task = state.read().await.tasks.get(draft).unwrap();
    assert_eq!((task.phase, task.epic), (Phase::Draft, Some(id)));

    // Not started, alone or with the rest, but still edited.
    let refused = task_act(start()).await.unwrap_err();
    assert_eq!(refused, format!("E{id} is closed: reopen it first"));
    let refused = act(EpicAction::StartAll).await.unwrap_err();
    assert!(refused.contains("is closed: reopen it first"), "{refused}");
    // Nor moved out as it starts, to no epic or an open one.
    let open = epic(&state, "").await;
    for to in [None, Some(open)] {
        let moving = TaskAction::Start {
            request: None,
            epic: Some(to),
        };
        let refused = task_act(moving).await.unwrap_err();
        assert_eq!(refused, format!("E{id} is closed: reopen it first"));
        let task = state.read().await.tasks.get(draft).unwrap();
        assert_eq!((task.phase, task.epic), (Phase::Draft, Some(id)));
    }
    let mut request = spec();
    request.title = "Later".into();
    task_act(TaskAction::UpdateDraft {
        request: Box::new(crate::tasks::TaskRequest::Explicit(request)),
        epic: None,
    })
    .await
    .unwrap();
    let task = state.read().await.tasks.get(draft).unwrap();
    assert_eq!((task.phase, task.title.as_str()), (Phase::Draft, "Later"));

    act(EpicAction::Reopen).await.unwrap();
    assert_eq!(
        control::detail(&state, id).await.unwrap().status,
        EpicStatus::Open
    );
    task_act(start()).await.unwrap();
    let task = state.read().await.tasks.get(draft).unwrap();
    assert_ne!(task.phase, Phase::Draft);
    assert_eq!(task.epic, Some(id));
}

#[tokio::test]
async fn a_close_that_canceled_refuses_drafts_joining_after() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "").await;
    // As if it joined after `cancel_all` listed the epic's tasks.
    let late = task_in(&state, Some(id)).await;
    let refused = control::close(&state, id, true).await.unwrap_err();
    assert!(refused.contains(&format!("task {late}")), "{refused}");
    assert_eq!(
        state.read().await.epics.get(id).unwrap().state,
        super::EpicState::Open
    );
    // Without canceling, a draft stays as the epic closes.
    control::close(&state, id, false).await.unwrap();
    assert_eq!(
        state.read().await.epics.get(id).unwrap().state,
        super::EpicState::Closed
    );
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

    // Starting into an epic it can't join changes nothing.
    let refused = act(
        draft,
        TaskAction::Start {
            request: Some(Box::new(crate::tasks::TaskRequest::Explicit(spec()))),
            epic: Some(Some(99)),
        },
    )
    .await;
    assert!(refused.is_err());
    let task = get(draft).await;
    assert_eq!(
        (task.phase, task.epic, task.title.as_str()),
        (Phase::Draft, Some(id), "In")
    );
    // Started, it waits for its dependency, still in the epic.
    act(
        draft,
        TaskAction::Start {
            request: None,
            epic: Some(Some(id)),
        },
    )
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

#[tokio::test]
async fn deleting_claims_the_epic_and_creating_lists_it_once_ready() {
    let (state, scratch) = app().await;
    let caller = TaskCaller::default();
    let id = epic(&state, "").await;
    let dir = state.read().await.epics.dir(id).unwrap();
    // While a deletion holds its claim, no task joins.
    state.read().await.epics.claim(id).unwrap();
    {
        let mgr = state.read().await;
        let joined = crate::tasks::submit_in(
            &mgr,
            crate::tasks::TaskRequest::Explicit(spec()),
            &[],
            true,
            Some(id),
        );
        assert!(joined.unwrap_err().contains("being deleted"));
    }
    state.read().await.epics.release(id);
    // A deletion that fails releases its claim, keeping the epic.
    let moved = scratch.path().join("moved");
    std::fs::rename(&dir, &moved).unwrap();
    std::fs::write(&dir, "not a folder").unwrap();
    assert!(control::act(&state, caller, id, EpicAction::Delete)
        .await
        .is_err());
    assert!(state.read().await.epics.get(id).is_some());
    let task = task_in(&state, Some(id)).await;
    std::fs::remove_file(&dir).unwrap();
    std::fs::rename(&moved, &dir).unwrap();
    // A finished task leaves with the epic.
    state
        .read()
        .await
        .tasks
        .update(task, |t| t.phase = Phase::Done);
    assert!(control::act(&state, caller, id, EpicAction::Delete)
        .await
        .unwrap()
        .is_none());
    assert_eq!(state.read().await.tasks.get(task).unwrap().epic, None);
    assert!(!dir.exists());

    // An epic whose folder can't be made is never listed.
    let mut events = state.read().await.events().subscribe();
    let blocked = scratch.path().join("blocked");
    std::fs::write(&blocked, "in the way").unwrap();
    state.read().await.epics.set_dir(blocked.join("epics"));
    let new = NewEpic {
        title: "Blocked".into(),
        body: String::new(),
        repo: None,
        planner: false,
        planner_starts: false,
        from_workspace: None,
    };
    assert!(control::create(&state, TaskCaller::default(), new)
        .await
        .is_err());
    assert!(state.read().await.epics.list().is_empty());
    while let Ok(message) = events.try_recv() {
        assert!(!message.contains("Blocked"), "{message}");
    }
}

#[tokio::test]
async fn numbers_skip_folders_left_behind() {
    let (state, scratch) = app().await;
    let id = epic(&state, "Keep me").await;
    let dir = state.read().await.epics.dir(id).unwrap();
    // epics.json lost: the old folder keeps its number.
    let mgr = manager();
    mgr.epics.set_dir(scratch.path().to_path_buf());
    let state = Arc::new(RwLock::new(mgr));
    let next = epic(&state, "").await;
    assert_ne!(next, id);
    assert!(std::fs::read_to_string(dir.join("index.md"))
        .unwrap()
        .contains("Keep me"));
}

#[tokio::test]
async fn titles_are_one_line() {
    let (state, _scratch) = app().await;
    let new = |title: &str| NewEpic {
        title: title.into(),
        body: String::new(),
        repo: None,
        planner: false,
        planner_starts: false,
        from_workspace: None,
    };
    let made = control::create(&state, TaskCaller::default(), new(" Ship\n  it\t"))
        .await
        .unwrap();
    assert_eq!(made.epic.epic.title, "Ship it");
    let dir = state.read().await.epics.dir(made.epic.epic.id).unwrap();
    assert!(std::fs::read_to_string(dir.join("index.md"))
        .unwrap()
        .starts_with("# Ship it\n"));
    let refused = control::create(&state, TaskCaller::default(), new("a\u{1b}[2Jb")).await;
    assert!(refused.unwrap_err().message.contains("control"));
    assert!(control::create(&state, TaskCaller::default(), new(" \n "))
        .await
        .is_err());
}

#[tokio::test]
async fn quotes_take_edits_not_yet_committed() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "See [notes](notes.md).").await;
    let before = write(&state, id, "notes.md", "Old.").await;
    let dir = state.read().await.epics.dir(id).unwrap();
    std::fs::write(dir.join("notes.md"), "New.").unwrap();
    let quoted = quote(&state, id).await;
    assert_ne!(quoted.commit, before);
    let docs = folder::docs_at(&dir, &quoted.commit).await.unwrap();
    assert_eq!(docs["notes.md"], "New.");
    // The listing's head follows.
    let epics = state.read().await.epics.clone();
    let view = epics.view(epics.get(id).unwrap());
    assert_eq!(view.head.as_deref(), Some(quoted.commit.as_str()));
}

#[tokio::test]
async fn resumed_chats_keep_their_epics_folder() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "").await;
    let task = task_in(&state, Some(id)).await;
    let quoted = quote(&state, id).await;
    let (pane, borrowed) = (Uuid::new_v4(), Uuid::new_v4());
    state.read().await.tasks.update(task, |t| {
        let mut adopted = launched(StepKind::Review, borrowed, Some(&quoted));
        adopted.new_agent = false;
        t.steps = vec![launched(StepKind::Implement, pane, Some(&quoted)), adopted];
    });
    let mgr = state.read().await;
    let dir = mgr.epics.dir(id).unwrap().to_string_lossy().into_owned();
    assert_eq!(super::context::agent_dirs(&mgr, pane), vec![dir]);
    assert!(super::context::agent_dirs(&mgr, borrowed).is_empty());
}

#[tokio::test]
async fn docs_open_over_the_docs_window_made_again_when_closed() {
    use crate::session::{SessionOwner, SystemTag};
    let (state, _scratch) = app().await;
    let id = epic(&state, "Goal").await;
    let owner = SessionOwner::Epic { id };
    let open = |doc: &str| EpicAction::OpenDoc { doc: doc.into() };
    state.write().await.create_session(None).await;
    let refused = control::act(&state, TaskCaller::default(), id, open("../x.md")).await;
    assert!(refused.is_err());
    assert_eq!(state.read().await.owned_session(owner), None);
    control::act(&state, TaskCaller::default(), id, open("index.md"))
        .await
        .unwrap();
    let dir = state.read().await.epics.dir(id).unwrap();
    let pane = {
        let mgr = state.read().await;
        let pane = mgr.owned_pane(owner, SystemTag::Docs).unwrap();
        let editor = &mgr.find_pane(pane).unwrap().editor;
        assert!(editor.shown);
        let index =
            crate::fs_ops::client_path(&crate::fs_ops::validate_path(&dir, "index.md").unwrap());
        assert_eq!(editor.active.as_deref(), Some(index.as_str()));
        let cwd = mgr.find_pane(pane).unwrap().pty.effective_cwd();
        assert_eq!(cwd, Some(crate::fs_ops::client_path(&dir)));
        // The editor's workspace is the folder, wherever the shell goes.
        let folder = Some(crate::fs_ops::client_path(&dir));
        assert_eq!(editor.root, folder);
        assert_eq!(mgr.editor_folder(mgr.find_pane(pane).unwrap()), folder);
        pane
    };
    // Listed paths are taken as they are, and must name a file in the folder.
    write(&state, id, " spaced.md", "# Spaced\n").await;
    write(&state, id, "spaced.md", "# Not it\n").await;
    control::act(&state, TaskCaller::default(), id, open(" spaced.md"))
        .await
        .unwrap();
    {
        let mgr = state.read().await;
        let editor = &mgr.find_pane(pane).unwrap().editor;
        let spaced =
            crate::fs_ops::client_path(&crate::fs_ops::validate_path(&dir, " spaced.md").unwrap());
        assert_eq!(editor.active.as_deref(), Some(spaced.as_str()));
    }
    std::fs::write(dir.join("notes.txt"), "text").unwrap();
    for wrong in [
        "",
        "missing.md",
        "/etc/hosts",
        "notes/../../x.md",
        "notes.txt",
    ] {
        let refused = control::act(&state, TaskCaller::default(), id, open(wrong)).await;
        assert!(refused.is_err(), "{wrong:?} opened");
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("/etc/hosts", dir.join("out.md")).unwrap();
        let refused = control::act(&state, TaskCaller::default(), id, open("out.md")).await;
        assert!(refused.is_err(), "a link out of the folder opened");
        std::fs::remove_file(dir.join("out.md")).unwrap();
    }
    // The same window opens the next.
    write(&state, id, "notes.md", "# Notes\n").await;
    control::act(&state, TaskCaller::default(), id, open("notes.md"))
        .await
        .unwrap();
    {
        let mgr = state.read().await;
        assert_eq!(mgr.owned_pane(owner, SystemTag::Docs), Some(pane));
        assert_eq!(mgr.find_pane(pane).unwrap().editor.files.len(), 3);
        let session = mgr.owned_session(owner).unwrap();
        let windows = mgr.sessions.iter().find(|s| s.id == session).unwrap();
        assert_eq!(windows.windows.len(), 1);
    }
    // Closed, it's made again.
    state.write().await.kill_pane_by_id(pane).unwrap();
    control::act(&state, TaskCaller::default(), id, open("notes.md"))
        .await
        .unwrap();
    let again = state
        .read()
        .await
        .owned_pane(owner, SystemTag::Docs)
        .unwrap();
    assert_ne!(again, pane);
    // Deleting the epic kills it with the session.
    control::act(&state, TaskCaller::default(), id, EpicAction::Delete)
        .await
        .unwrap();
    let mgr = state.read().await;
    assert_eq!(mgr.owned_session(owner), None);
    assert!(mgr.find_pane(again).is_none());
}

/// Writes a log with entries for `tasks`, each saying `Did N.`.
async fn log_entries(state: &AppState, epic: EpicId, tasks: &[TaskId]) -> String {
    let log: Vec<String> = tasks
        .iter()
        .map(|t| format!("## #{t} Task {t}: merged 2026-12-11\n\n### Implementation\n\nDid {t}.\n"))
        .collect();
    write(state, epic, folder::LOG, &log.join("\n")).await
}

async fn depend(state: &AppState, task: TaskId, on: &[TaskId]) {
    state.read().await.tasks.update(task, |t| {
        t.dependencies = on
            .iter()
            .map(|&task| crate::tasks::Dependency {
                task,
                on_cancel: Default::default(),
            })
            .collect();
    });
}

/// The block a new agent of `task`'s implementation gets now, and what it
/// quotes.
async fn new_agent_block(state: &AppState, task: TaskId) -> (String, Quoted) {
    let placed = state.read().await.tasks.placed(task).unwrap();
    let mut step = Step::new(StepKind::Implement, None, crate::tasks::tests::agent());
    step.quoted = super::context::quote_for(state, &placed, &step)
        .await
        .unwrap();
    let block = super::context::start(state, &placed, &step)
        .await
        .unwrap()
        .block
        .unwrap();
    (block, step.quoted.unwrap())
}

#[tokio::test]
async fn prompts_quote_the_log_entries_of_dependencies() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "Goal.").await;
    let epic_of = state.read().await.epics.get(id).unwrap();
    assert!(epic_of.by_reference.contains(folder::LOG));
    let first = task_in(&state, Some(id)).await;
    let second = task_in(&state, Some(id)).await;
    let unrelated = task_in(&state, Some(id)).await;
    let elsewhere = task_in(&state, None).await;
    let task = task_in(&state, Some(id)).await;
    depend(&state, task, &[second, first, elsewhere]).await;
    log_entries(&state, id, &[first, unrelated, second]).await;

    let (block, quoted) = new_agent_block(&state, task).await;
    // Only its dependencies in the epic, in their order.
    assert_eq!(quoted.dependencies, [second, first]);
    assert!(
        block.contains("- log.md: what finished tasks did and reported, 3 entries"),
        "{block}"
    );
    let section = block
        .split("Log entries of the tasks this task depends on:\n")
        .nth(1)
        .unwrap_or_else(|| panic!("{block}"));
    let section = section.split("\nThe epic's other tasks:").next().unwrap();
    assert_eq!(
        section,
        format!(
            "\n## #{second} Task {second}: merged 2026-12-11\n\n### Implementation\n\nDid {second}.\n\
\n## #{first} Task {first}: merged 2026-12-11\n\n### Implementation\n\nDid {first}.\n"
        )
    );
    assert!(!block.contains(&format!("Did {unrelated}.")));
    // A step keeps what it recorded, whatever its dependencies and the log
    // are since.
    depend(&state, task, &[unrelated]).await;
    log_entries(&state, id, &[unrelated]).await;
    let placed = state.read().await.tasks.placed(task).unwrap();
    let mut recorded = Step::new(StepKind::Implement, None, crate::tasks::tests::agent());
    recorded.quoted = Some(quoted.clone());
    let again = super::context::start(&state, &placed, &recorded)
        .await
        .unwrap()
        .block
        .unwrap();
    assert_eq!(again, block);
    depend(&state, task, &[second, first, elsewhere]).await;
    log_entries(&state, id, &[first, unrelated, second]).await;
    // Counted with the included docs.
    let docs_only = control::context(&state, id).await.unwrap().tokens;
    assert!(quoted.tokens.unwrap() > docs_only);
    let view = super::context::view(&state, &quoted).await.unwrap();
    assert_eq!(view.tokens(), quoted.tokens.unwrap());

    // With the log included in full, the entries are quoted once, in it.
    reference(&state, id, folder::LOG, false).await;
    let (block, quoted) = new_agent_block(&state, task).await;
    assert!(block.contains("<doc path=\"log.md\">"));
    assert!(!block.contains("Log entries of the tasks"));
    assert_eq!(block.matches(&format!("Did {first}.")).count(), 1);
    assert_eq!(
        quoted.tokens,
        Some(control::context(&state, id).await.unwrap().tokens)
    );

    reference(&state, id, folder::LOG, true).await;
    // A dependency the log has no entry of, as a compaction summarized it,
    // is named.
    write(
        &state,
        id,
        folder::LOG,
        &format!("## Summary of #{first}\n\nDid it all.\n\n## #{second} Task {second}: merged 2026-12-11\n\nDid {second}.\n"),
    )
    .await;
    let (block, _) = new_agent_block(&state, task).await;
    assert!(block.contains(&format!("Did {second}.")), "{block}");
    assert!(
        block.contains(&format!(
            "task {first} has no entry of its own in log.md, which may summarize it"
        )),
        "{block}"
    );
    assert!(block.contains(
        "- log.md: what finished tasks did and reported, a summary of earlier tasks and 1 entry since"
    ));

    // A task without dependencies gets no entries.
    let (block, _) = new_agent_block(&state, unrelated).await;
    assert!(!block.contains("Log entries of the tasks"));
    assert!(!block.contains(&format!("Did {first}.")));
}

#[tokio::test]
async fn follow_ups_list_a_longer_log_without_its_entries() {
    let (state, _scratch) = app().await;
    let id = epic(&state, "Goal.").await;
    let first = task_in(&state, Some(id)).await;
    let later = task_in(&state, Some(id)).await;
    let task = task_in(&state, Some(id)).await;
    depend(&state, task, &[first]).await;
    log_entries(&state, id, &[first]).await;
    let (_, seen) = new_agent_block(&state, task).await;
    let pane = Uuid::new_v4();
    let fix = Step::new(StepKind::Fix, Some(0), crate::tasks::tests::agent());
    state.read().await.tasks.update(task, |t| {
        t.phase = Phase::Running;
        t.implementer_pane = Some(pane);
        t.steps = vec![
            launched(StepKind::Implement, pane, Some(&seen)),
            launched(StepKind::Review, Uuid::new_v4(), Some(&seen)),
            fix.clone(),
        ];
    });
    let placed = state.read().await.tasks.placed(task).unwrap();
    // Nothing changed: nothing, dependencies' entries included.
    let now = super::context::quote_for(&state, &placed, &fix)
        .await
        .unwrap();
    assert_eq!(now.as_ref(), Some(&seen));
    let context = super::context::follow_up(&state, &placed, &fix, now.as_ref())
        .await
        .unwrap();
    assert_eq!(context, Default::default());
    // Another task logged: the log listed with its new count, not a diff.
    log_entries(&state, id, &[first, later]).await;
    let now = super::context::quote_for(&state, &placed, &fix)
        .await
        .unwrap();
    let context = super::context::follow_up(&state, &placed, &fix, now.as_ref())
        .await
        .unwrap();
    assert!(context.block.is_none());
    let changes = context.changes.unwrap();
    assert!(
        changes.contains("- log.md: what finished tasks did and reported, 2 entries"),
        "{changes}"
    );
    assert!(!changes.contains("```diff"), "{changes}");
    assert!(!changes.contains(&format!("Did {later}.")), "{changes}");
    assert!(!changes.contains(&format!("Did {first}.")), "{changes}");
}
