//! Gitea, through `gt`: its REST API (`gt api`) lists a repository's recent
//! pull requests, and commit statuses give each branch's checks; tasks' pull
//! requests use `gt pr`.
use std::path::Path;

use serde_json::Value;

use super::status::{Branch, CheckState, Checks, PrState, PullRequest, Review, Target, MAX_NAMES};
use super::{Cli, Forge, Repo, Viewed, CLI_TIMEOUT};
use crate::tasks::{ChecksStatus, FailedCheck, PrStatus, TaskPr};

/// Recently updated pull requests searched for a branch's: Gitea can't filter
/// by head branch. Its default maximum page size.
const RECENT_PULLS: usize = 50;

/// `gt api` on the repository's instance.
async fn api(
    cli: &Cli,
    dir: &Path,
    repo: &Repo,
    endpoint: &str,
    paginate: bool,
) -> Result<Value, String> {
    let mut command = cli.command(dir);
    command.args(["api", "--host", &repo.site(), "-X", "GET"]);
    if paginate {
        command.args(["--paginate", "--slurp"]);
    }
    command.args(["--no-input", endpoint]);
    let json = super::text(command, "gt api", super::status::QUERY_TIMEOUT).await?;
    serde_json::from_str(&json).map_err(|e| format!("gt api: {e}"))
}

fn pages(reply: &Value) -> Result<&[Value], String> {
    reply
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| "gt api: unexpected paginated reply".to_string())
}

fn pulls_endpoint(repo: &Repo) -> String {
    format!(
        "repos/{}/pulls?state=all&sort=recentupdate&limit={RECENT_PULLS}",
        repo.path()
    )
}

/// The combined status of a commit or branch.
fn status_endpoint(repo: &Repo, reference: &str) -> String {
    format!(
        "repos/{}/commits/{}/status",
        repo.path(),
        super::encode_component(reference)
    )
}

pub(super) async fn fetch(
    cli: &Cli,
    repo: &Repo,
    targets: &[Target],
) -> Result<Vec<Branch>, String> {
    let dir = std::env::temp_dir();
    let pulls = api(cli, &dir, repo, &pulls_endpoint(repo), false).await?;
    let pulls = pulls.as_array().ok_or("gt api: unexpected reply")?;
    let branches = futures_util::future::join_all(targets.iter().map(|target| {
        let dir = dir.clone();
        async move {
            let pr = find_pull(pulls, &target.head, &target.head_ref);
            // A fork's branch would need its own repository; its PR has checks.
            let reference = match pr {
                Some(pr) => pr.pointer("/head/sha").and_then(Value::as_str),
                // The pushed commit: a branch name's slashes don't route.
                None => target
                    .pushed
                    .as_deref()
                    .filter(|_| target.head == target.base),
            };
            let checks = async {
                let reference = reference.filter(|reference| !reference.is_empty())?;
                match commit_status(cli, &dir, repo, reference).await {
                    Ok((checks, _)) => checks,
                    Err(error) => {
                        tracing::debug!(
                            "forge status: {} {}: {error}",
                            repo.url(),
                            target.head_ref
                        );
                        None
                    }
                }
            };
            let pull = async {
                let mut pull = parse_pull(pr?);
                if matches!(pull.state, PrState::Open | PrState::Draft) {
                    pull.review = pr_review(cli, &dir, repo, pull.number).await;
                }
                Some(pull)
            };
            let (checks, pr_status) = tokio::join!(checks, pull);
            Branch {
                url: match pr {
                    Some(pr) => pr["html_url"].as_str().unwrap_or_default().to_string(),
                    None => super::status::branch_url(target),
                },
                pr: pr_status,
                checks,
            }
        }
    }))
    .await;
    Ok(branches)
}

/// The open pull request of `branch` pushed to `head`, else its latest.
fn find_pull<'a>(pulls: &'a [Value], head: &Repo, branch: &str) -> Option<&'a Value> {
    let ours: Vec<&Value> = pulls
        .iter()
        .filter(|pr| {
            pr.pointer("/head/ref").and_then(Value::as_str) == Some(branch)
                && pr
                    .pointer("/head/repo/full_name")
                    .and_then(Value::as_str)
                    .is_some_and(|name| name.eq_ignore_ascii_case(&head.path()))
        })
        .collect();
    ours.iter()
        .find(|pr| pr["state"] == "open")
        .or(ours.first())
        .copied()
}

fn pr_state(pr: &Value) -> PrState {
    if pr["merged"] == true {
        PrState::Merged
    } else if pr["state"] == "closed" {
        PrState::Closed
    } else if pr["draft"] == true {
        PrState::Draft
    } else {
        PrState::Open
    }
}

fn parse_pull(pr: &Value) -> PullRequest {
    PullRequest {
        number: pr["number"].as_u64().unwrap_or_default() as u32,
        title: pr["title"].as_str().unwrap_or_default().to_string(),
        state: pr_state(pr),
        review: None,
    }
}

async fn pr_review(cli: &Cli, dir: &Path, repo: &Repo, number: u32) -> Option<Review> {
    let mut command = cli.command(dir);
    command.args([
        "pr",
        "view",
        &number.to_string(),
        "--repo",
        &repo.slug(),
        "--json",
        "review_decision",
        "--no-input",
    ]);
    let reply = super::text(command, "gt pr view", super::status::QUERY_TIMEOUT)
        .await
        .ok()?;
    let reply: Value = serde_json::from_str(&reply).ok()?;
    match reply["review_decision"].as_str()? {
        "approved" => Some(Review::Approved),
        "changes_requested" => Some(Review::ChangesRequested),
        "review_required" => Some(Review::Required),
        _ => None,
    }
}

/// A commit status's state.
fn outcome(state: &str) -> Option<CheckState> {
    match state {
        "success" | "warning" => None,
        "pending" => Some(CheckState::Pending),
        _ => Some(CheckState::Failure),
    }
}

async fn commit_status(
    cli: &Cli,
    dir: &Path,
    repo: &Repo,
    reference: &str,
) -> Result<(Option<Checks>, Vec<FailedCheck>), String> {
    let reply = api(cli, dir, repo, &status_endpoint(repo, reference), true).await?;
    let site = repo.site();
    let origin = super::split_url(&site).map_or(site.as_str(), |(origin, _)| origin);
    Ok(parse_status(pages(&reply)?, origin))
}

/// Every page of a combined status; links are relative to `site`.
fn parse_status(pages: &[Value], site: &str) -> (Option<Checks>, Vec<FailedCheck>) {
    let mut checks = Checks {
        state: CheckState::Success,
        total: 0,
        failed: 0,
        pending: 0,
        failed_names: Vec::new(),
        pending_names: Vec::new(),
    };
    let mut failed = Vec::new();
    let statuses = pages
        .iter()
        .flat_map(|page| page["statuses"].as_array().into_iter().flatten());
    for item in statuses {
        checks.total += 1;
        let state = item["status"]
            .as_str()
            .or_else(|| item["state"].as_str())
            .unwrap_or_default();
        let name = item["context"].as_str().unwrap_or_default().to_string();
        let (count, names) = match outcome(state) {
            Some(CheckState::Failure) => {
                let url = item["target_url"]
                    .as_str()
                    .filter(|url| !url.is_empty())
                    .map(|url| {
                        if url.starts_with('/') {
                            format!("{site}{url}")
                        } else {
                            url.to_owned()
                        }
                    });
                failed.push(FailedCheck {
                    name: name.clone(),
                    url,
                });
                (&mut checks.failed, &mut checks.failed_names)
            }
            Some(CheckState::Pending) => (&mut checks.pending, &mut checks.pending_names),
            _ => continue,
        };
        *count += 1;
        if names.len() < MAX_NAMES {
            names.push(name);
        }
    }
    if checks.total == 0 {
        return (None, failed);
    }
    // A failure counts once nothing is pending, as the rest may fail too.
    checks.state = if checks.pending > 0 {
        CheckState::Pending
    } else if checks.failed > 0 {
        CheckState::Failure
    } else {
        CheckState::Success
    };
    (Some(checks), failed)
}

// Tasks' pull requests.

/// A pull request URL's repository and number.
fn parse_url(url: &str) -> Option<(Repo, &str)> {
    let (origin, path) = super::split_url(url)?;
    let (path, number) = path.rsplit_once("/pulls/")?;
    let number = number.split(['/', '?', '#']).next()?;
    let (scheme, host) = origin.split_once("://")?;
    if !matches!(scheme, "https" | "http")
        || number.is_empty()
        || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let (parent, _) = path.rsplit_once('/')?;
    let prefix = parent.rsplit_once('/').map_or("", |(prefix, _)| prefix);
    let repo_path = if prefix.is_empty() {
        path
    } else {
        path.strip_prefix(prefix)?.strip_prefix('/')?
    };
    let mut repo = super::repo_at(Forge::Gitea, host.to_owned(), repo_path)?;
    if !prefix.is_empty() {
        repo.gitea_site = Some(format!("{origin}/{prefix}"));
    } else if scheme != "https" {
        repo.gitea_site = Some(origin.to_owned());
    }
    Some((repo, number))
}

/// Its checks, from its head's combined status.
async fn viewed(cli: &Cli, dir: &Path, repo: &Repo, pr: &Value) -> Result<Viewed, String> {
    let needs_checks = matches!(pr_state(pr), PrState::Open | PrState::Draft);
    let head = pr
        .pointer("/head/sha")
        .and_then(Value::as_str)
        .filter(|sha| !sha.is_empty());
    let (checks, failed) = match head {
        Some(head) if needs_checks => commit_status(cli, dir, repo, head).await?,
        _ => (None, Vec::new()),
    };
    let mut viewed = task_pr(pr, checks, failed).ok_or("gt api: unexpected reply")?;
    // Gitea also reports false while checking, so verify the exact commits.
    if !viewed.mergeable_known {
        if let (Some(base), Some(head)) = (pr.pointer("/base/sha").and_then(Value::as_str), head) {
            viewed.pr.conflicts =
                crate::tasks::merge_conflicts(dir, base, head).await == Some(true);
            viewed.mergeable_known = viewed.pr.conflicts;
        }
    }
    Ok(viewed)
}

fn task_pr(pr: &Value, checks: Option<Checks>, failed: Vec<FailedCheck>) -> Option<Viewed> {
    let status = match pr_state(pr) {
        PrState::Merged => PrStatus::Merged,
        PrState::Closed => PrStatus::Closed,
        PrState::Draft => PrStatus::Draft,
        PrState::Open => PrStatus::Open,
    };
    let (checks_done, checks_total) = checks
        .as_ref()
        .map_or((0, 0), |c| (c.total.saturating_sub(c.pending), c.total));
    Some(Viewed {
        pr: TaskPr {
            forge: Forge::Gitea,
            number: pr["number"].as_u64()? as u32,
            url: pr["html_url"].as_str()?.to_string(),
            status,
            checks: checks.map(|checks| match checks.state {
                CheckState::Success => ChecksStatus::Success,
                CheckState::Failure => ChecksStatus::Failure,
                CheckState::Pending => ChecksStatus::Pending,
            }),
            failed,
            head: pr
                .pointer("/head/sha")
                .and_then(Value::as_str)
                .filter(|sha| !sha.is_empty())
                .map(str::to_owned),
            auto_merge: pr["auto_merge"].is_object(),
            conflicts: false,
            base: pr
                .pointer("/base/ref")
                .and_then(Value::as_str)
                .map(str::to_owned),
            checks_done,
            checks_total,
        },
        mergeable_known: status != PrStatus::Open || pr["mergeable"] == true,
    })
}

pub(crate) async fn view(cli: &Cli, dir: &Path, url: &str) -> Result<Option<Viewed>, String> {
    let (repo, number) = parse_url(url).ok_or_else(|| format!("Not a pull request URL: {url}"))?;
    let pr = api(
        cli,
        dir,
        &repo,
        &format!("repos/{}/pulls/{number}", repo.path()),
        false,
    )
    .await?;
    viewed(cli, dir, &repo, &pr).await.map(Some)
}

pub(crate) async fn view_branch(
    cli: &Cli,
    dir: &Path,
    repo: &Repo,
    branch: &str,
) -> Result<Option<Viewed>, String> {
    let endpoint = format!("repos/{}/pulls?state=open", repo.path());
    let pulls = api(cli, dir, repo, &endpoint, true).await?;
    for page in pages(&pulls)? {
        let pulls = page
            .as_array()
            .ok_or("gt api: unexpected pull requests reply")?;
        if let Some(pr) = find_pull(pulls, repo, branch) {
            return viewed(cli, dir, repo, pr).await.map(Some);
        }
    }
    Ok(None)
}

pub(crate) async fn create(
    cli: &Cli,
    dir: &Path,
    repo: &Repo,
    branch: &str,
    base: &str,
    title: &str,
    body: &str,
) -> Result<(), String> {
    let mut command = cli.command(dir);
    command.args(["pr", "create", "--repo", &repo.slug(), "--draft", "--head"]);
    command.args([branch, "--base", base, "--title", title, "--body", body]);
    command.args(["--yes", "--no-input"]);
    super::text(command, "gt pr create", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

pub(crate) async fn ready(cli: &Cli, dir: &Path, url: &str) -> Result<(), String> {
    super::text(
        pr_command(cli, dir, url, "ready")?,
        "gt pr ready",
        CLI_TIMEOUT,
    )
    .await
    .map(|_| ())
}

pub(crate) async fn draft(cli: &Cli, dir: &Path, url: &str) -> Result<(), String> {
    let mut command = pr_command(cli, dir, url, "ready")?;
    command.arg("--undo");
    super::text(command, "gt pr ready --undo", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

fn pr_command(
    cli: &Cli,
    dir: &Path,
    url: &str,
    action: &str,
) -> Result<tokio::process::Command, String> {
    let (repo, number) = parse_url(url).ok_or_else(|| format!("Not a pull request URL: {url}"))?;
    let mut command = cli.command(dir);
    command.args(["pr", action, number, "--repo", &repo.slug(), "--no-input"]);
    Ok(command)
}

pub(crate) async fn merge(
    cli: &Cli,
    dir: &Path,
    url: &str,
    method: crate::config::MergeMethod,
    head: Option<&str>,
) -> Result<(), String> {
    let head = head.ok_or("Gitea has not reported the pull request's head commit yet")?;
    let mut command = pr_command(cli, dir, url, "merge")?;
    command.args([method.flag(), "--yes"]);
    command.args(["--match-head-commit", head]);
    super::text(command, "gt pr merge", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

/// Whether Gitea is waiting for checks before merging.
pub(crate) async fn queued(cli: &Cli, dir: &Path, url: &str) -> Result<Option<bool>, String> {
    Ok(view(cli, dir, url).await?.and_then(|viewed| {
        matches!(viewed.pr.status, PrStatus::Draft | PrStatus::Open).then_some(viewed.pr.auto_merge)
    }))
}

pub(crate) async fn disable_auto(cli: &Cli, dir: &Path, url: &str) -> Result<(), String> {
    let mut command = pr_command(cli, dir, url, "merge")?;
    command.args(["--disable-auto", "--yes"]);
    super::text(command, "gt pr merge --disable-auto", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn repo(owner: &str, name: &str) -> Repo {
        Repo {
            forge: Forge::Gitea,
            host: "gitea.com".into(),
            gitea_site: None,
            owner: owner.into(),
            name: name.into(),
        }
    }

    /// As Gitea's API returns it.
    fn pull(number: u64, state: &str, merged: bool, head_repo: Option<&str>) -> Value {
        json!({
            "number": number, "title": format!("PR {number}"), "state": state,
            "merged": merged, "draft": false, "mergeable": true,
            "html_url": format!("https://gitea.com/o/r/pulls/{number}"),
            "head": {"ref": "feat", "sha": "abc",
                "repo": head_repo.map(|name| json!({"full_name": name}))},
            "base": {"ref": "main", "sha": "def"},
        })
    }

    #[test]
    fn finds_the_open_pull_request_of_the_head_repository() {
        let pulls = [
            pull(3, "open", false, Some("someone/r")),
            pull(2, "closed", true, Some("O/R")),
            pull(1, "open", false, Some("o/r")),
            pull(4, "open", false, None),
        ];
        assert_eq!(
            find_pull(&pulls, &repo("o", "r"), "feat").unwrap()["number"],
            1
        );
        assert_eq!(find_pull(&pulls, &repo("o", "r"), "other"), None);
        assert_eq!(parse_pull(&pulls[1]).state, PrState::Merged);
        assert_eq!(parse_pull(&pulls[0]).state, PrState::Open);
        let closed = pull(4, "closed", false, None);
        assert_eq!(parse_pull(&closed).state, PrState::Closed);
    }

    #[test]
    fn sums_commit_statuses_up() {
        let status = json!({
            "state": "failure", "total_count": 4,
            "statuses": [
                {"context": "CI / test (pull_request)", "status": "failure",
                    "target_url": "/o/r/actions/runs/1/jobs/2"},
                {"context": "CI / lint (pull_request)", "status": "success", "target_url": ""},
                {"context": "deploy", "status": "warning", "target_url": ""},
                {"context": "ext", "status": "error", "target_url": "https://ci.example/9"},
            ],
        });
        let (checks, failed) = parse_status(&[status], "https://gitea.com");
        let checks = checks.unwrap();
        assert_eq!(checks.state, CheckState::Failure);
        assert_eq!((checks.total, checks.failed, checks.pending), (4, 2, 0));
        assert_eq!(checks.failed_names, ["CI / test (pull_request)", "ext"]);
        assert_eq!(
            failed,
            [
                FailedCheck {
                    name: "CI / test (pull_request)".into(),
                    url: Some("https://gitea.com/o/r/actions/runs/1/jobs/2".into()),
                },
                FailedCheck {
                    name: "ext".into(),
                    url: Some("https://ci.example/9".into()),
                },
            ]
        );
        let pages = [
            json!({"total_count": 1, "statuses": [{"context": "a", "status": "failure"}]}),
            json!({"total_count": 1, "statuses": [{"context": "b", "status": "pending"}]}),
        ];
        let (checks, _) = parse_status(&pages, "");
        let checks = checks.unwrap();
        assert_eq!(checks.state, CheckState::Pending, "the rest may fail too");
        assert_eq!((checks.total, checks.failed, checks.pending), (2, 1, 1));
        let viewed = task_pr(
            &pull(7, "open", false, Some("o/r")),
            Some(checks),
            Vec::new(),
        );
        let pr = viewed.unwrap().pr;
        assert_eq!(pr.checks, Some(ChecksStatus::Pending));
        assert_eq!((pr.checks_done, pr.checks_total), (1, 2));
        assert_eq!(
            parse_status(&[json!({"total_count": 0, "statuses": []})], "").0,
            None
        );
    }

    #[test]
    fn parses_task_pull_requests() {
        let (repo, number) = parse_url("http://code.example:3000/git/o/r/pulls/12").unwrap();
        assert_eq!(repo.site(), "http://code.example:3000/git");
        assert_eq!(repo.path(), "o/r");
        assert_eq!(number, "12");
        assert_eq!(parse_url("https://gitea.com/o/r/issues/12"), None);
        let mut value = pull(7, "open", false, Some("o/r"));
        let viewed = task_pr(&value, None, Vec::new()).unwrap();
        assert_eq!(viewed.pr.forge, Forge::Gitea);
        assert_eq!(viewed.pr.status, PrStatus::Open);
        assert_eq!(viewed.pr.head.as_deref(), Some("abc"));
        assert_eq!(viewed.pr.base.as_deref(), Some("main"));
        assert!(!viewed.pr.conflicts);
        assert!(viewed.mergeable_known);
        value["mergeable"] = json!(false);
        let checking = task_pr(&value, None, Vec::new()).unwrap();
        assert!(!checking.pr.conflicts);
        assert!(!checking.mergeable_known);
        value["auto_merge"] = json!({"merge_method": "merge"});
        assert!(task_pr(&value, None, Vec::new()).unwrap().pr.auto_merge);
        value["draft"] = json!(true);
        assert_eq!(
            task_pr(&value, None, Vec::new()).unwrap().pr.status,
            PrStatus::Draft
        );
        value["merged"] = json!(true);
        value["state"] = json!("closed");
        let merged = task_pr(&value, None, Vec::new()).unwrap().pr;
        assert_eq!(merged.status, PrStatus::Merged);
        assert!(!merged.conflicts, "only open ones conflict");
    }
}
