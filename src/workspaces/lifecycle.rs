//! Setting workspaces up and cleaning them up. Each part of setup is kept as
//! it's done, so a retry after a failure, or a restart, goes on from there.

use std::path::{Path, PathBuf};

use uuid::Uuid;

use super::{git, Workspace, WorkspaceId, WorkspacePhase};
use crate::session::manager::SessionManager;
use crate::ws::control::broadcast_state;
use crate::AppState;

/// Whether the workspace's owner still wants what's being done, checked
/// under the state lock before it's recorded.
pub type Wanted<'a> = &'a (dyn Fn(&SessionManager) -> bool + Send + Sync);

fn missing(id: WorkspaceId) -> String {
    format!("No workspace W{id}")
}

/// Resolves the repository (cloning a URL into `[tasks] clone-dir`) and the
/// base, creates the branch (`branch`, or `branch-2`, …), the worktree, and
/// a window for it in the repository's session. With `fetched`, a failed
/// fetch of the base is an error rather than a warning. Nothing is recorded
/// once `wanted` says no.
pub async fn setup(
    state: &AppState,
    id: WorkspaceId,
    branch: &str,
    fetched: bool,
    wanted: Wanted<'_>,
) -> Result<(), String> {
    let ws = state
        .read()
        .await
        .workspaces
        .get(id)
        .ok_or_else(|| missing(id))?;
    match ws.phase {
        WorkspacePhase::Active => return Ok(()),
        WorkspacePhase::CleanedUp => return Err(format!("Workspace W{id} was cleaned up")),
        WorkspacePhase::Setup | WorkspacePhase::Error => {}
    }
    let result = set_up(state, &ws, branch, fetched, wanted).await;
    let mgr = state.read().await;
    mgr.workspaces.update(id, |ws| match &result {
        Ok(()) => ws.error = None,
        Err(error) if ws.phase != WorkspacePhase::CleanedUp => {
            ws.phase = WorkspacePhase::Error;
            ws.error = Some(error.clone());
        }
        Err(_) => {}
    });
    result
}

async fn set_up(
    state: &AppState,
    ws: &Workspace,
    branch: &str,
    fetched: bool,
    wanted: Wanted<'_>,
) -> Result<(), String> {
    let clone_dir = crate::config::expand_home(&state.read().await.tasks_config().clone_dir);
    let root = match &ws.repo_root {
        Some(root) => PathBuf::from(root),
        None => {
            let dir = if git::is_url(&ws.repo) {
                git::clone(&ws.repo, &clone_dir).await?
            } else {
                crate::config::expand_home(&ws.repo)
            };
            git::main_worktree(&dir).await?
        }
    };
    let base = match &ws.base {
        Some(base) => base.clone(),
        None => git::default_branch(&root).await?,
    };
    let (base_commit, branch) = match (&ws.base_commit, &ws.branch) {
        (Some(commit), Some(branch)) => (commit.clone(), branch.clone()),
        _ => {
            let start = git::start_point(&root, &base, fetched).await?;
            let commit = git::git(&root, &["rev-parse", &format!("{start}^{{commit}}")]).await?;
            let branch = git::create_branch(&root, branch, &commit).await?;
            (commit, branch)
        }
    };
    let root_text = root.to_string_lossy().into_owned();
    let name = crate::tasks::repo_name(&root_text);
    let alive = {
        let mgr = state.read().await;
        wanted(&mgr)
            && mgr.workspaces.update(ws.id, |w| {
                if w.cleaned_up() {
                    return false;
                }
                w.repo_root = Some(root_text.clone());
                w.repo_name = name.clone().or(w.repo_name.take());
                w.base = Some(base.clone());
                w.base_commit = Some(base_commit.clone());
                w.branch = Some(branch.clone());
                true
            }) == Some(true)
    };
    if !alive {
        return Ok(());
    }

    let ws = state
        .read()
        .await
        .workspaces
        .get(ws.id)
        .ok_or_else(|| missing(ws.id))?;
    let (session_id, created) = session(state, &ws, &root).await;
    state.read().await.workspaces.update(ws.id, |w| {
        w.session_id = Some(session_id);
        w.created_session = created;
    });

    let created = crate::worktree::create_in(state, session_id, &root, &branch, None, false)
        .await
        .map_err(|e| e.to_string())?;
    let window_id = {
        let mgr = state.read().await;
        window_of(&mgr, created.pane_id)
    };
    state.read().await.workspaces.update(ws.id, |w| {
        w.worktree = Some(created.path.clone());
        w.window_id = window_id;
        w.shell_pane = Some(created.pane_id);
        if !w.cleaned_up() {
            w.phase = WorkspacePhase::Active;
        }
    });
    Ok(())
}

/// The repository's session, by name, and whether it was made for the
/// workspace. Never a sandboxed one: btmux runs Git on the host in the
/// worktree, and its hooks and filters would be the guest's to set.
pub(crate) async fn session(state: &AppState, ws: &Workspace, root: &Path) -> (Uuid, bool) {
    let name = root
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "workspace".into());
    let mut mgr = state.write().await;
    let local = || {
        mgr.sessions
            .iter()
            .filter(|s| matches!(s.runtime, crate::session::Runtime::Local))
    };
    let existing = local()
        .find(|s| Some(s.id) == ws.session_id)
        .or_else(|| local().find(|s| s.name == name))
        .map(|s| s.id);
    match existing {
        Some(id) => (id, ws.created_session && Some(id) == ws.session_id),
        None => {
            let id = mgr
                .create_session_in(
                    Some(name),
                    Some(root.to_path_buf()),
                    None,
                    crate::session::Runtime::Local,
                )
                .await;
            broadcast_state(&mgr);
            (id, true)
        }
    }
}

/// Opens a window on the worktree again after its own was closed. Returns
/// its shell's pane, or `None` if `wanted` said no meanwhile.
pub async fn reopen_window(
    state: &AppState,
    id: WorkspaceId,
    wanted: Wanted<'_>,
) -> Result<Option<Uuid>, String> {
    let ws = state
        .read()
        .await
        .workspaces
        .get(id)
        .ok_or_else(|| missing(id))?;
    let worktree = PathBuf::from(
        ws.worktree
            .as_deref()
            .ok_or("The workspace has no worktree")?,
    );
    if !worktree.is_dir() {
        return Err(format!("{} is gone", worktree.display()));
    }
    let root = PathBuf::from(
        ws.repo_root
            .as_deref()
            .ok_or("The workspace has no repository")?,
    );
    let (session_id, created) = session(state, &ws, &root).await;
    let name = ws.branch.as_deref().map(crate::git::sanitize_name);
    let mut mgr = state.write().await;
    let pane = mgr
        .create_window_named(session_id, name, Some(worktree), false)
        .await
        .ok_or("The workspace's session was closed")?;
    let window_id = window_of(&mgr, pane);
    let kept = wanted(&mgr)
        && mgr.workspaces.update(id, |w| {
            if w.cleaned_up() {
                return false;
            }
            w.session_id = Some(session_id);
            w.created_session = created;
            w.window_id = window_id;
            w.shell_pane = Some(pane);
            true
        }) == Some(true);
    if !kept {
        let _ = mgr.kill_pane_by_id(pane);
    }
    broadcast_state(&mgr);
    Ok(kept.then_some(pane))
}

pub fn window_of(mgr: &SessionManager, pane_id: Uuid) -> Option<Uuid> {
    mgr.sessions
        .iter()
        .flat_map(|s| &s.windows)
        .find(|w| w.panes.iter().any(|p| p.id == pane_id))
        .map(|w| w.id)
}

/// Whether `branch` is the workspace's: the one it has, or, when
/// `renamable`, that renamed, which its reflog says.
pub async fn owns_branch(repo: &Path, ws: &Workspace, branch: &str, renamable: bool) -> bool {
    let Some(own) = ws.branch.as_deref() else {
        return false;
    };
    branch == own
        || (renamable
            && ws.base.as_deref() != Some(branch)
            && git::renamed(repo, own, branch).await)
}

/// How to clean a workspace up.
#[derive(Clone, Copy, Default)]
pub struct Cleanup {
    /// Keep the branch.
    pub keep_branch: bool,
    /// Remove the worktree with its changes.
    pub force: bool,
    /// The branch may have been renamed, and the new name is its own.
    pub renamable: bool,
    /// Delete the branch on `origin` too, as after a merge.
    pub delete_remote: bool,
}

/// Removes the workspace's worktree and window (with its changes only if
/// `force`), its branch unless `keep_branch`, and its session if it was made
/// for it and is left with nothing else, then marks it cleaned up. Panes
/// running programs in the worktree refuse it, unless `force`.
pub async fn clean_up(state: &AppState, id: WorkspaceId, how: Cleanup) -> Result<(), String> {
    let ws = state
        .read()
        .await
        .workspaces
        .get(id)
        .ok_or_else(|| missing(id))?;
    if ws.cleaned_up() {
        return Ok(());
    }
    let root = ws.repo_root.as_deref().map(Path::new);
    let mut checked_out = None;
    if let Some(worktree) = ws.worktree.as_deref().map(Path::new) {
        if worktree.exists() {
            checked_out = crate::worktree::remove_at(state, worktree, how.force)
                .await
                .map_err(|e| e.to_string())?
                .branch;
        } else if let Some(root) = root {
            checked_out = git::forget_worktree(root, worktree).await;
        }
    }
    // Left open if its directory was elsewhere, or gone.
    if let Some(pane) = ws.shell_pane {
        let mut mgr = state.write().await;
        let idle = mgr
            .find_pane(pane)
            .is_some_and(|pane| pane.pty.foreground_program().is_none());
        if idle {
            mgr.close_pane(pane).await;
        }
    }
    // An agent may have renamed it. Never a branch that isn't its own.
    let mut branch = ws.branch.clone();
    if let (Some(root), Some(found)) = (root, checked_out) {
        if owns_branch(root, &ws, &found, how.renamable).await {
            branch = Some(found);
        }
    }
    if let (Some(root), Some(branch), false) = (root, branch.as_deref(), how.keep_branch) {
        if let Err(error) = git::git(root, &["branch", "-D", "--", branch]).await {
            tracing::warn!("workspace W{id}: {error}");
        }
        if how.delete_remote && git::has_origin(root).await {
            // The forge may have deleted it already.
            let _ = git::git(root, &["push", "origin", "--delete", "--", branch]).await;
        }
    }
    let mut mgr = state.write().await;
    if let Some(session_id) = ws.session_id.filter(|_| ws.created_session) {
        let others = mgr
            .workspaces
            .list()
            .iter()
            .any(|w| w.id != id && w.session_id == Some(session_id) && !w.cleaned_up());
        let idle = mgr
            .sessions
            .iter()
            .find(|s| s.id == session_id)
            .is_some_and(|s| {
                s.windows.len() == 1
                    && s.windows[0].panes.len() == 1
                    && s.windows[0].panes[0].pty.foreground_program().is_none()
            });
        if !others && idle {
            mgr.kill_session(session_id);
        }
    }
    broadcast_state(&mgr);
    mgr.workspaces.update(id, |ws| {
        ws.branch = branch;
        ws.phase = WorkspacePhase::CleanedUp;
        ws.error = None;
        ws.cleaned_up_at = Some(crate::tasks::now());
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sets_up_after_a_failure_then_cleans_up() {
        let parent = std::env::temp_dir().join(format!("btmux-ws-life-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&parent).unwrap();
        let parent = crate::pane_git::real_path(&parent);
        let repo = parent.join("proj");
        let mut mgr = crate::tasks::tests::manager();
        // The last session is never closed.
        mgr.create_session(Some("other".into())).await;
        let id = mgr.workspaces.transact(|saved| {
            saved.insert(|id| Workspace::new(id, "t".into(), repo.display().to_string(), None))
        });
        let state: AppState = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        let get = async || state.read().await.workspaces.get(id).unwrap();
        let yes = |_: &SessionManager| true;

        // No repository yet.
        assert!(setup(&state, id, "ws-1", false, &yes).await.is_err());
        let failed = get().await;
        assert_eq!(failed.phase, WorkspacePhase::Error);
        assert!(failed.error.is_some());

        std::fs::create_dir_all(&repo).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "t"],
            &["config", "user.email", "t@t"],
            &["commit", "-q", "--allow-empty", "-m", "a"],
        ] {
            git::git(&repo, args).await.unwrap();
        }
        setup(&state, id, "ws-1", false, &yes).await.unwrap();
        let ws = get().await;
        assert_eq!(ws.phase, WorkspacePhase::Active);
        assert_eq!(ws.error, None);
        assert_eq!(ws.repo_name.as_deref(), Some("proj"));
        assert_eq!(ws.base.as_deref(), Some("main"));
        assert_eq!(ws.branch.as_deref(), Some("ws-1"));
        assert!(ws.created_session && ws.window_id.is_some());
        let worktree = PathBuf::from(ws.worktree.clone().unwrap());
        assert!(worktree.is_dir());
        {
            let mgr = state.read().await;
            assert_eq!(window_of(&mgr, ws.shell_pane.unwrap()), ws.window_id);
        }
        // Done: a second setup changes nothing.
        setup(&state, id, "ws-1", false, &yes).await.unwrap();
        assert_eq!(get().await, ws);

        clean_up(&state, id, Cleanup::default()).await.unwrap();
        let cleaned = get().await;
        assert!(cleaned.cleaned_up() && cleaned.cleaned_up_at.is_some());
        assert!(!worktree.exists());
        let branches = git::git(&repo, &["branch"]).await.unwrap();
        assert!(!branches.contains("ws-1"), "{branches}");
        let gone = !state.read().await.has_session(ws.session_id.unwrap());
        assert!(gone, "the session made for it goes with it");
        assert!(setup(&state, id, "ws-1", false, &yes).await.is_err());
        let _ = std::fs::remove_dir_all(parent);
    }
}
