//! Compaction: an agent rewrites an epic's docs shorter in a Git worktree of
//! its folder, on a `compact-N` branch, as a chat in a window the user can
//! watch. Once its turn ends, btmux commits what it left as one commit, and
//! the epic's page shows the diff with token counts before and after.
//! Accepting the commit shown merges it into the folder as one commit,
//! keeping edits made meanwhile (in Git's object store, so the folder's
//! checkout never holds a half-done merge); discarding drops it. Either way
//! the window, worktree, and branch go (`Closing`, retried until done).
//! Nothing reaches a prompt before it's accepted.
//!
//! The compaction is saved with its epic, and `spawn`'s loop reconciles it,
//! so a restart resumes its agent, shows what it did, or finishes cleaning
//! up.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::folder::{self, Merged, Resolution};
use super::{docs, refresh, Epic, EpicId, Epics};
use crate::chat::store::Launch;
use crate::tasks::{now, AgentCli};
use crate::ws::control::broadcast_state;
use crate::AppState;

/// How long a launched agent may take to show up before it counts as stopped.
const START_GRACE: Duration = Duration::from_secs(60);
const TICK: Duration = Duration::from_secs(3);
/// The session compactions' windows open in.
const SESSION: &str = "epics";

/// Where a compaction is.
#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum CompactionPhase {
    /// Making its worktree and starting its agent.
    Starting,
    /// Its agent works.
    Running,
    /// Its agent finished (or stopped): waiting for Accept or Discard.
    Review,
    /// Accepted or discarded: closing its window and removing its worktree
    /// and branch, retried until done.
    Closing,
}

/// A doc a compaction changed, or was asked to.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct CompactedDoc {
    pub path: String,
    /// Estimated tokens when it began; null for a doc it added.
    #[cfg_attr(test, ts(type = "number | null"))]
    pub before: Option<u64>,
    /// Estimated tokens after it; null for a doc it removed.
    #[cfg_attr(test, ts(type = "number | null"))]
    pub after: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Compaction {
    /// Numbers its branch, `compact-N`.
    #[cfg_attr(test, ts(type = "number"))]
    pub number: u64,
    /// The docs it compacts, in prompt order.
    pub docs: Vec<String>,
    /// Every included doc, rather than one.
    pub all: bool,
    /// The folder's commit it began from.
    pub base: String,
    pub agent: AgentCli,
    pub phase: CompactionPhase,
    /// Its worktree of the folder.
    pub worktree: String,
    /// Its agent's pane.
    #[serde(default)]
    #[cfg_attr(test, ts(type = "string | null"))]
    pub pane: Option<Uuid>,
    /// Its branch's commit under review: `base` if it changed nothing.
    #[serde(default)]
    pub head: Option<String>,
    /// What it changed, under review.
    #[serde(default)]
    pub counts: Vec<CompactedDoc>,
    /// Files it changed that it wasn't asked to: Accept is refused while
    /// there are any.
    #[serde(default)]
    pub unexpected: Vec<String>,
    /// Docs the folder changed meanwhile that conflict with it, from the
    /// last Accept, which needs a side for each.
    #[serde(default)]
    pub conflicts: Vec<String>,
    /// The folder's commit `conflicts` were found at: sides chosen count
    /// only while it is the folder's head.
    #[serde(default)]
    pub conflicts_at: Option<String>,
    /// The commit Accept is applying to the folder, for finding it there
    /// if btmux stopped meanwhile.
    #[serde(default)]
    pub applying: Option<String>,
    /// In `Closing`: whether it was accepted, rather than discarded.
    #[serde(default)]
    pub accepted: bool,
    /// Why it stopped short, such as its agent stopping.
    #[serde(default)]
    pub error: Option<String>,
    /// Unix seconds.
    #[cfg_attr(test, ts(type = "number"))]
    pub started_at: u64,
}

impl Compaction {
    pub fn branch(&self) -> String {
        branch(self.number)
    }
}

pub fn branch(number: u64) -> String {
    format!("compact-{number}")
}

/// Where epic `id`'s compaction `number` has its worktree.
fn worktree_path(root: &Path, id: EpicId, number: u64) -> PathBuf {
    root.join(folder::COMPACTIONS)
        .join(format!("{id}-{number}"))
}

/// Docs' names for a commit message.
fn names(docs: &[String]) -> String {
    let mut names = docs.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if docs.len() > 3 {
        names.push_str(&format!(" and {} more", docs.len() - 3));
    }
    names
}

/// The compaction agent's prompt.
pub fn prompt(epic: &Epic, number: u64, dir: &Path, docs: &[String]) -> String {
    let mut text = format!(
        "You are compacting the docs of btmux epic E{id}: {title}. Every agent of every task in \
the epic reads its included docs in each prompt, so each token costs all of them.\n\n\
Your working directory is a Git worktree of the epic's docs folder, on the branch {branch}. Edit \
the docs here only, never in the epic's folder itself ({folder}), and don't commit: btmux commits \
what you leave once you're done, and the user reviews the diff before anything applies.\n\n\
Make these docs shorter:\n",
        id = epic.id,
        title = epic.title,
        branch = branch(number),
        folder = dir.display(),
    );
    for doc in docs {
        text.push_str(&format!("- {doc}\n"));
    }
    text.push_str(
        "\nFor each:\n\
- Keep decisions and their reasons, interfaces, open questions, and anything a later task \
needs.\n\
- Drop narration, repetition, and detail that later entries or decisions superseded.\n\
- Keep each doc's first line meaningful, as prompts list docs by reference by path and first \
line, and keep relative links between docs working.\n\
- Don't rename or delete docs: other docs and people link to them.\n\
- Change no other file: btmux won't apply a compaction that does.\n",
    );
    if docs.iter().any(|d| d == folder::LOG) {
        text.push_str(&format!(
            "- {log} has one entry per finished task, each headed `## #N Title: outcome date`. \
Replace the entries so far with one summary entry, headed `## Summary of #N, #M, …` naming \
every task it covers, that keeps what later tasks need from them. btmux appends new entries \
after it.\n",
            log = folder::LOG,
        ));
    }
    text.push_str("\nWhen you're done, say in a few lines what you cut and what you kept.\n");
    text
}

/// What a restarted agent is told.
const RESUMED: &str = "btmux restarted while you were compacting the docs. Check what you \
already changed in this worktree, finish the job as asked, and say what you cut.";

/// Starts compacting `doc` in epic `id`, or every included doc without it.
pub async fn start(state: &AppState, id: EpicId, doc: Option<String>) -> Result<(), String> {
    let doc = doc.map(|d| super::control::check_doc(&d)).transpose()?;
    let (epics, agent) = {
        let mgr = state.read().await;
        let config = mgr.file_config();
        let agent = config
            .epics
            .compact_agent
            .unwrap_or(config.chat.default_agent);
        (mgr.epics.clone(), agent)
    };
    let root = epics.root().ok_or("btmux keeps no state here")?;
    let _compacting = epics.compacting.lock().await;
    // A deletion claims first, then discards under this lock.
    if epics.claimed(id) {
        return Err(format!("E{id} is being deleted"));
    }
    if let Some(c) = epics
        .get(id)
        .ok_or_else(|| format!("No epic E{id}"))?
        .compaction
    {
        return Err(format!(
            "E{id} has a compaction already ({}): accept or discard it first",
            c.branch()
        ));
    }
    // From the docs as they are now.
    super::watch::commit_edits(&epics, id).await;
    let epic = epics.get(id).ok_or_else(|| format!("No epic E{id}"))?;
    let base = epics
        .head(id)
        .ok_or_else(|| format!("E{id}'s docs folder has no commit"))?;
    let view = epics.view(epic);
    let docs: Vec<String> = match &doc {
        Some(doc) => {
            if !view.docs.iter().any(|d| &d.path == doc) {
                return Err(format!("E{id} has no doc {doc}"));
            }
            vec![doc.clone()]
        }
        None => view
            .docs
            .iter()
            .filter(|d| d.included)
            .map(|d| d.path.clone())
            .collect(),
    };
    if docs.is_empty() {
        return Err(format!("E{id} has no included doc to compact"));
    }
    let started = epics.update(id, |epic| {
        if epic.compaction.is_some() {
            return Err(format!("E{id} has a compaction already"));
        }
        epic.compactions += 1;
        let number = epic.compactions;
        epic.compaction = Some(Compaction {
            number,
            docs,
            all: doc.is_none(),
            base,
            agent,
            phase: CompactionPhase::Starting,
            worktree: worktree_path(&root, id, number)
                .to_string_lossy()
                .into_owned(),
            pane: None,
            head: None,
            counts: Vec::new(),
            unexpected: Vec::new(),
            conflicts: Vec::new(),
            conflicts_at: None,
            applying: None,
            accepted: false,
            error: None,
            started_at: now(),
        });
        Ok(())
    });
    started.unwrap_or_else(|| Err(format!("No epic E{id}")))
}

/// What Accept merges: the compaction the user reviewed.
pub struct Reviewed {
    pub number: u64,
    /// Its head as shown.
    pub head: String,
    /// The folder's commit the conflicts were shown at, for `resolutions`.
    pub current: Option<String>,
    pub resolutions: BTreeMap<String, Resolution>,
}

const WORKING: &str = "The compaction agent is still working: wait for it to finish, or stop it";

/// Merges epic `id`'s compaction, as `reviewed`, into its folder, taking
/// the chosen side for docs both changed, then cleans it up. Refused while
/// its agent works, if it changed since it was shown (which shows the
/// change), and while it changed files it wasn't asked to; a conflict
/// without a side chosen at the folder's head is recorded and refused.
pub async fn accept(state: &AppState, id: EpicId, reviewed: Reviewed) -> Result<(), String> {
    let epics = state.read().await.epics.clone();
    let _compacting = epics.compacting.lock().await;
    let c = current(&epics, id)?;
    check_number(id, &c, reviewed.number)?;
    match c.phase {
        CompactionPhase::Closing if c.accepted => {
            return close(state, &epics, id, &c).await;
        }
        CompactionPhase::Closing => return Err(format!("{} is being discarded", c.branch())),
        CompactionPhase::Review => {}
        _ => return Err(WORKING.into()),
    }
    if let Some(pane) = c.pane {
        if working(state, pane).await {
            return Err(WORKING.into());
        }
    }
    let head = c
        .head
        .clone()
        .ok_or("The compaction has no commit to accept")?;
    if reviewed.head != head {
        return Err(changed_since(&c));
    }
    // Edited in its worktree since: show that instead.
    if moved(&epics, &c, &head).await? {
        to_review(&epics, id, &c, c.error.clone()).await?;
        return Err(changed_since(&c));
    }
    if !c.unexpected.is_empty() {
        return Err(format!(
            "The agent changed files it wasn't asked to ({}): ask it to undo that in its \
window, or discard the compaction",
            names(&c.unexpected)
        ));
    }
    if head != c.base {
        let base = c.base.clone();
        let message = message(&c);
        let Reviewed {
            current,
            resolutions,
            ..
        } = reviewed;
        let (store, applying, number) = (epics.clone(), c.applying.clone(), c.number);
        let merged = super::control::in_folder(&epics, id, |dir| async move {
            // Applied before btmux stopped.
            if let Some(commit) = applying {
                if folder::holds(&dir, &commit).await? {
                    return Ok(None);
                }
            }
            let now = folder::head(&dir)
                .await
                .ok_or("The epic's folder has no commit")?;
            // Sides chosen for what the folder holds now, else none.
            let resolutions = match current {
                Some(current) if current == now => resolutions,
                _ => BTreeMap::new(),
            };
            match folder::merge_compaction(&dir, &base, &now, &head, &message, &resolutions).await?
            {
                Merged::Conflicts(conflicts) => Ok(Some((conflicts, now))),
                Merged::Commit(None) => Ok(None),
                Merged::Commit(Some(commit)) => {
                    set(&store, id, number, |c| c.applying = Some(commit.clone()));
                    let applied = folder::apply(&dir, &now, &commit).await;
                    if applied.is_err() {
                        set(&store, id, number, |c| c.applying = None);
                    }
                    applied.map(|()| None)
                }
            }
        })
        .await?;
        if let Some((conflicts, at)) = merged {
            let names = names(&conflicts);
            set(&epics, id, c.number, |c| {
                c.conflicts = conflicts;
                c.conflicts_at = Some(at);
            });
            return Err(format!(
                "Edits made during the compaction conflict with it in {names}: choose a side \
for each, or discard it"
            ));
        }
    }
    set(&epics, id, c.number, |c| {
        c.phase = CompactionPhase::Closing;
        c.accepted = true;
        c.error = None;
    });
    close(state, &epics, id, &c)
        .await
        .map_err(|error| format!("Accepted, but {error}"))
}

/// Whether the agent in `pane` is in a turn. A host that went mid-turn
/// leaves its chat marked running, so only a live one counts.
async fn working(state: &AppState, pane: Uuid) -> bool {
    let mgr = state.read().await;
    mgr.chats.live(pane) && mgr.chats.state(pane).is_some_and(|chat| chat.running)
}

fn changed_since(c: &Compaction) -> String {
    format!("{} changed since it was shown: review it again", c.branch())
}

fn check_number(id: EpicId, c: &Compaction, number: u64) -> Result<(), String> {
    if c.number == number {
        Ok(())
    } else {
        Err(format!(
            "E{id}'s compaction is {}, not {}",
            c.branch(),
            branch(number)
        ))
    }
}

/// Whether the compaction's worktree holds anything but `head`.
async fn moved(epics: &Epics, c: &Compaction, head: &str) -> Result<bool, String> {
    let worktree = Path::new(&c.worktree);
    if !worktree.join(".git").exists() {
        return Ok(false);
    }
    let _git = epics.git.lock().await;
    Ok(folder::head(worktree).await.as_deref() != Some(head) || folder::dirty(worktree).await?)
}

/// Discards epic `id`'s compaction `number`: its agent, window, worktree,
/// and branch.
pub async fn discard(state: &AppState, id: EpicId, number: u64) -> Result<(), String> {
    let epics = state.read().await.epics.clone();
    let _compacting = epics.compacting.lock().await;
    let c = current(&epics, id)?;
    check_number(id, &c, number)?;
    close_now(state, &epics, id, c).await
}

/// Discards epic `id`'s compaction, if any, before the epic goes; refused
/// if it can't be cleaned up.
pub(crate) async fn discard_any(state: &AppState, epics: &Epics, id: EpicId) -> Result<(), String> {
    let _compacting = epics.compacting.lock().await;
    match current(epics, id) {
        Ok(c) => close_now(state, epics, id, c).await,
        Err(_) => Ok(()),
    }
}

async fn close_now(
    state: &AppState,
    epics: &Epics,
    id: EpicId,
    c: Compaction,
) -> Result<(), String> {
    if c.phase != CompactionPhase::Closing {
        set(epics, id, c.number, |c| {
            c.phase = CompactionPhase::Closing;
            c.error = None;
        });
    }
    close(state, epics, id, &c).await
}

fn current(epics: &Epics, id: EpicId) -> Result<Compaction, String> {
    epics
        .get(id)
        .ok_or_else(|| format!("No epic E{id}"))?
        .compaction
        .ok_or_else(|| format!("E{id} has no compaction"))
}

fn message(c: &Compaction) -> String {
    format!("Compact {} ({})", names(&c.docs), c.branch())
}

/// Changes compaction `number` of epic `id`, if it's still the epic's.
fn set(epics: &Epics, id: EpicId, number: u64, f: impl FnOnce(&mut Compaction)) -> bool {
    epics
        .update(id, |epic| match &mut epic.compaction {
            Some(c) if c.number == number => {
                f(c);
                true
            }
            _ => false,
        })
        .unwrap_or(false)
}

/// Closes a closing compaction's window, then removes its worktree and
/// branch, and forgets it once all are gone. A failure is kept as its
/// error, and the runner tries again.
async fn close(state: &AppState, epics: &Epics, id: EpicId, c: &Compaction) -> Result<(), String> {
    let closed = async {
        if let Some(pane) = c.pane {
            close_pane(state, pane).await?;
        }
        let dir = epics.dir(id).ok_or("No folder for the epic")?;
        let _git = epics.git.lock().await;
        folder::remove_worktree(&dir, Path::new(&c.worktree), &c.branch())
            .await
            .map_err(|error| format!("can't remove {}: {error}", c.branch()))
    }
    .await;
    match closed {
        Ok(()) => {
            epics.update(id, |epic| {
                if epic.compaction.as_ref().map(|x| x.number) == Some(c.number) {
                    epic.compaction = None;
                }
            });
            refresh(epics, id).await;
            Ok(())
        }
        Err(error) => {
            let changed = c.error.as_deref() != Some(error.as_str());
            if changed {
                tracing::warn!("epic E{id}: cleaning up {}: {error}", c.branch());
                set(epics, id, c.number, |c| c.error = Some(error.clone()));
            }
            Err(format!(
                "cleaning it up failed, and btmux keeps trying: {error}"
            ))
        }
    }
}

/// Stops the agent in `pane` and closes the pane, if it's there.
async fn close_pane(state: &AppState, pane: Uuid) -> Result<(), String> {
    let stopping = {
        let mgr = state.read().await;
        if mgr.find_pane(pane).is_none() {
            return Ok(());
        }
        crate::tasks::stop_chat(&mgr, pane)
    };
    if stopping {
        crate::tasks::wait_for_chats_to_stop(state, &[pane]).await;
    }
    let mut mgr = state.write().await;
    if mgr.find_pane(pane).is_none() {
        return Ok(());
    }
    let killed = mgr.kill_pane_by_id(pane);
    broadcast_state(&mgr);
    killed.map_err(|error| {
        format!("can't close the compaction's window ({error}): open another window, or close it")
    })
}

/// The docs compaction `c` was asked to change, and any others its `head`
/// changed, with their tokens before and after.
async fn counts(dir: &Path, c: &Compaction, head: &str) -> Result<Vec<CompactedDoc>, String> {
    let before = folder::docs_at(dir, &c.base).await?;
    let after = folder::docs_at(dir, head).await?;
    let mut paths = c.docs.clone();
    let changed = before
        .keys()
        .chain(after.keys())
        .filter(|p| before.get(*p) != after.get(*p) && !c.docs.contains(p))
        .cloned()
        .collect::<std::collections::BTreeSet<_>>();
    paths.extend(changed);
    Ok(paths
        .into_iter()
        .map(|path| CompactedDoc {
            before: before.get(&path).map(|t| docs::tokens(t)),
            after: after.get(&path).map(|t| docs::tokens(t)),
            path,
        })
        .collect())
}

/// What the review shows: the compaction's diff, and for conflicting docs,
/// what the folder changed meanwhile.
#[derive(Serialize, Debug)]
#[cfg_attr(test, derive(utoipa::ToSchema))]
pub struct CompactionReview {
    pub compaction: Compaction,
    /// From where it began to its head; null before review or if it
    /// changed nothing.
    pub diff: Option<crate::file_git::GitCommitDiff>,
    /// The folder's changes from where it began to `conflicts_at`, in its
    /// conflicting docs.
    pub meanwhile: Option<crate::file_git::GitCommitDiff>,
}

/// Lines of context around changes.
const CONTEXT_LINES: u32 = 3;

pub async fn review(epics: &Epics, id: EpicId) -> Result<CompactionReview, String> {
    let c = current(epics, id)?;
    let dir = epics.dir(id).ok_or("No folder for the epic")?;
    let diff = match c.head.as_deref().filter(|h| *h != c.base) {
        Some(head) => Some(crate::file_git::git_commit_diff(&dir, head, CONTEXT_LINES).await?),
        None => None,
    };
    let meanwhile = match (c.conflicts.is_empty(), c.conflicts_at.clone()) {
        (false, Some(now)) => {
            let range = {
                let _git = epics.git.lock().await;
                folder::range_commit(&dir, &c.base, &now).await?
            };
            let mut diff = crate::file_git::git_commit_diff(&dir, &range, CONTEXT_LINES).await?;
            diff.files.retain(|f| c.conflicts.contains(&f.diff.path));
            Some(diff)
        }
        _ => None,
    };
    Ok(CompactionReview {
        compaction: c,
        diff,
        meanwhile,
    })
}

/// Advances compactions from their saved state.
pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let (mut changes, mut statuses) = {
            let mgr = state.read().await;
            (mgr.epics.changes(), mgr.statuses().subscribe())
        };
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut runner = Runner::default();
        loop {
            tokio::select! {
                _ = tick.tick() => {}
                changed = changes.changed() => if changed.is_err() { return },
                status = statuses.recv() => {
                    if let Err(tokio::sync::broadcast::error::RecvError::Closed) = status {
                        return;
                    }
                }
            }
            runner.pass(&state).await;
        }
    });
}

/// What this server did for a compaction's agent; not saved, so a restart
/// starts over.
struct Launched {
    at: Instant,
    /// Its chat's last event when it was started: a turn ending after it
    /// is the agent's answer.
    seq: u64,
    resumed: bool,
}

#[derive(Default)]
pub(crate) struct Runner {
    launched: HashMap<(EpicId, u64), Launched>,
}

/// What a running compaction's agent shows.
#[derive(Debug, PartialEq)]
enum Agent {
    /// Its pane is gone.
    Closed,
    /// Working, or just launched.
    Busy,
    /// Its turn ended after it was asked, unless it failed.
    Finished(Option<String>),
    /// Neither its chat nor any program runs in its pane.
    Stopped,
}

impl Runner {
    pub(crate) async fn pass(&mut self, state: &AppState) {
        let epics = state.read().await.epics.clone();
        let compacting: Vec<(EpicId, Compaction)> = epics
            .list()
            .into_iter()
            .filter_map(|e| Some((e.id, e.compaction?)))
            .collect();
        let live: HashSet<(EpicId, u64)> =
            compacting.iter().map(|(id, c)| (*id, c.number)).collect();
        self.launched.retain(|key, _| live.contains(key));
        for (id, _) in compacting {
            let _compacting = epics.compacting.lock().await;
            // As it is now, under the lock.
            let Ok(c) = current(&epics, id) else { continue };
            if c.phase == CompactionPhase::Closing {
                // Its error says why, until it's gone.
                let _ = close(state, &epics, id, &c).await;
                continue;
            }
            if let Err(error) = self.advance(state, &epics, id, &c).await {
                tracing::warn!("epic E{id}: compaction: {error}");
                // What it did so far, with why it stopped.
                if to_review(&epics, id, &c, Some(error.clone()))
                    .await
                    .is_err()
                {
                    set(&epics, id, c.number, |c| {
                        c.phase = CompactionPhase::Review;
                        c.error = Some(error);
                    });
                }
            }
        }
    }

    async fn advance(
        &mut self,
        state: &AppState,
        epics: &Epics,
        id: EpicId,
        c: &Compaction,
    ) -> Result<(), String> {
        match c.phase {
            CompactionPhase::Starting => self.launch(state, epics, id, c).await,
            CompactionPhase::Running => match self.agent(state, id, c).await {
                Agent::Busy => Ok(()),
                Agent::Finished(error) => to_review(epics, id, c, error).await,
                Agent::Closed => {
                    let error = "Its window closed before the agent finished".to_string();
                    to_review(epics, id, c, Some(error)).await
                }
                Agent::Stopped => {
                    let resumed = self
                        .launched
                        .get(&(id, c.number))
                        .is_some_and(|l| l.resumed);
                    if resumed {
                        let error = "The agent stopped before it finished".to_string();
                        to_review(epics, id, c, Some(error)).await
                    } else {
                        self.resume(state, epics, id, c).await
                    }
                }
            },
            // Asked for more in its window.
            CompactionPhase::Closing => Ok(()),
            CompactionPhase::Review => {
                let working = match c.pane {
                    Some(pane) => working(state, pane).await,
                    None => false,
                };
                if working {
                    let seq = match c.pane {
                        Some(pane) => state.read().await.chats.last_seq(pane).unwrap_or(0),
                        None => 0,
                    };
                    let resumed = self
                        .launched
                        .get(&(id, c.number))
                        .is_some_and(|l| l.resumed);
                    // Its next turn's end is its answer.
                    self.launched.insert(
                        (id, c.number),
                        Launched {
                            at: Instant::now(),
                            seq,
                            resumed,
                        },
                    );
                    set(epics, id, c.number, |c| {
                        c.phase = CompactionPhase::Running;
                        c.error = None;
                    });
                }
                Ok(())
            }
        }
    }

    /// Makes the worktree and the agent's window, and starts the agent.
    async fn launch(
        &mut self,
        state: &AppState,
        epics: &Epics,
        id: EpicId,
        c: &Compaction,
    ) -> Result<(), String> {
        let dir = epics.dir(id).ok_or("No folder for the epic")?;
        let worktree = PathBuf::from(&c.worktree);
        {
            let _git = epics.git.lock().await;
            folder::add_worktree(&dir, &worktree, &c.branch(), &c.base)
                .await
                .map_err(|e| format!("Can't make the compaction's worktree: {e}"))?;
        }
        let existing = match c.pane {
            Some(pane) if state.read().await.find_pane(pane).is_some() => Some(pane),
            _ => None,
        };
        let pane = match existing {
            Some(pane) => pane,
            None => {
                let pane = open_window(state, id, c.number, &worktree).await?;
                if !set(epics, id, c.number, |c| c.pane = Some(pane)) {
                    let mut mgr = state.write().await;
                    let _ = mgr.kill_pane_by_id(pane);
                    broadcast_state(&mgr);
                    return Ok(());
                }
                pane
            }
        };
        // Still running after an upgrade.
        let running = {
            let mgr = state.read().await;
            mgr.chats.live(pane)
                || mgr
                    .find_pane(pane)
                    .is_some_and(|p| p.pty.foreground_program().is_some())
        };
        if !running {
            let epic = epics.get(id).ok_or_else(|| format!("No epic E{id}"))?;
            let launch = Launch {
                agent: c.agent,
                chat: Some(Uuid::new_v4()),
                prompt: Some(prompt(&epic, c.number, &dir, &c.docs)),
                ..Launch::default()
            };
            crate::chat::sockets::start(state, pane, launch)
                .await
                .map_err(|e| format!("Can't start the compaction agent: {e}"))?;
        }
        self.launched.insert(
            (id, c.number),
            Launched {
                at: Instant::now(),
                seq: 0,
                resumed: false,
            },
        );
        set(epics, id, c.number, |c| c.phase = CompactionPhase::Running);
        Ok(())
    }

    /// Where the agent is, from its chat and pane.
    async fn agent(&self, state: &AppState, id: EpicId, c: &Compaction) -> Agent {
        let Some(pane) = c.pane else {
            return Agent::Closed;
        };
        let mgr = state.read().await;
        let Some(found) = mgr.find_pane(pane) else {
            return Agent::Closed;
        };
        let launched = self.launched.get(&(id, c.number));
        if mgr.chats.live(pane) {
            let seq = launched.map_or(0, |l| l.seq);
            return match mgr.chats.state(pane) {
                Some(chat) if !chat.running && chat.pending.is_empty() => {
                    match chat.last_turn.filter(|t| t.seq > seq) {
                        Some(turn) => Agent::Finished(ended(turn.reason, turn.message)),
                        None => Agent::Busy,
                    }
                }
                _ => Agent::Busy,
            };
        }
        // Starting, or its host reconnecting after an upgrade.
        if found.pty.foreground_program().is_some()
            || launched.is_some_and(|l| l.at.elapsed() < START_GRACE)
        {
            return Agent::Busy;
        }
        Agent::Stopped
    }

    /// Starts the agent again in its pane, continuing its session if known.
    async fn resume(
        &mut self,
        state: &AppState,
        epics: &Epics,
        id: EpicId,
        c: &Compaction,
    ) -> Result<(), String> {
        let pane = c.pane.ok_or("The compaction has no pane")?;
        let epic = epics.get(id).ok_or_else(|| format!("No epic E{id}"))?;
        let dir = epics.dir(id).ok_or("No folder for the epic")?;
        // Its saved events, so a turn that ended before the restart isn't its answer.
        let saved = state
            .read()
            .await
            .find_pane(pane)
            .and_then(|p| p.chat.clone());
        if let Some(chat) = saved {
            crate::chat::sockets::load(state, pane, &chat).await;
        }
        let (launch, seq) = {
            let mgr = state.read().await;
            let chat = mgr.find_pane(pane).and_then(|p| p.chat.clone());
            let seq = mgr.chats.last_seq(pane).unwrap_or(0);
            let resume = chat.as_ref().and_then(|chat| chat.session_id.clone());
            // A new session needs the whole job.
            let text = match resume {
                Some(_) => RESUMED.to_string(),
                None => format!("{}\n{RESUMED}\n", prompt(&epic, c.number, &dir, &c.docs)),
            };
            let launch = Launch {
                agent: chat.as_ref().map_or(c.agent, |chat| chat.agent),
                resume,
                chat: Some(chat.map_or_else(Uuid::new_v4, |chat| chat.id)),
                prompt: Some(text),
                ..Launch::default()
            };
            (launch, seq)
        };
        tracing::info!("epic E{id}: resuming its compaction agent");
        self.launched.insert(
            (id, c.number),
            Launched {
                at: Instant::now(),
                seq,
                resumed: true,
            },
        );
        crate::chat::sockets::start(state, pane, launch)
            .await
            .map_err(|e| format!("Can't restart the compaction agent: {e}"))
    }
}

/// Why a turn that ended `reason` stopped short, if it did.
fn ended(reason: crate::chat::event::TurnEnd, message: Option<String>) -> Option<String> {
    use crate::chat::event::TurnEnd;
    let what = match reason {
        TurnEnd::Done => return None,
        TurnEnd::Interrupted => "was interrupted",
        TurnEnd::Error => "failed",
        TurnEnd::Limit => "hit a limit",
    };
    Some(match message.filter(|m| !m.trim().is_empty()) {
        Some(message) => format!("The agent's turn {what}: {message}"),
        None => format!("The agent's turn {what}"),
    })
}

/// Opens the agent's window in the `epics` session (made if missing), in
/// the worktree; returns its pane.
async fn open_window(
    state: &AppState,
    id: EpicId,
    number: u64,
    worktree: &Path,
) -> Result<Uuid, String> {
    let name = format!("E{id} {}", branch(number));
    let mut mgr = state.write().await;
    let session = mgr
        .sessions
        .iter()
        .find(|s| s.name == SESSION && matches!(s.runtime, crate::session::Runtime::Local))
        .map(|s| s.id);
    let pane = match session {
        Some(session) => mgr
            .create_window_with(
                session,
                Some(name),
                Some(worktree.to_path_buf()),
                false,
                crate::pane_exit::Launch::default(),
            )
            .await
            .map_err(|e| e.to_string())?
            .ok_or("The epics session was closed")?,
        None => {
            let session = mgr
                .create_session_in(
                    Some(SESSION.into()),
                    Some(worktree.to_path_buf()),
                    Some(name),
                    crate::session::Runtime::Local,
                )
                .await;
            mgr.sessions
                .iter()
                .find(|s| s.id == session)
                .and_then(|s| s.windows.first())
                .and_then(|w| w.panes.first())
                .map(|p| p.id)
                .ok_or("The epics session has no pane")?
        }
    };
    broadcast_state(&mgr);
    Ok(pane)
}

/// Commits what the agent left and shows it for review.
pub(super) async fn to_review(
    epics: &Epics,
    id: EpicId,
    c: &Compaction,
    error: Option<String>,
) -> Result<(), String> {
    let dir = epics.dir(id).ok_or("No folder for the epic")?;
    let worktree = Path::new(&c.worktree);
    let (head, changed) = {
        let _git = epics.git.lock().await;
        let head = if worktree.join(".git").exists() {
            folder::squash_worktree(worktree, &c.base, &message(c)).await?
        } else {
            c.head.clone().unwrap_or_else(|| c.base.clone())
        };
        let changed = folder::changed_between(&dir, &c.base, &head).await?;
        (head, changed)
    };
    let counts = counts(&dir, c, &head).await?;
    let unexpected = changed
        .into_iter()
        .filter(|path| !c.docs.contains(path))
        .collect();
    set(epics, id, c.number, |c| {
        c.phase = CompactionPhase::Review;
        c.head = Some(head);
        c.counts = counts;
        c.unexpected = unexpected;
        c.conflicts.clear();
        c.conflicts_at = None;
        c.error = error;
    });
    Ok(())
}
