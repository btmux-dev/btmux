//! Forges btmux shows pull requests from and opens them on: GitHub, GitLab,
//! and Gitea, each through its CLI (`gh`, `glab`, `gt`), so btmux never reads
//! a credential. Only each forge's own site and configured hosts are asked.
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;

use crate::tasks::TaskPr;

pub mod gitea;
pub mod github;
pub mod gitlab;
pub mod status;

/// For commands tasks run.
pub(crate) const CLI_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(
    Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord,
)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum Forge {
    #[default]
    Github,
    Gitlab,
    Gitea,
}

impl Forge {
    pub const ALL: [Forge; 3] = [Forge::Github, Forge::Gitlab, Forge::Gitea];

    pub fn name(self) -> &'static str {
        match self {
            Self::Github => "GitHub",
            Self::Gitlab => "GitLab",
            Self::Gitea => "Gitea",
        }
    }

    /// Its CLI.
    pub fn program(self) -> &'static str {
        match self {
            Self::Github => "gh",
            Self::Gitlab => "glab",
            Self::Gitea => "gt",
        }
    }

    /// Its own site, asked without configuration.
    fn site(self) -> &'static str {
        match self {
            Self::Github => "github.com",
            Self::Gitlab => "gitlab.com",
            Self::Gitea => "gitea.com",
        }
    }

    /// What it calls a pull request.
    pub fn change(self) -> &'static str {
        match self {
            Self::Gitlab => "merge request",
            Self::Github | Self::Gitea => "pull request",
        }
    }
}

/// The hosts btmux asks, per forge, besides each forge's own site.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Hosts {
    pub github: Vec<String>,
    pub gitlab: Vec<String>,
    pub gitea: Vec<String>,
}

impl Hosts {
    pub fn from_config(config: &crate::config::FileConfig) -> Self {
        Self {
            github: config.github.hosts.clone(),
            gitlab: config.gitlab.hosts.clone(),
            gitea: config.gitea.hosts.clone(),
        }
    }

    fn configured(&self, forge: Forge) -> &[String] {
        match forge {
            Forge::Github => &self.github,
            Forge::Gitlab => &self.gitlab,
            Forge::Gitea => &self.gitea,
        }
    }

    /// The forge serving `host` and the host to ask: a forge's own site, from
    /// its SSH hosts and aliases like `github.com-work`, or a configured host.
    /// CLIs may send a token from the environment to any host, so one named by
    /// a remote alone is never asked.
    pub fn forge(&self, host: &str) -> Option<(Forge, String)> {
        let host = host.to_ascii_lowercase();
        for forge in Forge::ALL {
            let site = forge.site();
            let alias = host
                .strip_prefix(site)
                .is_some_and(|rest| rest.starts_with('-'));
            if host == site || alias || host.ends_with(&format!(".{site}")) {
                return Some((forge, site.to_string()));
            }
        }
        Forge::ALL.into_iter().find_map(|forge| {
            self.configured(forge)
                .iter()
                .any(|trusted| trusted.eq_ignore_ascii_case(&host))
                .then(|| (forge, host.clone()))
        })
    }
}

/// A repository on a forge. GitLab owners can be nested groups (`a/b`).
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Repo {
    pub forge: Forge,
    pub host: String,
    /// A configured Gitea base URL, including its scheme, port, and path.
    pub gitea_site: Option<String>,
    pub owner: String,
    pub name: String,
}

impl Repo {
    /// `owner/name`.
    pub fn path(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }

    /// Its page, which `glab` and `gt` take as `--repo`.
    pub fn url(&self) -> String {
        format!("{}/{}", self.site(), self.path())
    }

    pub fn site(&self) -> String {
        self.gitea_site
            .clone()
            .unwrap_or_else(|| format!("https://{}", self.host))
    }

    /// As each CLI's `--repo` takes it.
    pub fn slug(&self) -> String {
        match self.forge {
            Forge::Github => format!("{}/{}", self.host, self.path()),
            Forge::Gitlab | Forge::Gitea => self.url(),
        }
    }
}

/// The repository on a forge a remote URL names, from any URL form git accepts.
pub fn parse_remote_url(url: &str, hosts: &Hosts) -> Option<Repo> {
    let url = url.trim();
    let (scheme, authority, path) = if let Some((scheme, rest)) = url.split_once("://") {
        if !matches!(scheme, "https" | "http" | "ssh" | "git" | "git+ssh") {
            return None;
        }
        let (authority, path) = rest.split_once('/')?;
        (scheme, authority.rsplit('@').next()?, path)
    } else {
        // scp-like: [user@]host:path
        let (authority, path) = url.split_once(':')?;
        if authority.contains('/') {
            return None;
        }
        ("ssh", authority.rsplit('@').next()?, path)
    };
    let host = authority.split(':').next()?;
    if matches!(scheme, "http" | "https") {
        // Honor the exact web endpoint the user configured, including a port
        // or prefix. Plain host entries describe HTTPS.
        if let Some(repo) = hosts
            .gitea
            .iter()
            .find_map(|site| gitea_remote(site, scheme, authority, path))
        {
            return Some(repo);
        }
        // The CLI's default account is usually for the default HTTPS port.
        // Require an explicitly configured endpoint for other Gitea ports.
        let default_https = scheme == "https"
            && (authority == host || authority.strip_suffix(":443") == Some(host));
        if !default_https
            && hosts
                .forge(host)
                .is_some_and(|(forge, _)| forge == Forge::Gitea)
        {
            return None;
        }
    }
    let (forge, host) = hosts.forge(host)?;
    repo_at(forge, host, path)
}

fn gitea_remote(site: &str, scheme: &str, authority: &str, path: &str) -> Option<Repo> {
    let (web_scheme, rest) = site.split_once("://").unwrap_or(("https", site));
    let rest = rest.trim_end_matches('/');
    let (web_authority, prefix) = rest.split_once('/').unwrap_or((rest, ""));
    if web_scheme != scheme || !authority.eq_ignore_ascii_case(web_authority) {
        return None;
    }
    let repo_path = if prefix.is_empty() {
        path
    } else {
        path.strip_prefix(prefix)?.strip_prefix('/')?
    };
    let mut repo = repo_at(Forge::Gitea, web_authority.to_ascii_lowercase(), repo_path)?;
    if scheme != "https" || !prefix.is_empty() {
        repo.gitea_site = Some(
            format!("{scheme}://{}/{prefix}", repo.host)
                .trim_end_matches('/')
                .to_string(),
        );
    }
    Some(repo)
}

/// The repo at `owner/name` (`group/…/name` on GitLab).
pub fn repo_at(forge: Forge, host: String, path: &str) -> Option<Repo> {
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = match forge {
        Forge::Gitlab => path.rsplit_once('/')?,
        Forge::Github | Forge::Gitea => path.split_once('/')?,
    };
    let segments_ok = owner.split('/').all(|s| !s.is_empty() && s != "-");
    if !segments_ok || name.is_empty() || name.contains('/') {
        return None;
    }
    // Lowercased, as forges ignore case, so remotes differing only in it match.
    Some(Repo {
        forge,
        host,
        gitea_site: None,
        owner: owner.to_ascii_lowercase(),
        name: name.to_ascii_lowercase(),
    })
}

/// A forge's CLI, as found.
pub(crate) struct Cli {
    pub forge: Forge,
    pub program: OsString,
    /// Replaces the server's `PATH`.
    pub path: Option<OsString>,
}

/// A shell naming a directory of fake forge CLIs, for tests.
#[cfg(test)]
pub(crate) const TEST_CLIS: &str = "test-clis:";

/// Finds a forge's CLI as plan limits find agent CLIs.
pub(crate) async fn cli(shell: &str, forge: Forge) -> Option<Cli> {
    use crate::agent_limits::{programs_paths, AskShell};
    // Tests name a directory of fake CLIs as the shell.
    #[cfg(test)]
    if let Some(dir) = shell.strip_prefix(TEST_CLIS) {
        let program = Path::new(dir).join(forge.program()).into_os_string();
        return Some(Cli {
            forge,
            program,
            path: None,
        });
    }
    let name = OsString::from(forge.program());
    // Polling never starts a shell after the first time; the Health tab can.
    let [path] = programs_paths(shell, [name.clone()], AskShell::Once).await;
    let search = path.clone().or_else(|| std::env::var_os("PATH"))?;
    let program = crate::agent_limits::find_in(&name, &search)?;
    Some(Cli {
        forge,
        program: program.into_os_string(),
        path,
    })
}

impl Cli {
    /// A command that never prompts, and names its host and repository itself
    /// rather than taking them from the environment.
    pub fn command(&self, dir: &Path) -> Command {
        let mut command = Command::new(&self.program);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        command.env("NO_COLOR", "1");
        match self.forge {
            Forge::Github => {
                command
                    .env("GH_PROMPT_DISABLED", "1")
                    .env("GH_NO_UPDATE_NOTIFIER", "1")
                    .env("GH_SPINNER_DISABLED", "1")
                    .env_remove("GH_REPO");
            }
            Forge::Gitlab => {
                command
                    .env("GLAB_NO_PROMPT", "1")
                    .env("GLAB_CHECK_UPDATE", "0")
                    .env("GLAB_SEND_TELEMETRY", "0")
                    .env("GLAB_DISPLAY_HYPERLINKS", "0");
                for var in [
                    "GITLAB_HOST",
                    "GITLAB_URI",
                    "GITLAB_URL",
                    "GL_HOST",
                    "GITLAB_REPO",
                ] {
                    command.env_remove(var);
                }
            }
            Forge::Gitea => {
                command
                    .env("GITEA_CLI_NO_UPDATE_NOTIFIER", "1")
                    .env("GITEA_CLI_COLOR", "never")
                    // gt uses these host variables to scope GITEA_TOKEN.
                    // Every request selects its own instance explicitly.
                    .env_remove("GITEA_CLI_REPO");
            }
        }
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command
    }
}

/// What a CLI printed, or its first line of errors.
pub(crate) struct Output {
    pub success: bool,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

pub(crate) async fn run(
    mut command: Command,
    what: &str,
    timeout: Duration,
) -> Result<Output, String> {
    let output = tokio::time::timeout(timeout, command.output())
        .await
        .map_err(|_| format!("{what} timed out"))?
        .map_err(|e| format!("Could not run {what}: {e}"))?;
    Ok(Output {
        success: output.status.success(),
        stdout: output.stdout,
        stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
    })
}

impl Output {
    /// The error to report for a failed command.
    pub fn error(&self, what: &str) -> String {
        let message = self
            .stderr
            .lines()
            .find(|line| !line.trim().is_empty())
            .unwrap_or("")
            .trim();
        if message.is_empty() {
            format!("{what} failed")
        } else {
            format!("{what}: {message}")
        }
    }
}

/// A command's output, or its error.
pub(crate) async fn text(
    command: Command,
    what: &str,
    timeout: Duration,
) -> Result<String, String> {
    let output = run(command, what, timeout).await?;
    if !output.success {
        return Err(output.error(what));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// A GraphQL reply, which errors print on stdout with a failing status.
pub(crate) fn graphql_reply(output: Output, what: &str) -> Result<Value, String> {
    if let Ok(reply) = serde_json::from_slice::<Value>(&output.stdout) {
        return Ok(reply);
    }
    let error = output.error(what);
    Err(if output.success {
        format!("{what}: no reply")
    } else {
        error
    })
}

pub(crate) fn graphql_error(reply: &Value) -> String {
    reply
        .pointer("/errors/0/message")
        .and_then(Value::as_str)
        .unwrap_or("no repository in the reply")
        .to_string()
}

/// A task's pull request as its forge reports it.
pub(crate) struct Viewed {
    pub pr: TaskPr,
    /// The forge has worked out whether it conflicts with its base.
    pub mergeable_known: bool,
}

/// A URL path segment, keeping slashes.
pub fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// A URL component, slashes too.
pub fn encode_component(text: &str) -> String {
    encode_path(text).replace('/', "%2F")
}

/// The scheme and host of a URL (`https://host`), and its path.
pub fn split_url(url: &str) -> Option<(&str, &str)> {
    let (_, rest) = url.split_once("://")?;
    let host_end = rest.find('/').unwrap_or(rest.len());
    let origin_len = url.len() - rest.len() + host_end;
    Some((
        &url[..origin_len],
        url[origin_len..].trim_start_matches('/'),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(forge: Forge, host: &str, owner: &str, name: &str) -> Repo {
        Repo {
            forge,
            host: host.into(),
            gitea_site: None,
            owner: owner.into(),
            name: name.into(),
        }
    }

    #[test]
    fn parses_remote_urls() {
        let none = Hosts::default();
        for url in [
            "https://github.com/o/r.git",
            "https://user@github.com/o/r",
            "https://github.com/o/r/",
            "git@github.com:o/r.git",
            "github.com:o/r",
            "ssh://git@github.com/o/r.git",
            "ssh://git@ssh.github.com:443/o/r.git",
            "git@github.com-work:o/r.git",
        ] {
            assert_eq!(
                parse_remote_url(url, &none),
                Some(repo(Forge::Github, "github.com", "o", "r")),
                "{url}"
            );
        }
        // Enterprise hosts only when configured.
        let hosts = Hosts {
            github: vec!["GitHub.Example.com".into()],
            ..Hosts::default()
        };
        assert_eq!(
            parse_remote_url("git@github.example.com:o/r.git", &hosts)
                .unwrap()
                .host,
            "github.example.com"
        );
        assert_eq!(
            parse_remote_url("git@github.example.com:o/r.git", &none),
            None
        );
        assert_eq!(
            parse_remote_url("https://evilgithub.invalid/o/r", &hosts),
            None
        );
        for url in [
            "git@bitbucket.org:o/r.git",
            "https://github.com/o",
            "/srv/git/r.git",
            "../r.git",
            "file:///github/o/r",
            "https://github.com/o/r/tree/main",
        ] {
            assert_eq!(parse_remote_url(url, &hosts), None, "{url}");
        }
    }

    #[test]
    fn tells_forges_apart() {
        let hosts = Hosts {
            gitlab: vec!["git.work.example".into()],
            gitea: vec!["code.example.org".into()],
            ..Hosts::default()
        };
        assert_eq!(
            parse_remote_url("git@gitlab.com:Group/Sub/Proj.git", &hosts),
            Some(repo(Forge::Gitlab, "gitlab.com", "group/sub", "proj"))
        );
        assert_eq!(
            parse_remote_url("ssh://git@altssh.gitlab.com:443/g/p.git", &hosts),
            Some(repo(Forge::Gitlab, "gitlab.com", "g", "p"))
        );
        assert_eq!(
            parse_remote_url("https://git.work.example/a/b/c", &hosts),
            Some(repo(Forge::Gitlab, "git.work.example", "a/b", "c"))
        );
        assert_eq!(
            parse_remote_url("https://gitea.com/o/r.git", &hosts),
            Some(repo(Forge::Gitea, "gitea.com", "o", "r"))
        );
        assert_eq!(
            parse_remote_url("git@code.example.org:o/r.git", &hosts),
            Some(repo(Forge::Gitea, "code.example.org", "o", "r"))
        );
        // Gitea has no nested owners.
        assert_eq!(parse_remote_url("https://gitea.com/a/b/c", &hosts), None);
        assert_eq!(parse_remote_url("https://gitlab.com/a//c", &hosts), None);
        let gitlab = repo(Forge::Gitlab, "gitlab.com", "a/b", "c");
        assert_eq!(gitlab.slug(), "https://gitlab.com/a/b/c");
        let github = repo(Forge::Github, "github.com", "o", "r");
        assert_eq!(github.slug(), "github.com/o/r");
    }

    #[test]
    fn keeps_configured_gitea_web_endpoints() {
        let hosts = Hosts {
            gitea: vec![
                "http://code.example:3000/git".into(),
                "code.example:8443".into(),
            ],
            ..Hosts::default()
        };
        for site in ["http://code.example:3000/git", "https://code.example:8443"] {
            let repo = parse_remote_url(&format!("{site}/o/r.git"), &hosts).unwrap();
            assert_eq!(repo.forge, Forge::Gitea);
            assert_eq!(repo.url(), format!("{site}/o/r"));
        }
        for url in [
            "https://code.example:3000/git/o/r.git",
            "http://code.example:3000/git-other/o/r.git",
            "http://gitea.com/o/r.git",
        ] {
            assert_eq!(parse_remote_url(url, &hosts), None, "{url}");
        }
    }

    #[test]
    fn splits_and_encodes_urls() {
        assert_eq!(
            split_url("https://h.example:3000/a/b/pulls/7"),
            Some(("https://h.example:3000", "a/b/pulls/7"))
        );
        assert_eq!(split_url("https://h"), Some(("https://h", "")));
        assert_eq!(encode_component("a/b c"), "a%2Fb%20c");
    }
}
