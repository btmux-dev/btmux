//! Pull request and CI status of the branches panes are on, from each forge's
//! CLI, so btmux never reads a credential. Remotes and pushed commits are read
//! from the repo on disk; one query per repo covers all its branches (GitHub
//! and GitLab), else one per repo and branch (Gitea). Polled only while a tab
//! is connected, sooner while checks run or after a push or fetch moves the
//! branch's remote-tracking ref.
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;

use super::{parse_remote_url, repo_at, Cli, Forge, Hosts, Repo};
use crate::AppState;

const TICK: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_secs(60);
/// While checks are pending, and for `AFTER_PUSH` after a push.
const POLL_FAST: Duration = Duration::from_secs(15);
const AFTER_PUSH: Duration = Duration::from_secs(120);
/// Pending checks poll fast this long, as a required one may never report.
const PENDING_FAST_FOR: Duration = Duration::from_secs(1800);
const AFTER_FAILURE: Duration = Duration::from_secs(300);
pub(super) const QUERY_TIMEOUT: Duration = Duration::from_secs(20);
/// Pull requests per branch, newest first, before filtering out forks'.
pub(super) const PULL_REQUESTS: usize = 5;
/// Check names listed per state.
pub(super) const MAX_NAMES: usize = 20;

#[derive(Serialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct ForgeStatus {
    pub forge: Forge,
    pub repo_id: String,
    pub branch: String,
    /// The pull request's page, else the branch's.
    pub url: String,
    pub pr: Option<PullRequest>,
    /// Of the pull request's head, else of the pushed branch.
    pub checks: Option<Checks>,
}

/// A pull request, or a GitLab merge request.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct PullRequest {
    pub number: u32,
    pub title: String,
    pub state: PrState,
    pub review: Option<Review>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum PrState {
    Open,
    Draft,
    Merged,
    Closed,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum Review {
    Approved,
    ChangesRequested,
    Required,
}

/// Checks, or a GitLab pipeline's jobs.
#[derive(Serialize, Clone, Debug, PartialEq)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct Checks {
    pub state: CheckState,
    pub total: u32,
    pub failed: u32,
    pub pending: u32,
    /// Up to `MAX_NAMES` each.
    pub failed_names: Vec<String>,
    pub pending_names: Vec<String>,
}

#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum CheckState {
    Success,
    Failure,
    Pending,
}

/// What a forge reports for one branch.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Branch {
    pub url: String,
    pub pr: Option<PullRequest>,
    pub checks: Option<Checks>,
}

static STATUSES: LazyLock<Mutex<Vec<ForgeStatus>>> = LazyLock::new(Mutex::default);

/// The latest statuses, for new control sockets.
pub fn statuses() -> Vec<ForgeStatus> {
    STATUSES.lock().unwrap().clone()
}

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut poller = Poller::default();
        let mut tick = tokio::time::interval(TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            poller.tick(&state).await;
        }
    });
}

/// Where a local branch's pull requests and pushed commits are.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Target {
    /// Where pull requests are opened: the CLI's default repo, else
    /// `upstream`, else where the branch is pushed.
    pub base: Repo,
    /// Where the branch is pushed.
    pub head: Repo,
    /// The branch's name there.
    pub head_ref: String,
    /// The pushed commit, from the remote-tracking ref.
    pub pushed: Option<String>,
}

type Key = (String, String);

struct Entry {
    target: Option<Target>,
    status: Option<ForgeStatus>,
    next_poll: Instant,
    fast_until: Option<Instant>,
    pending_since: Option<Instant>,
    /// The last poll failed; a second failure drops the status.
    failing: bool,
}

#[derive(Default)]
struct Poller {
    entries: HashMap<Key, Entry>,
    /// The last error per repo, logged once.
    errors: HashMap<Repo, String>,
    missing_logged: HashSet<Forge>,
    files: GitFiles,
}

/// One repo's query.
struct Job {
    repo: Repo,
    keys: Vec<Key>,
    targets: Vec<Target>,
}

/// Which forges to ask, and their hosts.
fn forges(config: &crate::config::FileConfig) -> (Vec<Forge>, Hosts) {
    let enabled = Forge::ALL
        .into_iter()
        .filter(|forge| match forge {
            Forge::Github => config.github.enabled,
            Forge::Gitlab => config.gitlab.enabled,
            Forge::Gitea => config.gitea.enabled,
        })
        .collect();
    (enabled, Hosts::from_config(config))
}

impl Poller {
    async fn tick(&mut self, state: &AppState) {
        let ((enabled, hosts), clients, branches, shell) = {
            let mgr = state.read().await;
            (
                forges(mgr.file_config()),
                mgr.client_count(),
                mgr.pane_branches(),
                mgr.shell().to_owned(),
            )
        };
        if enabled.is_empty() {
            self.entries.clear();
            self.publish(state).await;
            return;
        }
        if clients == 0 {
            return;
        }
        let now = Instant::now();
        self.entries.retain(|key, _| branches.contains(key));
        for key in branches {
            self.entries.entry(key).or_insert(Entry {
                target: None,
                status: None,
                next_poll: now,
                fast_until: None,
                pending_since: None,
                failing: false,
            });
        }
        let keys: Vec<Key> = self.entries.keys().cloned().collect();
        let mut files = std::mem::take(&mut self.files);
        let (targets, files) = tokio::task::spawn_blocking(move || {
            let targets = keys
                .into_iter()
                .map(|key| {
                    let target = resolve(&mut files, Path::new(&key.0), &key.1, &hosts)
                        .filter(|target| enabled.contains(&target.base.forge));
                    (key, target)
                })
                .collect::<Vec<_>>();
            files.retain(targets.iter().map(|(key, _)| Path::new(&key.0)));
            (targets, files)
        })
        .await
        .unwrap_or_default();
        self.files = files;
        for (key, target) in targets {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if entry.target != target {
                let pushed = |t: &Option<Target>| t.as_ref().and_then(|t| t.pushed.clone());
                if entry.target.is_some() && pushed(&entry.target) != pushed(&target) {
                    entry.fast_until = Some(now + AFTER_PUSH);
                    entry.pending_since = None;
                }
                if target.is_none() {
                    entry.status = None;
                }
                entry.target = target;
                entry.next_poll = now;
            }
        }

        let mut due: BTreeMap<Repo, Vec<Key>> = BTreeMap::new();
        for (key, entry) in &self.entries {
            if let Some(target) = &entry.target {
                due.entry(target.base.clone())
                    .or_default()
                    .push(key.clone());
            }
        }
        due.retain(|_, keys| keys.iter().any(|key| self.entries[key].next_poll <= now));
        if due.is_empty() {
            self.publish(state).await;
            return;
        }
        let mut clis = HashMap::new();
        for forge in due.keys().map(|repo| repo.forge).collect::<HashSet<_>>() {
            match super::cli(&shell, forge).await {
                Some(cli) => {
                    self.missing_logged.remove(&forge);
                    clis.insert(forge, cli);
                }
                None => {
                    if self.missing_logged.insert(forge) {
                        tracing::info!("forge status: {} not found", forge.program());
                    }
                }
            }
        }
        let mut jobs = Vec::new();
        for (repo, keys) in due {
            if clis.contains_key(&repo.forge) {
                jobs.push(self.job(repo, keys));
            } else {
                for key in keys {
                    self.entries.get_mut(&key).unwrap().status = None;
                }
            }
        }
        // Together, so a slow host doesn't hold back the others.
        let replies = futures_util::future::join_all(
            jobs.iter()
                .map(|job| fetch(&clis[&job.repo.forge], &job.repo, &job.targets)),
        )
        .await;
        for (job, reply) in jobs.into_iter().zip(replies) {
            self.apply(job, reply);
        }
        self.publish(state).await;
    }

    fn job(&self, repo: Repo, mut keys: Vec<Key>) -> Job {
        keys.sort();
        let (keys, targets): (Vec<Key>, Vec<Target>) = keys
            .into_iter()
            .filter_map(|key| {
                let target = self.entries[&key].target.clone()?;
                Some((key, target))
            })
            .unzip();
        Job {
            repo,
            keys,
            targets,
        }
    }

    fn apply(&mut self, job: Job, reply: Result<Vec<Branch>, String>) {
        let Job { repo, keys, .. } = job;
        let now = Instant::now();
        match reply {
            Ok(branches) => {
                if self.errors.remove(&repo).is_some() {
                    tracing::info!("forge status: {} recovered", repo.url());
                }
                for (key, branch) in keys.iter().zip(branches) {
                    let entry = self.entries.get_mut(key).unwrap();
                    let pending = branch
                        .checks
                        .as_ref()
                        .is_some_and(|checks| checks.state == CheckState::Pending);
                    entry.pending_since = pending.then(|| entry.pending_since.unwrap_or(now));
                    let fast = entry
                        .pending_since
                        .is_some_and(|since| now.duration_since(since) < PENDING_FAST_FOR)
                        || entry.fast_until.is_some_and(|until| now < until);
                    entry.next_poll = now + if fast { POLL_FAST } else { POLL };
                    entry.status = Some(ForgeStatus {
                        forge: repo.forge,
                        repo_id: key.0.clone(),
                        branch: key.1.clone(),
                        url: branch.url,
                        pr: branch.pr,
                        checks: branch.checks,
                    });
                    entry.failing = false;
                }
            }
            Err(error) => {
                if self.errors.get(&repo) != Some(&error) {
                    tracing::warn!("forge status: {}: {error}", repo.url());
                    self.errors.insert(repo, error);
                }
                for key in &keys {
                    let entry = self.entries.get_mut(key).unwrap();
                    entry.next_poll = now + AFTER_FAILURE;
                    // Kept through one failure, which may be a network blip.
                    if entry.failing {
                        entry.status = None;
                    }
                    entry.failing = true;
                }
            }
        }
    }

    async fn publish(&self, state: &AppState) {
        let mut statuses: Vec<ForgeStatus> = self
            .entries
            .values()
            .filter_map(|entry| entry.status.clone())
            .collect();
        statuses.sort_by(|a, b| (&a.repo_id, &a.branch).cmp(&(&b.repo_id, &b.branch)));
        {
            let mut published = STATUSES.lock().unwrap();
            if *published == statuses {
                return;
            }
            published.clone_from(&statuses);
        }
        let message = crate::ws::control::ServerMessage::Forge { statuses };
        let json = serde_json::to_string(&message).unwrap();
        let _ = state.read().await.events().send(json);
    }
}

/// One status per target, in order.
async fn fetch(cli: &Cli, repo: &Repo, targets: &[Target]) -> Result<Vec<Branch>, String> {
    let branches = match repo.forge {
        Forge::Github => super::github::fetch(cli, repo, targets).await?,
        Forge::Gitlab => super::gitlab::fetch(cli, repo, targets).await?,
        Forge::Gitea => super::gitea::fetch(cli, repo, targets).await?,
    };
    debug_assert_eq!(branches.len(), targets.len());
    Ok(branches)
}

/// The URL of a branch without a pull request: in the push repository.
pub(super) fn branch_url(target: &Target) -> String {
    let tree = match target.head.forge {
        Forge::Github => "tree",
        Forge::Gitlab => "-/tree",
        Forge::Gitea => "src/branch",
    };
    format!(
        "{}/{tree}/{}",
        target.head.url(),
        super::encode_path(&target.head_ref)
    )
}

/// Git files read each tick, reparsed only when their size or mtime changes.
#[derive(Default)]
struct GitFiles {
    configs: HashMap<PathBuf, Cached<GitConfig>>,
    packed_refs: HashMap<PathBuf, Cached<HashMap<String, String>>>,
}

struct Cached<T> {
    stamp: (SystemTime, u64),
    value: T,
}

impl GitFiles {
    /// Keeps the user's config and the files of `dirs`.
    fn retain<'a>(&mut self, dirs: impl Iterator<Item = &'a Path>) {
        let mut keep: HashSet<PathBuf> = dirs.map(Path::to_path_buf).collect();
        keep.extend(
            global_configs()
                .into_iter()
                .filter_map(|path| Some(path.parent()?.into())),
        );
        let kept = |path: &PathBuf| path.parent().is_some_and(|dir| keep.contains(dir));
        self.configs.retain(|path, _| kept(path));
        self.packed_refs.retain(|path, _| kept(path));
    }
}

fn cached<T>(
    cache: &mut HashMap<PathBuf, Cached<T>>,
    path: PathBuf,
    parse: fn(&str) -> T,
) -> Option<&T> {
    let Ok(meta) = std::fs::metadata(&path) else {
        cache.remove(&path);
        return None;
    };
    let stamp = (meta.modified().ok()?, meta.len());
    if cache.get(&path).is_none_or(|cached| cached.stamp != stamp) {
        let value = parse(&std::fs::read_to_string(&path).ok()?);
        cache.insert(path.clone(), Cached { stamp, value });
    }
    cache.get(&path).map(|cached| &cached.value)
}

/// The user's git config files, the one git reads last first.
fn global_configs() -> Vec<PathBuf> {
    let home = dirs::home_dir();
    let xdg = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.as_ref().map(|home| home.join(".config")));
    [
        home.map(|home| home.join(".gitconfig")),
        xdg.map(|dir| dir.join("git/config")),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The forge target of `branch` in the repo whose common git dir is `common_dir`.
fn resolve(files: &mut GitFiles, common_dir: &Path, branch: &str, hosts: &Hosts) -> Option<Target> {
    let mut push_default = None;
    for path in global_configs() {
        if push_default.is_none() {
            push_default = cached(&mut files.configs, path, GitConfig::parse)
                .and_then(|config| config.get("push", None, "default"))
                .map(str::to_owned);
        }
    }
    let config = cached(
        &mut files.configs,
        common_dir.join("config"),
        GitConfig::parse,
    )?;
    let push_default = config
        .get("push", None, "default")
        .or(push_default.as_deref());
    let mut target = target(config, push_default, branch, hosts)?;
    // A push to a bare URL updates no remote-tracking ref.
    let remote = config.push_remote(branch);
    if config.get("remote", Some(remote), "url").is_some() {
        let name = format!("refs/remotes/{remote}/{}", target.head_ref);
        target.pushed = read_ref(&mut files.packed_refs, common_dir, &name);
    }
    Some(target)
}

fn target(
    config: &GitConfig,
    push_default: Option<&str>,
    branch: &str,
    hosts: &Hosts,
) -> Option<Target> {
    let push_remote = config.push_remote(branch);
    let url = |remote: &str| config.get("remote", Some(remote), "url");
    let push_url = config
        .get("remote", Some(push_remote), "pushurl")
        .or_else(|| url(push_remote))
        .unwrap_or(push_remote);
    let head = parse_remote_url(push_url, hosts)?;
    let bare_url = url(push_remote).is_none();
    // The CLI's default repo (`gh repo set-default`, `glab repo set-default`):
    // `base` is the remote's own, else `owner/repo` on its host.
    let resolved_key = match head.forge {
        Forge::Github => Some("gh-resolved"),
        Forge::Gitlab => Some("glab-resolved"),
        Forge::Gitea => None,
    };
    let resolved = resolved_key.and_then(|key| {
        config.subsections("remote").into_iter().find_map(|remote| {
            let value = config.get("remote", Some(&remote), key)?;
            let repo = parse_remote_url(url(&remote)?, hosts)?;
            match value {
                "base" => Some(repo),
                path => repo_at(repo.forge, repo.host, path),
            }
        })
    });
    // Else the push remote's fetch URL, which differs from a `pushurl` fork;
    // a bare URL's PRs are opened against origin.
    let base = resolved
        .or_else(|| {
            let remote = if url("upstream").is_some() {
                "upstream"
            } else if bare_url {
                "origin"
            } else {
                push_remote
            };
            parse_remote_url(url(remote)?, hosts)
        })
        .filter(|base| {
            base.host == head.host && base.forge == head.forge && base.gitea_site == head.gitea_site
        })
        .unwrap_or_else(|| head.clone());
    // `git push` sends a branch to its upstream's name only with `upstream`;
    // `simple` refuses a different name, and `current` uses the branch's. A
    // branch tracking a bare URL (`gh pr checkout --branch`) has only its
    // upstream's name there.
    let to_upstream = (bare_url || matches!(push_default, Some("upstream" | "tracking")))
        && config.get("branch", Some(branch), "remote") == Some(push_remote);
    let head_ref = config
        .get("branch", Some(branch), "merge")
        .filter(|_| to_upstream)
        .and_then(|merge| merge.strip_prefix("refs/heads/"))
        .unwrap_or(branch)
        .to_string();
    Some(Target {
        base,
        head,
        head_ref,
        pushed: None,
    })
}

/// A ref's commit, loose or packed.
fn read_ref(
    packed: &mut HashMap<PathBuf, Cached<HashMap<String, String>>>,
    common_dir: &Path,
    name: &str,
) -> Option<String> {
    if let Ok(oid) = std::fs::read_to_string(common_dir.join(name)) {
        return Some(oid.trim().to_string());
    }
    cached(packed, common_dir.join("packed-refs"), parse_packed_refs)?
        .get(name)
        .cloned()
}

fn parse_packed_refs(text: &str) -> HashMap<String, String> {
    text.lines()
        .filter(|line| !line.starts_with(['#', '^']))
        .filter_map(|line| {
            let (oid, name) = line.split_once(' ')?;
            Some((name.to_string(), oid.to_string()))
        })
        .collect()
}

/// The few git config entries a target needs. Section and key names are
/// case-insensitive, subsections case-sensitive, as in git.
struct GitConfig {
    entries: Vec<(String, Option<String>, String, String)>,
}

impl GitConfig {
    fn parse(text: &str) -> Self {
        let mut entries = Vec::new();
        let mut section = (String::new(), None);
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with(['#', ';']) {
                continue;
            }
            if let Some(header) = line.strip_prefix('[') {
                let Some(header) = header.split(']').next() else {
                    continue;
                };
                section = match header.split_once(char::is_whitespace) {
                    Some((name, sub)) => {
                        let sub = sub.trim().trim_matches('"').replace("\\\"", "\"");
                        (name.to_ascii_lowercase(), Some(sub.replace("\\\\", "\\")))
                    }
                    // Deprecated `[section.sub]`, whose subsection is lowercased.
                    None => match header.split_once('.') {
                        Some((name, sub)) => {
                            (name.to_ascii_lowercase(), Some(sub.to_ascii_lowercase()))
                        }
                        None => (header.to_ascii_lowercase(), None),
                    },
                };
                continue;
            }
            let (key, value) = match line.split_once('=') {
                Some((key, value)) => (key.trim(), unquote(value.trim())),
                None => (line, "true".into()),
            };
            entries.push((
                section.0.clone(),
                section.1.clone(),
                key.to_ascii_lowercase(),
                value,
            ));
        }
        Self { entries }
    }

    /// The last value, as git reads it.
    fn get(&self, section: &str, sub: Option<&str>, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .rev()
            .find(|(s, b, k, _)| s == section && b.as_deref() == sub && k.eq_ignore_ascii_case(key))
            .map(|(_, _, _, value)| value.as_str())
    }

    fn subsections(&self, section: &str) -> Vec<String> {
        let mut seen = HashSet::new();
        self.entries
            .iter()
            .filter(|(s, ..)| s == section)
            .filter_map(|(_, sub, ..)| sub.clone())
            .filter(|sub| seen.insert(sub.clone()))
            .collect()
    }

    /// Where `git push` sends `branch`: a remote's name, or a URL, as git
    /// takes a remote without config (`gh pr checkout` of a fork's branch).
    fn push_remote(&self, branch: &str) -> &str {
        [
            self.get("branch", Some(branch), "pushremote"),
            self.get("remote", None, "pushdefault"),
            self.get("branch", Some(branch), "remote"),
        ]
        .into_iter()
        .flatten()
        .find(|remote| *remote != ".")
        .unwrap_or("origin")
    }
}

/// A value with its quotes removed, escapes resolved, and a trailing comment dropped.
fn unquote(value: &str) -> String {
    let mut out = String::new();
    let mut quoted = false;
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(c) => out.push(c),
                None => {}
            },
            '#' | ';' if !quoted => break,
            c => out.push(c),
        }
    }
    out.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(owner: &str, name: &str) -> Repo {
        Repo {
            forge: Forge::Github,
            host: "github.com".into(),
            gitea_site: None,
            owner: owner.into(),
            name: name.into(),
        }
    }

    #[test]
    fn parses_git_config() {
        let config = GitConfig::parse(
            r#"
[core]
	bare = false
[remote "origin"]
	url = git@github.com:me/r.git  # mine
	fetch = +refs/heads/*:refs/remotes/origin/*
[Branch "feat/x"]
	remote = origin
	merge = refs/heads/feature-x
[branch.Legacy]
	remote = origin
"#,
        );
        assert_eq!(
            config.get("remote", Some("origin"), "URL"),
            Some("git@github.com:me/r.git")
        );
        assert_eq!(
            config.get("branch", Some("feat/x"), "remote"),
            Some("origin")
        );
        assert_eq!(
            config.get("branch", Some("legacy"), "remote"),
            Some("origin")
        );
        assert_eq!(config.get("core", None, "bare"), Some("false"));
        assert_eq!(unquote(r#""a # b" ; c"#), "a # b");
    }

    #[test]
    fn targets_follow_push_and_base_remotes() {
        let config = GitConfig::parse(
            r#"
[remote "origin"]
	url = git@github.com:me/r.git
[remote "upstream"]
	url = https://github.com/them/r.git
[branch "feat"]
	remote = origin
	merge = refs/heads/feature
[branch "local"]
	remote = .
	merge = refs/heads/main
"#,
        );
        let feat = target(&config, None, "feat", &Hosts::default()).unwrap();
        assert_eq!(feat.head, repo("me", "r"));
        assert_eq!(feat.base, repo("them", "r"));
        // `simple` and `current` push under the branch's own name, as after
        // `git switch -c feat origin/main`.
        assert_eq!(feat.head_ref, "feat");
        assert_eq!(
            target(&config, Some("upstream"), "feat", &Hosts::default())
                .unwrap()
                .head_ref,
            "feature"
        );
        // Tracking a local branch: pushed to origin under its own name.
        let local = target(&config, Some("upstream"), "local", &Hosts::default()).unwrap();
        assert_eq!(local.head, repo("me", "r"));
        assert_eq!(local.head_ref, "local");

        // gh's default repo wins over `upstream`.
        let config = GitConfig::parse(
            r#"
[remote "origin"]
	url = git@github.com:me/r.git
	gh-resolved = base
[remote "upstream"]
	url = https://github.com/them/r.git
[remote "mirror"]
	url = git@gitlab.com:me/r.git
[remote "elsewhere"]
	url = git@bitbucket.org:me/r.git
[branch "m"]
	pushRemote = mirror
[branch "e"]
	pushRemote = elsewhere
"#,
        );
        assert_eq!(
            target(&config, None, "x", &Hosts::default()).unwrap().base,
            repo("me", "r")
        );
        // Pushed to another forge, where its merge requests are.
        let mirror = target(&config, None, "m", &Hosts::default()).unwrap();
        assert_eq!(mirror.head.forge, Forge::Gitlab);
        assert_eq!(mirror.base, mirror.head);
        assert_eq!(target(&config, None, "e", &Hosts::default()), None);
        assert_eq!(
            target(&GitConfig::parse(""), None, "x", &Hosts::default()),
            None
        );

        // A `pushurl` fork: pushed there, PRs opened against the fetch URL.
        let config = GitConfig::parse(
            r#"
[remote "origin"]
	url = https://github.com/them/r.git
	pushurl = git@github.com:me/r.git
"#,
        );
        let fork = target(&config, None, "feat", &Hosts::default()).unwrap();
        assert_eq!(fork.head, repo("me", "r"));
        assert_eq!(fork.base, repo("them", "r"));

        // `gh pr checkout` of a fork's branch: URLs as remotes.
        let config = GitConfig::parse(
            r#"
[remote "origin"]
	url = git@github.com:them/r.git
[branch "docs"]
	remote = https://github.com/me/r.git
	pushremote = https://github.com/me/r.git
	merge = refs/heads/docs
[branch "review-42"]
	remote = https://github.com/me/r.git
	pushremote = https://github.com/me/r.git
	merge = refs/heads/feature
"#,
        );
        let fork = target(&config, None, "docs", &Hosts::default()).unwrap();
        assert_eq!(fork.head, repo("me", "r"));
        assert_eq!(fork.base, repo("them", "r"));
        assert_eq!(fork.head_ref, "docs");
        // `--branch review-42`: the PR's head is still `feature`.
        let renamed = target(&config, None, "review-42", &Hosts::default()).unwrap();
        assert_eq!(renamed.head, repo("me", "r"));
        assert_eq!(renamed.head_ref, "feature");

        // `gh repo set-default` of a repo with no remote of its own.
        let config = GitConfig::parse(
            r#"
[remote "origin"]
	url = git@github.com:me/r.git
	gh-resolved = Them/R
[branch "pr"]
	remote = https://github.com/other/r.git
	pushremote = https://github.com/other/r.git
	merge = refs/heads/pr
"#,
        );
        assert_eq!(
            target(&config, None, "feat", &Hosts::default())
                .unwrap()
                .base,
            repo("them", "r")
        );
        let pr = target(&config, None, "pr", &Hosts::default()).unwrap();
        assert_eq!(pr.head, repo("other", "r"));
        assert_eq!(pr.base, repo("them", "r"));

        // GitHub ignores case, so these are one repo with branch checks.
        let config = GitConfig::parse(
            r#"
[remote "origin"]
	url = git@github.com:Me/R.git
[remote "upstream"]
	url = https://github.com/me/r.git
"#,
        );
        let feat = target(&config, None, "feat", &Hosts::default()).unwrap();
        assert_eq!(feat.head, feat.base);
    }

    #[test]
    fn reads_loose_and_packed_refs() {
        let dir = std::env::temp_dir().join(format!("btmux-github-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(dir.join("refs/remotes/origin")).unwrap();
        std::fs::write(dir.join("refs/remotes/origin/a"), "aaa\n").unwrap();
        std::fs::write(
            dir.join("packed-refs"),
            "# pack-refs with: peeled\nbbb refs/remotes/origin/b/c\n",
        )
        .unwrap();
        let mut packed = HashMap::new();
        let mut read = |name: &str| read_ref(&mut packed, &dir, name);
        assert_eq!(read("refs/remotes/origin/a").as_deref(), Some("aaa"));
        assert_eq!(read("refs/remotes/origin/b/c").as_deref(), Some("bbb"));
        assert_eq!(read("refs/remotes/origin/d"), None);
        // Reparsed when it changes.
        std::fs::write(
            dir.join("packed-refs"),
            "# pack-refs with: peeled\ncccc refs/remotes/origin/b/c\n^dddd\n",
        )
        .unwrap();
        assert_eq!(read("refs/remotes/origin/b/c").as_deref(), Some("cccc"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn gitlab_targets_and_branch_urls() {
        let config = GitConfig::parse(
            r#"
[remote "origin"]
	url = git@gitlab.com:me/group/r.git
[remote "upstream"]
	url = https://gitlab.com/Them/Group/R.git
[remote "fork"]
	url = git@gitlab.com:me/group/r.git
	glab-resolved = base
"#,
        );
        let feat = target(&config, None, "feat/a b", &Hosts::default()).unwrap();
        assert_eq!(feat.head.forge, Forge::Gitlab);
        assert_eq!(feat.head.owner, "me/group");
        assert_eq!(feat.base, feat.head, "glab's default repo wins");
        assert_eq!(
            branch_url(&feat),
            "https://gitlab.com/me/group/r/-/tree/feat/a%20b"
        );
        let hosts = Hosts {
            gitea: vec!["code.example".into()],
            ..Hosts::default()
        };
        let config = GitConfig::parse(
            r#"
[remote "origin"]
	url = https://code.example/me/r.git
[remote "upstream"]
	url = https://github.com/them/r.git
"#,
        );
        let feat = target(&config, None, "x", &hosts).unwrap();
        assert_eq!(feat.head.forge, Forge::Gitea);
        assert_eq!(feat.base, feat.head, "upstream is on another forge");
        assert_eq!(branch_url(&feat), "https://code.example/me/r/src/branch/x");
    }
}
