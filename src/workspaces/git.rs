//! Git commands for setting up and cleaning up workspaces, run off the lock.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const CLONE_TIMEOUT: Duration = Duration::from_secs(1800);

async fn output(command: Command, what: &str, timeout: Duration) -> Result<String, String> {
    let out = raw_output(command, what, timeout).await?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// Stdout as is, for output whose leading spaces mean something.
async fn raw_output(
    mut command: Command,
    what: &str,
    timeout: Duration,
) -> Result<Vec<u8>, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true);
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| format!("{what} timed out"))?
        .map_err(|e| format!("Could not run {what}: {e}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
    Err(if message.is_empty() {
        format!("{what} failed")
    } else {
        format!("{what}: {message}")
    })
}

pub async fn git<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<String, String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args);
    output(command, "git", GIT_TIMEOUT).await
}

/// `git`, with stdout untrimmed.
pub async fn git_raw<S: AsRef<OsStr>>(dir: &Path, args: &[S]) -> Result<Vec<u8>, String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args);
    raw_output(command, "git", GIT_TIMEOUT).await
}

/// The main worktree of the repository containing `dir`.
pub async fn main_worktree(dir: &Path) -> Result<PathBuf, String> {
    if !dir.is_dir() {
        return Err(format!("{} isn't a directory", dir.display()));
    }
    let list = git(dir, &["worktree", "list", "--porcelain"])
        .await
        .map_err(|_| format!("{} isn't in a Git repository", dir.display()))?;
    list.lines()
        .find_map(|line| line.strip_prefix("worktree "))
        .map(PathBuf::from)
        .ok_or_else(|| format!("{} has no worktree", dir.display()))
}

/// Whether `repo` names a repository to clone rather than a directory.
pub fn is_url(repo: &str) -> bool {
    !Path::new(repo).has_root()
        && repo.split_once(':').is_some_and(|(host, path)| {
            !host.contains(['/', '\\']) && (path.starts_with("//") || host.contains('@'))
        })
}

/// The directory name a clone of `url` gets.
pub fn clone_name(url: &str) -> Option<String> {
    let name = url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()?
        .trim_end_matches(".git");
    (!name.is_empty() && name != "." && name != ".." && !name.starts_with('-'))
        .then(|| name.to_string())
}

fn same_url(a: &str, b: &str) -> bool {
    let plain = |url: &str| {
        let url = url.trim_end_matches('/');
        url.strip_suffix(".git").unwrap_or(url).to_owned()
    };
    plain(a) == plain(b)
}

/// Clones `url` into `parent`, or reuses an earlier clone of it there.
pub async fn clone(url: &str, parent: &Path) -> Result<PathBuf, String> {
    let name = clone_name(url).ok_or_else(|| format!("Can't name a clone of {url}"))?;
    let dir = parent.join(name);
    if dir.exists() {
        // As configured, before any `insteadOf` rewrite.
        let origin = git(&dir, &["config", "--get", "remote.origin.url"]).await;
        if origin.is_ok_and(|origin| same_url(&origin, url)) {
            return Ok(dir);
        }
        return Err(format!(
            "{} exists and isn't a clone of {url}",
            dir.display()
        ));
    }
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| format!("Can't create {}: {e}", parent.display()))?;
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(parent)
        .args(["clone", "--", url])
        .arg(&dir);
    output(command, "git clone", CLONE_TIMEOUT).await?;
    Ok(dir)
}

/// The remote's default branch, else the branch checked out in `repo`.
pub async fn default_branch(repo: &Path) -> Result<String, String> {
    if let Ok(head) = git(
        repo,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    )
    .await
    {
        if let Some(branch) = head.strip_prefix("origin/") {
            return Ok(branch.to_string());
        }
    }
    branch(repo)
        .await
        .map_err(|_| "Can't tell the base branch; name one".to_string())
}

pub async fn has_origin(repo: &Path) -> bool {
    git(repo, &["remote", "get-url", "origin"]).await.is_ok()
}

/// Fetches `base` and returns the full ref to start from: the remote's, else
/// the local branch. Full, so a tag of the same name can't stand in for it.
/// With `fetched`, a failed fetch is an error rather than a warning.
pub async fn start_point(repo: &Path, base: &str, fetched: bool) -> Result<String, String> {
    if has_origin(repo).await {
        if let Err(error) = git(repo, &["fetch", "origin", "--", base]).await {
            if fetched {
                return Err(format!("Can't fetch {base} from origin: {error}"));
            }
            tracing::warn!("workspace: {error}");
        }
        let remote = format!("refs/remotes/origin/{base}");
        if git(repo, &["show-ref", "--verify", "--quiet", &remote])
            .await
            .is_ok()
        {
            return Ok(remote);
        }
    }
    let local = format!("refs/heads/{base}");
    git(repo, &["show-ref", "--verify", "--quiet", &local])
        .await
        .map_err(|_| format!("No branch {base}"))?;
    Ok(local)
}

/// Creates `name` (or `name-2`, …) at `start` and returns the name it took.
pub async fn create_branch(repo: &Path, name: &str, start: &str) -> Result<String, String> {
    for n in 1..100 {
        let name = if n == 1 {
            name.to_string()
        } else {
            format!("{name}-{n}")
        };
        let exists = git(
            repo,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{name}"),
            ],
        )
        .await
        .is_ok();
        if !exists {
            git(repo, &["branch", "--no-track", &name, start]).await?;
            return Ok(name);
        }
    }
    Err("Can't find a free branch name".into())
}

pub async fn branch(worktree: &Path) -> Result<String, String> {
    // Not `--short`, which says `heads/main` beside a tag of that name.
    let head = git(worktree, &["symbolic-ref", "HEAD"]).await.ok();
    head.as_deref()
        .and_then(|head| head.strip_prefix("refs/heads/"))
        .map(str::to_owned)
        .ok_or_else(|| "The worktree isn't on a branch".to_string())
}

/// The commit `name` (a branch, tag, or commit) names in `repo`, else
/// `origin`'s branch of that name, else what fetching it from `origin` gets.
pub async fn resolve_ref(repo: &Path, name: &str) -> Result<String, String> {
    let commit = async |name: &str| {
        git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{name}^{{commit}}"),
            ],
        )
        .await
        .ok()
    };
    if let Some(commit) = commit(name).await {
        return Ok(commit);
    }
    if let Some(commit) = commit(&format!("refs/remotes/origin/{name}")).await {
        return Ok(commit);
    }
    if has_origin(repo).await && git(repo, &["fetch", "origin", "--", name]).await.is_ok() {
        if let Some(commit) = commit("FETCH_HEAD").await {
            return Ok(commit);
        }
    }
    Err(format!("No branch, tag, or commit {name}"))
}

/// Where a branch of that name already is.
#[derive(Debug, PartialEq)]
pub enum Existing {
    Local,
    /// `origin`'s, by its full ref.
    Remote(String),
}

/// Whether branch `name` exists locally, else on `origin` (fetched first).
pub async fn existing_branch(repo: &Path, name: &str) -> Option<Existing> {
    let exists = async |full: &str| {
        git(repo, &["show-ref", "--verify", "--quiet", full])
            .await
            .is_ok()
    };
    if exists(&format!("refs/heads/{name}")).await {
        return Some(Existing::Local);
    }
    if !has_origin(repo).await {
        return None;
    }
    if let Err(error) = git(repo, &["fetch", "origin", "--", name]).await {
        tracing::debug!("workspace: {error}");
    }
    let remote = format!("refs/remotes/origin/{name}");
    exists(&remote).await.then_some(Existing::Remote(remote))
}

/// Whether `path` is one of `repo`'s worktrees.
pub async fn is_worktree(repo: &Path, path: &Path) -> bool {
    let dir = repo.to_path_buf();
    let Ok(Ok(records)) = tokio::task::spawn_blocking(move || crate::worktree::records(&dir)).await
    else {
        return false;
    };
    let path = crate::pane_git::real_path(path);
    records
        .iter()
        .any(|record| crate::pane_git::real_path(Path::new(&record.path)) == path)
}

/// Files with uncommitted or untracked changes in `worktree`, as `git
/// status` lists them. Explicit about untracked files, which removal
/// deletes, and without taking the index lock, as checks run unasked.
pub async fn changed_files(worktree: &Path) -> Result<Vec<String>, String> {
    let status = git_raw(
        worktree,
        &[
            "--no-optional-locks",
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
        ],
    )
    .await?;
    Ok(status_paths(&status))
}

/// The paths `git status --porcelain=v1 -z` lists: `XY path`, a rename's
/// or copy's followed by its source, which is skipped.
fn status_paths(status: &[u8]) -> Vec<String> {
    let mut paths = Vec::new();
    let mut entries = status.split(|b| *b == 0).filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        if entry.len() < 4 {
            continue;
        }
        paths.push(String::from_utf8_lossy(&entry[3..]).into_owned());
        if matches!(entry[0], b'R' | b'C') {
            entries.next();
        }
    }
    paths
}

/// The branch the worktree has checked out; `None` when HEAD is detached.
pub async fn head_branch(worktree: &Path) -> Result<Option<String>, String> {
    let head = git(worktree, &["rev-parse", "--symbolic-full-name", "HEAD"]).await?;
    if head == "HEAD" {
        return Ok(None);
    }
    head.strip_prefix("refs/heads/")
        .map(|b| Some(b.to_owned()))
        .ok_or_else(|| format!("HEAD is {head}"))
}

/// Commits from `tip` that no branch but `deleted`, no tag, no remote
/// branch, and not `base_commit` has: what removing `tip` and deleting
/// `deleted` would lose.
pub async fn lost_commits(
    repo: &Path,
    tip: &str,
    deleted: Option<&str>,
    base_commit: Option<&str>,
) -> Result<u32, String> {
    let mut args = vec![
        "rev-list".to_string(),
        "--count".into(),
        tip.into(),
        "--not".into(),
    ];
    args.extend(base_commit.map(str::to_owned));
    // Branch names can't hold glob characters.
    args.extend(deleted.map(|b| format!("--exclude={b}")));
    args.extend(["--branches".into(), "--tags".into(), "--remotes".into()]);
    let count = git(repo, &args).await?;
    count.parse().map_err(|_| format!("git rev-list: {count}"))
}

/// Commits from `tip` in neither `base_commit`, the base (local or
/// `origin`'s), nor any remote branch: what deleting the branch would lose.
pub async fn unpushed(
    repo: &Path,
    tip: &str,
    base: &str,
    base_commit: &str,
) -> Result<u32, String> {
    let mut args = vec![
        "rev-list".to_string(),
        "--count".into(),
        tip.into(),
        "--not".into(),
        base_commit.into(),
    ];
    for full in [
        format!("refs/heads/{base}"),
        format!("refs/remotes/origin/{base}"),
    ] {
        if git(repo, &["show-ref", "--verify", "--quiet", &full])
            .await
            .is_ok()
        {
            args.push(full);
        }
    }
    args.push("--remotes".into());
    let count = git(repo, &args).await?;
    count.parse().map_err(|_| format!("git rev-list: {count}"))
}

/// Commits from `tip` since `base_commit`.
pub async fn ahead(repo: &Path, tip: &str, base_commit: &str) -> Result<u32, String> {
    let count = git(
        repo,
        &["rev-list", "--count", &format!("{base_commit}..{tip}")],
    )
    .await?;
    count.parse().map_err(|_| format!("git rev-list: {count}"))
}

/// Whether `commit` is in `full`, a full ref, which must exist.
pub async fn contains(repo: &Path, full: &str, commit: &str) -> bool {
    git(repo, &["show-ref", "--verify", "--quiet", full])
        .await
        .is_ok()
        && git(repo, &["merge-base", "--is-ancestor", commit, full])
            .await
            .is_ok()
}

/// Whether any remote branch has `commit`.
pub async fn on_a_remote(repo: &Path, commit: &str) -> bool {
    git(
        repo,
        &[
            "for-each-ref",
            "--count=1",
            "--contains",
            commit,
            "--format=x",
            "refs/remotes",
        ],
    )
    .await
    .is_ok_and(|found| !found.is_empty())
}

/// Whether `to` is `from` renamed, perhaps more than once, by its reflog.
pub async fn renamed(repo: &Path, from: &str, to: &str) -> bool {
    let entry = format!("Branch: renamed refs/heads/{from} to ");
    git(
        repo,
        &[
            "reflog",
            "show",
            "--format=%gs",
            &format!("refs/heads/{to}"),
            "--",
        ],
    )
    .await
    .is_ok_and(|log| log.lines().any(|line| line.starts_with(&entry)))
}

/// Unregisters a worktree whose directory is gone, so its branch can be
/// deleted. Returns that branch. Other missing worktrees stay registered.
pub async fn forget_worktree(repo: &Path, worktree: &Path) -> Option<String> {
    let dir = repo.to_path_buf();
    let records = tokio::task::spawn_blocking(move || crate::worktree::records(&dir))
        .await
        .ok()?
        .ok()?;
    let record = records
        .into_iter()
        .find(|record| Path::new(&record.path) == worktree)?;
    if let Err(error) = git(repo, &["worktree", "remove", "--", &record.path]).await {
        tracing::warn!("workspace: {error}");
    }
    record.branch
}

/// Whether `head`, merged on the forge, holds every commit of the local `branch`.
pub async fn holds_branch(repo: &Path, branch: &str, head: &str) -> bool {
    let Ok(local) = git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await
    else {
        return true;
    };
    if local == head {
        return true;
    }
    // Commits added on the forge, such as a merge of the base.
    let _ = git(repo, &["fetch", "origin", "--", head]).await;
    git(repo, &["merge-base", "--is-ancestor", &local, head])
        .await
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_keeps_the_leading_space() {
        let status = b" M a\0R  new name\0old name\0?? b c\0";
        assert_eq!(status_paths(status), ["a", "new name", "b c"]);
    }

    #[test]
    fn tells_urls_from_paths() {
        assert!(is_url("https://github.com/a/b.git"));
        assert!(is_url("git@github.com:a/b.git"));
        assert!(!is_url("/home/me/b"));
        assert!(!is_url("~/src/b"));
        assert!(!is_url("./me@work:repo"));
        assert!(!is_url(r"C:\Users\me@example.com\repo"));
        assert_eq!(clone_name("git@github.com:a/b.git").as_deref(), Some("b"));
        assert_eq!(clone_name("https://github.com/a/b/").as_deref(), Some("b"));
        assert_eq!(clone_name("https://x/-rf"), None);
    }

    #[tokio::test]
    async fn branches_from_the_base() {
        let dir = std::env::temp_dir().join(format!("btmux-task-git-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "a",
            ],
        ] {
            git(&dir, args).await.unwrap();
        }
        assert_eq!(
            main_worktree(&dir).await.unwrap(),
            crate::pane_git::real_path(&dir)
        );
        assert_eq!(default_branch(&dir).await.unwrap(), "main");
        assert_eq!(
            start_point(&dir, "main", false).await.unwrap(),
            "refs/heads/main"
        );
        assert!(start_point(&dir, "nope", false).await.is_err());
        assert_eq!(
            create_branch(&dir, "task-3", "main").await.unwrap(),
            "task-3"
        );
        assert_eq!(
            create_branch(&dir, "task-3", "main").await.unwrap(),
            "task-3-2"
        );
        // A tag of the same name doesn't stand in for the branch.
        git(&dir, &["tag", "main", "HEAD"]).await.unwrap();
        assert_eq!(
            start_point(&dir, "main", false).await.unwrap(),
            "refs/heads/main"
        );
        assert_eq!(branch(&dir).await.unwrap(), "main");
        // A fetch that fails is an error only for tasks that waited for others.
        git(&dir, &["remote", "add", "origin", "/nonexistent/btmux"])
            .await
            .unwrap();
        assert_eq!(
            start_point(&dir, "main", false).await.unwrap(),
            "refs/heads/main"
        );
        assert!(start_point(&dir, "main", true).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn reuses_a_clone_by_its_configured_url() {
        let parent = std::env::temp_dir().join(format!("btmux-task-git-{}", uuid::Uuid::new_v4()));
        let dir = parent.join("b");
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q"]).await.unwrap();
        for (key, value) in [
            ("remote.origin.url", "https://github.com/a/b.git"),
            ("url.git@github.com:.insteadOf", "https://github.com/"),
        ] {
            git(&dir, &["config", key, value]).await.unwrap();
        }
        for url in ["https://github.com/a/b.git", "https://github.com/a/b/"] {
            assert_eq!(clone(url, &parent).await.unwrap(), dir);
        }
        assert!(clone("https://github.com/other/b", &parent).await.is_err());
        let _ = std::fs::remove_dir_all(parent);
    }
}
