//! What prompts of a task in an epic quote: the epic's docs as its step
//! recorded them at launch (`Step::quoted`), and, in follow-ups to an agent
//! that already has them, only what changed in what it was shown.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{docs, folder, Epic, EpicId};
use crate::session::manager::SessionManager;
use crate::tasks::{
    AttentionReason, Phase, Placed, PrStatus, Readiness, Step, StepKind, Task, TaskId,
};
use crate::AppState;

/// The epic's part of a prompt.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Context {
    /// The epic's block, after the task's body, for an agent new to it.
    pub block: Option<String>,
    /// What changed in the docs since the agent's last prompt.
    pub changes: Option<String>,
}

/// What a prompt quoted from an epic: its docs at `commit`, those in
/// `by_reference` by path and first line only, and, with `log.md` by
/// reference, the log entries of `dependencies`. Saved with the step, so a
/// step resumed after a restart quotes the same, whatever changed since.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub struct Quoted {
    #[cfg_attr(test, ts(type = "number"))]
    pub epic: EpicId,
    pub commit: String,
    #[serde(default)]
    pub by_reference: BTreeSet<String>,
    /// The task's direct dependencies in the epic, whose log entries it
    /// quotes while `log.md` is by reference.
    #[serde(default)]
    #[cfg_attr(test, ts(type = "Array<number>"))]
    pub dependencies: Vec<TaskId>,
    /// Estimated tokens of the docs and log entries it quoted in full.
    #[serde(default)]
    #[cfg_attr(test, ts(type = "number | null"))]
    pub tokens: Option<u64>,
}

/// Follow-ups longer than this name the changed docs instead.
const MAX_DIFF: usize = 32 * 1024;

/// Whether a terminal agent may take `prompt` as one argument, else it goes
/// through a file (see `prompt_file`). Linux limits one argument to 128 KiB;
/// Windows a whole command line to 32,767 UTF-16 units, and cmd.exe, which
/// runs npm's `.cmd` shims, to 8,191 characters, so room is left there for
/// the program, its flags, and quoting's escapes.
pub fn fits_argument(prompt: &str, windows: bool) -> bool {
    if windows {
        let escapes = prompt
            .chars()
            .filter(|c| matches!(c, '"' | '\\' | '%' | '^'))
            .count();
        prompt.encode_utf16().count() + escapes <= 6 * 1024
    } else {
        prompt.len() <= 100 * 1024
    }
}

/// An epic's docs as a `Quoted` shows them.
pub struct View {
    pub epic: Epic,
    pub dir: PathBuf,
    pub quoted: Quoted,
    pub docs: BTreeMap<String, String>,
    /// What heads the list of tasks.
    pub tasks_heading: &'static str,
    /// What stands for an empty one.
    pub no_tasks: &'static str,
}

/// How an agent was shown a doc.
#[derive(PartialEq)]
enum Shown<'a> {
    Full(&'a str),
    Listed(String),
}

/// Estimated tokens of `docs` but those in `by_reference`, plus the
/// dependencies' log entries quoted.
fn included_tokens(
    docs: &BTreeMap<String, String>,
    by_reference: &BTreeSet<String>,
    dependencies: &[TaskId],
) -> u64 {
    let docs_tokens: u64 = docs
        .iter()
        .filter(|(path, _)| !by_reference.contains(*path))
        .map(|(_, text)| docs::tokens(text))
        .sum();
    let entries = dependency_entries(docs, by_reference, dependencies)
        .map_or(0, |section| docs::tokens(&section));
    docs_tokens + entries
}

/// The section quoting the log entries of `dependencies` in `docs`' log,
/// when it's listed by reference: included in full, it holds them
/// already. Those without an entry, as a compaction summarized them, are
/// named, for the agent to look them up in the log.
fn dependency_entries(
    docs: &BTreeMap<String, String>,
    by_reference: &BTreeSet<String>,
    dependencies: &[TaskId],
) -> Option<String> {
    let log = docs
        .get(folder::LOG)
        .filter(|_| by_reference.contains(folder::LOG))?;
    if dependencies.is_empty() {
        return None;
    }
    let mut text = String::from("\nLog entries of the tasks this task depends on:\n");
    let mut missing = Vec::new();
    for &id in dependencies {
        match super::log::entry_of(log, id) {
            Some(entry) => text.push_str(&format!("\n{entry}\n")),
            None => missing.push(format!("task {id}")),
        }
    }
    if !missing.is_empty() {
        text.push_str(&format!(
            "\n{} {} no entry of its own in {}, which may summarize it: read it there.\n",
            missing.join(", "),
            if missing.len() == 1 { "has" } else { "have" },
            folder::LOG
        ));
    }
    Some(text)
}

impl View {
    /// Estimated tokens of the included docs and log entries.
    pub fn tokens(&self) -> u64 {
        included_tokens(
            &self.docs,
            &self.quoted.by_reference,
            &self.quoted.dependencies,
        )
    }

    fn shown(&self) -> BTreeMap<&str, Shown<'_>> {
        self.docs
            .iter()
            .map(|(path, text)| {
                let shown = if self.quoted.by_reference.contains(path) {
                    Shown::Listed(docs::describe(path, text))
                } else {
                    Shown::Full(text)
                };
                (path.as_str(), shown)
            })
            .collect()
    }

    /// The block a new agent gets, with the epic's other tasks.
    pub fn render(&self, others: &[String]) -> String {
        let dir = self.dir.display();
        let mut text = format!(
            "This task is part of epic E{}: {}. The epic's shared context is the folder {dir}: \
Markdown docs, linked to each other with relative links, that people, the epic's other agents, \
and you read and may edit. Record design decisions and what later tasks need to know there, \
not only in your report; oodi commits edits there by itself.\n\n",
            self.epic.id, self.epic.title
        );
        text.push_str(&self.contents(others));
        text
    }

    /// The docs, then the epic's tasks: `others` (see `others`).
    pub fn contents(&self, others: &[String]) -> String {
        let commit = short(&self.quoted.commit);
        let mut text = format!("The docs as of commit {commit}, those included in full first:\n");
        let order = docs::order(&self.docs);
        let (included, referenced): (Vec<_>, Vec<_>) = order
            .iter()
            .partition(|path| !self.quoted.by_reference.contains(*path));
        for path in included {
            text.push_str(&doc_block(path, &self.docs[path]));
        }
        if !referenced.is_empty() {
            text.push_str("\nDocs to read when you need them:\n\n");
            for path in referenced {
                let line = docs::describe(path, &self.docs[path]);
                text.push_str(&format!("- {path}: {line}\n"));
            }
        }
        if let Some(section) = dependency_entries(
            &self.docs,
            &self.quoted.by_reference,
            &self.quoted.dependencies,
        ) {
            text.push_str(&section);
        }
        if others.is_empty() {
            text.push_str(&format!("\n{}\n", self.no_tasks));
        } else {
            text.push_str(&format!("\n{}\n\n", self.tasks_heading));
            for line in others {
                text.push_str(line);
                text.push('\n');
            }
        }
        text
    }
}

fn short(commit: &str) -> &str {
    &commit[..commit.len().min(12)]
}

fn doc_block(path: &str, text: &str) -> String {
    format!("\n<doc path=\"{path}\">\n{}\n</doc>\n", text.trim_end())
}

/// How a task in an epic stands, for the others' prompts: a task in
/// progress names its current step, and one needing the user says why.
fn standing(task: &Task) -> String {
    let merged = task
        .pr
        .as_ref()
        .is_some_and(|pr| pr.status == PrStatus::Merged);
    let state = match task.phase {
        Phase::Merged | Phase::Done if merged => "merged",
        Phase::Merged => "merged",
        Phase::Done => "done",
        Phase::Canceled => "canceled",
        Phase::Draft => "draft",
        Phase::Blocked => "blocked",
        Phase::Setup => "setting up",
        Phase::Running => task.steps.last().map_or("starting", |s| doing(s.kind)),
        Phase::Ready => task.readiness().map_or("ready to merge", waiting_on),
    };
    // A merged task still needs the user if its cleanup failed.
    match &task.attention {
        // "checks failed, needs you: checks failed" says it twice.
        Some(attention) if !task.phase.finished() => match needs(attention.reason) {
            reason if state.contains(reason) => format!("needs you: {reason}"),
            reason => format!("{state}, needs you: {reason}"),
        },
        _ => state.to_string(),
    }
}

/// Where a ready task's pull request stands, after the Tasks page's status.
fn waiting_on(readiness: Readiness) -> &'static str {
    match readiness {
        Readiness::NoPr | Readiness::Mergeable => "ready to merge",
        Readiness::Merging => "merging",
        Readiness::MergeFailed => "merge failed",
        Readiness::Merged => "merged, cleaning up",
        Readiness::Closed => "pull request closed",
        Readiness::Conflicts => "resolving merge conflicts",
        Readiness::ChecksFailed => "checks failed",
        Readiness::ChecksStopped => "checks stopped",
        Readiness::ChecksRunning => "checks running",
        Readiness::ChecksWaiting => "waiting for checks",
        Readiness::Draft => "draft pull request",
        Readiness::Unreachable => "forge unreachable",
    }
}

/// What a task is doing in a step of `kind`, after the Tasks page's labels.
fn doing(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Plan => "planning",
        StepKind::PlanReview => "plan in review",
        StepKind::Revise => "revising the plan",
        StepKind::Implement => "implementing",
        StepKind::Review => "in review",
        StepKind::SelfReview => "reviewing itself",
        StepKind::Fix => "fixing review findings",
        StepKind::FixChecks => "fixing failed checks",
        StepKind::ResolveConflicts => "resolving merge conflicts",
    }
}

/// Why a task needs the user, as the Tasks page names it (`ATTENTION_LABELS`).
fn needs(reason: AttentionReason) -> &'static str {
    match reason {
        AttentionReason::Question => "waiting for an answer",
        AttentionReason::AgentError => "agent error",
        AttentionReason::Blocked => "waiting for a decision",
        AttentionReason::AgentExited => "agent stopped",
        AttentionReason::PaneClosed => "pane closed",
        AttentionReason::Error => "error",
        AttentionReason::ChecksFailed => "checks failed",
        AttentionReason::Conflicts => "conflicts",
        AttentionReason::ForgeUnreachable => "forge unreachable",
        AttentionReason::PrClosed => "pull request closed",
    }
}

fn other_line(task: &Task) -> String {
    let mut line = format!("- task {}, {}: {}", task.id, task.title, standing(task));
    if let Some(pr) = &task.pr {
        line.push_str(&format!(", {}", pr.url));
    }
    line
}

/// Epic `id`'s tasks but `except`, as they stand now.
pub(crate) async fn others(state: &AppState, id: EpicId, except: Option<u64>) -> Vec<String> {
    let mut tasks = state.read().await.tasks.list();
    tasks.sort_by_key(|t| t.id);
    tasks
        .iter()
        .filter(|t| t.epic == Some(id) && Some(t.id) != except)
        .map(other_line)
        .collect()
}

/// What epic `id` would have a prompt quote now: its folder's head, with
/// its docs listed by reference as they are set now.
pub async fn quote_now(state: &AppState, id: EpicId) -> Result<Quoted, String> {
    quote(state, id, Vec::new()).await
}

/// `quote_now`, with the log entries of `dependencies`.
async fn quote(state: &AppState, id: EpicId, dependencies: Vec<TaskId>) -> Result<Quoted, String> {
    let (epic, dir) = {
        let mgr = state.read().await;
        let epic = mgr.epics.get(id).ok_or_else(|| format!("No epic E{id}"))?;
        (epic, mgr.epics.dir(id))
    };
    let dir = dir.ok_or("No state directory for epics' docs")?;
    // Edits not yet quiet count too.
    let epics = state.read().await.epics.clone();
    if super::watch::commit_pending(&epics, id).await {
        super::refresh(&epics, id).await;
    }
    let commit = folder::head(&dir)
        .await
        .ok_or_else(|| format!("E{id}'s docs folder {} has no commit", dir.display()))?;
    let docs = folder::docs_at(&dir, &commit)
        .await
        .map_err(|error| format!("Can't read E{id}'s docs: {error}"))?;
    let tokens = included_tokens(&docs, &epic.by_reference, &dependencies);
    Ok(Quoted {
        epic: id,
        commit,
        by_reference: epic.by_reference,
        dependencies,
        tokens: Some(tokens),
    })
}

/// What `step`'s prompt quotes: what it recorded, else, for a task in an
/// epic, what its epic would have it quote now, with the log entries of
/// the task's direct dependencies in that epic.
pub async fn quote_for(
    state: &AppState,
    task: &Task,
    step: &Step,
) -> Result<Option<Quoted>, String> {
    if let Some(quoted) = &step.quoted {
        return Ok(Some(quoted.clone()));
    }
    let Some(id) = task.epic else {
        return Ok(None);
    };
    let dependencies = {
        let mgr = state.read().await;
        task.dependencies
            .iter()
            .map(|d| d.task)
            .filter(|dep| mgr.tasks.get(*dep).is_some_and(|t| t.epic == Some(id)))
            .collect()
    };
    quote(state, id, dependencies).await.map(Some)
}

/// The docs `quoted` names, failing rather than quoting others if its
/// commit can't be read.
pub async fn view(state: &AppState, quoted: &Quoted) -> Result<View, String> {
    let id = quoted.epic;
    let (epic, dir) = {
        let mgr = state.read().await;
        let epic = mgr.epics.get(id).ok_or_else(|| format!("No epic E{id}"))?;
        (epic, mgr.epics.dir(id))
    };
    let dir = dir.ok_or("No state directory for epics' docs")?;
    let docs = folder::docs_at(&dir, &quoted.commit)
        .await
        .map_err(|error| {
            format!(
                "Can't read E{id}'s docs at commit {}: {error}",
                short(&quoted.commit)
            )
        })?;
    Ok(View {
        epic,
        dir,
        quoted: quoted.clone(),
        docs,
        tasks_heading: "The epic's other tasks:",
        no_tasks: "The epic has no other tasks yet.",
    })
}

/// The context a new agent of `step` gets: what the step recorded.
pub async fn start(state: &AppState, task: &Placed, step: &Step) -> Result<Context, String> {
    let Some(quoted) = &step.quoted else {
        return Ok(Context::default());
    };
    let view = view(state, quoted).await?;
    let others = others(state, quoted.epic, Some(task.id)).await;
    Ok(Context {
        block: Some(view.render(&others)),
        changes: None,
    })
}

/// What the agent in `pane` was last shown of an epic: `None` if no step
/// prompted it, `Some(None)` if its last prompt quoted none.
pub fn seen(task: &Task, pane: Uuid, before: usize) -> Option<Option<&Quoted>> {
    task.steps[..before]
        .iter()
        .rev()
        .find(|s| s.launched && s.pane_id == Some(pane))
        .map(|s| s.quoted.as_ref())
}

/// The epic whose folder the agent in `pane` was started with access to.
pub fn agent_epic(task: &Task, pane: Uuid) -> Option<EpicId> {
    task.steps
        .iter()
        .rev()
        .find(|s| s.pane_id == Some(pane) && s.new_agent)
        .and_then(|s| s.quoted.as_ref().map(|q| q.epic))
}

/// The epic folder a task's agent or an epic's planner in `pane` was
/// started with, for a chat resumed there.
pub fn agent_dirs(mgr: &SessionManager, pane: Uuid) -> Vec<String> {
    let epic = mgr
        .tasks
        .list()
        .iter()
        .find_map(|t| agent_epic(t, pane))
        .or_else(|| super::planner::epic_of_agent(mgr, pane));
    epic.and_then(|id| mgr.epics.dir(id))
        .filter(|dir| dir.is_dir())
        .map(|dir| dir.to_string_lossy().into_owned())
        .into_iter()
        .collect()
}

/// The context a follow-up `step` to an agent already running gets,
/// quoting `now`: what changed in what the agent was shown, or all of it
/// for an agent that hasn't seen this epic.
pub async fn follow_up(
    state: &AppState,
    task: &Placed,
    step: &Step,
    now: Option<&Quoted>,
) -> Result<Context, String> {
    let index = task.steps.len().saturating_sub(1);
    let seen = task
        .follow_up_pane(step)
        .and_then(|pane| seen(task, pane, index))
        .flatten()
        .filter(|_| !step.adopted);
    let Some(now) = now else {
        // It left its epic since.
        let changes = seen.map(|seen| {
            format!(
                "This task is no longer part of epic E{}: its docs no longer apply to it.",
                seen.epic
            )
        });
        return Ok(Context {
            block: None,
            changes,
        });
    };
    let full = || async {
        let view = view(state, now).await?;
        let others = others(state, now.epic, Some(task.id)).await;
        Ok::<_, String>(Context {
            block: Some(view.render(&others)),
            changes: None,
        })
    };
    let Some(seen) = seen.filter(|seen| seen.epic == now.epic) else {
        return full().await;
    };
    if seen == now {
        return Ok(Context::default());
    }
    let now_view = view(state, now).await?;
    // The agent's earlier docs, if still readable; else all of it again.
    let Ok(seen_view) = view(state, seen).await else {
        return full().await;
    };
    Ok(Context {
        block: None,
        changes: changes(&seen_view, &now_view).await?,
    })
}

/// What changed from what `seen` showed an agent to what `now` shows:
/// diffs of docs it has in full, docs newly included in full, and docs
/// listed by reference anew or changed, by path and first line only (the
/// log by its entry count). Dependencies' log entries aren't sent again.
async fn changes(seen: &View, now: &View) -> Result<Option<String>, String> {
    let (before, after) = (seen.shown(), now.shown());
    let order = docs::order(&now.docs);
    let mut edited = Vec::new();
    let mut included = String::new();
    let mut listed = String::new();
    for path in &order {
        match (before.get(path.as_str()), &after[path.as_str()]) {
            (Some(Shown::Full(old)), Shown::Full(new)) if old != new => edited.push(path.clone()),
            (Some(Shown::Full(_)), Shown::Full(_)) => {}
            (_, Shown::Full(text)) => included.push_str(&doc_block(path, text)),
            (Some(Shown::Listed(old)), Shown::Listed(line))
                if old == line && seen.docs.get(path) == now.docs.get(path) => {}
            (_, Shown::Listed(line)) => listed.push_str(&format!("- {path}: {line}\n")),
        }
    }
    let removed: Vec<&str> = before
        .keys()
        .copied()
        .filter(|path| !after.contains_key(path))
        .collect();
    let diff = if edited.is_empty() {
        String::new()
    } else {
        folder::diff_paths(&now.dir, &seen.quoted.commit, &now.quoted.commit, &edited).await?
    };
    if diff.trim().is_empty() && included.is_empty() && listed.is_empty() && removed.is_empty() {
        return Ok(None);
    }
    let lead = format!(
        "The epic's docs in {} changed since your last prompt (now at commit {})",
        now.dir.display(),
        short(&now.quoted.commit)
    );
    let mut text = format!("{lead}:\n");
    if !diff.trim().is_empty() {
        text.push_str(&format!(
            "\nChanges to docs you have in full:\n\n```diff\n{}\n```\n",
            diff.trim_end()
        ));
    }
    if !included.is_empty() {
        text.push_str("\nNow included in full:\n");
        text.push_str(&included);
    }
    if !listed.is_empty() {
        text.push_str("\nNew or changed docs to read when you need them:\n\n");
        text.push_str(&listed);
    }
    if !removed.is_empty() {
        text.push_str(&format!("\nRemoved: {}.\n", removed.join(", ")));
    }
    if text.len() <= MAX_DIFF {
        return Ok(Some(text));
    }
    let mut names: Vec<String> = edited;
    names.extend(
        order
            .iter()
            .filter(|path| {
                matches!(after[path.as_str()], Shown::Full(_))
                    && !matches!(before.get(path.as_str()), Some(Shown::Full(_)))
            })
            .cloned(),
    );
    let mut text = format!(
        "{lead}, too much to quote. Read these docs, included in full, again before you go on: {}.",
        names.join(", ")
    );
    if !listed.is_empty() {
        text.push_str(&format!(
            "\n\nNew or changed docs to read when you need them:\n\n{listed}"
        ));
    }
    if !removed.is_empty() {
        text.push_str(&format!("\nRemoved: {}.", removed.join(", ")));
    }
    Ok(Some(text))
}

/// Writes a prompt too long for an argument to the epic's `.prompts/` as
/// `name`, returning the short prompt that tells the agent (`who`, such as
/// "an agent of oodi task 4") to read it.
pub async fn prompt_file(
    dir: &Path,
    name: &str,
    who: &str,
    prompt: &str,
) -> Result<String, String> {
    let prompts = dir.join(folder::PROMPTS);
    tokio::fs::create_dir_all(&prompts)
        .await
        .map_err(|e| format!("Can't create {}: {e}", prompts.display()))?;
    let path = prompts.join(format!("{name}.md"));
    tokio::fs::write(&path, prompt)
        .await
        .map_err(|e| format!("Can't write {}: {e}", path.display()))?;
    Ok(format!(
        "You are {who}. Your prompt is too long to pass here, so oodi wrote it to {}: read \
that file in full first, then follow it.",
        path.display()
    ))
}

/// The context `oodi epic context` prints: as a new agent of a task gets
/// it now, with the estimated tokens of the included docs and the commit.
pub async fn current(state: &AppState, id: EpicId) -> Result<(String, u64, String), String> {
    let quoted = quote_now(state, id).await?;
    let view = view(state, &quoted).await?;
    let others = others(state, id, None).await;
    Ok((view.render(&others), view.tokens(), quoted.commit))
}

#[cfg(test)]
mod tests {
    use super::{fits_argument, other_line, standing};
    use crate::tasks::tests::{agent, ready, task};
    use crate::tasks::{
        Attention, AttentionReason, ChecksState, Phase, PrStatus, Step, StepKind, TaskPr,
    };

    fn at(phase: Phase, steps: &[StepKind]) -> crate::tasks::Task {
        let mut task = task(22, phase);
        task.steps = steps
            .iter()
            .map(|&kind| Step::new(kind, None, agent()))
            .collect();
        task
    }

    fn needing(mut task: crate::tasks::Task, reason: AttentionReason) -> crate::tasks::Task {
        task.attention = Some(Attention {
            reason,
            message: None,
            pane_id: None,
            since: 0,
        });
        task
    }

    #[test]
    fn tasks_in_progress_name_their_step() {
        assert_eq!(standing(&at(Phase::Setup, &[])), "setting up");
        assert_eq!(standing(&at(Phase::Running, &[])), "starting");
        let steps = [
            (StepKind::Plan, "planning"),
            (StepKind::PlanReview, "plan in review"),
            (StepKind::Revise, "revising the plan"),
            (StepKind::Implement, "implementing"),
            (StepKind::Review, "in review"),
            (StepKind::SelfReview, "reviewing itself"),
            (StepKind::Fix, "fixing review findings"),
            (StepKind::FixChecks, "fixing failed checks"),
            (StepKind::ResolveConflicts, "resolving merge conflicts"),
        ];
        for (kind, words) in steps {
            // The last step counts.
            let task = at(Phase::Running, &[StepKind::Implement, kind]);
            assert_eq!(standing(&task), words, "{kind:?}");
        }
    }

    #[test]
    fn tasks_needing_the_user_say_why() {
        let task = needing(
            at(Phase::Running, &[StepKind::Implement]),
            AttentionReason::Question,
        );
        assert_eq!(
            standing(&task),
            "implementing, needs you: waiting for an answer"
        );
        let task = needing(
            at(Phase::Running, &[StepKind::Review]),
            AttentionReason::AgentExited,
        );
        assert_eq!(standing(&task), "in review, needs you: agent stopped");
        let task = needing(
            ready(Some(ChecksState::Failed)),
            AttentionReason::ChecksFailed,
        );
        assert_eq!(standing(&task), "needs you: checks failed");
        let mut task = needing(ready(None), AttentionReason::Conflicts);
        task.pr.as_mut().unwrap().conflicts = true;
        assert_eq!(standing(&task), "needs you: conflicts");
        // What oodi knew of the pull request may be stale.
        let task = needing(
            ready(Some(ChecksState::Passed)),
            AttentionReason::ForgeUnreachable,
        );
        assert_eq!(standing(&task), "needs you: forge unreachable");
        let task = needing(at(Phase::Merged, &[]), AttentionReason::Error);
        assert_eq!(standing(&task), "merged, needs you: error");
        // Finished tasks need nothing.
        let task = needing(at(Phase::Canceled, &[]), AttentionReason::Error);
        assert_eq!(standing(&task), "canceled");
    }

    #[test]
    fn ready_tasks_name_what_they_wait_on() {
        use ChecksState as C;
        // Without a pull request, the branch is ready.
        assert_eq!(standing(&at(Phase::Ready, &[])), "ready to merge");
        assert_eq!(standing(&ready(Some(C::Passed))), "ready to merge");
        let mut task = ready(Some(C::Passed));
        task.merge_requested_at = Some(1);
        assert_eq!(standing(&task), "merging");
        // The forge merges once checks pass.
        task.check_rounds[0].state = C::Running;
        assert_eq!(standing(&task), "merging");
        let mut task = needing(ready(Some(C::Passed)), AttentionReason::Error);
        task.merge = crate::tasks::MergeMode::Auto;
        assert_eq!(standing(&task), "merge failed, needs you: error");
        assert_eq!(standing(&ready(None)), "waiting for checks");
        assert_eq!(standing(&ready(Some(C::Failed))), "checks failed");
        assert_eq!(standing(&ready(Some(C::Stopped))), "checks stopped");
        let mut task = ready(Some(C::Passed));
        task.pr.as_mut().unwrap().head = Some("def".into());
        assert_eq!(standing(&task), "waiting for checks");
        let mut task = ready(Some(C::Passed));
        task.pr.as_mut().unwrap().conflicts = true;
        assert_eq!(standing(&task), "resolving merge conflicts");
        let mut task = ready(Some(C::Passed));
        task.pr.as_mut().unwrap().status = PrStatus::Draft;
        assert_eq!(standing(&task), "draft pull request");
        let mut task = ready(Some(C::Passed));
        task.pr.as_mut().unwrap().status = PrStatus::Merged;
        assert_eq!(standing(&task), "merged, cleaning up");
    }

    #[test]
    fn other_phases_stand_as_before() {
        assert_eq!(standing(&at(Phase::Draft, &[])), "draft");
        assert_eq!(standing(&at(Phase::Blocked, &[])), "blocked");
        assert_eq!(standing(&at(Phase::Done, &[])), "done");
        assert_eq!(standing(&at(Phase::Merged, &[])), "merged");
        assert_eq!(standing(&at(Phase::Canceled, &[])), "canceled");
    }

    #[test]
    fn lines_name_the_task_its_standing_and_pull_request() {
        let mut task = at(Phase::Running, &[StepKind::Implement, StepKind::FixChecks]);
        task.title = "Center the empty state".into();
        assert_eq!(
            other_line(&task),
            "- task 22, Center the empty state: fixing failed checks"
        );
        task.pr = Some(TaskPr {
            forge: Default::default(),
            number: 362,
            url: "https://github.com/oodi-dev/oodi/pull/362".into(),
            status: PrStatus::Open,
            checks: None,
            failed: Vec::new(),
            head: None,
            auto_merge: false,
            conflicts: false,
            base: None,
            checks_done: 0,
            checks_total: 0,
        });
        assert_eq!(
            other_line(&task),
            "- task 22, Center the empty state: fixing failed checks, \
             https://github.com/oodi-dev/oodi/pull/362"
        );
    }

    #[test]
    fn windows_prompts_go_through_a_file_sooner() {
        let prompt = "a".repeat(40 * 1024);
        assert!(fits_argument(&prompt, false));
        assert!(!fits_argument(&prompt, true));
        assert!(fits_argument(&"a".repeat(6 * 1024), true));
        // Characters outside the BMP take two UTF-16 units; quotes an escape.
        assert!(!fits_argument(&"😀".repeat(3 * 1024 + 1), true));
        assert!(!fits_argument(&"\"".repeat(3 * 1024 + 1), true));
        assert!(!fits_argument(&"a".repeat(100 * 1024 + 1), false));
    }
}
