//! Git and GitHub CLI commands the runner needs, run off the lock.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;

use super::{ChecksStatus, FailedCheck, PrStatus, TaskPr};

const GIT_TIMEOUT: Duration = Duration::from_secs(120);
const CLONE_TIMEOUT: Duration = Duration::from_secs(1800);
const GH_TIMEOUT: Duration = Duration::from_secs(60);

async fn output(mut command: Command, what: &str, timeout: Duration) -> Result<String, String> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GH_PROMPT_DISABLED", "1")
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
pub async fn start_point(repo: &Path, base: &str) -> Result<String, String> {
    if has_origin(repo).await {
        if let Err(error) = git(repo, &["fetch", "origin", "--", base]).await {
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

/// `origin`'s GitHub repository as `gh --repo` takes it (`host/owner/name`),
/// from its configured URL, before any `insteadOf` rewrite.
pub async fn github_repo(repo: &Path, hosts: &[String]) -> Option<String> {
    let url = git(repo, &["config", "--get", "remote.origin.url"])
        .await
        .ok()?;
    crate::github::repo_slug(&url, hosts)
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

/// The GitHub CLI, found as the GitHub status finds it.
async fn gh(shell: &str, dir: &Path) -> Result<Command, String> {
    let gh = crate::github::gh(shell)
        .await
        .ok_or("The GitHub CLI (gh) isn't installed")?;
    let mut command = Command::new(&gh.program);
    if let Some(path) = &gh.path {
        command.env("PATH", path);
    }
    // Commands name their repository or pull request themselves.
    command.env_remove("GH_REPO").current_dir(dir);
    Ok(command)
}

/// Whether GitHub has worked out if the pull request can be merged: it
/// doesn't for one no longer open.
fn mergeable_known(value: &serde_json::Value) -> bool {
    value["state"].as_str() != Some("OPEN")
        || matches!(
            value["mergeable"].as_str(),
            Some("MERGEABLE" | "CONFLICTING")
        )
}

fn parse_pr(value: &serde_json::Value) -> Option<TaskPr> {
    let number = value["number"].as_u64()? as u32;
    let url = value["url"].as_str()?.to_string();
    let status = match value["state"].as_str()? {
        "MERGED" => PrStatus::Merged,
        "CLOSED" => PrStatus::Closed,
        _ if value["isDraft"].as_bool() == Some(true) => PrStatus::Draft,
        _ => PrStatus::Open,
    };
    let rollup = &value["statusCheckRollup"];
    let checks = checks(rollup);
    let (checks_done, checks_total) = progress(rollup);
    Some(TaskPr {
        number,
        url,
        status,
        checks,
        failed: failed(rollup),
        head: value["headRefOid"].as_str().map(str::to_owned),
        auto_merge: value["autoMergeRequest"].is_object(),
        // `UNKNOWN` while GitHub works it out.
        conflicts: value["mergeable"].as_str() == Some("CONFLICTING"),
        base: value["baseRefName"].as_str().map(str::to_owned),
        checks_done,
        checks_total,
    })
}

/// How many current checks ended, of how many.
fn progress(rollup: &serde_json::Value) -> (u32, u32) {
    let items = current_checks(rollup);
    let done = items
        .iter()
        .filter(|item| {
            let state = check_state(item);
            is_failure(state) || matches!(state, "SUCCESS" | "NEUTRAL" | "SKIPPED")
        })
        .count();
    (done as u32, items.len() as u32)
}

/// A check run's conclusion, or a status context's state.
fn check_state(item: &serde_json::Value) -> &str {
    item["conclusion"]
        .as_str()
        .filter(|c| !c.is_empty())
        .or_else(|| item["state"].as_str())
        .unwrap_or("")
}

fn is_failure(state: &str) -> bool {
    matches!(
        state,
        "FAILURE"
            | "ERROR"
            | "CANCELLED"
            | "TIMED_OUT"
            | "ACTION_REQUIRED"
            | "STARTUP_FAILURE"
            // Given up on by GitHub: it will neither pass nor fail.
            | "STALE"
    )
}

/// The rollup without runs that gave no result and were superseded by a newer
/// run of the same check: canceled by `concurrency`, say. An older failure
/// stays, since the newer run may be for another event.
fn current_checks(rollup: &serde_json::Value) -> Vec<&serde_json::Value> {
    let items = rollup.as_array().map(Vec::as_slice).unwrap_or_default();
    let key = |item: &serde_json::Value| {
        let text = |field: &str| item[field].as_str().unwrap_or("").to_owned();
        (text("workflowName"), text("name"), text("context"))
    };
    let started = |item: &serde_json::Value| item["startedAt"].as_str().unwrap_or("").to_owned();
    items
        .iter()
        .filter(|item| {
            let no_result = matches!(check_state(item), "CANCELLED" | "SKIPPED" | "STALE");
            !no_result
                || !items
                    .iter()
                    .any(|other| key(other) == key(item) && started(other) > started(item))
        })
        .collect()
}

/// The rollup's overall state. A failure counts once nothing is pending, so a
/// fix sees every failed check.
fn checks(rollup: &serde_json::Value) -> Option<ChecksStatus> {
    let items = current_checks(rollup);
    if items.is_empty() {
        return None;
    }
    let mut failure = false;
    for item in items {
        match check_state(item) {
            state if is_failure(state) => failure = true,
            "SUCCESS" | "NEUTRAL" | "SKIPPED" => {}
            _ => return Some(ChecksStatus::Pending),
        }
    }
    Some(if failure {
        ChecksStatus::Failure
    } else {
        ChecksStatus::Success
    })
}

/// Failed check runs (named with their workflow) and status contexts.
fn failed(rollup: &serde_json::Value) -> Vec<FailedCheck> {
    current_checks(rollup)
        .into_iter()
        .filter(|item| is_failure(check_state(item)))
        .filter_map(|item| {
            let name = match (item["workflowName"].as_str(), item["name"].as_str()) {
                (Some(workflow), Some(name)) if !workflow.is_empty() => {
                    format!("{workflow} / {name}")
                }
                (_, Some(name)) => name.to_owned(),
                _ => item["context"].as_str()?.to_owned(),
            };
            let url = item["detailsUrl"]
                .as_str()
                .or_else(|| item["targetUrl"].as_str())
                .filter(|u| !u.is_empty())
                .map(str::to_owned);
            Some(FailedCheck { name, url })
        })
        .collect()
}

const PR_FIELDS: &str = "number,url,state,isDraft,headRefOid,baseRefName,autoMergeRequest,\
mergeable,statusCheckRollup";

/// The pull request `selector` names: its URL, or a branch of `repo`.
pub async fn pr_view(
    shell: &str,
    dir: &Path,
    selector: &str,
    repo: Option<&str>,
) -> Result<Option<TaskPr>, String> {
    let value = view(shell, dir, selector, repo).await?;
    Ok(value.as_ref().and_then(parse_pr))
}

async fn view(
    shell: &str,
    dir: &Path,
    selector: &str,
    repo: Option<&str>,
) -> Result<Option<serde_json::Value>, String> {
    let mut command = gh(shell, dir).await?;
    command.args(["pr", "view", selector, "--json", PR_FIELDS]);
    if let Some(repo) = repo {
        command.args(["--repo", repo]);
    }
    match output(command, "gh pr view", GH_TIMEOUT).await {
        Ok(json) => serde_json::from_str(&json)
            .map(Some)
            .map_err(|e| format!("gh pr view: {e}")),
        Err(error) if error.contains("no pull requests found") => Ok(None),
        Err(error) => Err(error),
    }
}

/// Views at most this many times while GitHub works out mergeability.
const MERGEABLE_TRIES: u32 = 6;
/// Between those views.
const MERGEABLE_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// The pull request at `url` once GitHub knows whether it conflicts, or as
/// last seen if it doesn't after a while. GitHub works that out in the
/// background, as after a refused merge.
pub async fn pr_view_mergeable(
    shell: &str,
    dir: &Path,
    url: &str,
) -> Result<Option<TaskPr>, String> {
    let mut tries = 1;
    loop {
        let value = view(shell, dir, url, None).await?;
        let known = value.as_ref().is_none_or(mergeable_known);
        if known || tries >= MERGEABLE_TRIES {
            return Ok(value.as_ref().and_then(parse_pr));
        }
        tries += 1;
        tokio::time::sleep(MERGEABLE_WAIT).await;
    }
}

/// Opens a draft pull request for `branch` in `repo`, or finds the one already open.
#[allow(clippy::too_many_arguments)]
pub async fn pr_create(
    shell: &str,
    worktree: &Path,
    repo: &str,
    branch: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<TaskPr, String> {
    if let Some(pr) = pr_view(shell, worktree, branch, Some(repo)).await? {
        if matches!(pr.status, PrStatus::Draft | PrStatus::Open) {
            return Ok(pr);
        }
    }
    let mut command = gh(shell, worktree).await?;
    command.args([
        "pr", "create", "--repo", repo, "--draft", "--head", branch, "--base", base, "--title",
        title, "--body", body,
    ]);
    output(command, "gh pr create", GH_TIMEOUT).await?;
    pr_view(shell, worktree, branch, Some(repo))
        .await?
        .ok_or_else(|| "gh created no pull request".to_string())
}

/// Later commands name the pull request by URL, which names its repository.
pub async fn pr_ready(shell: &str, worktree: &Path, url: &str) -> Result<(), String> {
    let mut command = gh(shell, worktree).await?;
    command.args(["pr", "ready", url]);
    output(command, "gh pr ready", GH_TIMEOUT).await.map(|_| ())
}

/// Converts the pull request back to a draft.
pub async fn pr_draft(shell: &str, dir: &Path, url: &str) -> Result<(), String> {
    let mut command = gh(shell, dir).await?;
    command.args(["pr", "ready", url, "--undo"]);
    output(command, "gh pr ready --undo", GH_TIMEOUT)
        .await
        .map(|_| ())
}

/// Asks GitHub to merge the pull request, only if its head is still `head`.
/// GitHub may only queue it or turn on auto-merge, so it isn't merged yet.
pub async fn pr_merge(
    shell: &str,
    dir: &Path,
    url: &str,
    method: crate::config::MergeMethod,
    head: Option<&str>,
) -> Result<(), String> {
    let mut command = gh(shell, dir).await?;
    command.args(["pr", "merge", url, method.flag()]);
    if let Some(head) = head {
        command.args(["--match-head-commit", head]);
    }
    output(command, "gh pr merge", GH_TIMEOUT).await.map(|_| ())
}

/// Whether GitHub still has the open pull request in its merge queue, or
/// `None` if it's no longer open.
pub async fn pr_queued(shell: &str, dir: &Path, url: &str) -> Result<Option<bool>, String> {
    let value = pr_queue(shell, dir, url).await?;
    parse_queued(&value).ok_or_else(|| "gh api graphql: unexpected reply".to_string())
}

/// Takes an open pull request out of the merge queue if it is still there.
pub async fn pr_dequeue(shell: &str, dir: &Path, url: &str) -> Result<(), String> {
    let value = pr_queue(shell, dir, url).await?;
    match parse_queued(&value) {
        Some(Some(false)) => return Ok(()),
        Some(None) => return Err("The pull request is no longer open; retry to refresh it".into()),
        Some(Some(true)) => {}
        None => return Err("gh api graphql: unexpected reply".into()),
    }
    let id = value["data"]["resource"]["id"]
        .as_str()
        .ok_or("gh api graphql: no pull request ID")?;
    const MUTATION: &str =
        "mutation($id:ID!){dequeuePullRequest(input:{id:$id}){mergeQueueEntry{id}}}";
    pr_graphql(shell, dir, url, MUTATION, format!("id={id}")).await?;
    Ok(())
}

async fn pr_queue(shell: &str, dir: &Path, url: &str) -> Result<serde_json::Value, String> {
    const QUERY: &str =
        "query($url:URI!){resource(url:$url){...on PullRequest{id state isInMergeQueue}}}";
    pr_graphql(shell, dir, url, QUERY, format!("url={url}")).await
}

async fn pr_graphql(
    shell: &str,
    dir: &Path,
    url: &str,
    query: &str,
    variable: String,
) -> Result<serde_json::Value, String> {
    let host = url
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next())
        .ok_or_else(|| format!("Not a pull request URL: {url}"))?;
    let mut command = gh(shell, dir).await?;
    command.args(["api", "graphql", "--hostname", host, "-f"]);
    command.arg(format!("query={query}"));
    command.arg("-f").arg(variable);
    let json = output(command, "gh api graphql", GH_TIMEOUT).await?;
    serde_json::from_str(&json).map_err(|e| format!("gh api graphql: {e}"))
}

fn parse_queued(value: &serde_json::Value) -> Option<Option<bool>> {
    let pr = &value["data"]["resource"];
    let queued = pr["isInMergeQueue"].as_bool()?;
    Some((pr["state"].as_str()? == "OPEN").then_some(queued))
}

/// Whether `head`, merged on GitHub, holds every commit of the local `branch`.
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
    // Commits added on GitHub, such as a merge of the base.
    let _ = git(repo, &["fetch", "origin", "--", head]).await;
    git(repo, &["merge-base", "--is-ancestor", &local, head])
        .await
        .is_ok()
}

/// Turns off auto-merge that a merge request turned on.
pub async fn pr_disable_auto(shell: &str, dir: &Path, url: &str) -> Result<(), String> {
    let mut command = gh(shell, dir).await?;
    command.args(["pr", "merge", url, "--disable-auto"]);
    output(command, "gh pr merge --disable-auto", GH_TIMEOUT)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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

    #[test]
    fn groups_checks() {
        assert_eq!(checks(&json!([])), None);
        assert_eq!(
            checks(
                &json!([{"status": "COMPLETED", "conclusion": "SUCCESS"}, {"state": "SUCCESS"}])
            ),
            Some(ChecksStatus::Success)
        );
        assert_eq!(
            checks(&json!([{"status": "IN_PROGRESS", "conclusion": ""}, {"state": "SUCCESS"}])),
            Some(ChecksStatus::Pending)
        );
        assert_eq!(
            checks(&json!([{"state": "FAILURE"}, {"status": "IN_PROGRESS"}])),
            Some(ChecksStatus::Pending),
            "the rest may fail too"
        );
        assert_eq!(
            checks(&json!([{"state": "FAILURE"}, {"state": "SUCCESS"}])),
            Some(ChecksStatus::Failure)
        );
        assert_eq!(
            checks(&json!([{"status": "COMPLETED", "conclusion": "STALE"}, {"state": "SUCCESS"}])),
            Some(ChecksStatus::Failure),
            "neither passed nor pending forever"
        );
        let run = |conclusion: &str, at: &str| json!({"name": "test", "workflowName": "CI", "conclusion": conclusion, "startedAt": at});
        let (old, new) = ("2026-01-01T00:00:00Z", "2026-01-01T00:01:00Z");
        let rollup = json!([run("SUCCESS", new), run("CANCELLED", old)]);
        assert_eq!(checks(&rollup), Some(ChecksStatus::Success), "superseded");
        assert!(failed(&rollup).is_empty());
        for rollup in [
            json!([run("CANCELLED", new), run("SUCCESS", old)]),
            json!([run("SUCCESS", new), run("FAILURE", old)]),
        ] {
            assert_eq!(checks(&rollup), Some(ChecksStatus::Failure));
        }
    }

    #[test]
    fn counts_checks_that_ended() {
        assert_eq!(progress(&json!([])), (0, 0));
        let rollup = json!([
            {"status": "COMPLETED", "conclusion": "SUCCESS"},
            {"status": "IN_PROGRESS", "conclusion": ""},
            {"state": "PENDING"},
            {"state": "FAILURE"},
            {"status": "COMPLETED", "conclusion": "SKIPPED"},
        ]);
        assert_eq!(progress(&rollup), (3, 5));
        // A superseded run doesn't count.
        let run = |conclusion: &str, at: &str| json!({"name": "test", "conclusion": conclusion, "startedAt": at});
        let rollup = json!([
            run("", "2026-01-01T00:01:00Z"),
            run("CANCELLED", "2026-01-01T00:00:00Z")
        ]);
        assert_eq!(progress(&rollup), (0, 1));
    }

    #[test]
    fn names_failed_checks() {
        let rollup = json!([
            {"name": "test", "workflowName": "CI", "conclusion": "FAILURE", "detailsUrl": "https://x/1"},
            {"name": "lint", "workflowName": "CI", "conclusion": "SUCCESS", "detailsUrl": "https://x/2"},
            {"context": "deploy", "state": "ERROR", "targetUrl": ""},
        ]);
        assert_eq!(
            failed(&rollup),
            [
                FailedCheck {
                    name: "CI / test".into(),
                    url: Some("https://x/1".into())
                },
                FailedCheck {
                    name: "deploy".into(),
                    url: None
                },
            ]
        );
    }

    #[test]
    fn parses_pull_requests() {
        let pr = parse_pr(&json!({
            "number": 7, "url": "https://github.com/a/b/pull/7", "state": "OPEN",
            "isDraft": true, "statusCheckRollup": []
        }))
        .unwrap();
        assert_eq!(pr.status, PrStatus::Draft);
        assert_eq!(pr.checks, None);
        assert!(!pr.auto_merge);
        assert!(!pr.conflicts);
        let conflicting = |mergeable: &str| {
            let value = json!({"number": 7, "url": "u", "state": "OPEN", "mergeable": mergeable});
            parse_pr(&value).unwrap().conflicts
        };
        assert!(conflicting("CONFLICTING"));
        assert!(!conflicting("UNKNOWN"), "not known yet");
        assert!(!conflicting("MERGEABLE"));
        assert!(!mergeable_known(
            &json!({"state": "OPEN", "mergeable": "UNKNOWN"})
        ));
        assert!(mergeable_known(
            &json!({"state": "OPEN", "mergeable": "CONFLICTING"})
        ));
        assert!(mergeable_known(
            &json!({"state": "MERGED", "mergeable": "UNKNOWN"})
        ));
        let pr =
            parse_pr(&json!({"number": 7, "url": "u", "state": "OPEN", "baseRefName": "release"}));
        assert_eq!(pr.unwrap().base.as_deref(), Some("release"));
        let queued = |state: &str, queued: bool| {
            parse_queued(&json!({"data": {"resource": {"state": state, "isInMergeQueue": queued}}}))
        };
        assert_eq!(queued("OPEN", true), Some(Some(true)));
        assert_eq!(queued("OPEN", false), Some(Some(false)));
        assert_eq!(queued("MERGED", false), Some(None));
        assert_eq!(parse_queued(&json!({"errors": []})), None);
        let pr = parse_pr(&json!({"number": 7, "url": "u", "state": "MERGED", "isDraft": false}))
            .unwrap();
        assert_eq!(pr.status, PrStatus::Merged);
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
        assert_eq!(start_point(&dir, "main").await.unwrap(), "refs/heads/main");
        assert!(start_point(&dir, "nope").await.is_err());
        assert_eq!(create_branch(&dir, 3, "main").await.unwrap(), "task-3");
        assert_eq!(create_branch(&dir, 3, "main").await.unwrap(), "task-3-2");
        // A tag of the same name doesn't stand in for the branch.
        git(&dir, &["tag", "main", "HEAD"]).await.unwrap();
        assert_eq!(start_point(&dir, "main").await.unwrap(), "refs/heads/main");
        assert_eq!(branch(&dir).await.unwrap(), "main");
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
        git(&dir, &["switch", "-q", "task"]).await.unwrap();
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
        let before = head(&dir).await.unwrap();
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
