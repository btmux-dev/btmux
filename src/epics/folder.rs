//! An epic's docs folder: a Git repository btmux commits to as itself, so
//! it needs no user Git config. Run off every lock.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(60);
const NAME: &str = "btmux";
const EMAIL: &str = "btmux@localhost";
/// Where prompts too long for an argument go (see `context::prompt_file`).
pub const PROMPTS: &str = ".prompts";
/// btmux's own log of finished tasks.
pub const LOG: &str = "log.md";
pub const INDEX: &str = "index.md";

fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    // No user or system config: no signing, hooks, or templates.
    let null = if cfg!(windows) { "NUL" } else { "/dev/null" };
    // Not a repository the server's environment names.
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_NAMESPACE",
        "GIT_CEILING_DIRECTORIES",
        "GIT_DISCOVERY_ACROSS_FILESYSTEM",
        "GIT_CONFIG",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(name);
    }
    command
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotepath=false"])
        .env("GIT_CONFIG_GLOBAL", null)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", NAME)
        .env("GIT_AUTHOR_EMAIL", EMAIL)
        .env("GIT_COMMITTER_NAME", NAME)
        .env("GIT_COMMITTER_EMAIL", EMAIL)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command
}

async fn run(mut command: Command) -> Result<std::process::Output, String> {
    tokio::time::timeout(GIT_TIMEOUT, command.output())
        .await
        .map_err(|_| "git timed out".to_string())?
        .map_err(|e| format!("Could not run git: {e}"))
}

fn failed(output: &std::process::Output) -> String {
    let message = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if message.is_empty() {
        "git failed".into()
    } else {
        format!("git: {message}")
    }
}

async fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = command(dir);
    command.args(args);
    let output = run(command).await?;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failed(&output))
    }
}

/// Creates the folder with `index.md` (the title and `body`), an empty
/// `log.md`, and a `.gitignore` for prompt files, as its first commit.
pub async fn create(dir: &Path, title: &str, body: &str) -> Result<String, String> {
    if let Some(parent) = dir.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Can't create {}: {e}", parent.display()))?;
    }
    // Never another epic's folder.
    tokio::fs::create_dir(dir)
        .await
        .map_err(|e| format!("Can't create {}: {e}", dir.display()))?;
    let made = fill(dir, title, body).await;
    if made.is_err() {
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
    made
}

async fn fill(dir: &Path, title: &str, body: &str) -> Result<String, String> {
    let mut index = format!("# {title}\n");
    if !body.trim().is_empty() {
        index.push('\n');
        index.push_str(body.trim_end());
        index.push('\n');
    }
    let write = |name: &str, text: String| {
        let path = dir.join(name);
        async move {
            tokio::fs::write(&path, text)
                .await
                .map_err(|e| format!("Can't write {}: {e}", path.display()))
        }
    };
    write(INDEX, index).await?;
    write(LOG, String::new()).await?;
    write(".gitignore", format!("{PROMPTS}/\n")).await?;
    git(dir, &["init", "-q"]).await?;
    git(dir, &["symbolic-ref", "HEAD", "refs/heads/main"]).await?;
    commit(dir, "Create the epic").await?;
    head(dir)
        .await
        .ok_or_else(|| "The epic's folder has no commit".into())
}

/// Commits every change in the folder with `message`. Returns whether there
/// was any.
pub async fn commit(dir: &Path, message: &str) -> Result<bool, String> {
    git(dir, &["add", "-A"]).await?;
    let mut quiet = command(dir);
    quiet.args(["diff", "--cached", "--quiet"]);
    let output = run(quiet).await?;
    match output.status.code() {
        Some(0) => return Ok(false),
        Some(1) => {}
        _ => return Err(failed(&output)),
    }
    git(dir, &["commit", "-q", "--no-verify", "-m", message]).await?;
    Ok(true)
}

/// The staged paths, for naming a commit of people's edits.
pub async fn changed(dir: &Path) -> Result<Vec<String>, String> {
    git(dir, &["add", "-A"]).await?;
    let out = git(dir, &["diff", "--cached", "--name-only", "-z"]).await?;
    Ok(out
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect())
}

pub async fn head(dir: &Path) -> Option<String> {
    let out = git(dir, &["rev-parse", "--verify", "-q", "HEAD^{commit}"])
        .await
        .ok()?;
    let head = String::from_utf8_lossy(&out).trim().to_string();
    (!head.is_empty()).then_some(head)
}

/// The `.md` docs at `commit`, by path, as UTF-8 (lossily).
pub async fn docs_at(dir: &Path, commit: &str) -> Result<BTreeMap<String, String>, String> {
    let listed = git(dir, &["ls-tree", "-r", "-z", "--name-only", commit]).await?;
    let paths: Vec<String> = listed
        .split(|b| *b == 0)
        .filter_map(|p| std::str::from_utf8(p).ok())
        .filter(|p| p.ends_with(".md") && !p.contains('\n'))
        .map(str::to_owned)
        .collect();
    if paths.is_empty() {
        return Ok(BTreeMap::new());
    }
    let mut batch = command(dir);
    batch.args(["cat-file", "--batch"]).stdin(Stdio::piped());
    let mut child = batch
        .spawn()
        .map_err(|e| format!("Could not run git: {e}"))?;
    let mut input = String::new();
    for path in &paths {
        input.push_str(&format!("{commit}:{path}\n"));
    }
    let mut stdin = child.stdin.take().ok_or("git has no stdin")?;
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(input.as_bytes()).await;
    });
    let output = tokio::time::timeout(GIT_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "git timed out".to_string())?
        .map_err(|e| format!("Could not run git: {e}"))?;
    let _ = writer.await;
    if !output.status.success() {
        return Err(failed(&output));
    }
    let mut out = &output.stdout[..];
    let mut docs = BTreeMap::new();
    for path in paths {
        let end = out
            .iter()
            .position(|b| *b == b'\n')
            .ok_or("Short git output")?;
        let header = std::str::from_utf8(&out[..end]).map_err(|e| e.to_string())?;
        out = &out[end + 1..];
        let mut fields = header.split(' ');
        let size: usize = match (fields.next(), fields.next(), fields.next()) {
            (Some(_), Some("blob"), Some(size)) => size.parse().map_err(|_| "Bad git output")?,
            _ => continue,
        };
        if out.len() < size {
            return Err("Short git output".into());
        }
        docs.insert(path, String::from_utf8_lossy(&out[..size]).into_owned());
        out = out.get(size + 1..).unwrap_or_default();
    }
    Ok(docs)
}

/// Reverts `commit` with a new commit: refused for the folder's first
/// commit, one outside its history, and one later edits conflict with.
pub async fn revert(dir: &Path, commit: &str) -> Result<(), String> {
    let commit = commit.trim();
    if commit.len() < 4 || !commit.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("{commit:?} isn't a commit"));
    }
    let missing = || format!("No commit {commit} in the epic's history");
    let full = git(
        dir,
        &[
            "rev-parse",
            "--verify",
            "-q",
            &format!("{commit}^{{commit}}"),
        ],
    )
    .await
    .map_err(|_| missing())?;
    let full = String::from_utf8_lossy(&full).trim().to_string();
    let mut ancestor = command(dir);
    ancestor.args(["merge-base", "--is-ancestor", &full, "HEAD"]);
    if !run(ancestor).await?.status.success() {
        return Err(missing());
    }
    let parents = git(dir, &["rev-list", "--parents", "-n", "1", &full]).await?;
    let parents = String::from_utf8_lossy(&parents).split_whitespace().count() - 1;
    if parents == 0 {
        return Err("The epic's first commit can't be reverted".into());
    }
    let mut args = vec!["revert", "--no-edit"];
    // A merge (an accepted compaction) reverts to its first parent.
    if parents > 1 {
        args.extend(["-m", "1"]);
    }
    args.push(&full);
    if let Err(error) = git(dir, &args).await {
        let _ = git(dir, &["revert", "--abort"]).await;
        return Err(format!(
            "Can't revert {}: later edits conflict with it ({error})",
            &full[..12]
        ));
    }
    Ok(())
}

/// Creates the doc `doc` (a checked path in the folder), headed by its
/// name, and commits it; refused if it exists.
pub async fn create_doc(dir: &Path, doc: &str) -> Result<(), String> {
    if doc.split('/').any(|part| part.starts_with('.')) {
        return Err(format!("{doc} is hidden: name it without a leading dot"));
    }
    let path = dir.join(doc);
    if tokio::fs::symlink_metadata(&path).await.is_ok() {
        return Err(format!("{doc} exists already"));
    }
    let parent = path.parent().unwrap_or(dir);
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|e| format!("Can't create {}: {e}", parent.display()))?;
    // Not through a symlink out of the folder.
    let inside = match (
        tokio::fs::canonicalize(parent).await,
        tokio::fs::canonicalize(dir).await,
    ) {
        (Ok(parent), Ok(dir)) => parent.starts_with(dir),
        _ => false,
    };
    if !inside {
        return Err(format!("{doc} isn't in the epic's folder"));
    }
    let name = doc
        .rsplit('/')
        .next()
        .unwrap_or(doc)
        .trim_end_matches(".md");
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await
        .map_err(|e| format!("Can't create {doc}: {e}"))?;
    file.write_all(format!("# {name}\n").as_bytes())
        .await
        .map_err(|e| format!("Can't write {doc}: {e}"))?;
    drop(file);
    commit(dir, &format!("Add {doc}")).await.map(drop)
}

/// The diff of `paths` from commit `from` to `to`.
pub async fn diff_paths(
    dir: &Path,
    from: &str,
    to: &str,
    paths: &[String],
) -> Result<String, String> {
    let mut args = vec![
        "diff".to_string(),
        "--no-color".into(),
        "--no-ext-diff".into(),
        "--no-renames".into(),
        from.into(),
        to.into(),
        "--".into(),
    ];
    args.extend(paths.iter().map(|path| format!(":(literal){path}")));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let out = git(dir, &args).await?;
    Ok(String::from_utf8_lossy(&out).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn commits_as_btmux_and_ignores_prompts() {
        let root = crate::epics::Scratch::new();
        let dir = root.path().join("1");
        let first = create(&dir, "Ship it", "The goal.").await.unwrap();
        let docs = docs_at(&dir, &first).await.unwrap();
        assert_eq!(docs["index.md"], "# Ship it\n\nThe goal.\n");
        assert_eq!(docs["log.md"], "");
        assert_eq!(docs.len(), 2);
        let author = git(&dir, &["log", "-1", "--format=%an <%ae>"])
            .await
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&author).trim(),
            "btmux <btmux@localhost>"
        );

        // Nothing to commit.
        assert!(!commit(&dir, "Nothing").await.unwrap());
        // Prompt files stay out of history.
        std::fs::create_dir(dir.join(PROMPTS)).unwrap();
        std::fs::write(dir.join(PROMPTS).join("p.md"), "x").unwrap();
        assert!(!commit(&dir, "Prompts").await.unwrap());

        std::fs::create_dir(dir.join("specs")).unwrap();
        std::fs::write(dir.join("specs/api.md"), "# API\n").unwrap();
        std::fs::write(dir.join("image.png"), [0u8, 1, 2]).unwrap();
        assert_eq!(changed(&dir).await.unwrap(), ["image.png", "specs/api.md"]);
        assert!(commit(&dir, "Add the spec").await.unwrap());
        let second = head(&dir).await.unwrap();
        assert_ne!(first, second);
        assert!(docs_at(&dir, "0123456789abcdef0123").await.is_err());
        let docs = docs_at(&dir, &second).await.unwrap();
        assert_eq!(
            docs.keys().collect::<Vec<_>>(),
            ["index.md", "log.md", "specs/api.md"]
        );
        let paths = ["specs/api.md".to_string(), "image.png".into()];
        let diff = diff_paths(&dir, &first, &second, &paths[..1])
            .await
            .unwrap();
        assert!(diff.contains("+# API"), "{diff}");
        assert!(!diff.contains("image.png"), "{diff}");
    }
}
