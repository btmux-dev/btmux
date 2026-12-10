//! Checks standalone workspaces' Git state: what the list shows, and
//! whether one is stale, its branch merged and its worktree clean for
//! `[workspaces] stale-after-days`. Checked hourly, when the forge's
//! statuses change, when Git changes a worktree's git dir or its
//! repository's (a commit, `git add`, a checkout, a fetch; as `GitTracker`
//! sees them while a pane is in it), and when asked; btmux doesn't fetch for
//! it, and Git runs off the lock.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio::sync::broadcast::error::RecvError;

use super::{git, Workspace, WorkspaceGit, WorkspaceId, WorkspacePhase};
use crate::AppState;

const EVERY: Duration = Duration::from_secs(3600);
/// How long Git must leave a worktree alone before it's checked.
const SETTLE: Duration = Duration::from_millis(500);

/// When the workspace has been quiet since: kept while its branch stays
/// merged and its worktree clean, from `now` when both first hold, and
/// cleared once either doesn't.
pub(crate) fn quiet_since(
    previous: Option<u64>,
    merged: bool,
    clean: bool,
    now: u64,
) -> Option<u64> {
    (merged && clean).then(|| previous.unwrap_or(now))
}

/// Checked: standalone or an epic's planner's, and active.
fn checked(ws: &Workspace) -> bool {
    ws.owner.is_none_or(|o| o.epic().is_some()) && ws.phase == WorkspacePhase::Active
}

pub(super) async fn run(state: AppState) {
    let (mut events, mut touched, workspaces) = {
        let mgr = state.read().await;
        (
            mgr.events().subscribe(),
            mgr.git_touched(),
            mgr.workspaces.clone(),
        )
    };
    let mut next = tokio::time::Instant::now();
    // Worktrees touched on disk, checked once Git has been quiet a moment.
    let mut pending: HashSet<PathBuf> = HashSet::new();
    let mut settle = None;
    loop {
        let all = || {
            workspaces
                .list()
                .iter()
                .filter(|w| checked(w))
                .map(|w| w.id)
                .collect::<Vec<_>>()
        };
        let settled = async {
            match settle {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        let due = tokio::select! {
            () = tokio::time::sleep_until(next) => {
                next = tokio::time::Instant::now() + EVERY;
                all()
            }
            () = workspaces.checks_requested() => workspaces.take_checks(),
            root = touched.recv() => {
                match root {
                    Ok(root) => {
                        pending.insert(root);
                    }
                    // Missed some: check them all.
                    Err(RecvError::Lagged(_)) => {
                        pending.clear();
                        settle = None;
                        for id in all() {
                            check(&state, id).await;
                        }
                        continue;
                    }
                    Err(RecvError::Closed) => return,
                }
                settle = Some(tokio::time::Instant::now() + SETTLE);
                continue;
            }
            () = settled => {
                settle = None;
                let roots = std::mem::take(&mut pending);
                touching(&workspaces.list(), &roots)
            }
            message = events.recv() => match message {
                Ok(json) if json.starts_with(r#"{"type":"forge""#) => all(),
                Ok(_) | Err(RecvError::Lagged(_)) => continue,
                Err(RecvError::Closed) => return,
            },
        };
        for id in due {
            check(&state, id).await;
        }
    }
}

/// Checked workspaces whose worktree is one of `roots`.
fn touching(list: &[Workspace], roots: &HashSet<PathBuf>) -> Vec<WorkspaceId> {
    let roots: HashSet<PathBuf> = roots
        .iter()
        .map(|r| crate::pane_git::real_path(r))
        .collect();
    list.iter()
        .filter(|w| checked(w))
        .filter(|w| {
            w.worktree
                .as_deref()
                .is_some_and(|t| roots.contains(&crate::pane_git::real_path(Path::new(t))))
        })
        .map(|w| w.id)
        .collect()
}

/// Checks workspace `id`'s Git state and saves it.
pub(crate) async fn check(state: &AppState, id: WorkspaceId) {
    let Some(ws) = state.read().await.workspaces.get(id) else {
        return;
    };
    if !checked(&ws) {
        return;
    }
    let missing = ws
        .worktree
        .as_deref()
        .is_some_and(|w| !Path::new(w).is_dir());
    let found = if missing { None } else { inspect(&ws).await };
    let now = crate::tasks::now();
    state.read().await.workspaces.update(id, |w| {
        w.missing = missing;
        match &found {
            Some(git) => {
                w.quiet_since = quiet_since(w.quiet_since, git.merged, git.changed == 0, now);
                w.git = Some(git.clone());
            }
            None if missing => w.quiet_since = None,
            None => {}
        }
    });
}

async fn inspect(ws: &Workspace) -> Option<WorkspaceGit> {
    let worktree = Path::new(ws.worktree.as_deref()?);
    let base_commit = ws.base_commit.as_deref()?;
    let base = ws.base.as_deref().unwrap_or_default();
    let changed = match git::changed_files(worktree).await {
        Ok(files) => files.len() as u32,
        Err(error) => {
            tracing::debug!("workspace W{}: {error}", ws.id);
            return None;
        }
    };
    let tip = git::git(worktree, &["rev-parse", "HEAD"]).await.ok()?;
    let ahead = git::ahead(worktree, &tip, base_commit).await.unwrap_or(0);
    let unpushed = git::unpushed(worktree, &tip, base, base_commit)
        .await
        .unwrap_or(0);
    let merged = merged(ws, worktree, &tip, base, base_commit).await;
    Some(WorkspaceGit {
        changed,
        ahead,
        unpushed,
        merged,
    })
}

/// A branch is merged once its pull request is (as the forge reported to
/// panes), or its tip is in the base (`origin`'s or local), which a branch
/// with no commits of its own is. A detached checkout is once a remote
/// branch has its commit, or it has none since its base.
async fn merged(ws: &Workspace, worktree: &Path, tip: &str, base: &str, base_commit: &str) -> bool {
    let identity = {
        let worktree = worktree.to_path_buf();
        tokio::task::spawn_blocking(move || crate::pane_git::worktree_of(&worktree))
            .await
            .ok()
            .flatten()
    };
    let Some(branch) = identity.as_ref().and_then(|(git, _)| git.branch.clone()) else {
        return ws.branch.is_none()
            && (is_ancestor(worktree, tip, base_commit).await
                || git::on_a_remote(worktree, tip).await);
    };
    let repo_id = identity.map(|(git, _)| git.repo_id).unwrap_or_default();
    let pr_merged = crate::forge::status::statuses().iter().any(|status| {
        status.repo_id == repo_id
            && status.branch == branch
            && status
                .pr
                .as_ref()
                .is_some_and(|pr| pr.state == crate::forge::status::PrState::Merged)
    });
    pr_merged
        || is_ancestor(worktree, tip, base_commit).await
        || git::contains(worktree, &format!("refs/remotes/origin/{base}"), tip).await
        || git::contains(worktree, &format!("refs/heads/{base}"), tip).await
}

async fn is_ancestor(repo: &Path, commit: &str, of: &str) -> bool {
    git::git(repo, &["merge-base", "--is-ancestor", commit, of])
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn detached_checkouts_are_merged_until_they_have_commits() {
        let dir = std::env::temp_dir().join(format!("btmux-stale-{}", uuid::Uuid::new_v4()));
        let repo = dir.join("proj");
        std::fs::create_dir_all(&repo).unwrap();
        let run = async |dir: &Path, args: &[&str]| {
            let mut all = vec!["-c", "user.name=t", "-c", "user.email=t@t"];
            all.extend(args);
            git::git(dir, &all).await.unwrap()
        };
        run(&repo, &["init", "-q", "-b", "main"]).await;
        run(&repo, &["commit", "-q", "--allow-empty", "-m", "a"]).await;
        let v1 = run(&repo, &["rev-parse", "HEAD"]).await;
        let worktree = dir.join("detached");
        let path = worktree.to_str().unwrap();
        run(&repo, &["worktree", "add", "-q", "--detach", path, &v1]).await;
        let mut ws = Workspace::new(1, "t".into(), "/r".into(), None);
        ws.detached = true;
        ws.base_commit = Some(v1.clone());
        assert!(merged(&ws, &worktree, &v1, "v1", &v1).await);
        run(&worktree, &["commit", "-q", "--allow-empty", "-m", "b"]).await;
        let tip = run(&worktree, &["rev-parse", "HEAD"]).await;
        assert!(!merged(&ws, &worktree, &tip, "v1", &v1).await);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn quiet_starts_once_merged_and_clean_and_ends_with_either() {
        assert_eq!(quiet_since(None, true, true, 100), Some(100));
        // Kept, so restarts and later checks don't reset the count.
        assert_eq!(quiet_since(Some(50), true, true, 100), Some(50));
        assert_eq!(quiet_since(Some(50), false, true, 100), None);
        assert_eq!(quiet_since(Some(50), true, false, 100), None);
        assert_eq!(quiet_since(None, false, false, 100), None);
    }

    #[test]
    fn stale_after_the_days_for_standalone_active_workspaces() {
        let day = 86_400;
        let mut ws = Workspace::new(1, "t".into(), "/r".into(), None);
        ws.phase = WorkspacePhase::Active;
        ws.quiet_since = Some(1000);
        assert!(!ws.stale(3.0, 1000 + 3 * day - 1));
        assert!(ws.stale(3.0, 1000 + 3 * day));
        // 0 turns marking off.
        assert!(!ws.stale(0.0, 1000 + 30 * day));
        ws.quiet_since = None;
        assert!(!ws.stale(3.0, 1000 + 30 * day));
        ws.quiet_since = Some(1000);
        ws.owner = Some(crate::workspaces::Owner::Task(4));
        assert!(!ws.stale(3.0, 1000 + 30 * day), "a task's never is");
        ws.owner = None;
        ws.phase = WorkspacePhase::CleanedUp;
        assert!(!ws.stale(3.0, 1000 + 30 * day));
    }
}
