//! Epics: groups of tasks toward one outcome, sharing a folder of linked
//! Markdown docs (`<state dir>/epics/<id>/`, a Git repository) that every
//! prompt of their tasks' agents quotes. Saved to `epics.json` beside
//! `tasks.json` and broadcast to control sockets on every change, with each
//! doc's token count and the folder's head commit, computed from the
//! folder rather than saved.
//!
//! Lock order: the epics' lock is taken after the tasks' (a task joins only
//! an open epic, and an epic closes only without unfinished tasks, each
//! checked under the tasks' lock), and never together with the
//! workspaces'. Git runs off every lock, serialized per server by `git`.

pub mod api;
pub mod cli;
pub mod compact;
pub mod context;
pub mod control;
pub(crate) mod docs;
pub(crate) mod folder;
pub(crate) mod log;
pub mod planner;
mod watch;
pub use watch::spawn;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, watch as tokio_watch};

use crate::tasks::now;

pub type EpicId = u64;

pub const FILE_NAME: &str = "epics.json";
/// The folder beside the state file holding each epic's docs.
pub const DIR_NAME: &str = "epics";
/// The longest title.
pub(crate) const MAX_TITLE: usize = 200;

/// Whether an epic is open or closed; idle (open with no unfinished task)
/// is derived (`EpicStatus`).
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum EpicState {
    #[default]
    Open,
    /// The user closed it; its docs stay, and no task can join it.
    Closed,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Epic {
    #[cfg_attr(test, ts(type = "number"))]
    pub id: EpicId,
    pub title: String,
    pub state: EpicState,
    /// The primary repository, for its planner's workspace.
    #[serde(default)]
    pub repo: Option<String>,
    /// Its planner may start the tasks it creates; else they wait as
    /// drafts for the user.
    #[serde(default)]
    pub planner_starts: bool,
    /// Its planner, while it has one: what it's yet to hear. Its workspace
    /// is the one the epic owns.
    #[serde(default)]
    pub planner: Option<Planner>,
    /// Docs quoted by path and first line rather than in full, by path in
    /// the folder; all others are included. New epics start with `log.md`.
    #[serde(default)]
    pub by_reference: BTreeSet<String>,
    /// Unix seconds.
    #[cfg_attr(test, ts(type = "number"))]
    pub created_at: u64,
    #[serde(default)]
    #[cfg_attr(test, ts(type = "number | null"))]
    pub closed_at: Option<u64>,
    /// A compaction of its docs under way or waiting for review; one at a
    /// time.
    #[serde(default)]
    pub compaction: Option<compact::Compaction>,
    /// Compactions started, which number their branches (`compact-N`).
    #[serde(default)]
    #[cfg_attr(test, ts(type = "number"))]
    pub compactions: u64,
}

/// What an epic's planner is yet to hear.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Planner {
    /// It has its job: in its first prompt, or, for an agent that was in
    /// its workspace before, as a follow-up once idle.
    pub briefed: bool,
    /// Log entries of tasks that finished since it last heard, as
    /// committed, which it's yet to get.
    pub unheard: Vec<Heard>,
}

/// A finished task's log entry, as committed to `log.md`.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Heard {
    #[cfg_attr(test, ts(type = "number"))]
    pub task: crate::tasks::TaskId,
    pub entry: String,
}

/// A doc in an epic's folder, as of its last commit.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Doc {
    /// Relative to the folder, with `/` separators.
    pub path: String,
    /// Estimated (see `docs::tokens`).
    #[cfg_attr(test, ts(type = "number"))]
    pub tokens: u64,
    /// Quoted in full in prompts, rather than by reference.
    pub included: bool,
    /// How prompts list it by reference: its first non-empty line, but a
    /// fixed description for `log.md` (see `docs::describe`).
    pub first_line: String,
}

/// What the folder holds as of its head commit; computed, not saved.
#[derive(Clone, Debug, Default, PartialEq)]
struct Computed {
    head: Option<String>,
    /// In link order (see `docs::order`).
    docs: Vec<(String, u64, String)>,
}

/// An epic as control sockets get it.
#[derive(Serialize, Clone, Debug)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct EpicView {
    #[serde(flatten)]
    pub epic: Epic,
    /// Its docs' folder.
    pub dir: Option<String>,
    /// The folder's last commit.
    pub head: Option<String>,
    /// In the order prompts quote them.
    pub docs: Vec<Doc>,
    /// Estimated tokens of the included docs, which every prompt quotes.
    #[cfg_attr(test, ts(type = "number"))]
    pub tokens: u64,
    /// The pane its planner's agent runs in, while it runs there
    /// (`planner::agent_pane`).
    pub planner_pane: Option<uuid::Uuid>,
}

#[derive(Serialize, Deserialize, Default, Clone, PartialEq)]
struct Saved {
    #[serde(default)]
    next_id: EpicId,
    #[serde(default)]
    epics: Vec<Epic>,
}

#[derive(Default)]
struct Inner {
    saved: Saved,
    path: Option<PathBuf>,
    /// `<state dir>/epics`, where folders go.
    dir: Option<PathBuf>,
    /// Epics being deleted, which no task may join.
    claimed: HashSet<EpicId>,
}

/// Every epic, saved to `epics.json` on each change and broadcast.
pub struct Epics {
    inner: Mutex<Inner>,
    computed: Mutex<HashMap<EpicId, Computed>>,
    /// Where each epic's planner agent runs, as last synced.
    planners: Mutex<HashMap<EpicId, uuid::Uuid>>,
    events: broadcast::Sender<String>,
    /// Sent on every change.
    changes: tokio_watch::Sender<()>,
    /// Held while Git runs in a folder, so commits don't race.
    pub(crate) git: tokio::sync::Mutex<()>,
    /// Edits the watcher saw, by epic, with when the last came.
    pub(crate) edits: Mutex<HashMap<EpicId, std::time::Instant>>,
    /// Held while a compaction starts, advances, or ends, so they don't
    /// race; taken before `git`.
    pub(crate) compacting: tokio::sync::Mutex<()>,
}

impl Epics {
    pub fn new(events: broadcast::Sender<String>) -> Self {
        Self {
            inner: Mutex::default(),
            computed: Mutex::default(),
            planners: Mutex::default(),
            events,
            changes: tokio_watch::Sender::default(),
            git: tokio::sync::Mutex::new(()),
            edits: Mutex::default(),
            compacting: tokio::sync::Mutex::new(()),
        }
    }

    /// Loads `path` and keeps folders beside it, saving changes there from
    /// now on. False if it couldn't be read or parsed, so the list is empty
    /// without saying the epics are gone.
    pub fn load(&self, path: PathBuf) -> bool {
        let (saved, read) = match std::fs::read(&path) {
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(saved) => (saved, true),
                Err(error) => {
                    tracing::warn!("ignoring {}: {error}", path.display());
                    (Saved::default(), false)
                }
            },
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Saved::default(), true),
            Err(error) => {
                tracing::warn!("cannot read {}: {error}", path.display());
                (Saved::default(), false)
            }
        };
        let mut inner = self.inner.lock().unwrap();
        inner.saved = saved;
        inner.dir = path.parent().map(|dir| dir.join(DIR_NAME));
        inner.path = Some(path);
        drop(inner);
        self.publish();
        read
    }

    /// Keeps folders in `dir` without saving epics, for tests.
    #[cfg(test)]
    pub(crate) fn set_dir(&self, dir: PathBuf) {
        self.inner.lock().unwrap().dir = Some(dir);
    }

    /// Where folders go: `<state dir>/epics`.
    pub fn root(&self) -> Option<PathBuf> {
        self.inner.lock().unwrap().dir.clone()
    }

    /// Epic `id`'s folder.
    pub fn dir(&self, id: EpicId) -> Option<PathBuf> {
        Some(folder_of(&self.root()?, id))
    }

    pub fn list(&self) -> Vec<Epic> {
        self.inner.lock().unwrap().saved.epics.clone()
    }

    pub fn get(&self, id: EpicId) -> Option<Epic> {
        let inner = self.inner.lock().unwrap();
        inner.saved.epics.iter().find(|e| e.id == id).cloned()
    }

    /// Adds the epic `make` returns, given its number.
    #[cfg(test)]
    pub(crate) fn insert(&self, make: impl FnOnce(EpicId) -> Epic) -> EpicId {
        let id = self.reserve();
        self.add(make(id));
        id
    }

    /// Takes the next number, saved so it's never given out again, for an
    /// epic `add` publishes once its folder is ready.
    pub(crate) fn reserve(&self) -> EpicId {
        let mut inner = self.inner.lock().unwrap();
        // Past every listed epic and folder, should epics.json be lost.
        let listed = inner.saved.epics.iter().map(|e| e.id).max().unwrap_or(0);
        let mut id = inner.saved.next_id.max(listed + 1).max(1);
        while inner
            .dir
            .as_ref()
            .is_some_and(|d| folder_of(d, id).exists())
        {
            id += 1;
        }
        inner.saved.next_id = id + 1;
        Self::save(&inner);
        id
    }

    /// Lists `epic`, which tasks may join from now on.
    pub(crate) fn add(&self, epic: Epic) {
        let mut inner = self.inner.lock().unwrap();
        inner.saved.epics.push(epic);
        Self::save(&inner);
        drop(inner);
        self.publish();
    }

    /// Claims epic `id` for deletion: tasks can't join it until `release`
    /// or `remove`. Taken under the tasks lock, as joins are checked.
    pub(crate) fn claim(&self, id: EpicId) -> Result<(), String> {
        let mut inner = self.inner.lock().unwrap();
        if !inner.saved.epics.iter().any(|e| e.id == id) {
            return Err(format!("No epic E{id}"));
        }
        if !inner.claimed.insert(id) {
            return Err(format!("E{id} is being deleted already"));
        }
        Ok(())
    }

    /// Whether epic `id` is being deleted.
    pub(crate) fn claimed(&self, id: EpicId) -> bool {
        self.inner.lock().unwrap().claimed.contains(&id)
    }

    pub(crate) fn release(&self, id: EpicId) {
        self.inner.lock().unwrap().claimed.remove(&id);
    }

    /// Forgets epic `id`.
    pub(crate) fn remove(&self, id: EpicId) {
        let mut inner = self.inner.lock().unwrap();
        inner.claimed.remove(&id);
        inner.saved.epics.retain(|e| e.id != id);
        Self::save(&inner);
        drop(inner);
        self.computed.lock().unwrap().remove(&id);
        self.publish();
    }

    /// Changes an epic, then saves and broadcasts if `f` changed it.
    pub fn update<R>(&self, id: EpicId, f: impl FnOnce(&mut Epic) -> R) -> Option<R> {
        let mut inner = self.inner.lock().unwrap();
        let epic = inner.saved.epics.iter_mut().find(|e| e.id == id)?;
        let before = epic.clone();
        let result = f(epic);
        if *epic != before {
            Self::save(&inner);
            drop(inner);
            self.publish();
        }
        Some(result)
    }

    /// The epic whose compaction agent runs in `pane`.
    pub fn compacting_pane(&self, pane: uuid::Uuid) -> Option<EpicId> {
        let inner = self.inner.lock().unwrap();
        inner
            .saved
            .epics
            .iter()
            .find(|e| e.compaction.as_ref().and_then(|c| c.pane) == Some(pane))
            .map(|e| e.id)
    }

    /// Refuses unless epic `id` exists and is open, for a task joining it.
    pub(crate) fn check_joinable(&self, id: EpicId) -> Result<(), String> {
        if self.inner.lock().unwrap().claimed.contains(&id) {
            return Err(format!("E{id} is being deleted"));
        }
        match self.get(id) {
            None => Err(format!("No epic E{id}")),
            Some(epic) if epic.state == EpicState::Closed => {
                Err(format!("E{id} is closed: reopen it first"))
            }
            Some(_) => Ok(()),
        }
    }

    /// Records what epic `id`'s folder holds as of `head`.
    pub(crate) fn set_computed(
        &self,
        id: EpicId,
        head: Option<String>,
        docs: Vec<(String, u64, String)>,
    ) {
        let computed = Computed { head, docs };
        let mut all = self.computed.lock().unwrap();
        if all.get(&id) == Some(&computed) {
            return;
        }
        all.insert(id, computed);
        drop(all);
        self.publish();
    }

    /// Records where epics' planner agents run, publishing a change.
    pub fn set_planner_panes(&self, running: HashMap<EpicId, uuid::Uuid>) {
        let mut planners = self.planners.lock().unwrap();
        if *planners == running {
            return;
        }
        *planners = running;
        drop(planners);
        self.publish();
    }

    /// Epic `id`'s head commit, as last computed.
    pub fn head(&self, id: EpicId) -> Option<String> {
        self.computed.lock().unwrap().get(&id)?.head.clone()
    }

    pub fn view(&self, epic: Epic) -> EpicView {
        let computed = self.computed.lock().unwrap().get(&epic.id).cloned();
        let computed = computed.unwrap_or_default();
        let docs: Vec<Doc> = computed
            .docs
            .into_iter()
            .map(|(path, tokens, first_line)| Doc {
                included: !epic.by_reference.contains(&path),
                path,
                tokens,
                first_line,
            })
            .collect();
        EpicView {
            dir: self
                .dir(epic.id)
                .map(|dir| dir.to_string_lossy().into_owned()),
            head: computed.head,
            tokens: docs.iter().filter(|d| d.included).map(|d| d.tokens).sum(),
            docs,
            planner_pane: self.planners.lock().unwrap().get(&epic.id).copied(),
            epic,
        }
    }

    pub fn views(&self) -> Vec<EpicView> {
        self.list().into_iter().map(|e| self.view(e)).collect()
    }

    /// `ServerMessage::Epics` with every epic.
    pub fn message(&self) -> String {
        serde_json::to_string(&crate::ws::control::ServerMessage::Epics {
            epics: self.views(),
        })
        .unwrap()
    }

    pub fn changes(&self) -> tokio_watch::Receiver<()> {
        self.changes.subscribe()
    }

    fn publish(&self) {
        self.changes.send_replace(());
        let _ = self.events.send(self.message());
    }

    fn save(inner: &Inner) {
        let Some(path) = &inner.path else { return };
        let json = serde_json::to_vec_pretty(&inner.saved).unwrap();
        let tmp = path.with_extension("json.tmp");
        if let Err(error) = std::fs::write(&tmp, json).and_then(|()| std::fs::rename(&tmp, path)) {
            tracing::warn!("cannot save {}: {error}", path.display());
        }
    }
}

/// Loads the epics at `path`, then drops system sessions whose epic is
/// gone, as when a deletion was cut short. If the file can't be read, no
/// session counts as orphaned.
pub fn load_and_prune(mgr: &mut crate::session::manager::SessionManager, path: PathBuf) {
    if !mgr.epics.load(path) {
        return;
    }
    let epics = mgr.epics.clone();
    mgr.drop_orphaned_sessions(|owner| match owner {
        crate::session::SessionOwner::Epic { id } => epics.get(id).is_some(),
    });
}

/// Epic `id`'s folder in `root`.
pub fn folder_of(root: &Path, id: EpicId) -> PathBuf {
    root.join(id.to_string())
}

/// Recounts epic `id`'s docs from its folder's head commit, off the lock.
pub async fn refresh(epics: &Epics, id: EpicId) {
    let Some(dir) = epics.dir(id) else { return };
    let (head, docs) = {
        let _git = epics.git.lock().await;
        let head = folder::head(&dir).await;
        let docs = match &head {
            Some(head) => folder::docs_at(&dir, head).await.unwrap_or_else(|error| {
                tracing::warn!("epic E{id}: {error}");
                Default::default()
            }),
            None => Default::default(),
        };
        (head, docs)
    };
    let summary = docs::order(&docs)
        .into_iter()
        .map(|path| {
            let text = &docs[&path];
            let line = docs::describe(&path, text);
            (path, docs::tokens(text), line)
        })
        .collect();
    epics.set_computed(id, head, summary);
}

/// Parses `E3` or `3`.
pub fn parse_id(text: &str) -> Result<EpicId, String> {
    let trimmed = text.trim();
    trimmed
        .strip_prefix(['E', 'e'])
        .unwrap_or(trimmed)
        .parse()
        .map_err(|_| format!("not an epic number: {text:?}"))
}

/// A new epic.
pub(crate) fn new_epic(id: EpicId, title: String, repo: Option<String>) -> Epic {
    Epic {
        id,
        title,
        state: EpicState::Open,
        repo,
        planner_starts: false,
        planner: None,
        by_reference: BTreeSet::from([folder::LOG.to_string()]),
        created_at: now(),
        closed_at: None,
        compaction: None,
        compactions: 0,
    }
}

#[cfg(test)]
mod compact_tests;
#[cfg(test)]
mod flow_tests;
#[cfg(test)]
mod planner_tests;

/// A temporary directory, removed when dropped.
#[cfg(test)]
pub(crate) struct Scratch(PathBuf);

#[cfg(test)]
impl Scratch {
    pub(crate) fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("oodi-epics-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_parse_with_or_without_their_letter() {
        assert_eq!(parse_id("E3"), Ok(3));
        assert_eq!(parse_id("e12"), Ok(12));
        assert_eq!(parse_id("7"), Ok(7));
        assert!(parse_id("W3").is_err());
        assert!(parse_id("").is_err());
    }

    #[test]
    fn numbers_from_one_and_saves_changes() {
        let dir = Scratch::new();
        let (events, _) = broadcast::channel(16);
        let epics = Epics::new(events.clone());
        let path = dir.path().join(FILE_NAME);
        epics.load(path.clone());
        assert_eq!(epics.root(), Some(dir.path().join(DIR_NAME)));
        let id = epics.insert(|id| new_epic(id, "One".into(), None));
        assert_eq!(id, 1);
        epics.update(id, |e| {
            e.by_reference.insert("spec.md".into());
        });
        let again = Epics::new(events);
        again.load(path);
        assert_eq!(again.list(), epics.list());
        assert_eq!(again.insert(|id| new_epic(id, "Two".into(), None)), 2);
    }

    /// Startup drops a system session whose epic is gone, but not when the
    /// epics couldn't be read.
    #[tokio::test]
    async fn orphans_are_dropped_only_from_a_registry_that_loaded() {
        use crate::session::SessionOwner;
        let dir = Scratch::new();
        let path = dir.path().join(FILE_NAME);
        let owner = SessionOwner::Epic { id: 4 };
        let mut mgr = crate::tasks::tests::manager();
        mgr.create_session(None).await;
        mgr.open_owned_window(owner, "w".into(), None)
            .await
            .unwrap();
        let session = mgr.owned_session(owner).unwrap();
        mgr.create_window(session).await;

        std::fs::write(&path, "{ not json").unwrap();
        load_and_prune(&mut mgr, path.clone());
        assert_eq!(mgr.owned_session(owner), Some(session));
        assert_eq!(
            mgr.sessions
                .iter()
                .find(|s| s.id == session)
                .unwrap()
                .windows
                .len(),
            2
        );
        // Unreadable, not missing: a directory.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        load_and_prune(&mut mgr, path.clone());
        assert_eq!(mgr.owned_session(owner), Some(session));

        // Read, without the epic: it goes.
        std::fs::remove_dir(&path).unwrap();
        load_and_prune(&mut mgr, path);
        assert_eq!(mgr.owned_session(owner), None);
        assert_eq!(mgr.sessions.len(), 1);
    }
}
