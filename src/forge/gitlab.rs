//! GitLab, through `glab`: GraphQL queries cover a project's merge requests
//! and pipelines, a few branches each; tasks' merge requests use `glab mr`.
use std::path::Path;

use serde_json::{json, Value};

use super::status::{
    Branch, CheckState, Checks, PrState, PullRequest, Review, Target, MAX_NAMES, PULL_REQUESTS,
};
use super::{Cli, Forge, Repo, Viewed, CLI_TIMEOUT};
use crate::tasks::{ChecksStatus, FailedCheck, PrStatus, TaskPr};

/// Branches per query, within GitLab's query complexity limit (250 signed
/// in, about 65 a branch).
const BRANCHES_PER_QUERY: usize = 3;

const PENDING: &str =
    "CREATED, WAITING_FOR_RESOURCE, PREPARING, PENDING, RUNNING, SCHEDULED, WAITING_FOR_CALLBACK, \
CANCELING";

const FRAGMENTS: &str = "fragment mr on MergeRequest { iid title webUrl state draft \
approvalsLeft approvedBy(first: 1) { nodes { username } } detailedMergeStatus conflicts diffHeadSha targetBranch autoMergeEnabled \
sourceProject { fullPath } headPipeline { ...pipeline } }\n\
fragment pipeline on Pipeline { status jobs(retried: false) { count } \
failedJobs: jobs(retried: false, statuses: [FAILED], first: 100) { nodes { name allowFailure \
webPath } } pendingJobs: jobs(retried: false, statuses: [PENDING_STATUSES], first: 20) { count \
nodes { name } } }";

fn fragments() -> String {
    FRAGMENTS.replace("PENDING_STATUSES", PENDING)
}

struct Query {
    text: String,
    variables: Vec<(String, Value)>,
}

fn build_query(repo: &Repo, targets: &[Target]) -> Query {
    let mut params = vec!["$path: ID!".to_string()];
    let mut fields = vec!["webUrl".to_string()];
    let mut variables = vec![("path".to_string(), json!(repo.path()))];
    for (i, target) in targets.iter().enumerate() {
        params.push(format!("$b{i}: [String!]"));
        variables.push((format!("b{i}"), json!([target.head_ref])));
        fields.push(format!(
            "b{i}: mergeRequests(sourceBranches: $b{i}, sort: CREATED_DESC, \
             first: {PULL_REQUESTS}) {{ nodes {{ ...mr }} }}"
        ));
        // A fork's pipelines are in its own project; its MR has them.
        if target.head == target.base {
            params.push(format!("$r{i}: String"));
            variables.push((format!("r{i}"), json!(target.head_ref)));
            fields.push(format!(
                "c{i}: pipelines(ref: $r{i}, first: 1) {{ nodes {{ ...pipeline }} }}"
            ));
        }
    }
    let text = format!(
        "query({}) {{ project(fullPath: $path) {{ {} }} }}\n{}",
        params.join(", "),
        fields.join(" "),
        fragments(),
    );
    Query { text, variables }
}

async fn graphql(cli: &Cli, host: &str, query: &Query, dir: &Path) -> Result<Value, String> {
    let mut command = cli.command(dir);
    command.args(["api", "graphql", "--hostname", host]);
    command.arg("-f").arg(format!("query={}", query.text));
    for (name, value) in &query.variables {
        match value {
            // A string, whatever it starts with.
            Value::String(text) => command.arg("-f").arg(format!("{name}={text}")),
            // Arrays are parsed as JSON.
            value => command.arg("-F").arg(format!("{name}={value}")),
        };
    }
    let reply = super::graphql_reply(
        super::run(command, "glab", super::status::QUERY_TIMEOUT).await?,
        "glab",
    )?;
    if reply["errors"]
        .as_array()
        .is_some_and(|errors| !errors.is_empty())
    {
        return Err(super::graphql_error(&reply));
    }
    Ok(reply)
}

pub(super) async fn fetch(
    cli: &Cli,
    repo: &Repo,
    targets: &[Target],
) -> Result<Vec<Branch>, String> {
    let dir = std::env::temp_dir();
    let chunks: Vec<&[Target]> = targets.chunks(BRANCHES_PER_QUERY).collect();
    let replies = futures_util::future::join_all(chunks.iter().map(|chunk| {
        let query = build_query(repo, chunk);
        let dir = dir.clone();
        async move { graphql(cli, &repo.host, &query, &dir).await }
    }))
    .await;
    let mut branches = Vec::with_capacity(targets.len());
    for (chunk, reply) in chunks.into_iter().zip(replies) {
        let reply = reply?;
        let project = reply
            .pointer("/data/project")
            .filter(|project| !project.is_null())
            .ok_or_else(|| super::graphql_error(&reply))?;
        branches.extend(
            chunk
                .iter()
                .enumerate()
                .map(|(i, target)| parse_branch(project, i, target)),
        );
    }
    Ok(branches)
}

/// The site of a project URL, for job links.
fn origin(url: &str) -> &str {
    super::split_url(url).map_or("", |(origin, _)| origin)
}

fn parse_branch(project: &Value, i: usize, target: &Target) -> Branch {
    let mrs = project[format!("b{i}")]["nodes"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    match find_mr(mrs, &target.head) {
        Some(mr) => Branch {
            url: mr["webUrl"].as_str().unwrap_or_default().to_string(),
            pr: Some(parse_mr(mr)),
            checks: parse_pipeline(&mr["headPipeline"]),
        },
        None => Branch {
            url: super::status::branch_url(target),
            pr: None,
            checks: project
                .pointer(&format!("/c{i}/nodes/0"))
                .and_then(parse_pipeline),
        },
    }
}

fn find_mr<'a>(mrs: &'a [Value], source: &Repo) -> Option<&'a Value> {
    let path = source.path();
    let mut ours = mrs.iter().filter(|mr| {
        mr.pointer("/sourceProject/fullPath")
            .and_then(Value::as_str)
            .is_some_and(|source| source.eq_ignore_ascii_case(&path))
    });
    let first = ours.next()?;
    if first["state"] == "opened" {
        return Some(first);
    }
    ours.find(|mr| mr["state"] == "opened").or(Some(first))
}

fn parse_mr(mr: &Value) -> PullRequest {
    let state = match mr["state"].as_str() {
        Some("merged") => PrState::Merged,
        Some("closed" | "locked") => PrState::Closed,
        _ if mr["draft"] == true => PrState::Draft,
        _ => PrState::Open,
    };
    let approvals = mr.pointer("/approvedBy/nodes").and_then(Value::as_array);
    let left = mr["approvalsLeft"].as_u64().unwrap_or(0);
    let review = if mr["detailedMergeStatus"] == "REQUESTED_CHANGES" {
        Some(Review::ChangesRequested)
    } else if left > 0 {
        Some(Review::Required)
    } else if approvals.is_some_and(|nodes| !nodes.is_empty()) {
        Some(Review::Approved)
    } else {
        None
    };
    PullRequest {
        number: mr["iid"]
            .as_str()
            .and_then(|iid| iid.parse().ok())
            .or_else(|| mr["iid"].as_u64().map(|iid| iid as u32))
            .unwrap_or_default(),
        title: mr["title"].as_str().unwrap_or_default().to_string(),
        state,
        review,
    }
}

/// A pipeline status (`PipelineStatusEnum`): `None` while it says nothing,
/// as for a skipped one.
fn pipeline_state(status: &str) -> Option<CheckState> {
    match status {
        "SUCCESS" | "MANUAL" => Some(CheckState::Success),
        "FAILED" | "CANCELED" => Some(CheckState::Failure),
        "SKIPPED" => None,
        _ => Some(CheckState::Pending),
    }
}

/// Failed jobs that may not fail.
fn failed_jobs(pipeline: &Value) -> Vec<&Value> {
    pipeline["failedJobs"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|job| job["allowFailure"] != true)
        .collect()
}

fn parse_pipeline(pipeline: &Value) -> Option<Checks> {
    let state = pipeline_state(pipeline["status"].as_str()?)?;
    let names = |jobs: Vec<&Value>| -> Vec<String> {
        jobs.into_iter()
            .take(MAX_NAMES)
            .filter_map(|job| job["name"].as_str().map(str::to_owned))
            .collect()
    };
    let failed = failed_jobs(pipeline);
    let pending: Vec<&Value> = pipeline["pendingJobs"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .collect();
    Some(Checks {
        state,
        total: pipeline["jobs"]["count"].as_u64().unwrap_or_default() as u32,
        failed: failed.len() as u32,
        pending: pipeline["pendingJobs"]["count"]
            .as_u64()
            .unwrap_or(pending.len() as u64) as u32,
        failed_names: names(failed),
        pending_names: names(pending),
    })
}

// Tasks' merge requests.

/// A merge request URL's host, project, and IID.
fn parse_url(url: &str) -> Option<(String, String, String)> {
    let (origin, path) = super::split_url(url)?;
    let (project, iid) = path.split_once("/-/merge_requests/")?;
    let iid = iid.split(['/', '?', '#']).next()?;
    let host = origin.split_once("://")?.1;
    (!project.is_empty() && !iid.is_empty() && iid.bytes().all(|b| b.is_ascii_digit()))
        .then(|| (host.to_owned(), project.to_owned(), iid.to_owned()))
}

fn task_pr(mr: &Value) -> Option<TaskPr> {
    let url = mr["webUrl"].as_str()?.to_string();
    let number = mr["iid"].as_str()?.parse().ok()?;
    let status = match mr["state"].as_str()? {
        "merged" => PrStatus::Merged,
        "closed" | "locked" => PrStatus::Closed,
        _ if mr["draft"] == true => PrStatus::Draft,
        _ => PrStatus::Open,
    };
    // GitLab already matches headPipeline to diffHeadSha, including merged
    // results and merge trains whose pipelines run on a synthetic commit.
    let pipeline = &mr["headPipeline"];
    let checks = pipeline["status"]
        .as_str()
        .and_then(pipeline_state)
        .map(|state| match state {
            CheckState::Success => ChecksStatus::Success,
            CheckState::Failure => ChecksStatus::Failure,
            CheckState::Pending => ChecksStatus::Pending,
        });
    let (checks_done, checks_total) =
        parse_pipeline(pipeline).map_or((0, 0), |c| (c.total.saturating_sub(c.pending), c.total));
    let site = origin(&url).to_owned();
    let failed = failed_jobs(pipeline)
        .into_iter()
        .filter_map(|job| {
            let name = job["name"].as_str()?.to_owned();
            let url = job["webPath"]
                .as_str()
                .filter(|path| !path.is_empty())
                .map(|path| format!("{site}{path}"));
            Some(FailedCheck { name, url })
        })
        .collect();
    Some(TaskPr {
        forge: Forge::Gitlab,
        number,
        url,
        status,
        checks,
        failed,
        head: mr["diffHeadSha"].as_str().map(str::to_owned),
        auto_merge: mr["autoMergeEnabled"] == true,
        conflicts: mr["conflicts"] == true || mr["detailedMergeStatus"] == "CONFLICT",
        base: mr["targetBranch"].as_str().map(str::to_owned),
        checks_done,
        checks_total,
    })
}

/// Whether GitLab has worked out if the merge request can be merged.
fn mergeable_known(mr: &Value) -> bool {
    mr["state"] != "opened"
        || !matches!(
            mr["detailedMergeStatus"].as_str(),
            Some("CHECKING" | "UNCHECKED" | "PREPARING" | "APPROVALS_SYNCING")
        )
}

fn viewed(mr: &Value) -> Option<Viewed> {
    Some(Viewed {
        pr: task_pr(mr)?,
        mergeable_known: mergeable_known(mr),
    })
}

async fn query_project(
    cli: &Cli,
    dir: &Path,
    host: &str,
    path: &str,
    field: &str,
    variables: Vec<(String, Value)>,
) -> Result<Value, String> {
    let mut params = vec!["$path: ID!".to_string()];
    params.extend(variables.iter().map(|(name, value)| {
        let kind = if value.is_array() {
            "[String!]"
        } else {
            "String!"
        };
        format!("${name}: {kind}")
    }));
    let query = Query {
        text: format!(
            "query({}) {{ project(fullPath: $path) {{ {field} }} }}\n{}",
            params.join(", "),
            fragments()
        ),
        variables: [("path".to_string(), json!(path))]
            .into_iter()
            .chain(variables)
            .collect(),
    };
    let reply = graphql(cli, host, &query, dir).await?;
    reply
        .pointer("/data/project")
        .filter(|project| !project.is_null())
        .cloned()
        .ok_or_else(|| super::graphql_error(&reply))
}

pub(crate) async fn view(cli: &Cli, dir: &Path, url: &str) -> Result<Option<Viewed>, String> {
    let (host, path, iid) =
        parse_url(url).ok_or_else(|| format!("Not a merge request URL: {url}"))?;
    let project = query_project(
        cli,
        dir,
        &host,
        &path,
        "mergeRequest(iid: $iid) { ...mr }",
        vec![("iid".into(), json!(iid))],
    )
    .await?;
    let mr = &project["mergeRequest"];
    if mr.is_null() {
        return Err(format!(
            "GitLab did not return merge request !{iid} in {path}"
        ));
    }
    viewed(mr)
        .map(Some)
        .ok_or_else(|| "glab: unexpected merge request reply".to_string())
}

/// The branch's open merge request from `repo`, else its newest.
pub(crate) async fn view_branch(
    cli: &Cli,
    dir: &Path,
    repo: &Repo,
    branch: &str,
) -> Result<Option<Viewed>, String> {
    let project = query_project(
        cli,
        dir,
        &repo.host,
        &repo.path(),
        &format!(
            "mergeRequests(sourceBranches: $branch, sort: CREATED_DESC, first: \
             {PULL_REQUESTS}) {{ nodes {{ ...mr }} }}"
        ),
        vec![("branch".into(), json!([branch]))],
    )
    .await?;
    let mrs = project["mergeRequests"]["nodes"]
        .as_array()
        .ok_or("glab: unexpected merge requests reply")?;
    find_mr(mrs, repo)
        .map(|mr| viewed(mr).ok_or_else(|| "glab: unexpected merge request reply".to_string()))
        .transpose()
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
    let repo = repo.slug();
    command.args(["mr", "create", "--repo", &repo, "--head", &repo, "--draft"]);
    command.args(["--source-branch", branch, "--target-branch", base]);
    command.args(["--title", title, "--description", body]);
    command.args(["--push=false", "--no-editor", "--yes"]);
    super::text(command, "glab mr create", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

/// `glab mr` takes the IID, with the project as `--repo`.
fn mr_command(
    cli: &Cli,
    dir: &Path,
    url: &str,
    args: &[&str],
) -> Result<tokio::process::Command, String> {
    let (host, path, iid) =
        parse_url(url).ok_or_else(|| format!("Not a merge request URL: {url}"))?;
    let mut command = cli.command(dir);
    command.args(["mr"]).args(args).arg(iid);
    command.args(["--repo", &format!("https://{host}/{path}")]);
    Ok(command)
}

pub(crate) async fn ready(cli: &Cli, dir: &Path, url: &str) -> Result<(), String> {
    let command = mr_command(cli, dir, url, &["update", "--ready", "--yes"])?;
    super::text(command, "glab mr update", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

pub(crate) async fn draft(cli: &Cli, dir: &Path, url: &str) -> Result<(), String> {
    let command = mr_command(cli, dir, url, &["update", "--draft", "--yes"])?;
    super::text(command, "glab mr update --draft", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

/// While a pipeline runs, GitLab sets it to merge when it passes.
pub(crate) async fn merge(
    cli: &Cli,
    dir: &Path,
    url: &str,
    method: crate::config::MergeMethod,
    head: Option<&str>,
) -> Result<(), String> {
    use crate::config::MergeMethod;
    let head = head.ok_or("GitLab has not reported the merge request's head commit yet")?;
    if method == MergeMethod::Rebase {
        return fast_forward(cli, dir, url, head).await;
    }
    let mut args = vec!["merge", "--yes"];
    if method == MergeMethod::Squash {
        args.push("--squash");
    }
    let mut command = mr_command(cli, dir, url, &args)?;
    command.args(["--sha", head]);
    super::text(command, "glab mr merge", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

/// GitLab selects the merge strategy per project. glab's --rebase modifies
/// the source branch and is mutually exclusive with --sha.
async fn fast_forward(cli: &Cli, dir: &Path, url: &str, head: &str) -> Result<(), String> {
    let (host, path, iid) =
        parse_url(url).ok_or_else(|| format!("Not a merge request URL: {url}"))?;
    let project = format!("projects/{}", super::encode_component(&path));
    let mut command = cli.command(dir);
    command.args(["api", "--hostname", &host, &project]);
    let reply = super::text(command, "glab api (project merge method)", CLI_TIMEOUT).await?;
    let config: Value = serde_json::from_str(&reply).map_err(|e| format!("glab api: {e}"))?;
    if config["merge_method"] != "ff" || config["squash_option"] == "always" {
        return Err("GitLab rebase merges require a project that allows fast-forward merges without squashing. Change the project's merge settings or choose another tasks merge method.".into());
    }

    let mut command = cli.command(dir);
    command.args([
        "api",
        "--hostname",
        &host,
        "-X",
        "PUT",
        &format!("{project}/merge_requests/{iid}/merge"),
        "-f",
        &format!("sha={head}"),
        "-F",
        "squash=false",
        "-F",
        "auto_merge=true",
    ]);
    super::text(command, "glab api (merge request)", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

/// Whether GitLab still means to merge the open merge request, on its own
/// or in a merge train, or `None` if it's no longer open.
pub(crate) async fn queued(cli: &Cli, dir: &Path, url: &str) -> Result<Option<bool>, String> {
    Ok(view(cli, dir, url).await?.and_then(|viewed| {
        matches!(viewed.pr.status, PrStatus::Draft | PrStatus::Open).then_some(viewed.pr.auto_merge)
    }))
}

pub(crate) async fn disable_auto(cli: &Cli, dir: &Path, url: &str) -> Result<(), String> {
    let (host, path, iid) =
        parse_url(url).ok_or_else(|| format!("Not a merge request URL: {url}"))?;
    let mut command = cli.command(dir);
    command.args(["api", "--hostname", &host, "-X", "POST"]);
    command.arg(format!(
        "projects/{}/merge_requests/{iid}/cancel_merge_when_pipeline_succeeds",
        super::encode_component(&path)
    ));
    super::text(command, "glab api", CLI_TIMEOUT)
        .await
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(owner: &str, name: &str) -> Repo {
        Repo {
            forge: Forge::Gitlab,
            host: "gitlab.com".into(),
            gitea_site: None,
            owner: owner.into(),
            name: name.into(),
        }
    }

    fn target(head: Repo, head_ref: &str) -> Target {
        Target {
            base: repo("g", "p"),
            head,
            head_ref: head_ref.into(),
            pushed: None,
        }
    }

    fn pipeline(status: &str, sha: &str) -> Value {
        json!({
            "status": status, "sha": sha, "jobs": {"count": 5},
            "failedJobs": {"nodes": [
                {"name": "lint", "allowFailure": true, "webPath": "/g/p/-/jobs/1"},
                {"name": "test", "allowFailure": false, "webPath": "/g/p/-/jobs/2"},
            ]},
            "pendingJobs": {"count": 2, "nodes": [{"name": "e2e"}, {"name": "deploy"}]},
        })
    }

    fn mr(iid: &str, state: &str, source: Option<&str>) -> Value {
        json!({
            "iid": iid, "title": format!("MR {iid}"),
            "webUrl": format!("https://gitlab.com/g/p/-/merge_requests/{iid}"),
            "state": state, "draft": false, "approvalsLeft": 0,
            "approvedBy": {"nodes": [{"username": "rev"}]},
            "detailedMergeStatus": "MERGEABLE", "conflicts": false,
            "diffHeadSha": "abc", "targetBranch": "main", "autoMergeEnabled": false,
            "sourceProject": source.map(|path| json!({"fullPath": path})),
            "headPipeline": pipeline("RUNNING", "abc"),
        })
    }

    #[test]
    fn queries_take_branches_as_variables() {
        let feat = target(repo("g", "p"), "feat\"x");
        let fork = target(repo("me", "p"), "fix");
        let query = build_query(&repo("g", "p"), &[feat, fork]);
        assert!(!query.text.contains("feat"));
        assert!(query.text.contains("c0: pipelines(ref: $r0"));
        assert!(!query.text.contains("$r1"));
        assert!(query.text.contains("b1: mergeRequests(sourceBranches: $b1"));
        assert!(query
            .text
            .contains("statuses: [CREATED, WAITING_FOR_RESOURCE"));
        assert_eq!(
            query.variables,
            [
                ("path".to_string(), json!("g/p")),
                ("b0".to_string(), json!(["feat\"x"])),
                ("r0".to_string(), json!("feat\"x")),
                ("b1".to_string(), json!(["fix"])),
            ]
        );
    }

    #[test]
    fn picks_the_open_merge_request_of_the_head_project() {
        let project = json!({
            "webUrl": "https://gitlab.com/g/p",
            "b0": {"nodes": [
                mr("4", "opened", None),
                mr("3", "opened", Some("someone/p")),
                mr("2", "merged", Some("G/P")),
                mr("1", "opened", Some("g/p")),
            ]},
        });
        let status = parse_branch(&project, 0, &target(repo("g", "p"), "feat"));
        assert_eq!(status.url, "https://gitlab.com/g/p/-/merge_requests/1");
        assert_eq!(
            status.pr,
            Some(PullRequest {
                number: 1,
                title: "MR 1".into(),
                state: PrState::Open,
                review: Some(Review::Approved),
            })
        );
        assert_eq!(
            status.checks,
            Some(Checks {
                state: CheckState::Pending,
                total: 5,
                failed: 1,
                pending: 2,
                failed_names: vec!["test".into()],
                pending_names: vec!["e2e".into(), "deploy".into()],
            })
        );
    }

    #[test]
    fn branches_without_a_merge_request_show_their_pipeline() {
        let project = json!({
            "webUrl": "https://gitlab.com/g/p",
            "b0": {"nodes": []},
            "c0": {"nodes": [pipeline("FAILED", "def")]},
        });
        let status = parse_branch(&project, 0, &target(repo("g", "p"), "a/b c"));
        assert_eq!(status.url, "https://gitlab.com/g/p/-/tree/a/b%20c");
        assert_eq!(status.pr, None);
        assert_eq!(status.checks.unwrap().state, CheckState::Failure);
        let project = json!({"b0": {"nodes": []}, "c0": {"nodes": []}});
        let status = parse_branch(&project, 0, &target(repo("g", "p"), "x"));
        assert_eq!((status.pr, status.checks), (None, None));
    }

    #[test]
    fn states_and_reviews() {
        let state = |state: &str, draft: bool| {
            let mut value = mr("1", state, None);
            value["draft"] = json!(draft);
            parse_mr(&value).state
        };
        assert_eq!(state("opened", true), PrState::Draft);
        assert_eq!(state("opened", false), PrState::Open);
        assert_eq!(state("merged", false), PrState::Merged);
        assert_eq!(state("locked", false), PrState::Closed);
        let review = |approved: bool, left: u64, status: &str| {
            let mut value = mr("1", "opened", None);
            if !approved {
                value["approvedBy"]["nodes"] = json!([]);
            }
            value["approvalsLeft"] = json!(left);
            value["detailedMergeStatus"] = json!(status);
            parse_mr(&value).review
        };
        assert_eq!(review(false, 1, "NOT_APPROVED"), Some(Review::Required));
        assert_eq!(review(true, 0, "MERGEABLE"), Some(Review::Approved));
        assert_eq!(review(false, 0, "MERGEABLE"), None, "none required");
        assert_eq!(
            review(true, 0, "REQUESTED_CHANGES"),
            Some(Review::ChangesRequested)
        );
        assert_eq!(pipeline_state("SKIPPED"), None);
        assert_eq!(pipeline_state("MANUAL"), Some(CheckState::Success));
        assert_eq!(pipeline_state("CANCELED"), Some(CheckState::Failure));
        assert_eq!(
            pipeline_state("WAITING_FOR_RESOURCE"),
            Some(CheckState::Pending)
        );
    }

    #[test]
    fn parses_task_merge_requests() {
        assert_eq!(
            parse_url("https://gitlab.example.com/a/b/c/-/merge_requests/12"),
            Some(("gitlab.example.com".into(), "a/b/c".into(), "12".into()))
        );
        assert_eq!(parse_url("https://gitlab.com/a/b/-/issues/12"), None);
        assert_eq!(parse_url("https://gitlab.com/a/b/-/merge_requests/x"), None);

        let mut value = mr("7", "opened", Some("g/p"));
        value["headPipeline"] = pipeline("FAILED", "abc");
        let pr = task_pr(&value).unwrap();
        assert_eq!(pr.forge, Forge::Gitlab);
        assert_eq!(pr.number, 7);
        assert_eq!(pr.status, PrStatus::Open);
        assert_eq!(pr.checks, Some(ChecksStatus::Failure));
        assert_eq!(
            pr.failed,
            [FailedCheck {
                name: "test".into(),
                url: Some("https://gitlab.com/g/p/-/jobs/2".into()),
            }]
        );
        assert_eq!(pr.head.as_deref(), Some("abc"));
        assert_eq!(pr.base.as_deref(), Some("main"));
        assert!(!pr.conflicts);
        assert_eq!((pr.checks_done, pr.checks_total), (3, 5), "2 pending");
        value["headPipeline"] = pipeline("SUCCESS", "synthetic-merge-commit");
        assert_eq!(task_pr(&value).unwrap().checks, Some(ChecksStatus::Success));
        value["headPipeline"] = Value::Null;
        let pr = task_pr(&value).unwrap();
        assert_eq!(pr.checks, None);
        assert_eq!((pr.checks_done, pr.checks_total), (0, 0));
        value["detailedMergeStatus"] = json!("CONFLICT");
        assert!(task_pr(&value).unwrap().conflicts);
        assert!(mergeable_known(&value));
        value["detailedMergeStatus"] = json!("CHECKING");
        assert!(!mergeable_known(&value));
        value["state"] = json!("merged");
        assert!(mergeable_known(&value));
        assert_eq!(task_pr(&value).unwrap().status, PrStatus::Merged);
    }
}
