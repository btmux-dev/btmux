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

/// What a workspace checks out.
#[derive(Clone, Copy, Debug)]
pub enum Start<'a> {
    /// A new branch from the base, named this (or this-2, …).
    New(&'a str),
    /// This branch: an existing local one, else the remote's (as a local
    /// branch tracking it), else a new one from the base.
    Named(&'a str),
    /// A detached checkout of the base, a ref such as a tag or commit; the
    /// worktree is named this.
    Detached(&'a str),
}

/// Resolves the repository (cloning a URL into `[tasks] clone-dir`) and the
/// base, creates or finds the branch, the worktree, and a window for it in
/// the repository's session. With `fetched`, a failed fetch of the base is
/// an error rather than a warning. Nothing is recorded once `wanted` says no.
pub async fn setup(
    state: &AppState,
    id: WorkspaceId,
    start: Start<'_>,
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
    let result = set_up(state, &ws, start, fetched, wanted).await;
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

/// The base commit, the branch (`None` when detached), and whether setup
/// created it.
async fn checkout(
    root: &Path,
    base: &str,
    start: Start<'_>,
    fetched: bool,
) -> Result<(String, Option<String>, bool), String> {
    let commit_of =
        async |start: &str| git::git(root, &["rev-parse", &format!("{start}^{{commit}}")]).await;
    match start {
        Start::Detached(_) => Ok((git::resolve_ref(root, base).await?, None, false)),
        Start::New(name) => {
            let start = git::start_point(root, base, fetched).await?;
            let commit = commit_of(&start).await?;
            let branch = git::create_branch(root, name, &commit).await?;
            Ok((commit, Some(branch), true))
        }
        Start::Named(name) => {
            let start = git::start_point(root, base, fetched).await?;
            let base_commit = commit_of(&start).await?;
            match git::existing_branch(root, name).await {
                Some(git::Existing::Local) => {
                    // Where it left the base, for what it changed since.
                    let fork = git::git(
                        root,
                        &["merge-base", &base_commit, &format!("refs/heads/{name}")],
                    )
                    .await
                    .unwrap_or(base_commit);
                    Ok((fork, Some(name.to_string()), false))
                }
                Some(git::Existing::Remote(remote)) => {
                    git::git(root, &["branch", "--track", "--", name, &remote]).await?;
                    let fork = git::git(root, &["merge-base", &base_commit, &remote])
                        .await
                        .unwrap_or(base_commit);
                    Ok((fork, Some(name.to_string()), true))
                }
                None => {
                    git::git(root, &["branch", "--no-track", "--", name, &base_commit]).await?;
                    Ok((base_commit, Some(name.to_string()), true))
                }
            }
        }
    }
}

async fn set_up(
    state: &AppState,
    ws: &Workspace,
    start: Start<'_>,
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
    let (base_commit, branch, own_branch) = match (&ws.base_commit, &ws.branch) {
        (Some(commit), Some(branch)) => (commit.clone(), Some(branch.clone()), ws.own_branch),
        (Some(commit), None) if ws.detached => (commit.clone(), None, false),
        _ => checkout(&root, &base, start, fetched).await?,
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
                w.branch = branch.clone();
                w.own_branch = own_branch;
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

    let label = match (&branch, start) {
        (Some(branch), _) => branch.clone(),
        (None, Start::Detached(name) | Start::New(name) | Start::Named(name)) => name.to_string(),
    };
    // Reserved first, so a restart while it's added finds it, and no other
    // workspace takes it.
    let path = match &ws.worktree {
        Some(path) => PathBuf::from(path),
        None => {
            let path = crate::worktree::path_for(state, &root, &label)
                .await
                .map_err(|e| e.to_string())?;
            reserve(&state.read().await.workspaces, ws.id, &path)?;
            path
        }
    };
    // It was free when reserved, so what's there now this workspace added.
    let created = if path.symlink_metadata().is_ok() {
        if !(git::is_worktree(&root, &path).await && checked_out(&path, branch.as_deref()).await) {
            return Err(format!(
                "{} isn't the worktree this workspace added",
                path.display()
            ));
        }
        crate::worktree::open_in(state, session_id, &path, &label, false).await
    } else if let Some(branch) = &branch {
        crate::worktree::create_in(state, session_id, &root, branch, None, false).await
    } else {
        crate::worktree::create_detached_in(state, session_id, &root, &label, &base_commit, false)
            .await
    }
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

/// `path` canonical, as far as it exists.
fn canonical(path: &Path) -> PathBuf {
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if !path.exists() => {
            crate::pane_git::real_path(parent).join(name)
        }
        _ => crate::pane_git::real_path(path),
    }
}

/// The live workspace other than `id` whose worktree is `path`.
fn holder(list: &[Workspace], id: WorkspaceId, path: &Path) -> Option<WorkspaceId> {
    let path = canonical(path);
    list.iter()
        .filter(|w| w.id != id && !w.cleaned_up())
        .find(|w| {
            w.worktree
                .as_deref()
                .is_some_and(|t| canonical(Path::new(t)) == path)
        })
        .map(|w| w.id)
}

/// Records `path` as workspace `id`'s worktree, unless something is there
/// already or another workspace has it.
fn reserve(workspaces: &super::Workspaces, id: WorkspaceId, path: &Path) -> Result<(), String> {
    workspaces.transact(|saved| {
        if path.symlink_metadata().is_ok() {
            return Err(format!("{} already exists", path.display()));
        }
        if let Some(other) = holder(&saved.workspaces, id, path) {
            return Err(format!("{} is W{other}'s worktree", path.display()));
        }
        let ws = saved.get_mut(id).ok_or_else(|| missing(id))?;
        ws.worktree = Some(path.to_string_lossy().into_owned());
        Ok(())
    })
}

/// Whether the worktree has `branch` checked out, or is detached for `None`.
async fn checked_out(worktree: &Path, branch: Option<&str>) -> bool {
    git::head_branch(worktree)
        .await
        .is_ok_and(|head| head.as_deref() == branch)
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
        // A system session is its owner's, whatever its name.
        .or_else(|| local().find(|s| s.name == name && s.owner.is_none()))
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
/// `renamable`, that renamed, which its reflog says. A branch it checked out
/// but didn't create is never its own.
pub async fn owns_branch(repo: &Path, ws: &Workspace, branch: &str, renamable: bool) -> bool {
    let Some(own) = ws.branch.as_deref().filter(|_| ws.own_branch) else {
        return false;
    };
    branch == own
        || (renamable
            && ws.base.as_deref() != Some(branch)
            && git::renamed(repo, own, branch).await)
}

/// The branch cleanup deletes: the worktree's `current` one if it's the
/// workspace's own (perhaps renamed), else the one recorded, if setup
/// created it.
pub async fn deletion_target(
    repo: &Path,
    ws: &Workspace,
    current: Option<&str>,
    renamable: bool,
) -> Option<String> {
    if !ws.own_branch {
        return None;
    }
    if let Some(current) = current {
        if owns_branch(repo, ws, current, renamable).await {
            return Some(current.to_owned());
        }
    }
    ws.branch.clone()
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
    // Never another workspace's, as older records may share one.
    let list = state.read().await.workspaces.list();
    let shared = ws
        .worktree
        .as_deref()
        .and_then(|t| holder(&list, id, Path::new(t)));
    if let Some(other) = shared {
        tracing::warn!("workspace W{id}: its worktree is W{other}'s too; left in place");
    }
    let worktree = ws
        .worktree
        .as_deref()
        .map(Path::new)
        .filter(|_| shared.is_none());
    if let (Some(worktree), Some(root)) = (worktree, root) {
        // Only the repository's: setup reserves the path before adding it.
        if worktree.exists() && git::is_worktree(root, worktree).await {
            checked_out = crate::worktree::remove_at(state, worktree, how.force)
                .await
                .map_err(|e| e.to_string())?
                .branch;
        } else if !worktree.exists() {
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
    if let Some(root) = root {
        if let Some(target) =
            deletion_target(root, &ws, checked_out.as_deref(), how.renamable).await
        {
            branch = Some(target);
        }
    }
    let delete = !how.keep_branch && ws.own_branch && shared.is_none();
    if let (Some(root), Some(branch), true) = (root, branch.as_deref(), delete) {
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
        assert!(setup(&state, id, Start::New("ws-1"), false, &yes)
            .await
            .is_err());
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
        setup(&state, id, Start::New("ws-1"), false, &yes)
            .await
            .unwrap();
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
        setup(&state, id, Start::New("ws-1"), false, &yes)
            .await
            .unwrap();
        assert_eq!(get().await, ws);

        clean_up(&state, id, Cleanup::default()).await.unwrap();
        let cleaned = get().await;
        assert!(cleaned.cleaned_up() && cleaned.cleaned_up_at.is_some());
        assert!(!worktree.exists());
        let branches = git::git(&repo, &["branch"]).await.unwrap();
        assert!(!branches.contains("ws-1"), "{branches}");
        let gone = !state.read().await.has_session(ws.session_id.unwrap());
        assert!(gone, "the session made for it goes with it");
        assert!(setup(&state, id, Start::New("ws-1"), false, &yes)
            .await
            .is_err());
        let _ = std::fs::remove_dir_all(parent);
    }

    #[tokio::test]
    async fn a_system_session_is_never_a_repositorys() {
        let mut mgr = crate::tasks::tests::manager();
        let owner = crate::session::SessionOwner::Epic { id: 3 };
        mgr.open_owned_window(owner, "w".into(), None)
            .await
            .unwrap();
        let system = mgr.owned_session(owner).unwrap();
        let ws = Workspace::new(1, "t".into(), "/tmp/Epic #3".into(), None);
        let state: AppState = std::sync::Arc::new(tokio::sync::RwLock::new(mgr));
        let (id, created) = session(&state, &ws, Path::new("/tmp/Epic #3")).await;
        assert!(created && id != system);
        let mgr = state.read().await;
        assert_eq!(
            mgr.sessions.iter().find(|s| s.id == id).unwrap().name,
            "Epic #3-2"
        );
    }
}
