//! Compactions: their worktree, the merge that accepts them, and the runner
//! that starts, watches, and resumes their agent.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use tokio::sync::RwLock;
#[cfg(unix)]
use uuid::Uuid;

use super::compact::{self, Compaction, CompactionPhase, Runner};
use super::control::{self, EpicAction, NewEpic};
use super::folder::{self, Merged, Resolution};
use super::{EpicId, Scratch};
#[cfg(unix)]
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
        planner: false,
        planner_starts: false,
        from_workspace: None,
    };
    let id = control::create(&state, TaskCaller::default(), new)
        .await
        .unwrap()
        .epic
        .epic
        .id;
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

    // Reset behind its base, it's put back on it.
    git(&tree, &["reset", "-q", "--hard", &format!("{base}~1")]);
    let reset = folder::squash_worktree(&tree, &base, message)
        .await
        .unwrap();
    assert_eq!(git(&tree, &["rev-parse", "HEAD~1"]), base);
    assert_ne!(reset, head);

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

/// Merges `head` into the folder as Accept does.
async fn merge(
    dir: &Path,
    base: &str,
    head: &str,
    resolutions: &BTreeMap<String, Resolution>,
) -> Merged {
    let now = folder::head(dir).await.unwrap();
    let merged = folder::merge_compaction(dir, base, &now, head, "Compact docs", resolutions)
        .await
        .unwrap();
    if let Merged::Commit(Some(commit)) = &merged {
        folder::apply(dir, &now, commit).await.unwrap();
    }
    merged
}

#[tokio::test]
async fn accepting_merges_one_commit_and_keeps_edits_made_meanwhile() {
    let (state, _scratch, id) = app().await;
    let dir = state.read().await.epics.dir(id).unwrap();
    let short = "# Design\n\nDecided: SQLite.\n";
    let summary = "## Summary of #4\n\nSQLite.\n";
    let (base, head) = compacted(&dir, &[("design.md", short), (folder::LOG, summary)]).await;
    // Meanwhile: a new doc, and a log entry appended.
    edit(&dir, "notes.md", "# Notes\n").await;
    let entry = "## #5 API: merged 2026-12-02\n\nAdded the API.\n";
    edit(&dir, folder::LOG, &format!("{LOG}\n{entry}")).await;
    let before = folder::head(&dir).await.unwrap();

    let none = BTreeMap::new();
    let Merged::Commit(Some(commit)) =
        folder::merge_compaction(&dir, &base, &before, &head, "Compact docs", &none)
            .await
            .unwrap()
    else {
        panic!("nothing to merge");
    };
    // Nothing touches the checkout until it's applied, and an edit there
    // to a doc it changes refuses it.
    assert_eq!(folder::head(&dir).await.unwrap(), before);
    std::fs::write(dir.join("design.md"), "# Design, edited\n").unwrap();
    assert!(folder::apply(&dir, &before, &commit).await.is_err());
    assert_eq!(read(&dir, "design.md"), "# Design, edited\n");
    assert_eq!(folder::head(&dir).await.unwrap(), before);
    git(&dir, &["checkout", "--", "design.md"]);
    // One to another doc stays out of it, for its own commit.
    std::fs::write(dir.join("notes.md"), "# Notes, edited\n").unwrap();
    folder::apply(&dir, &before, &commit).await.unwrap();
    assert_eq!(git(&dir, &["status", "--porcelain"]), "M notes.md");
    assert_eq!(git(&dir, &["show", "HEAD:notes.md"]), "# Notes");
    assert_eq!(read(&dir, "notes.md"), "# Notes, edited\n");
    assert!(folder::commit(&dir, "Edit notes").await.unwrap());

    assert_eq!(read(&dir, "design.md"), short);
    // The compacted log, then the entry appended meanwhile.
    assert_eq!(read(&dir, folder::LOG), format!("{summary}\n{entry}"));
    // One commit on the folder's history, not a merge.
    assert_eq!(git(&dir, &["rev-parse", "HEAD~2"]), before);
    assert_eq!(git(&dir, &["rev-parse", "HEAD~1"]), commit);
    assert_eq!(
        git(&dir, &["log", "-1", "--format=%s", &commit]),
        "Compact docs"
    );
    assert!(folder::holds(&dir, &commit).await.unwrap());

    // Reverting it brings every original back.
    folder::revert(&dir, &commit).await.unwrap();
    assert!(read(&dir, "design.md").contains("A long story"));
    assert_eq!(read(&dir, folder::LOG), format!("{LOG}\n{entry}"));
}

#[tokio::test]
async fn conflicts_merge_nothing_until_each_has_a_side() {
    let (state, _scratch, id) = app().await;
    let dir = state.read().await.epics.dir(id).unwrap();
    let short = "# Design\n\nSQLite.\n";
    let (base, head) = compacted(&dir, &[("design.md", short), ("index.md", "# Storage\n")]).await;
    // Meanwhile, the same lines; appending to a doc other than the log
    // conflicts too.
    let edited = format!("{}\nAlso WAL.\n", read(&dir, "design.md"));
    edit(&dir, "design.md", &edited).await;
    edit(&dir, "index.md", "# Storage, edited\n").await;
    let before = folder::head(&dir).await.unwrap();

    let refused = merge(&dir, &base, &head, &BTreeMap::new()).await;
    assert_eq!(
        refused,
        Merged::Conflicts(vec!["design.md".into(), "index.md".into()])
    );
    // The folder is as it was, in no merge.
    let untouched = || async {
        assert_eq!(folder::head(&dir).await.unwrap(), before);
        assert_eq!(git(&dir, &["status", "--porcelain"]), "");
        assert_eq!(folder::busy(&dir).await.unwrap(), None);
        assert!(!dir.join(".git/SQUASH_MSG").exists());
        assert_eq!(read(&dir, "design.md"), edited);
    };
    untouched().await;

    // One side isn't enough.
    let one = BTreeMap::from([("design.md".to_string(), Resolution::Current)]);
    let refused = merge(&dir, &base, &head, &one).await;
    assert!(matches!(refused, Merged::Conflicts(_)));
    untouched().await;

    let both = BTreeMap::from([
        ("design.md".to_string(), Resolution::Current),
        ("index.md".to_string(), Resolution::Compacted),
    ]);
    let merged = merge(&dir, &base, &head, &both).await;
    assert!(matches!(merged, Merged::Commit(Some(_))));
    assert_eq!(read(&dir, "design.md"), edited);
    assert_eq!(read(&dir, "index.md"), "# Storage\n");
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    assert_eq!(folder::busy(&dir).await.unwrap(), None);
}

async fn phase(state: &AppState, id: EpicId) -> Option<compact::Compaction> {
    state.read().await.epics.get(id).unwrap().compaction
}

/// Plays a host for `pane`'s chat that ran one turn, ending `reason`.
#[cfg(unix)]
async fn turn(state: &AppState, pane: Uuid, session: Option<&str>, reason: TurnEnd) -> u64 {
    let ended = ChatEvent::TurnEnded {
        reason,
        usage: None,
        message: None,
    };
    host(state, pane, session, vec![ChatEvent::TurnStarted, ended]).await
}

/// Plays a host for `pane`'s chat that sent `events`.
#[cfg(unix)]
async fn host(state: &AppState, pane: Uuid, session: Option<&str>, events: Vec<ChatEvent>) -> u64 {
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
    // Every included doc: the log too, once included in full.
    let include = EpicAction::Include {
        doc: folder::LOG.into(),
    };
    control::act(&state, caller, id, include).await.unwrap();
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
        let owner = crate::session::SessionOwner::Epic { id };
        let session = mgr.owned_session(owner).unwrap();
        let session = mgr.sessions.iter().find(|s| s.id == session).unwrap();
        assert_eq!(session.name, "Epic #1");
        assert!(session.windows.iter().any(|w| w.name == "E1 compact-1"));
    }
    // Accepting waits for the agent.
    let early = control::act(&state, caller, id, accept(&c, "x")).await;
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
    let head = c.head.clone().unwrap();
    assert!(control::act(&state, own, id, accept(&c, &head))
        .await
        .is_err());
    // Not the commit shown, or not this compaction.
    let stale = control::act(&state, caller, id, accept(&c, &c.base)).await;
    assert!(stale.unwrap_err().contains("changed since"));
    let other = Compaction {
        number: 7,
        ..c.clone()
    };
    let other = control::act(&state, caller, id, accept(&other, &head)).await;
    assert!(other.unwrap_err().contains("not compact-7"));
    control::act(&state, caller, id, accept(&c, &head))
        .await
        .unwrap();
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
    let wrong = control::act(&state, caller, id, EpicAction::Discard { number: 1 }).await;
    assert!(wrong.is_err());
    control::act(&state, caller, id, EpicAction::Discard { number: 2 })
        .await
        .unwrap();
    assert_eq!(phase(&state, id).await, None);
    assert!(!Path::new(&c.worktree).exists());
    assert_eq!(folder::head(&dir).await, head);
    // Its agent's pane closed first.
    assert!(state.read().await.find_pane(c.pane.unwrap()).is_none());
}

fn accept(c: &Compaction, head: &str) -> EpicAction {
    EpicAction::Accept {
        number: c.number,
        head: head.into(),
        current: c.conflicts_at.clone(),
        resolutions: BTreeMap::new(),
    }
}

/// Starts compacting `doc` and puts what `docs` say in its worktree up for
/// review, as if its agent had.
async fn reviewing(state: &AppState, id: EpicId, doc: &str, docs: &[(&str, &str)]) -> Compaction {
    let compact = EpicAction::Compact {
        doc: Some(doc.into()),
    };
    control::act(state, TaskCaller::default(), id, compact)
        .await
        .unwrap();
    let epics = state.read().await.epics.clone();
    let dir = epics.dir(id).unwrap();
    let c = phase(state, id).await.unwrap();
    let tree = Path::new(&c.worktree);
    folder::add_worktree(&dir, tree, &c.branch(), &c.base)
        .await
        .unwrap();
    for (path, text) in docs {
        std::fs::write(tree.join(path), text).unwrap();
    }
    compact::to_review(&epics, id, &c, None).await.unwrap();
    phase(state, id).await.unwrap()
}

#[tokio::test]
async fn accept_takes_only_what_was_reviewed() {
    let (state, _scratch, id) = app().await;
    let caller = TaskCaller::default();
    let dir = state.read().await.epics.dir(id).unwrap();
    // It changed a doc it wasn't asked to.
    let short = "# Design\n\nSQLite.\n";
    let c = reviewing(
        &state,
        id,
        "design.md",
        &[("design.md", short), ("index.md", "# S\n")],
    )
    .await;
    assert_eq!(c.phase, CompactionPhase::Review);
    assert_eq!(c.unexpected, ["index.md"]);
    let head = c.head.clone().unwrap();
    let refused = control::act(&state, caller, id, accept(&c, &head)).await;
    assert!(refused.unwrap_err().contains("wasn't asked to"), "{c:?}");

    // Undone in its worktree after the review: shown again, not merged.
    let tree = Path::new(&c.worktree);
    git(tree, &["checkout", &c.base, "--", "index.md"]);
    let refused = control::act(&state, caller, id, accept(&c, &head)).await;
    assert!(refused.unwrap_err().contains("changed since"));
    let c = phase(&state, id).await.unwrap();
    assert_ne!(c.head.as_deref(), Some(head.as_str()));
    assert!(c.unexpected.is_empty());
    assert_eq!(folder::head(&dir).await.unwrap(), c.base);

    // A conflict, then sides chosen for a folder that changed since.
    let edited = format!("{}\nAlso WAL.\n", read(&dir, "design.md"));
    edit(&dir, "design.md", &edited).await;
    let head = c.head.clone().unwrap();
    let refused = control::act(&state, caller, id, accept(&c, &head)).await;
    assert!(refused.unwrap_err().contains("conflict"));
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.conflicts, ["design.md"]);
    let shown = c.conflicts_at.clone().unwrap();
    assert_eq!(folder::head(&dir).await.unwrap(), shown);
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    assert_eq!(folder::busy(&dir).await.unwrap(), None);
    let review = compact::review(&state.read().await.epics, id)
        .await
        .unwrap();
    let meanwhile = review.meanwhile.unwrap();
    assert_eq!(meanwhile.files[0].diff.path, "design.md");

    let compacted = EpicAction::Accept {
        number: c.number,
        head: head.clone(),
        current: Some(shown.clone()),
        resolutions: BTreeMap::from([("design.md".to_string(), Resolution::Compacted)]),
    };
    let later = format!("{edited}\nAnd backups.\n");
    edit(&dir, "design.md", &later).await;
    let refused = control::act(&state, caller, id, compacted.clone()).await;
    assert!(refused.unwrap_err().contains("conflict"));
    let c = phase(&state, id).await.unwrap();
    assert_ne!(c.conflicts_at, Some(shown));
    assert_eq!(read(&dir, "design.md"), later);

    // Chosen for the folder as shown: merged.
    let compacted = EpicAction::Accept {
        number: c.number,
        head,
        current: c.conflicts_at.clone(),
        resolutions: BTreeMap::from([("design.md".to_string(), Resolution::Compacted)]),
    };
    control::act(&state, caller, id, compacted).await.unwrap();
    assert_eq!(read(&dir, "design.md"), short);
    assert_eq!(phase(&state, id).await, None);
}

#[tokio::test]
async fn an_accept_cut_short_leaves_the_folder_clean() {
    let (state, _scratch, id) = app().await;
    let caller = TaskCaller::default();
    let epics = state.read().await.epics.clone();
    let dir = epics.dir(id).unwrap();
    let summary = "## Summary of #4\n\nSQLite.\n";
    let c = reviewing(&state, id, folder::LOG, &[(folder::LOG, summary)]).await;
    let head = c.head.clone().unwrap();
    let entry = "## #5 API: merged 2026-12-02\n\nAdded the API.\n";
    edit(&dir, folder::LOG, &format!("{LOG}\n{entry}")).await;
    // Stopped after updating the checkout, before the folder's head moved.
    let now = folder::head(&dir).await.unwrap();
    let none = BTreeMap::new();
    let Merged::Commit(Some(commit)) =
        folder::merge_compaction(&dir, &c.base, &now, &head, "Compact", &none)
            .await
            .unwrap()
    else {
        panic!("nothing to merge");
    };
    epics.update(id, |epic| {
        epic.compaction.as_mut().unwrap().applying = Some(commit.clone());
    });
    git(&dir, &["read-tree", "-m", "-u", &now, &commit]);
    assert_eq!(folder::busy(&dir).await.unwrap(), None);
    // After a restart the watcher commits it, and Accept finds it there.
    super::watch::commit_edits(&epics, id).await;
    let merged = format!("{summary}\n{entry}");
    assert_eq!(read(&dir, folder::LOG), merged);
    control::act(&state, caller, id, accept(&c, &head))
        .await
        .unwrap();
    assert_eq!(phase(&state, id).await, None);
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    assert_eq!(read(&dir, folder::LOG), merged);

    // A conflicting one, then a discard: the folder holds neither.
    let c = reviewing(&state, id, "design.md", &[("design.md", "# D\n")]).await;
    edit(&dir, "design.md", "# Design, edited\n").await;
    let refused = control::act(&state, caller, id, accept(&c, c.head.as_ref().unwrap())).await;
    assert!(refused.is_err());
    assert_eq!(git(&dir, &["status", "--porcelain"]), "");
    assert_eq!(folder::busy(&dir).await.unwrap(), None);
    control::act(&state, caller, id, EpicAction::Discard { number: c.number })
        .await
        .unwrap();
    assert_eq!(read(&dir, "design.md"), "# Design, edited\n");
    assert!(!Path::new(&c.worktree).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn cleanup_that_fails_is_shown_and_retried() {
    let (state, _scratch, id) = app().await;
    let caller = TaskCaller::default();
    let compact = EpicAction::Compact {
        doc: Some("design.md".into()),
    };
    control::act(&state, caller, id, compact).await.unwrap();
    let mut runner = Runner::default();
    runner.pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    let pane = c.pane.unwrap();
    // Its window is the server's last.
    {
        let mut mgr = state.write().await;
        let others: Vec<_> = mgr
            .sessions
            .iter()
            .filter(|s| s.owner.is_none())
            .map(|s| s.id)
            .collect();
        for session in others {
            mgr.kill_session(session);
        }
    }
    let discard = EpicAction::Discard { number: c.number };
    let refused = control::act(&state, caller, id, discard.clone()).await;
    assert!(refused.unwrap_err().contains("can't close"));
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.phase, CompactionPhase::Closing);
    assert!(c.error.unwrap().contains("can't close"));
    // Its worktree stays until its window is gone.
    assert!(Path::new(&c.worktree).exists());
    runner.pass(&state).await;
    assert!(phase(&state, id).await.is_some());

    // Another window opens: the runner finishes.
    state.write().await.create_session(None).await;
    runner.pass(&state).await;
    assert_eq!(phase(&state, id).await, None);
    assert!(state.read().await.find_pane(pane).is_none());
    assert!(!Path::new(&c.worktree).exists());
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
    // Its chat had a session, then oodi restarted: no host, no program.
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
    assert!(launch.prompt.unwrap().contains("oodi restarted"));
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
    control::act(&state, caller, id, EpicAction::Discard { number: c.number })
        .await
        .unwrap();
    assert!(!tree.exists());
}

/// Waits until no program runs in `pane`, as after a restart.
#[cfg(unix)]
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

#[cfg(unix)]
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

#[tokio::test]
async fn none_starts_while_the_epic_is_deleted() {
    let (state, _scratch, id) = app().await;
    let epics = state.read().await.epics.clone();
    epics.claim(id).unwrap();
    let refused = compact::start(&state, id, None).await;
    assert!(refused.unwrap_err().contains("being deleted"));
    assert_eq!(phase(&state, id).await, None);
}

#[cfg(unix)]
#[tokio::test]
async fn an_agent_gone_mid_turn_doesnt_block_accept() {
    let (state, _scratch, id) = app().await;
    let caller = TaskCaller::default();
    let compact = EpicAction::Compact {
        doc: Some("design.md".into()),
    };
    control::act(&state, caller, id, compact).await.unwrap();
    let mut runner = Runner::default();
    runner.pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    let pane = c.pane.unwrap();
    let dir = state.read().await.epics.dir(id).unwrap();
    std::fs::write(Path::new(&c.worktree).join("design.md"), "# Design\n").unwrap();
    // Its host went mid-turn, and the runner showed what it did.
    let conn = host(&state, pane, None, vec![ChatEvent::TurnStarted]).await;
    state.read().await.chats.detach(pane, conn);
    assert!(state.read().await.chats.state(pane).unwrap().running);
    let epics = state.read().await.epics.clone();
    let stopped = Some("The agent stopped before it finished".to_string());
    compact::to_review(&epics, id, &c, stopped).await.unwrap();
    runner.pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.phase, CompactionPhase::Review);
    control::act(&state, caller, id, accept(&c, c.head.as_ref().unwrap()))
        .await
        .unwrap();
    assert_eq!(read(&dir, "design.md"), "# Design\n");
    assert_eq!(phase(&state, id).await, None);
}

#[tokio::test]
async fn a_doc_renamed_meanwhile_takes_its_compaction() {
    let (state, _scratch, id) = app().await;
    let dir = state.read().await.epics.dir(id).unwrap();
    let short = "# Design\n\nSQLite.\n";
    let (base, head) = compacted(&dir, &[("design.md", short)]).await;
    git(&dir, &["mv", "design.md", "storage.md"]);
    assert!(folder::commit(&dir, "Rename").await.unwrap());
    let merged = merge(&dir, &base, &head, &BTreeMap::new()).await;
    assert!(matches!(merged, Merged::Commit(Some(_))), "{merged:?}");
    assert_eq!(read(&dir, "storage.md"), short);
    assert!(!dir.join("design.md").exists());

    // A folder whose history no longer holds the base: refused.
    git(&dir, &["reset", "-q", "--hard", &format!("{base}~1")]);
    let now = folder::head(&dir).await.unwrap();
    let refused =
        folder::merge_compaction(&dir, &base, &now, &head, "Compact", &BTreeMap::new()).await;
    assert!(refused.unwrap_err().contains("no longer holds"));
}

#[tokio::test]
async fn one_that_cant_start_shows_why_with_nothing_to_accept() {
    let (state, _scratch, id) = app().await;
    let caller = TaskCaller::default();
    let compact = EpicAction::Compact {
        doc: Some("design.md".into()),
    };
    control::act(&state, caller, id, compact).await.unwrap();
    // Something else is where its worktree goes.
    let c = phase(&state, id).await.unwrap();
    std::fs::create_dir_all(Path::new(&c.worktree).join("other")).unwrap();
    Runner::default().pass(&state).await;
    let c = phase(&state, id).await.unwrap();
    assert_eq!(c.phase, CompactionPhase::Review);
    assert!(c.error.unwrap().contains("worktree"));
    assert_eq!(c.head.as_deref(), Some(c.base.as_str()));
    let review = compact::review(&state.read().await.epics, id)
        .await
        .unwrap();
    assert!(review.diff.is_none());
    control::act(&state, caller, id, EpicAction::Discard { number: c.number })
        .await
        .unwrap();
    assert!(!Path::new(&c.worktree).exists());
}

#[cfg(unix)]
#[tokio::test]
async fn deleting_the_epic_kills_its_session() {
    for last in [false, true] {
        let (state, _scratch, id) = app().await;
        let caller = TaskCaller::default();
        let owner = crate::session::SessionOwner::Epic { id };
        // A user session with its name is never used.
        state
            .write()
            .await
            .create_session(Some(owner.session_name()))
            .await;
        let compact = EpicAction::Compact {
            doc: Some("design.md".into()),
        };
        control::act(&state, caller, id, compact).await.unwrap();
        Runner::default().pass(&state).await;
        let pane = phase(&state, id).await.unwrap().pane.unwrap();
        let session = {
            let mut mgr = state.write().await;
            let session = mgr.owned_session(owner).unwrap();
            assert_eq!(mgr.session_of_pane(pane), Some(session));
            // One the user added goes too; or the compaction's pane is the
            // server's last.
            if !last {
                mgr.create_window(session).await;
            } else {
                let others: Vec<_> = mgr
                    .sessions
                    .iter()
                    .filter(|s| s.id != session)
                    .map(|s| s.id)
                    .collect();
                for other in others {
                    mgr.kill_session(other);
                }
            }
            session
        };
        let sessions = state.read().await.sessions.len();
        control::act(&state, caller, id, EpicAction::Delete)
            .await
            .unwrap();
        let mgr = state.read().await;
        assert!(!mgr.has_session(session));
        assert_eq!(mgr.owned_session(owner), None);
        assert!(mgr.sessions.iter().all(|s| s.owner.is_none()));
        if last {
            assert_eq!(mgr.sessions.len(), 1);
            assert_eq!(mgr.sessions[0].name, "0");
        } else {
            assert_eq!(mgr.sessions.len(), sessions - 1);
            assert!(mgr.sessions.iter().any(|s| s.name == "Epic #1"));
        }
    }
}
