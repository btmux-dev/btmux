//! Git and forge CLI commands the runner needs, run off the lock.

use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use super::{PrStatus, TaskPr};
use crate::forge::{gitea, github, gitlab, Cli, Forge, Hosts, Repo, Viewed};
pub use crate::workspaces::git::{branch, clone_name, git, has_origin, holds_branch, is_url};

/// `origin`'s repository on a forge, from its configured URL, before any
/// `insteadOf` rewrite.
pub async fn forge_repo(repo: &Path, hosts: &Hosts) -> Option<Repo> {
    let url = git(repo, &["config", "--get", "remote.origin.url"])
        .await
        .ok()?;
    crate::forge::parse_remote_url(&url, hosts)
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
