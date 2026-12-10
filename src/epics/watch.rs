//! Commits people's and agents' edits to epics' folders once a folder has
//! been quiet for a while, and recounts its docs.

use std::path::{Component, Path};
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};
use tokio::sync::mpsc;

use super::{folder, refresh, EpicId, Epics};
use crate::AppState;

/// How long a folder must be quiet before its edits are committed.
pub const QUIET: Duration = Duration::from_secs(10);

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let epics = state.read().await.epics.clone();
        let Some(root) = epics.root() else { return };
        if let Err(error) = tokio::fs::create_dir_all(&root).await {
            tracing::warn!("cannot create {}: {error}", root.display());
            return;
        }
        let (tx, mut rx) = mpsc::unbounded_channel();
        // Events may name the root with symlinks resolved (macOS's /private).
        let roots = [
            root.clone(),
            std::fs::canonicalize(&root).unwrap_or(root.clone()),
        ];
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let Ok(event) = event else { return };
            if matches!(event.kind, notify::EventKind::Access(_)) {
                return;
            }
            for path in event.paths {
                if let Some(id) = roots.iter().find_map(|root| epic_of(root, &path)) {
                    let _ = tx.send(id);
                }
            }
        });
        let _watcher = match watcher.and_then(|mut w| {
            w.watch(&root, RecursiveMode::Recursive)?;
            Ok(w)
        }) {
            Ok(watcher) => Some(watcher),
            Err(error) => {
                tracing::warn!("cannot watch {}: {error}", root.display());
                None
            }
        };
        // Edits made while btmux wasn't running.
        for epic in epics.list() {
            commit_edits(&epics, epic.id).await;
        }
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        loop {
            tokio::select! {
                id = rx.recv() => {
                    let Some(id) = id else { return };
                    epics.edits.lock().unwrap().insert(id, Instant::now());
                }
                _ = tick.tick() => {
                    let quiet: Vec<EpicId> = {
                        let mut edits = epics.edits.lock().unwrap();
                        let quiet = edits
                            .iter()
                            .filter(|(_, at)| at.elapsed() >= QUIET)
                            .map(|(id, _)| *id)
                            .collect::<Vec<_>>();
                        for id in &quiet {
                            edits.remove(id);
                        }
                        quiet
                    };
                    for id in quiet {
                        commit_edits(&epics, id).await;
                    }
                }
            }
        }
    });
}

/// The epic whose folder `path` is in, unless it's in Git's own files or
/// the prompts btmux writes.
fn epic_of(root: &Path, path: &Path) -> Option<EpicId> {
    let mut parts = path.strip_prefix(root).ok()?.components();
    let Some(Component::Normal(id)) = parts.next() else {
        return None;
    };
    let id = id.to_str()?.parse().ok()?;
    match parts.next() {
        Some(Component::Normal(name)) if name == ".git" || name == folder::PROMPTS => None,
        _ => Some(id),
    }
}

/// Commits what changed in epic `id`'s folder, naming the files, then
/// recounts its docs.
pub async fn commit_edits(epics: &Epics, id: EpicId) {
    commit_pending(epics, id).await;
    refresh(epics, id).await;
}

/// Commits what changed in epic `id`'s folder; true if it made a commit.
/// Waits while a Git operation is in progress there.
pub async fn commit_pending(epics: &Epics, id: EpicId) -> bool {
    if epics.get(id).is_none() {
        return false;
    }
    let Some(dir) = epics.dir(id).filter(|dir| dir.join(".git").exists()) else {
        return false;
    };
    let _git = epics.git.lock().await;
    let committed = match folder::busy(&dir).await {
        Ok(Some(what)) => {
            tracing::debug!("epic E{id}: not committing edits during {what}");
            return false;
        }
        Ok(None) => commit_changes(&dir).await,
        Err(error) => Err(error),
    };
    committed.unwrap_or_else(|error| {
        tracing::warn!("epic E{id}: cannot commit edits: {error}");
        false
    })
}

/// Commits what changed in `dir`, naming the files; true if it made a
/// commit. Run under the folder's Git lock.
pub async fn commit_changes(dir: &Path) -> Result<bool, String> {
    let changed = folder::changed(dir).await?;
    if changed.is_empty() {
        return Ok(false);
    }
    folder::commit(dir, &message(&changed)).await
}

fn message(changed: &[String]) -> String {
    let mut names = changed
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    if changed.len() > 3 {
        names.push_str(&format!(" and {} more", changed.len() - 3));
    }
    format!("Edit {names}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_name_their_epic() {
        let root = Path::new("/state/epics");
        assert_eq!(epic_of(root, Path::new("/state/epics/3/index.md")), Some(3));
        assert_eq!(epic_of(root, Path::new("/state/epics/3/a/b.md")), Some(3));
        assert_eq!(epic_of(root, Path::new("/state/epics/3/.git/index")), None);
        assert_eq!(
            epic_of(root, Path::new("/state/epics/3/.prompts/p.md")),
            None
        );
        assert_eq!(epic_of(root, Path::new("/state/epics/x/a.md")), None);
        assert_eq!(epic_of(root, Path::new("/elsewhere/3/a.md")), None);
        assert_eq!(
            message(&["a.md".into(), "b.md".into(), "c.md".into(), "d.md".into()]),
            "Edit a.md, b.md, c.md and 1 more"
        );
    }

    #[tokio::test]
    async fn commits_edits_and_recounts() {
        let root = crate::epics::Scratch::new();
        let (events, _) = tokio::sync::broadcast::channel(16);
        let epics = Epics::new(events);
        epics.set_dir(root.path().to_path_buf());
        let id = epics.insert(|id| super::super::new_epic(id, "E".into(), None));
        let dir = epics.dir(id).unwrap();
        let first = folder::create(&dir, "E", "Goal.").await.unwrap();
        refresh(&epics, id).await;
        assert_eq!(epics.head(id).as_deref(), Some(first.as_str()));
        let before = epics.view(epics.get(id).unwrap());
        assert_eq!(before.docs.len(), 2);
        std::fs::write(dir.join("design.md"), "x".repeat(400)).unwrap();
        commit_edits(&epics, id).await;
        let view = epics.view(epics.get(id).unwrap());
        assert_ne!(view.head.as_deref(), Some(first.as_str()));
        assert_eq!(view.tokens, before.tokens + 100);
        let design = view.docs.iter().find(|d| d.path == "design.md").unwrap();
        assert!(design.included);
    }
}
