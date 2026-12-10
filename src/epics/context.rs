//! What prompts of a task in an epic quote: the epic's docs as of the
//! commit its step launched with (`Step::epic_commit`), and, in follow-ups
//! to an agent that already has them, only what changed since.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use super::{docs, folder, Epic, EpicId};
use crate::tasks::{Phase, Placed, PrStatus, Step, Task};
use crate::AppState;

/// The epic's part of a prompt.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Context {
    /// The epic's block, after the task's body, for an agent new to it.
    pub block: Option<String>,
    /// What changed in the docs since the agent's last prompt.
    pub changes: Option<String>,
}

/// Diffs longer than this name the changed docs instead.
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

/// The docs as of one commit, and the epic's other tasks.
pub struct Snapshot {
    pub epic: Epic,
    pub dir: PathBuf,
    pub commit: String,
    pub docs: BTreeMap<String, String>,
    /// One line each.
    pub others: Vec<String>,
}

impl Snapshot {
    /// The block prompts quote.
    pub fn render(&self) -> String {
        render(self)
    }

    /// Estimated tokens of the included docs.
    pub fn tokens(&self) -> u64 {
        self.docs
            .iter()
            .filter(|(path, _)| !self.epic.by_reference.contains(*path))
            .map(|(_, text)| docs::tokens(text))
            .sum()
    }
}

/// How a task in an epic stands, for the others' prompts.
fn standing(task: &Task) -> &'static str {
    let merged = task
        .pr
        .as_ref()
        .is_some_and(|pr| pr.status == PrStatus::Merged);
    match task.phase {
        Phase::Merged | Phase::Done if merged => "merged",
        Phase::Merged => "merged",
        Phase::Done => "done",
        Phase::Canceled => "canceled",
        Phase::Draft => "draft",
        Phase::Blocked => "blocked",
        Phase::Setup | Phase::Running => "running",
        Phase::Ready => "ready to merge",
    }
}

fn other_line(task: &Task) -> String {
    let mut line = format!("- task {}, {}: {}", task.id, task.title, standing(task));
    if let Some(pr) = &task.pr {
        line.push_str(&format!(", {}", pr.url));
    }
    line
}

fn render(s: &Snapshot) -> String {
    let dir = s.dir.display();
    let short = &s.commit[..s.commit.len().min(12)];
    let mut text = format!(
        "This task is part of epic E{}: {}. The epic's shared context is the folder {dir}: \
Markdown docs, linked to each other with relative links, that people, the epic's other agents, \
and you read and may edit. Record design decisions and what later tasks need to know there, \
not only in your report; btmux commits edits there by itself.\n\n\
The docs as of commit {short}, those included in full first:\n",
        s.epic.id, s.epic.title
    );
    let order = docs::order(&s.docs);
    let (included, referenced): (Vec<_>, Vec<_>) = order
        .iter()
        .partition(|path| !s.epic.by_reference.contains(*path));
    for path in included {
        let body = s.docs[path].trim_end();
        text.push_str(&format!("\n<doc path=\"{path}\">\n{body}\n</doc>\n"));
    }
    if !referenced.is_empty() {
        text.push_str("\nDocs to read when you need them:\n\n");
        for path in referenced {
            text.push_str(&format!("- {path}: {}\n", docs::first_line(&s.docs[path])));
        }
    }
    if s.others.is_empty() {
        text.push_str("\nThe epic has no other tasks yet.\n");
    } else {
        text.push_str("\nThe epic's other tasks:\n\n");
        for line in &s.others {
            text.push_str(line);
            text.push('\n');
        }
    }
    text
}

/// Epic `id`'s docs at `commit`, else at its head, with its tasks but
/// `except`.
pub async fn snapshot(
    state: &AppState,
    id: EpicId,
    commit: Option<&str>,
    except: Option<u64>,
) -> Option<Snapshot> {
    let (epics, epic, others) = {
        let mgr = state.read().await;
        let epic = mgr.epics.get(id)?;
        let mut tasks = mgr.tasks.list();
        tasks.sort_by_key(|t| t.id);
        let others = tasks
            .iter()
            .filter(|t| t.epic == Some(id) && Some(t.id) != except)
            .map(other_line)
            .collect();
        (mgr.epics.clone(), epic, others)
    };
    let dir = epics.dir(id)?;
    let commit = match commit {
        Some(commit) if folder::has_commit(&dir, commit).await => commit.to_string(),
        _ => folder::head(&dir).await?,
    };
    let docs = folder::docs_at(&dir, &commit)
        .await
        .map_err(|error| tracing::warn!("epic E{id}: {error}"))
        .ok()?;
    Some(Snapshot {
        epic,
        dir,
        commit,
        docs,
        others,
    })
}

/// The commit `step`'s prompt quotes: the one it launched with, else its
/// epic's head now.
pub async fn commit_for(state: &AppState, task: &Task, step: &Step) -> Option<String> {
    let id = task.epic?;
    if step.epic_commit.is_some() {
        return step.epic_commit.clone();
    }
    let dir = state.read().await.epics.dir(id)?;
    folder::head(&dir).await
}

/// The context a new agent of `step` gets.
pub async fn start(state: &AppState, task: &Placed, step: &Step) -> Context {
    let Some(id) = task.epic else {
        return Context::default();
    };
    let commit = commit_for(state, task, step).await;
    let block = snapshot(state, id, commit.as_deref(), Some(task.id))
        .await
        .map(|s| s.render());
    Context {
        block,
        changes: None,
    }
}

/// The context a follow-up `step` to an agent already running gets, quoting
/// `commit`: the docs' changes since the agent's last prompt, or all of it
/// for an agent that hasn't seen them.
pub async fn follow_up(
    state: &AppState,
    task: &Placed,
    step: &Step,
    commit: Option<&str>,
) -> Context {
    let (Some(id), Some(commit)) = (task.epic, commit) else {
        return Context::default();
    };
    let pane = task.follow_up_pane(step);
    let earlier = &task.steps[..task.steps.len().saturating_sub(1)];
    let seen = earlier
        .iter()
        .rev()
        .find(|s| s.launched && pane.is_some() && s.pane_id == pane)
        .map(|s| s.epic_commit.clone());
    let full = || async {
        let block = snapshot(state, id, Some(commit), Some(task.id))
            .await
            .map(|s| s.render());
        Context {
            block,
            changes: None,
        }
    };
    if step.adopted {
        return full().await;
    }
    let Some(Some(seen)) = seen else {
        return full().await;
    };
    if seen == commit {
        return Context::default();
    }
    let Some(dir) = state.read().await.epics.dir(id) else {
        return Context::default();
    };
    if !folder::has_commit(&dir, &seen).await {
        // Another epic's, as the task moved.
        return full().await;
    }
    Context {
        block: None,
        changes: changes(&dir, &seen, commit).await,
    }
}

/// The docs' changes from `from` to `to`, as follow-ups quote them.
async fn changes(dir: &Path, from: &str, to: &str) -> Option<String> {
    let diff = folder::diff(dir, from, to).await.ok()?;
    if diff.trim().is_empty() {
        return None;
    }
    let short = &to[..to.len().min(12)];
    if diff.len() <= MAX_DIFF {
        return Some(format!(
            "The epic's docs in {} changed since your last prompt (now at commit {short}):\n\n\
```diff\n{}\n```",
            dir.display(),
            diff.trim_end()
        ));
    }
    let names = folder::diff_names(dir, from, to).await.ok()?;
    Some(format!(
        "The epic's docs in {} changed since your last prompt (now at commit {short}): {}. Read \
them again before you go on.",
        dir.display(),
        names.join(", ")
    ))
}

/// Writes a prompt too long for an argument to the epic's `.prompts/`,
/// returning the short prompt that tells the agent to read it.
pub async fn prompt_file(
    dir: &Path,
    task: u64,
    step: usize,
    prompt: &str,
) -> Result<String, String> {
    let prompts = dir.join(folder::PROMPTS);
    tokio::fs::create_dir_all(&prompts)
        .await
        .map_err(|e| format!("Can't create {}: {e}", prompts.display()))?;
    let path = prompts.join(format!("task-{task}-step-{step}.md"));
    tokio::fs::write(&path, prompt)
        .await
        .map_err(|e| format!("Can't write {}: {e}", path.display()))?;
    Ok(format!(
        "You are an agent of btmux task {task}. Your prompt is too long to pass here, so btmux \
wrote it to {}: read that file in full first, then follow it.",
        path.display()
    ))
}

/// The context `btmux epic context` prints: as a new agent of a task gets
/// it, with the estimated tokens of the included docs.
pub async fn current(state: &AppState, id: EpicId) -> Result<(String, u64, String), String> {
    let snapshot = snapshot(state, id, None, None)
        .await
        .ok_or_else(|| format!("E{id} has no docs to quote"))?;
    Ok((
        snapshot.render(),
        snapshot.tokens(),
        snapshot.commit.clone(),
    ))
}

#[cfg(test)]
mod tests {
    use super::fits_argument;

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
