//! Converts a `tasks.json` from before workspaces, whose tasks kept their
//! repository, branch, worktree, window, and session themselves: each such
//! task gets a workspace holding them. Can go a few releases on.

use std::collections::HashMap;

use serde::Deserialize;
use uuid::Uuid;

use super::{Task, TaskId};
use crate::workspaces::{Saved, Workspace, WorkspacePhase};

/// A task's place as saved before workspaces.
#[derive(Deserialize, Default)]
#[serde(default)]
struct OldPlace {
    id: TaskId,
    repo_root: Option<String>,
    repo_name: Option<String>,
    base: Option<String>,
    base_commit: Option<String>,
    branch: Option<String>,
    worktree: Option<String>,
    session_id: Option<Uuid>,
    created_session: bool,
    window_id: Option<Uuid>,
    shell_pane: Option<Uuid>,
    cleaned_up: bool,
}

impl OldPlace {
    /// Whether setup got anywhere. A draft's or blocked task's base is
    /// only asked for, and stays the task's.
    fn is_set(&self) -> bool {
        self.repo_root.is_some()
            || self.base_commit.is_some()
            || self.branch.is_some()
            || self.worktree.is_some()
            || self.session_id.is_some()
            || self.window_id.is_some()
            || self.shell_pane.is_some()
    }
}

/// Gives each task of `raw`, the saved file, that kept its own place the
/// workspace holding it, or the one it already owns after a crash between
/// writing `workspaces` and the tasks. Returns whether any task changed.
pub(super) fn convert(raw: &serde_json::Value, tasks: &mut [Task], workspaces: &mut Saved) -> bool {
    let Some(old) = raw.get("tasks").and_then(|t| t.as_array()) else {
        return false;
    };
    let mut places: HashMap<TaskId, OldPlace> = old
        .iter()
        .filter_map(|task| OldPlace::deserialize(task).ok())
        .filter(OldPlace::is_set)
        .map(|place| (place.id, place))
        .collect();
    let mut changed = false;
    for task in tasks.iter_mut().filter(|t| t.workspace.is_none()) {
        let Some(place) = places.remove(&task.id) else {
            continue;
        };
        changed = true;
        if let Some(owned) = workspaces
            .workspaces
            .iter()
            .find(|w| w.owner == Some(task.id))
        {
            task.workspace = Some(owned.id);
            continue;
        }
        let phase = if place.cleaned_up {
            WorkspacePhase::CleanedUp
        } else if place.worktree.is_some() {
            WorkspacePhase::Active
        } else {
            WorkspacePhase::Setup
        };
        let id = workspaces.insert(|id| Workspace {
            repo_root: place.repo_root,
            repo_name: place.repo_name.or_else(|| task.repo_name.clone()),
            base: place.base.or_else(|| task.base.clone()),
            base_commit: place.base_commit,
            branch: place.branch,
            worktree: place.worktree,
            session_id: place.session_id,
            created_session: place.created_session,
            window_id: place.window_id,
            shell_pane: place.shell_pane,
            phase,
            created_at: task.created_at,
            cleaned_up_at: place
                .cleaned_up
                .then(|| task.finished_at.unwrap_or(task.created_at)),
            ..Workspace::new(id, task.title.clone(), task.repo.clone(), Some(task.id))
        });
        task.workspace = Some(id);
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::super::tests::{manager, spec};
    use super::super::*;
    use crate::workspaces::{WorkspacePhase, FILE_NAME};

    struct Old {
        dir: std::path::PathBuf,
        drafts: TaskId,
        blocked: TaskId,
        running: TaskId,
        cleaned: TaskId,
        kept: TaskId,
        window: Uuid,
        shell: Uuid,
        session: Uuid,
    }

    /// A `tasks.json` as saved before workspaces, with a task of each kind.
    fn old_file() -> Old {
        let dir = std::env::temp_dir().join(format!("btmux-migrate-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mgr = manager();
        let drafts = create_draft(&mgr, TaskRequest::Explicit(spec())).unwrap();
        let blocked = create(&mgr, spec()).unwrap();
        let running = create(&mgr, spec()).unwrap();
        let cleaned = create(&mgr, spec()).unwrap();
        let kept = create(&mgr, spec()).unwrap();
        let (window, shell, session) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        let mut file = serde_json::json!({
            "next_id": 6,
            "tasks": mgr.tasks.list(),
        });
        for task in file["tasks"].as_array_mut().unwrap() {
            let task = task.as_object_mut().unwrap();
            task.remove("workspace");
            let id = task["id"].as_u64().unwrap();
            let old = |set: &[(&str, serde_json::Value)]| {
                let mut fields = serde_json::json!({
                    "repo_root": null, "base_commit": null, "session_id": null,
                    "window_id": null, "shell_pane": null, "worktree": null,
                    "branch": null, "created_session": false, "cleaned_up": false,
                });
                for (key, value) in set {
                    fields[*key] = value.clone();
                }
                fields
            };
            let place = if id == drafts {
                old(&[("base", "dev".into())])
            } else if id == blocked {
                task.insert("phase".into(), "blocked".into());
                old(&[])
            } else {
                let mut place = old(&[
                    ("repo_root", "/src/repo".into()),
                    ("repo_name", "repo".into()),
                    ("base", "main".into()),
                    ("base_commit", "abc123".into()),
                    ("branch", format!("task-{id}").into()),
                    ("worktree", format!("/src/repo-task-{id}").into()),
                    ("session_id", session.to_string().into()),
                    ("created_session", true.into()),
                    ("window_id", window.to_string().into()),
                    ("shell_pane", shell.to_string().into()),
                ]);
                let phase = if id == running { "running" } else { "canceled" };
                task.insert("phase".into(), phase.into());
                if id != running {
                    task.insert("finished_at".into(), 1234.into());
                }
                if id == cleaned {
                    place["cleaned_up"] = true.into();
                }
                place
            };
            for (key, value) in place.as_object().unwrap() {
                task.insert(key.clone(), value.clone());
            }
        }
        std::fs::write(
            dir.join("tasks.json"),
            serde_json::to_vec_pretty(&file).unwrap(),
        )
        .unwrap();
        Old {
            dir,
            drafts,
            blocked,
            running,
            cleaned,
            kept,
            window,
            shell,
            session,
        }
    }

    fn loaded(dir: &std::path::Path) -> crate::session::manager::SessionManager {
        let mgr = manager();
        mgr.tasks.load(dir.join("tasks.json"));
        mgr
    }

    #[test]
    fn gives_old_tasks_their_workspaces() {
        let old = old_file();
        let mgr = loaded(&old.dir);
        let placed = |id| mgr.tasks.placed(id).unwrap();

        // Drafts and blocked tasks have no place yet, and keep what they asked for.
        let draft = placed(old.drafts);
        assert_eq!(draft.phase, Phase::Draft);
        assert_eq!(draft.workspace, None);
        assert_eq!(draft.task.base.as_deref(), Some("dev"));
        assert_eq!(placed(old.blocked).workspace, None);

        // A running task keeps its worktree, branch, session, window, and shell.
        let running = placed(old.running);
        let ws = running.workspace.clone().unwrap();
        assert_eq!(ws.phase, WorkspacePhase::Active);
        assert_eq!(ws.owner, Some(old.running));
        assert_eq!(ws.title, running.title);
        assert_eq!(ws.repo_root.as_deref(), Some("/src/repo"));
        assert_eq!(ws.repo_name.as_deref(), Some("repo"));
        assert_eq!(running.base(), Some("main"));
        assert_eq!(running.base_commit(), Some("abc123"));
        let branch = format!("task-{}", old.running);
        assert_eq!(running.branch(), Some(branch.as_str()));
        let worktree = format!("/src/repo-task-{}", old.running);
        assert_eq!(running.worktree(), Some(worktree.as_str()));
        assert_eq!(ws.session_id, Some(old.session));
        assert!(ws.created_session);
        assert_eq!(running.window_id(), Some(old.window));
        assert_eq!(running.shell_pane(), Some(old.shell));

        // A cleaned-up one still shows its repository, branch, and base.
        let cleaned = placed(old.cleaned);
        let ws = cleaned.workspace.clone().unwrap();
        assert_eq!(ws.phase, WorkspacePhase::CleanedUp);
        assert!(cleaned.cleaned_up());
        assert_eq!(ws.cleaned_up_at, Some(1234));
        assert_eq!(cleaned.base(), Some("main"));
        assert!(cleaned.branch().is_some());

        // A finished one whose worktree was kept can still be cleaned up.
        let kept = placed(old.kept);
        assert_eq!(kept.phase, Phase::Canceled);
        assert_eq!(
            kept.workspace.as_ref().unwrap().phase,
            WorkspacePhase::Active
        );
        assert!(!kept.cleaned_up());

        // Ids carry over; workspaces count from 1.
        let mut ids: Vec<_> = mgr.workspaces.list().iter().map(|w| w.id).collect();
        ids.sort();
        assert_eq!(ids, [1, 2, 3]);
        assert_eq!(create(&mgr, spec()).unwrap(), 6);

        // Both files are in the new shape, and loading them changes nothing.
        let tasks: serde_json::Value =
            serde_json::from_slice(&std::fs::read(old.dir.join("tasks.json")).unwrap()).unwrap();
        let first = &tasks["tasks"][old.running as usize - 1];
        assert!(first.get("worktree").is_none() && first.get("cleaned_up").is_none());
        let again = loaded(&old.dir);
        assert_eq!(again.workspaces.list(), mgr.workspaces.list());
        assert_eq!(again.tasks.list(), mgr.tasks.list());
        std::fs::remove_dir_all(old.dir).unwrap();
    }

    #[test]
    fn reuses_workspaces_written_before_a_crash() {
        let old = old_file();
        let tasks_json = std::fs::read(old.dir.join("tasks.json")).unwrap();
        let first = loaded(&old.dir);
        let workspaces = first.workspaces.list();
        // As if the server stopped before it wrote tasks.json.
        std::fs::write(old.dir.join("tasks.json"), tasks_json).unwrap();
        let again = loaded(&old.dir);
        assert_eq!(again.workspaces.list(), workspaces);
        for id in [old.running, old.cleaned, old.kept] {
            assert_eq!(
                again.tasks.get(id).unwrap().workspace,
                first.tasks.get(id).unwrap().workspace
            );
        }
        let saved: crate::workspaces::Saved =
            serde_json::from_slice(&std::fs::read(old.dir.join(FILE_NAME)).unwrap()).unwrap();
        assert_eq!(saved.workspaces.len(), 3);
        std::fs::remove_dir_all(old.dir).unwrap();
    }
}
