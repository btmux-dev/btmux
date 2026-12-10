//! Compactions: their worktree, the merge that accepts them, and the runner
//! that starts, watches, and resumes their agent.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use tokio::sync::RwLock;
use uuid::Uuid;

use super::compact::{self, CompactionPhase, Runner};
use super::control::{self, EpicAction, NewEpic};
use super::folder::{self, Merge, Resolution};
use super::{EpicId, Scratch};
use crate::chat::event::{ChatEvent, SeqEvent, TurnEnd};
use crate::tasks::control::TaskCaller;
use crate::AppState;

const LOG: &str = "## #4 Schema: merged 2026-12-01\n\nChose SQLite, after much back and forth.\n";

async fn app() -> (AppState, Scratch, EpicId) {
    let scratch = Scratch::new();
    let mut mgr = crate::tasks::tests::manager();
    // Not the last, so the agent's can close.
    mgr.create_session(None).await;
    mgr.epics.set_dir(scratch.path().to_path_buf());
    let state: AppState = Arc::new(RwLock::new(mgr));
    let new = NewEpic {
        title: "Storage".into(),
        body: "Move the docs to [the design](design.md).".into(),
        repo: None,
    };
    let id = control::create(&state, new).await.unwrap().epic.epic.id;
    let dir = state.read().await.epics.dir(id).unwrap();
    std::fs::write(
        dir.join("design.md"),
        "# Design\n\nA long story of how we got here.\n\nDecided: SQLite.\n",
    )
    .unwrap();
    std::fs::write(dir.join(folder::LOG), LOG).unwrap();
    super::watch::commit_edits(&state.read().await.epics, id).await;
    (state, scratch, id)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn read(dir: &Path, path: &str) -> String {
    std::fs::read_to_string(dir.join(path)).unwrap()
}

#[tokio::test]
async fn worktrees_come_and_go_with_their_branch() {
    let (state, _scratch, id) = app().await;
    let dir = state.read().await.epics.dir(id).unwrap();
    let base = folder::head(&dir).await.unwrap();
    let tree = dir.parent().unwrap().join(folder::COMPACTIONS).join("1-1");
    folder::add_worktree(&dir, &tree, "compact-1", &base)
        .await
        .unwrap();
    // Again: nothing to do.
    folder::add_worktree(&dir, &tree, "compact-1", &base)
        .await
        .unwrap();
    assert_eq!(read(&tree, "design.md"), read(&dir, "design.md"));
    assert_eq!(git(&tree, &["branch", "--show-current"]), "compact-1");

    // Nothing changed: the head is the base.
    let message = "Compact design.md";
    assert_eq!(
        folder::squash_worktree(&tree, &base, message)
            .await
            .unwrap(),
        base
    );
    // Edits and the agent's own commits end up as one commit on the base.
    std::fs::write(tree.join("design.md"), "# Design\n\nDecided: SQLite.\n").unwrap();
    git(&tree, &["add", "-A"]);
    git(
        &tree,
        &[
            "-c",
            "user.name=a",
            "-c",
            "user.email=a@b",
            "commit",
            "-qm",
            "Mine",
        ],
    );
    std::fs::write(tree.join(folder::LOG), "## Summary of #4\n\nSQLite.\n").unwrap();
    let head = folder::squash_worktree(&tree, &base, message)
        .await
        .unwrap();
    assert_eq!(git(&tree, &["rev-parse", "HEAD~1"]), base);
    assert_eq!(git(&tree, &["log", "-1", "--format=%s"]), message);
    // Squashed already.
    assert_eq!(
        folder::squash_worktree(&tree, &base, message)
            .await
            .unwrap(),
        head
    );

    // A folder left behind without Git knowing it goes too.
    folder::remove_worktree(&dir, &tree, "compact-1")
        .await
        .unwrap();
    assert!(!tree.exists());
    assert_eq!(git(&dir, &["branch", "--list", "compact-1"]), "");
    std::fs::create_dir_all(&tree).unwrap();
    folder::remove_worktree(&dir, &tree, "compact-1")
        .await
        .unwrap();
    assert!(!tree.exists());
    // The folder's own history stays HEAD's.
    assert_eq!(folder::head(&dir).await.unwrap(), base);
}

/// A compacted branch of the folder, from its head, with the docs rewritten.
async fn compacted(dir: &Path, docs: &[(&str, &str)]) -> (String, String) {
    let base = folder::head(dir).await.unwrap();
    let tree = dir.parent().unwrap().join(folder::COMPACTIONS).join("x");
    folder::add_worktree(dir, &tree, "compact-9", &base)
        .await
        .unwrap();
    for (path, text) in docs {
        std::fs::write(tree.join(path), text).unwrap();
    }
    let head = folder::squash_worktree(&tree, &base, "Compact")
        .await
        .unwrap();
    (base, head)
}

async fn edit(dir: &Path, path: &str, text: &str) {
    std::fs::write(dir.join(path), text).unwrap();
    assert!(folder::commit(dir, "Edit").await.unwrap());
}

#[tokio::test]
async fn accepting_merges_one_commit_and_keeps_edits_made_meanwhile() {
    let (state, _scratch, id) = app().await;
    let dir = state.read().await.epics.dir(id).unwrap();
    let short = "# Design\n\nDecided: SQLite.\n";
    let summary = "## Summary of #4\n\nSQLite.\n";
    compacted(&dir, &[("design.md", short), (folder::LOG, summary)]).await;
    // Meanwhile: a new doc, and a log entry appended.
    edit(&dir, "notes.md", "# Notes\n").await;
    let entry = "## #5 API: merged 2026-12-02\n\nAdded the API.\n";
    edit(&dir, folder::LOG, &format!("{LOG}\n{entry}")).await;
    let before = folder::head(&dir).await.unwrap();

    let merged = folder::merge_squash(&dir, "compact-9", "Compact docs", &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(merged, Merge::Merged(true));
    assert_eq!(read(&dir, "design.md"), short);
    assert_eq!(read(&dir, "notes.md"), "# Notes\n");
    // The compacted log, then the entry appended meanwhile.
    assert_eq!(read(&dir, folder::LOG), format!("{summary}\n{entry}"));
    // One commit on the folder's history, not a merge.
    assert_eq!(git(&dir, &["rev-parse", "HEAD~1"]), before);
    assert_eq!(git(&dir, &["log", "-1", "--format=%s"]), "Compact docs");
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");

    // Reverting it brings every original back.
    let accepted = folder::head(&dir).await.unwrap();
    folder::revert(&dir, &accepted).await.unwrap();
    assert!(read(&dir, "design.md").contains("A long story"));
    assert_eq!(read(&dir, folder::LOG), format!("{LOG}\n{entry}"));
}

#[tokio::test]
async fn conflicts_merge_nothing_until_each_has_a_side() {
    let (state, _scratch, id) = app().await;
    let dir = state.read().await.epics.dir(id).unwrap();
    let short = "# Design\n\nDecided: SQLite.\n";
    compacted(&dir, &[("design.md", short), ("index.md", "# Storage\n")]).await;
    // Meanwhile, the same lines.
    let edited = "# Design\n\nA long story, now longer.\n\nDecided: SQLite.\n";
    edit(&dir, "design.md", edited).await;
    edit(&dir, "index.md", "# Storage, edited\n").await;
    let before = folder::head(&dir).await.unwrap();

    let refused = folder::merge_squash(&dir, "compact-9", "Compact", &BTreeMap::new())
        .await
        .unwrap();
    assert_eq!(
        refused,
        Merge::Conflicts(vec!["design.md".into(), "index.md".into()])
    );
    // The folder is as it was, in no merge.
    assert_eq!(folder::head(&dir).await.unwrap(), before);
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    assert_eq!(folder::busy(&dir).await.unwrap(), None);
    assert_eq!(read(&dir, "design.md"), edited);

    // One side isn't enough.
    let one = BTreeMap::from([("design.md".to_string(), Resolution::Current)]);
    let refused = folder::merge_squash(&dir, "compact-9", "Compact", &one)
        .await
        .unwrap();
    assert!(matches!(refused, Merge::Conflicts(_)));
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");

    let both = BTreeMap::from([
        ("design.md".to_string(), Resolution::Current),
        ("index.md".to_string(), Resolution::Compacted),
    ]);
    let merged = folder::merge_squash(&dir, "compact-9", "Compact", &both)
        .await
        .unwrap();
    assert_eq!(merged, Merge::Merged(true));
    assert_eq!(read(&dir, "design.md"), edited);
    assert_eq!(read(&dir, "index.md"), "# Storage\n");
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    assert_eq!(folder::busy(&dir).await.unwrap(), None);
}

async fn phase(state: &AppState, id: EpicId) -> Option<compact::Compaction> {
    state.read().await.epics.get(id).unwrap().compaction
}

/// Plays a host for `pane`'s chat that ran one turn, ending `reason`.
async fn turn(state: &AppState, pane: Uuid, session: Option<&str>, reason: TurnEnd) -> u64 {
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mgr = state.read().await;
    // A resumed host keeps its chat.
    let known = mgr
        .find_pane(pane)
        .and_then(|p| p.chat.as_ref())
        .map(|c| c.id);
    let chat = crate::chat::store::PaneChat {
        id: known.unwrap_or_else(Uuid::new_v4),
        agent: crate::tasks::AgentCli::Claude,
        session_id: session.map(str::to_owned),
    };
    let conn = mgr.chats.attach(pane, chat, true, tx).1;
    let start = mgr.chats.last_seq(pane).unwrap_or(0);
    let events = [
        ChatEvent::TurnStarted,
        ChatEvent::TurnEnded {
            reason,
            usage: None,
            message: None,
        },
    ];
    let events = events
        .into_iter()
        .enumerate()
        .map(|(i, event)| SeqEvent {
            seq: start + 1 + i as u64,
            at: 0,
            event,
        })
        .collect();
    mgr.chats.host_events(pane, conn, events);
    conn
}

#[cfg(unix)]
#[tokio::test]
async fn the_runner_starts_the_agent_and_shows_what_it_did() {
    let (state, scratch, id) = app().await;
    let caller = TaskCaller::default();
    let compact = |doc: Option<&str>| EpicAction::Compact {
        doc: doc.map(str::to_owned),
    };
    let missing = control::act(&state, caller, id, compact(Some("nope.md"))).await;
    assert!(missing.unwrap_err().contains("no doc nope.md"));
    // A pending edit is committed first, so the compaction starts from it.
    let dir = state.read().await.epics.dir(id).unwrap();
    std::fs::write(dir.join("index.md"), "# Storage\n\nEdited.\n").unwrap();
    control::act(&state, caller, id, compact(None))
        .await
        .unwrap();
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.phase, CompactionPhase::Starting);
    assert_eq!(c.docs, ["index.md", "design.md", "log.md"]);
    assert_eq!(c.base, folder::head(&dir).await.unwrap());
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    // One at a time.
    let again = control::act(&state, caller, id, compact(Some("design.md"))).await;
    assert!(again.unwrap_err().contains("compaction already"));

    let mut runner = Runner::default();
    runner.pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.phase, CompactionPhase::Running, "{:?}", c.error);
    let pane = c.pane.unwrap();
    let tree = Path::new(&c.worktree);
    assert!(tree.starts_with(scratch.path().join(folder::COMPACTIONS)));
    assert_eq!(git(tree, &["branch", "--show-current"]), "compact-1");
    let launch = state.read().await.chats.take_launch(pane).unwrap();
    let prompt = launch.prompt.unwrap();
    assert!(prompt.contains("- design.md\n"), "{prompt}");
    assert!(prompt.contains("one summary entry"), "{prompt}");
    assert!(state.read().await.epics.compacting_pane(pane) == Some(id));
    {
        let mgr = state.read().await;
        let session = mgr.sessions.iter().find(|s| s.name == "epics").unwrap();
        assert!(session.windows.iter().any(|w| w.name == "E1 compact-1"));
    }
    // Accepting waits for the agent.
    let early = control::act(
        &state,
        caller,
        id,
        EpicAction::Accept {
            resolutions: BTreeMap::new(),
        },
    )
    .await;
    assert!(early.unwrap_err().contains("still working"));

    // The agent works, then its turn ends.
    std::fs::write(tree.join("design.md"), "# Design\n\nDecided: SQLite.\n").unwrap();
    std::fs::write(tree.join("log.md"), "## Summary of #4\n\nSQLite.\n").unwrap();
    turn(&state, pane, Some("s1"), TurnEnd::Done).await;
    runner.pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.phase, CompactionPhase::Review);
    assert_eq!(c.error, None);
    let design = c.counts.iter().find(|d| d.path == "design.md").unwrap();
    assert!(design.after.unwrap() < design.before.unwrap());
    let index = c.counts.iter().find(|d| d.path == "index.md").unwrap();
    assert_eq!(index.before, index.after);
    let review = compact::review(&state.read().await.epics, id)
        .await
        .unwrap();
    let files: Vec<_> = review
        .diff
        .unwrap()
        .files
        .into_iter()
        .map(|f| f.diff.path)
        .collect();
    assert_eq!(files, ["design.md", "log.md"]);
    // Nothing reaches the folder before it's accepted.
    assert!(read(&dir, "design.md").contains("A long story"));

    // Edited meanwhile, and accepted from its own pane: refused.
    std::fs::write(dir.join("notes.md"), "# Notes\n").unwrap();
    let own = TaskCaller {
        pane: Some(pane),
        peer: None,
    };
    let accept = || EpicAction::Accept {
        resolutions: BTreeMap::new(),
    };
    assert!(control::act(&state, own, id, accept()).await.is_err());
    control::act(&state, caller, id, accept()).await.unwrap();
    assert_eq!(phase(&state, id).await, None);
    assert_eq!(read(&dir, "design.md"), "# Design\n\nDecided: SQLite.\n");
    assert_eq!(read(&dir, "notes.md"), "# Notes\n");
    assert!(!tree.exists());
    assert_eq!(git(&dir, &["branch", "--list", "compact-1"]), "");
    let view = state
        .read()
        .await
        .epics
        .view(state.read().await.epics.get(id).unwrap());
    assert_eq!(view.head, folder::head(&dir).await);

    // The next is numbered on, and discarding leaves the folder alone.
    control::act(&state, caller, id, compact(Some("log.md")))
        .await
        .unwrap();
    runner.pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.number, 2);
    let head = folder::head(&dir).await;
    control::act(&state, caller, id, EpicAction::Discard)
        .await
        .unwrap();
    assert_eq!(phase(&state, id).await, None);
    assert!(!Path::new(&c.worktree).exists());
    assert_eq!(folder::head(&dir).await, head);
    // Its agent's pane closes.
    for _ in 0..100 {
        if state.read().await.find_pane(c.pane.unwrap()).is_none() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(state.read().await.find_pane(c.pane.unwrap()).is_none());
}

#[cfg(unix)]
#[tokio::test]
async fn a_restart_resumes_the_agent_once_then_shows_what_it_did() {
    let (state, _scratch, id) = app().await;
    let caller = TaskCaller::default();
    let compact = EpicAction::Compact {
        doc: Some("design.md".into()),
    };
    control::act(&state, caller, id, compact).await.unwrap();
    Runner::default().pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    let pane = c.pane.unwrap();
    state.read().await.chats.take_launch(pane);
    // Its chat had a session, then btmux restarted: no host, no program.
    let conn = turn(&state, pane, Some("session-1"), TurnEnd::Interrupted).await;
    {
        let mut mgr = state.write().await;
        mgr.chats.detach(pane, conn);
        let chat = mgr.chats.info(pane);
        mgr.find_pane_mut(pane).unwrap().chat = chat;
    }
    let tree = Path::new(&c.worktree).to_path_buf();
    std::fs::write(tree.join("design.md"), "# Design\n").unwrap();
    idle(&state, pane).await;

    // A new runner, as after a restart, resumes the agent's session.
    let mut runner = Runner::default();
    runner.pass(&state).await;
    let launch = state.read().await.chats.take_launch(pane).unwrap();
    assert_eq!(launch.resume.as_deref(), Some("session-1"));
    assert!(launch.prompt.unwrap().contains("btmux restarted"));
    assert_eq!(
        phase(&state, id).await.unwrap().phase,
        CompactionPhase::Running
    );

    // Its turn ends after it was resumed: the review shows what it did.
    turn(&state, pane, Some("session-1"), TurnEnd::Done).await;
    runner.pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.phase, CompactionPhase::Review);
    assert_eq!(c.counts[0].path, "design.md");
    assert!(c.counts[0].after < c.counts[0].before);

    // Its window closed while it worked again: shown, with why.
    set_running(&state, id).await;
    {
        let mut mgr = state.write().await;
        mgr.chats.pane_closed(pane, None, |_| false);
        mgr.kill_pane_by_id(pane).unwrap();
    }
    runner.pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.phase, CompactionPhase::Review);
    assert!(c.error.unwrap().contains("window closed"));
    control::act(&state, caller, id, EpicAction::Discard)
        .await
        .unwrap();
    assert!(!tree.exists());
}

/// Waits until no program runs in `pane`, as after a restart.
async fn idle(state: &AppState, pane: Uuid) {
    for _ in 0..200 {
        let running = state
            .read()
            .await
            .find_pane(pane)
            .is_some_and(|p| p.pty.foreground_program().is_some());
        if !running {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("a program still runs in the pane");
}

async fn set_running(state: &AppState, id: EpicId) {
    state.read().await.epics.update(id, |epic| {
        epic.compaction.as_mut().unwrap().phase = CompactionPhase::Running;
    });
}

#[tokio::test]
async fn deleting_an_epic_discards_its_compaction() {
    let (state, _scratch, id) = app().await;
    let caller = TaskCaller::default();
    let compact = EpicAction::Compact { doc: None };
    control::act(&state, caller, id, compact).await.unwrap();
    let dir = state.read().await.epics.dir(id).unwrap();
    let c = phase(&state, id).await.unwrap();
    let tree = Path::new(&c.worktree);
    folder::add_worktree(&dir, tree, &c.branch(), &c.base)
        .await
        .unwrap();
    control::act(&state, caller, id, EpicAction::Delete)
        .await
        .unwrap();
    assert!(!tree.exists());
    assert!(state.read().await.epics.get(id).is_none());
}
