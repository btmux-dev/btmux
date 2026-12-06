//! Git and forge CLI commands the runner needs, run off the lock.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use super::{PrStatus, TaskPr};
use crate::forge::{gitea, github, gitlab, Cli, Forge, Hosts, Repo, Viewed};

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const CLONE_TIMEOUT: Duration = Duration::from_secs(1800);

async fn output(mut command: Command, what: &str, timeout: Duration) -> Result<String, String> {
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
        return Ok(String::from_utf8_lossy(&output.stdout).trim().to_string());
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
            tracing::warn!("task: {error}");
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

/// `origin`'s repository on a forge, from its configured URL, before any
/// `insteadOf` rewrite.
pub async fn forge_repo(repo: &Path, hosts: &Hosts) -> Option<Repo> {
    let url = git(repo, &["config", "--get", "remote.origin.url"])
        .await
        .ok()?;
    crate::forge::parse_remote_url(&url, hosts)
}

/// Creates `task-<id>` (or `task-<id>-2`, …) at `start` and returns its name.
pub async fn create_branch(repo: &Path, id: u64, start: &str) -> Result<String, String> {
    for n in 1..100 {
        let name = if n == 1 {
            format!("task-{id}")
        } else {
            format!("task-{id}-{n}")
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

pub async fn head(worktree: &Path) -> Result<String, String> {
    git(worktree, &["rev-parse", "HEAD"]).await
}

/// Checks the forge's exact commits without changing refs or the worktree.
pub(crate) async fn merge_conflicts(dir: &Path, base: &str, head: &str) -> Option<bool> {
    for sha in [base, head] {
        if !matches!(sha.len(), 40 | 64) || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        if git(dir, &["cat-file", "-e", &format!("{sha}^{{commit}}")])
            .await
            .is_err()
        {
            git(
                dir,
                &[
                    "fetch",
                    "--no-tags",
                    "--no-write-fetch-head",
                    "--no-recurse-submodules",
                    "--refmap=",
                    "origin",
                    "--",
                    sha,
                ],
            )
            .await
            .ok()?;
        }
    }
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(["merge-tree", "--write-tree", base, head])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    match command.status().await.ok()?.code()? {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

pub async fn branch(worktree: &Path) -> Result<String, String> {
    // Not `--short`, which says `heads/main` beside a tag of that name.
    let head = git(worktree, &["symbolic-ref", "HEAD"]).await.ok();
    head.as_deref()
        .and_then(|head| head.strip_prefix("refs/heads/"))
        .map(str::to_owned)
        .ok_or_else(|| "The worktree isn't on a branch".to_string())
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
        tracing::warn!("task: {error}");
    }
    record.branch
}

/// Commits whatever the agent left uncommitted. Returns whether it did.
pub async fn commit_leftovers(worktree: &Path, message: &str) -> Result<bool, String> {
    if git(worktree, &["status", "--porcelain"]).await?.is_empty() {
        return Ok(false);
    }
    // `add -A` would take conflict markers as resolved.
    let unmerged = git(worktree, &["diff", "--name-only", "--diff-filter=U"]).await?;
    if !unmerged.is_empty() {
        let files = unmerged.lines().collect::<Vec<_>>().join(", ");
        return Err(format!(
            "The worktree has unresolved conflicts ({files}), so nothing was committed or \
pushed. Resolve and commit them, then retry."
        ));
    }
    git(worktree, &["add", "-A"]).await?;
    git(worktree, &["commit", "-m", message]).await?;
    Ok(true)
}

pub async fn push(worktree: &Path, branch: &str) -> Result<(), String> {
    git(
        worktree,
        &[
            "push",
            "--set-upstream",
            "origin",
            &format!("HEAD:refs/heads/{branch}"),
        ],
    )
    .await
    .map(|_| ())
}

/// A forge's CLI, found as the forge status finds it.
async fn cli(shell: &str, forge: Forge) -> Result<Cli, String> {
    crate::forge::cli(shell, forge).await.ok_or_else(|| {
        format!(
            "The {} CLI ({}) isn't installed",
            forge.name(),
            forge.program()
        )
    })
}

/// The pull request at `url` on `forge`.
pub async fn pr_view(
    shell: &str,
    dir: &Path,
    forge: Forge,
    url: &str,
) -> Result<Option<TaskPr>, String> {
    Ok(view(shell, dir, forge, url).await?.map(|viewed| viewed.pr))
}

async fn view(shell: &str, dir: &Path, forge: Forge, url: &str) -> Result<Option<Viewed>, String> {
    let cli = cli(shell, forge).await?;
    match forge {
        Forge::Github => github::view(&cli, dir, url).await,
        Forge::Gitlab => gitlab::view(&cli, dir, url).await,
        Forge::Gitea => gitea::view(&cli, dir, url).await,
    }
}

/// Views at most this many times while the forge works out mergeability.
const MERGEABLE_TRIES: u32 = 6;
/// Between those views.
const MERGEABLE_WAIT: Duration = Duration::from_secs(3);

/// The pull request at `url` once the forge knows whether it conflicts, or as
/// last seen if it doesn't after a while. Forges work that out in the
/// background, as after a refused merge.
pub async fn pr_view_mergeable(
    shell: &str,
    dir: &Path,
    forge: Forge,
    url: &str,
) -> Result<Option<TaskPr>, String> {
    let mut tries = 1;
    loop {
        let viewed = view(shell, dir, forge, url).await?;
        let known = viewed.as_ref().is_none_or(|viewed| viewed.mergeable_known);
        if known || tries >= MERGEABLE_TRIES {
            return Ok(viewed.map(|viewed| viewed.pr));
        }
        tries += 1;
        tokio::time::sleep(MERGEABLE_WAIT).await;
    }
}

/// The pull request of `branch` in `repo`.
async fn pr_view_branch(
    cli: &Cli,
    dir: &Path,
    repo: &Repo,
    branch: &str,
) -> Result<Option<TaskPr>, String> {
    let viewed = match repo.forge {
        Forge::Github => github::view_branch(cli, dir, repo, branch).await,
        Forge::Gitlab => gitlab::view_branch(cli, dir, repo, branch).await,
        Forge::Gitea => gitea::view_branch(cli, dir, repo, branch).await,
    };
    Ok(viewed?.map(|viewed| viewed.pr))
}

/// Opens a draft pull request for `branch` in `repo`, or finds the one already open.
pub async fn pr_create(
    shell: &str,
    worktree: &Path,
    repo: &Repo,
    branch: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<TaskPr, String> {
    let cli = cli(shell, repo.forge).await?;
    if let Some(pr) = pr_view_branch(&cli, worktree, repo, branch).await? {
        if matches!(pr.status, PrStatus::Draft | PrStatus::Open) {
            return Ok(pr);
        }
    }
    let dir = worktree;
    match repo.forge {
        Forge::Github => github::create(&cli, dir, repo, branch, base, title, body).await,
        Forge::Gitlab => gitlab::create(&cli, dir, repo, branch, base, title, body).await,
        Forge::Gitea => gitea::create(&cli, dir, repo, branch, base, title, body).await,
    }?;
    pr_view_branch(&cli, worktree, repo, branch)
        .await?
        .ok_or_else(|| format!("{} created no {}", cli.forge.program(), repo.forge.change()))
}

/// Marks the draft ready.
pub async fn pr_ready(shell: &str, dir: &Path, forge: Forge, url: &str) -> Result<(), String> {
    let cli = cli(shell, forge).await?;
    match forge {
        Forge::Github => github::ready(&cli, dir, url).await,
        Forge::Gitlab => gitlab::ready(&cli, dir, url).await,
        Forge::Gitea => gitea::ready(&cli, dir, url).await,
    }
}

/// Converts the pull request back to a draft.
pub async fn pr_draft(shell: &str, dir: &Path, forge: Forge, url: &str) -> Result<(), String> {
    let cli = cli(shell, forge).await?;
    match forge {
        Forge::Github => github::draft(&cli, dir, url).await,
        Forge::Gitlab => gitlab::draft(&cli, dir, url).await,
        Forge::Gitea => gitea::draft(&cli, dir, url).await,
    }
}

/// Asks the forge to merge the pull request, only if its head is still
/// `head`. It may only queue it or turn on auto-merge, so it isn't merged yet.
pub async fn pr_merge(
    shell: &str,
    dir: &Path,
    forge: Forge,
    url: &str,
    method: crate::config::MergeMethod,
    head: Option<&str>,
) -> Result<(), String> {
    let cli = cli(shell, forge).await?;
    match forge {
        Forge::Github => github::merge(&cli, dir, url, method, head).await,
        Forge::Gitlab => gitlab::merge(&cli, dir, url, method, head).await,
        Forge::Gitea => gitea::merge(&cli, dir, url, method, head).await,
    }
}

/// Whether the forge still means to merge the open pull request, in a merge
/// queue or train, or `None` if it's no longer open.
pub async fn pr_queued(
    shell: &str,
    dir: &Path,
    forge: Forge,
    url: &str,
) -> Result<Option<bool>, String> {
    let cli = cli(shell, forge).await?;
    match forge {
        Forge::Github => github::queued(&cli, dir, url).await,
        Forge::Gitlab => gitlab::queued(&cli, dir, url).await,
        Forge::Gitea => gitea::queued(&cli, dir, url).await,
    }
}

/// Takes an open pull request out of GitHub's merge queue if it is still
/// there. Elsewhere a queued merge is auto-merge, which `pr_disable_auto` ends.
pub async fn pr_dequeue(shell: &str, dir: &Path, forge: Forge, url: &str) -> Result<(), String> {
    if forge != Forge::Github {
        return Ok(());
    }
    github::dequeue(&cli(shell, forge).await?, dir, url).await
}

/// Turns off auto-merge that a merge request turned on.
pub async fn pr_disable_auto(
    shell: &str,
    dir: &Path,
    forge: Forge,
    url: &str,
) -> Result<(), String> {
    let cli = cli(shell, forge).await?;
    match forge {
        Forge::Github => github::disable_auto(&cli, dir, url).await,
        Forge::Gitlab => gitlab::disable_auto(&cli, dir, url).await,
        Forge::Gitea => gitea::disable_auto(&cli, dir, url).await,
    }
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
        assert_eq!(create_branch(&dir, 3, "main").await.unwrap(), "task-3");
        assert_eq!(create_branch(&dir, 3, "main").await.unwrap(), "task-3-2");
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
    async fn leftovers_with_conflicts_are_not_committed() {
        let dir = std::env::temp_dir().join(format!("btmux-task-git-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let commit = |name: &'static str, text: &'static str| {
            let dir = dir.clone();
            async move {
                std::fs::write(dir.join("a.txt"), text).unwrap();
                git(&dir, &["add", "a.txt"]).await.unwrap();
                git(
                    &dir,
                    &[
                        "-c",
                        "user.name=t",
                        "-c",
                        "user.email=t@t",
                        "commit",
                        "-qm",
                        name,
                    ],
                )
                .await
                .unwrap();
            }
        };
        git(&dir, &["init", "-q", "-b", "main"]).await.unwrap();
        commit("a", "a\n").await;
        git(&dir, &["switch", "-qc", "task"]).await.unwrap();
        commit("b", "b\n").await;
        git(&dir, &["switch", "-q", "main"]).await.unwrap();
        commit("c", "c\n").await;
        let base = head(&dir).await.unwrap();
        git(&dir, &["switch", "-q", "task"]).await.unwrap();
        let before = head(&dir).await.unwrap();
        assert_eq!(merge_conflicts(&dir, &base, &before).await, Some(true));
        assert_eq!(merge_conflicts(&dir, &base, &base).await, Some(false));
        assert!(git(&dir, &["status", "--porcelain"])
            .await
            .unwrap()
            .is_empty());
        let merge = [
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "merge",
            "-q",
            "main",
        ];
        assert!(git(&dir, &merge).await.is_err());
        let error = commit_leftovers(&dir, "Task 1").await.unwrap_err();
        assert!(error.contains("unresolved conflicts (a.txt)"), "{error}");
        assert_eq!(head(&dir).await.unwrap(), before, "nothing committed");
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
