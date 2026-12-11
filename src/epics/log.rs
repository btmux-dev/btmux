//! `log.md`: one entry per task that finished in the epic, so later tasks
//! know what earlier ones did and decided.

use std::path::Path;

use super::folder::{self, LOG};
use crate::tasks::{Phase, Placed, PrStatus, ReportKind, Step, StepKind, Task};

/// How a task ended, once it has: merged, done, or canceled.
pub fn outcome(task: &Task) -> Option<&'static str> {
    let merged = task
        .pr
        .as_ref()
        .is_some_and(|pr| pr.status == PrStatus::Merged);
    match task.phase {
        Phase::Merged => Some("merged"),
        Phase::Done if merged => Some("merged"),
        Phase::Done => Some("done"),
        Phase::Canceled => Some("canceled"),
        _ => None,
    }
}

fn label(step: &Step) -> String {
    let stage = step.stage.map(|s| s + 1).unwrap_or(1);
    match step.kind {
        StepKind::Plan | StepKind::Revise => "Plan".into(),
        StepKind::Implement => "Implementation".into(),
        StepKind::SelfReview => format!("Self-review {stage}"),
        StepKind::Fix => format!("Fixes from review {stage}"),
        StepKind::FixChecks => "Fixes for failed checks".into(),
        StepKind::ResolveConflicts => "Conflict resolution".into(),
        StepKind::Review | StepKind::PlanReview => "Review".into(),
    }
}

/// The heading that starts task `id`'s entry.
fn heading_prefix(id: u64) -> String {
    format!("## #{id} ")
}

/// What a line of the log is to its structure.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Line {
    /// The heading of task N's entry, as `entry` writes it.
    Entry(u64),
    /// The heading of a compaction's summary of earlier entries.
    Summary,
    Text,
}

/// The id of the entry `line` heads: `## #N Title: outcome date`, as
/// `entry` writes it, so headings in reports don't count.
fn entry_heading(line: &str) -> Option<u64> {
    let rest = line.trim_end().strip_prefix("## #")?;
    let (id, rest) = rest.split_once(' ')?;
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (_, tail) = rest.rsplit_once(": ")?;
    let (outcome, date) = tail.split_once(' ').unwrap_or((tail, ""));
    let dated = date.is_empty()
        || (date.len() == 10
            && date.bytes().enumerate().all(|(i, b)| {
                if i == 4 || i == 7 {
                    b == b'-'
                } else {
                    b.is_ascii_digit()
                }
            }));
    let outcome = matches!(outcome, "merged" | "done" | "canceled");
    (outcome && dated).then(|| id.parse().ok()).flatten()
}

/// A code fence's marker: its character and length, if `line` is one.
fn fence(line: &str) -> Option<(u8, usize, &str)> {
    let trimmed = line.trim_start_matches(' ');
    if line.len() - trimmed.len() > 3 {
        return None;
    }
    let c = *trimmed.as_bytes().first()?;
    if c != b'`' && c != b'~' {
        return None;
    }
    let n = trimmed.bytes().take_while(|&b| b == c).count();
    (n >= 3).then(|| (c, n, &trimmed[n..]))
}

/// The log's lines (with their line endings), each with what it is.
/// Headings in fenced code, such as an example in a report, are text.
fn scan(log: &str) -> impl Iterator<Item = (&str, Line)> {
    let mut open: Option<(u8, usize)> = None;
    log.split_inclusive('\n').map(move |line| {
        if let Some((c, n, rest)) = fence(line) {
            match open {
                None => open = Some((c, n)),
                Some((oc, on)) if c == oc && n >= on && rest.trim().is_empty() => open = None,
                Some(_) => {}
            }
            return (line, Line::Text);
        }
        if open.is_some() {
            return (line, Line::Text);
        }
        let kind = if let Some(id) = entry_heading(line) {
            Line::Entry(id)
        } else if line.starts_with("## Summary of ") {
            Line::Summary
        } else {
            Line::Text
        };
        (line, kind)
    })
}

/// Whether `log` holds task `id`'s entry.
fn has_entry(log: &str, id: u64) -> bool {
    scan(log).any(|(_, kind)| kind == Line::Entry(id))
}

/// How many entries `log` holds, not counting a compaction's summary.
pub fn count(log: &str) -> usize {
    scan(log)
        .filter(|(_, kind)| matches!(kind, Line::Entry(_)))
        .count()
}

/// How prompts and the Epics page describe the log when listing it by
/// reference: its first line is just the oldest entry's heading.
pub fn description(log: &str) -> String {
    let summary = scan(log).any(|(_, kind)| kind == Line::Summary);
    let entries = match count(log) {
        1 => "1 entry".to_string(),
        n => format!("{n} entries"),
    };
    let what = match (summary, count(log)) {
        (false, 0) => "no entries yet".to_string(),
        (false, _) => entries,
        (true, 0) => "a summary of earlier tasks".to_string(),
        (true, _) => format!("a summary of earlier tasks and {entries} since"),
    };
    format!("what finished tasks did and reported, {what}")
}

/// Task `id`'s entry in `log`: its heading up to the next entry's or a
/// summary's.
pub fn entry_of(log: &str, id: u64) -> Option<String> {
    let mut entry: Option<String> = None;
    for (line, kind) in scan(log) {
        match (&mut entry, kind) {
            (None, Line::Entry(n)) if n == id => entry = Some(line.to_string()),
            (None, _) => {}
            (Some(_), Line::Entry(_) | Line::Summary) => break,
            (Some(entry), Line::Text) => entry.push_str(line),
        }
    }
    entry.map(|entry| entry.trim_end().to_string())
}

/// Task `task`'s entry, ending as `outcome` on `date` (YYYY-MM-DD): the
/// repository and pull request, then the implementer's reports from the
/// implementation on. Reviews are left out: their findings show in the
/// fixes.
pub fn entry(task: &Placed, outcome: &str, date: &str) -> String {
    // One line, as a heading.
    let title = task.title.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut text = format!("{}{title}: {outcome} {date}\n\n", heading_prefix(task.id));
    let repo = task
        .workspace
        .as_ref()
        .and_then(|w| w.repo_name.clone())
        .unwrap_or_else(|| task.repo.clone());
    text.push_str(&format!("Repository: {repo}"));
    match &task.pr {
        Some(pr) => text.push_str(&format!(", pull request: {}\n", pr.url)),
        None => text.push_str(", no pull request\n"),
    }
    if let Some(reason) = &task.cancel_reason {
        text.push_str(&format!("\nCanceled: {reason}\n"));
    }
    let start = task
        .steps
        .iter()
        .position(|s| s.kind == StepKind::Implement);
    let reports = start
        .map(|start| &task.steps[start..])
        .unwrap_or_default()
        .iter()
        .filter(|s| task.by_implementer(s))
        .filter_map(|s| Some((s, s.report.as_ref()?)))
        .filter(|(_, r)| r.kind == ReportKind::Done && !r.summary.trim().is_empty());
    for (step, report) in reports {
        let by = if report.by_user {
            " (marked done by the user)"
        } else {
            ""
        };
        text.push_str(&format!(
            "\n### {}{by}\n\n{}\n",
            label(step),
            report.summary.trim()
        ));
    }
    text
}

/// Today's date, as entries name it.
pub fn date(unix: u64) -> String {
    time::OffsetDateTime::from_unix_timestamp(unix as i64)
        .ok()
        .and_then(|t| {
            t.format(time::macros::format_description!("[year]-[month]-[day]"))
                .ok()
        })
        .unwrap_or_default()
}

/// Appends task `id`'s `entry` to the folder's log and commits it, unless
/// the log has it already (written before a crash).
pub async fn append(dir: &Path, id: u64, outcome: &str, entry: &str) -> Result<(), String> {
    let path = dir.join(LOG);
    let mut log = match tokio::fs::read_to_string(&path).await {
        Ok(log) => log,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(format!("Can't read {}: {error}", path.display())),
    };
    if !has_entry(&log, id) {
        if !log.is_empty() {
            while !log.ends_with("\n\n") {
                log.push('\n');
            }
        }
        log.push_str(entry);
        tokio::fs::write(&path, log)
            .await
            .map_err(|e| format!("Can't write {}: {e}", path.display()))?;
    }
    folder::commit(dir, &format!("Log task {id}: {outcome}")).await?;
    Ok(())
}

/// Whether finished task `task`'s entry is yet to be committed to its
/// epic's log; its dependents wait until it is.
pub fn unlogged(task: &Task) -> bool {
    task.epic.is_some() && task.epic != task.epic_logged && outcome(task).is_some()
}

/// Appends and commits an entry for each task that finished in an epic
/// whose log lacks it, marking it logged only once committed. Returns the
/// tasks whose entry couldn't be written.
pub async fn log_finished(state: &crate::AppState) -> std::collections::HashSet<u64> {
    let (pending, epics) = {
        let mgr = state.read().await;
        let pending: Vec<Placed> = mgr
            .tasks
            .list_placed()
            .into_iter()
            .filter(|t| unlogged(t))
            .collect();
        (pending, mgr.epics.clone())
    };
    let mut failed = std::collections::HashSet::new();
    for task in pending {
        let (Some(epic), Some(outcome)) = (task.epic, outcome(&task)) else {
            continue;
        };
        // An epic oodi no longer has: there's no log to write.
        let dir = epics.dir(epic).filter(|_| epics.get(epic).is_some());
        let mut logged_text = None;
        if let Some(dir) = dir {
            let date = date(task.finished_at.unwrap_or_else(crate::tasks::now));
            let text = entry(&task, outcome, &date);
            let appended = if dir.join(".git").is_dir() {
                let _git = epics.git.lock().await;
                append(&dir, task.id, outcome, &text).await
            } else {
                Err(format!("{} is no Git repository", dir.display()))
            };
            if let Err(error) = appended {
                warn_once(
                    task.id,
                    &format!("epic E{epic}: can't log task {}: {error}", task.id),
                );
                failed.insert(task.id);
                continue;
            }
            super::refresh(&epics, epic).await;
            logged_text = Some(text);
        }
        let mgr = state.read().await;
        let logged = mgr.tasks.update(task.id, |t| {
            let logged = t.epic == Some(epic) && t.epic_logged != Some(epic);
            if logged {
                t.epic_logged = Some(epic);
            }
            logged
        });
        // Its planner hears of it, with the entry as committed.
        if let (Some(true), Some(text)) = (logged, logged_text) {
            super::planner::heard_of(&mgr, epic, task.id, text);
        }
    }
    failed
}

/// Logs a failure once per task and message, as each pass retries it.
fn warn_once(task: u64, message: &str) {
    static WARNED: std::sync::Mutex<Option<std::collections::HashMap<u64, String>>> =
        std::sync::Mutex::new(None);
    let mut warned = WARNED.lock().unwrap();
    let warned = warned.get_or_insert_with(Default::default);
    if warned.get(&task).map(String::as_str) != Some(message) {
        tracing::warn!("{message}");
        warned.insert(task, message.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::tests::{manager, spec};
    use crate::tasks::{Report, StepKind};

    fn report(kind: StepKind, summary: &str, by_user: bool) -> Step {
        let mut step = Step::new(kind, Some(0), crate::tasks::tests::agent());
        step.report = Some(Report {
            kind: if kind == StepKind::Review {
                ReportKind::Findings
            } else {
                ReportKind::Done
            },
            summary: summary.into(),
            findings: Some("1. a finding".into()),
            by_user,
        });
        step
    }

    #[test]
    fn entries_hold_the_implementers_reports() {
        let mgr = manager();
        let id = crate::tasks::create(&mgr, spec()).unwrap();
        mgr.tasks.update(id, |t| {
            t.title = "Workspaces\n 1/3".into();
            t.steps = vec![
                report(StepKind::Plan, "The plan", false),
                report(StepKind::Implement, "Did it.\n", false),
                report(StepKind::Review, "Found one", false),
                report(StepKind::Fix, "Fixed it; kept X because Y.", false),
                report(StepKind::FixChecks, "", false),
            ];
            t.phase = Phase::Done;
        });
        let task = mgr.tasks.placed(id).unwrap();
        assert_eq!(outcome(&task), Some("done"));
        let text = entry(&task, "done", "2026-12-12");
        assert_eq!(
            text,
            format!(
                "## #{id} Workspaces 1/3: done 2026-12-12\n\n\
Repository: {}, no pull request\n\n\
### Implementation\n\nDid it.\n\n\
### Fixes from review 1\n\nFixed it; kept X because Y.\n",
                task.repo
            )
        );
        assert_eq!(date(0), "1970-01-01");
    }

    #[test]
    fn finds_entries_by_heading() {
        let log = "## #4 A: merged 2026-01-01\n\nOne.\n\n### #5 not a heading\n\
## #40 a report's heading\n\n## #40 B: done 2026-01-02\n\nTwo.\n\n\
## #5 C: done 2026-01-03\n\nThree.\n";
        assert_eq!(
            entry_of(log, 4).as_deref(),
            Some(
                "## #4 A: merged 2026-01-01\n\nOne.\n\n### #5 not a heading\n\
## #40 a report's heading"
            )
        );
        assert_eq!(
            entry_of(log, 5).as_deref(),
            Some("## #5 C: done 2026-01-03\n\nThree.")
        );
        assert_eq!(entry_of(log, 6), None);
        assert_eq!(count(log), 3);
        assert_eq!(
            description(log),
            "what finished tasks did and reported, 3 entries"
        );
        assert_eq!(
            description(""),
            "what finished tasks did and reported, no entries yet"
        );
    }

    #[test]
    fn headings_in_fenced_examples_are_text() {
        let example = "## #4 A: merged 2026-01-01\n\nThe log looks like:\n\n\
````md\n## #5 Fixture: done 2026-01-02\n\n```\nnested\n```\n````\n\n~~~\n## Summary of #1\n~~~\n";
        let real = "## #5 B: done 2026-01-03\n\nThe real one.";
        let log = format!("{example}\n{real}\n");
        assert_eq!(count(&log), 2);
        assert_eq!(entry_of(&log, 4).as_deref(), Some(example.trim_end()));
        assert_eq!(entry_of(&log, 5).as_deref(), Some(real));
        assert!(has_entry(&log, 5));
        assert!(!has_entry(example, 5));
        assert_eq!(
            description(&log),
            "what finished tasks did and reported, 2 entries"
        );
    }

    #[test]
    fn describes_a_compacted_log() {
        let summary = "## Summary of #1, #2\n\nSQLite.\n";
        assert_eq!(
            description(summary),
            "what finished tasks did and reported, a summary of earlier tasks"
        );
        let log = format!("{summary}\n## #3 C: merged 2026-01-03\n\nThree.\n");
        assert_eq!(
            description(&log),
            "what finished tasks did and reported, a summary of earlier tasks and 1 entry since"
        );
        assert_eq!(entry_of(&log, 1), None);
        assert_eq!(
            entry_of(&log, 3).as_deref(),
            Some("## #3 C: merged 2026-01-03\n\nThree.")
        );
        // An entry before a summary ends at it.
        let log = format!("## #3 C: merged 2026-01-03\n\nThree.\n\n{summary}");
        assert_eq!(
            entry_of(&log, 3).as_deref(),
            Some("## #3 C: merged 2026-01-03\n\nThree.")
        );
    }

    #[tokio::test]
    async fn appends_once() {
        let root = crate::epics::Scratch::new();
        let dir = root.path().join("1");
        let first = folder::create(&dir, "E", "").await.unwrap();
        append(&dir, 4, "merged", "## #4 A: merged 2026-01-01\n\nOne.\n")
            .await
            .unwrap();
        append(&dir, 5, "done", "## #5 B: done 2026-01-02\n\nTwo.\n")
            .await
            .unwrap();
        // Again, as after a crash before tasks.json recorded it.
        append(&dir, 5, "done", "## #5 B: done 2026-01-02\n\nTwo.\n")
            .await
            .unwrap();
        let log = std::fs::read_to_string(dir.join(LOG)).unwrap();
        assert_eq!(
            log,
            "## #4 A: merged 2026-01-01\n\nOne.\n\n## #5 B: done 2026-01-02\n\nTwo.\n"
        );
        let head = folder::head(&dir).await.unwrap();
        assert_ne!(head, first);
    }
}
