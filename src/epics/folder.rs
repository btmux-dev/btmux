//! An epic's docs folder: a Git repository btmux commits to as itself, so
//! it needs no user Git config. Run off every lock.

use std::collections::BTreeMap;
use std::path::{Component, Path};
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

/// What Git operation the folder is in the middle of, if any (a merge,
/// rebase, cherry-pick, or revert, or unmerged paths), which btmux leaves
/// to whoever started it.
pub async fn busy(dir: &Path) -> Result<Option<&'static str>, String> {
    let git_dir = dir.join(".git");
    for (name, what) in [
        ("MERGE_HEAD", "a merge"),
        ("rebase-merge", "a rebase"),
        ("rebase-apply", "a rebase"),
        ("CHERRY_PICK_HEAD", "a cherry-pick"),
        ("REVERT_HEAD", "a revert"),
        ("sequencer", "a revert or cherry-pick"),
    ] {
        if tokio::fs::symlink_metadata(git_dir.join(name))
            .await
            .is_ok()
        {
            return Ok(Some(what));
        }
    }
    let unmerged = git(dir, &["ls-files", "-u", "-z"]).await?;
    Ok((!unmerged.is_empty()).then_some("a merge (unmerged paths)"))
}

/// The full hash of `commit` if it is in the folder's history (HEAD or
/// an ancestor of it).
pub async fn in_history(dir: &Path, commit: &str) -> Result<String, String> {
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
    Ok(full)
}

/// Reverts `commit` with a new commit: refused for the folder's first
/// commit, one outside its history, and one later edits conflict with.
/// Run under the folder's Git lock with no operation in progress (`busy`).
pub async fn revert(dir: &Path, commit: &str) -> Result<(), String> {
    let full = in_history(dir, commit).await?;
    let parents = git(dir, &["rev-list", "--parents", "-n", "1", &full]).await?;
    let parents = String::from_utf8_lossy(&parents).split_whitespace().count() - 1;
    if parents == 0 {
        return Err("The epic's first commit can't be reverted".into());
    }
    if let Some(what) = busy(dir).await? {
        return Err(format!("The epic's folder is in the middle of {what}"));
    }
    let mut args = vec!["revert", "--no-edit"];
    // A merge (an accepted compaction) reverts to its first parent.
    if parents > 1 {
        args.extend(["-m", "1"]);
    }
    args.push(&full);
    if let Err(error) = git(dir, &args).await {
        // Only the revert started here, as none was in progress.
        if busy(dir).await.ok().flatten().is_some() {
            let _ = git(dir, &["revert", "--abort"]).await;
        }
        return Err(format!(
            "Can't revert {}: later edits conflict with it ({error})",
            &full[..12]
        ));
    }
    Ok(())
}

/// Creates the doc `doc` (a checked path in the folder), headed by its
/// name, and commits it; refused if it exists or Git ignores it. Run under
/// the folder's Git lock.
pub async fn create_doc(dir: &Path, doc: &str) -> Result<(), String> {
    let parts: Vec<&str> = doc.split('/').collect();
    for part in &parts {
        if part.starts_with('.') {
            return Err(format!("{doc} is hidden: name it without a leading dot"));
        }
        // One plain name on this platform: no root, drive, or separator.
        let mut components = Path::new(part).components();
        let plain = matches!(
            (components.next(), components.next()),
            (Some(Component::Normal(name)), None) if name == std::ffi::OsStr::new(part)
        );
        if !plain {
            return Err(format!("{doc:?} isn't a path in the epic's folder"));
        }
    }
    let mut ignored = command(dir);
    ignored.args(["check-ignore", "-q", "--", doc]);
    match run(ignored).await?.status.code() {
        Some(1) => {}
        Some(0) => return Err(format!("{doc} is ignored by the folder's .gitignore")),
        _ => return Err(format!("Can't tell whether Git ignores {doc}")),
    }
    // Folders one at a time, never through a symlink or out of the folder.
    let mut path = dir.to_path_buf();
    for part in &parts[..parts.len() - 1] {
        path.push(part);
        match tokio::fs::symlink_metadata(&path).await {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(format!("{} isn't a folder", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tokio::fs::create_dir(&path)
                    .await
                    .map_err(|e| format!("Can't create {}: {e}", path.display()))?;
            }
            Err(e) => return Err(format!("Can't read {}: {e}", path.display())),
        }
    }
    let inside = match (
        tokio::fs::canonicalize(&path).await,
        tokio::fs::canonicalize(dir).await,
    ) {
        (Ok(parent), Ok(dir)) => parent.starts_with(dir),
        _ => false,
    };
    if !inside {
        return Err(format!("{doc} isn't in the epic's folder"));
    }
    path.push(parts[parts.len() - 1]);
    let name = parts[parts.len() - 1].trim_end_matches(".md");
    // Never an existing file or symlink.
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .await
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::AlreadyExists => format!("{doc} exists already"),
            _ => format!("Can't create {doc}: {e}"),
        })?;
    file.write_all(format!("# {name}\n").as_bytes())
        .await
        .map_err(|e| format!("Can't write {doc}: {e}"))?;
    drop(file);
    let committed = match commit(dir, &format!("Add {doc}")).await {
        Ok(committed) => committed,
        Err(error) => {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(error);
        }
    };
    let mut tracked = command(dir);
    tracked.args(["cat-file", "-e", &format!("HEAD:{doc}")]);
    if committed && run(tracked).await?.status.success() {
        return Ok(());
    }
    let _ = tokio::fs::remove_file(&path).await;
    Err(format!("Git didn't commit {doc}"))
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

/// Where compactions' worktrees go, in the epics' root: not a number, so
/// the watcher takes no epic's edits from them.
pub const COMPACTIONS: &str = ".compactions";

fn path_arg(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("{} isn't UTF-8", path.display()))
}

async fn branch_exists(dir: &Path, branch: &str) -> bool {
    let reference = format!("refs/heads/{branch}");
    git(dir, &["rev-parse", "--verify", "-q", &reference])
        .await
        .is_ok()
}

/// Adds a worktree of `dir` at `path` on `branch`, made from `base` unless
/// the branch exists. Nothing if the worktree is there already. Run under
/// the folder's Git lock.
pub async fn add_worktree(dir: &Path, path: &Path, branch: &str, base: &str) -> Result<(), String> {
    if path.join(".git").exists() {
        return Ok(());
    }
    // Forgets one whose folder went.
    let _ = git(dir, &["worktree", "prune"]).await;
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("Can't create {}: {e}", parent.display()))?;
    }
    let at = path_arg(path)?;
    if branch_exists(dir, branch).await {
        git(dir, &["worktree", "add", "-q", at, branch]).await?;
    } else {
        git(dir, &["worktree", "add", "-q", "-b", branch, at, base]).await?;
    }
    Ok(())
}

/// Removes the worktree at `path` and deletes `branch`, whatever they hold.
/// Run under the folder's Git lock.
pub async fn remove_worktree(dir: &Path, path: &Path, branch: &str) -> Result<(), String> {
    if path.exists() {
        let at = path_arg(path)?;
        let _ = git(dir, &["worktree", "remove", "--force", "--force", at]).await;
    }
    // Not a worktree Git knows, or left behind.
    if path.exists() {
        tokio::fs::remove_dir_all(path)
            .await
            .map_err(|e| format!("Can't remove {}: {e}", path.display()))?;
    }
    if dir.join(".git").exists() {
        let _ = git(dir, &["worktree", "prune"]).await;
        if branch_exists(dir, branch).await {
            git(dir, &["branch", "-q", "-D", branch]).await?;
        }
    }
    Ok(())
}

/// Commits what the worktree at `path` changed since `base` as one commit
/// on `base`, unless it is one already; returns its head, `base` if nothing
/// changed. Run under the folder's Git lock.
pub async fn squash_worktree(path: &Path, base: &str, message: &str) -> Result<String, String> {
    let status = git(path, &["status", "--porcelain", "-z"]).await?;
    let ahead = git(path, &["rev-list", "--count", &format!("{base}..HEAD")]).await?;
    let ahead: u64 = String::from_utf8_lossy(&ahead)
        .trim()
        .parse()
        .unwrap_or(u64::MAX);
    let parent = git(path, &["rev-parse", "-q", "--verify", "HEAD~1"])
        .await
        .ok();
    let on_base = match ahead {
        0 => true,
        1 => parent.is_some_and(|p| String::from_utf8_lossy(&p).trim() == base),
        _ => false,
    };
    if !status.is_empty() || !on_base {
        git(path, &["reset", "-q", "--soft", base]).await?;
        commit(path, message).await?;
    }
    head(path)
        .await
        .ok_or_else(|| "The compaction's worktree has no commit".into())
}

/// A commit whose diff from its parent, `from`, is what `to` changed since:
/// for showing a range as one commit. Nothing refers to it.
pub async fn range_commit(dir: &Path, from: &str, to: &str) -> Result<String, String> {
    let tree = format!("{to}^{{tree}}");
    let out = git(dir, &["commit-tree", &tree, "-p", from, "-m", "Range"]).await?;
    Ok(String::from_utf8_lossy(&out).trim().to_string())
}

/// Which side a conflicting doc takes when a compaction is accepted.
#[derive(
    serde::Serialize, serde::Deserialize, Clone, Copy, PartialEq, Eq, Debug, schemars::JsonSchema,
)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS, utoipa::ToSchema))]
pub enum Resolution {
    /// The folder's, with edits made during the compaction; its compaction is dropped.
    Current,
    /// The compaction's; edits made to it meanwhile are dropped.
    Compacted,
}

#[derive(Debug, PartialEq)]
pub enum Merge {
    /// Whether it changed anything.
    Merged(bool),
    /// Docs both changed, unresolved: nothing was merged.
    Conflicts(Vec<String>),
}

/// The unmerged paths, each with the stages it has.
async fn unmerged(dir: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let out = git(dir, &["ls-files", "-u", "-z"]).await?;
    let mut paths: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in out.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let entry = String::from_utf8_lossy(entry);
        let Some((meta, path)) = entry.split_once('\t') else {
            continue;
        };
        let stage = meta.rsplit(' ').next().and_then(|s| s.parse().ok());
        if let Some(stage) = stage {
            paths.entry(path.to_string()).or_default().push(stage);
        }
    }
    Ok(paths)
}

async fn stage_text(dir: &Path, stage: u8, path: &str) -> Option<Vec<u8>> {
    git(dir, &["show", &format!(":{stage}:{path}")]).await.ok()
}

/// Undoes a squash merge that stopped, leaving edits it didn't touch.
async fn abort_squash(dir: &Path) {
    let _ = git(dir, &["reset", "-q", "--merge"]).await;
    let _ = tokio::fs::remove_file(dir.join(".git").join("SQUASH_MSG")).await;
}

/// Merges `branch` into the folder as one commit (a squash merge), keeping
/// what the folder changed meanwhile. A doc both changed takes its side in
/// `resolutions`; one the folder only appended to (a log entry) gets the
/// compacted text with the appended part after it. With any other conflict,
/// nothing is merged. Run under the folder's Git lock with no operation in
/// progress (`busy`) and no pending edits.
pub async fn merge_squash(
    dir: &Path,
    branch: &str,
    message: &str,
    resolutions: &BTreeMap<String, Resolution>,
) -> Result<Merge, String> {
    let mut merge = command(dir);
    merge.args(["merge", "--squash", "-q", branch]);
    let output = run(merge).await?;
    if !output.status.success() {
        let conflicts = match unmerged(dir).await {
            Ok(conflicts) if !conflicts.is_empty() => conflicts,
            Ok(_) => {
                abort_squash(dir).await;
                return Err(failed(&output));
            }
            Err(error) => {
                abort_squash(dir).await;
                return Err(error);
            }
        };
        let mut resolved: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        for (path, stages) in &conflicts {
            let text = match resolutions.get(path) {
                Some(side) => {
                    let stage = match side {
                        Resolution::Current => 2,
                        Resolution::Compacted => 3,
                    };
                    // Missing: that side deleted it.
                    if stages.contains(&stage) {
                        stage_text(dir, stage, path).await
                    } else {
                        None
                    }
                }
                None => match appended(dir, path, stages).await {
                    Some(text) => Some(text),
                    None => {
                        abort_squash(dir).await;
                        return Ok(Merge::Conflicts(conflicts.into_keys().collect()));
                    }
                },
            };
            match text {
                Some(text) => {
                    resolved.insert(path.clone(), text);
                }
                None => {
                    let literal = format!(":(literal){path}");
                    if let Err(error) =
                        git(dir, &["rm", "-q", "-f", "--ignore-unmatch", "--", &literal]).await
                    {
                        abort_squash(dir).await;
                        return Err(error);
                    }
                }
            }
        }
        for (path, text) in resolved {
            let file = dir.join(&path);
            let written = tokio::fs::write(&file, text)
                .await
                .map_err(|e| format!("Can't write {}: {e}", file.display()));
            let added = match written {
                Ok(()) => git(dir, &["add", "--", &format!(":(literal){path}")])
                    .await
                    .map(drop),
                Err(error) => Err(error),
            };
            if let Err(error) = added {
                abort_squash(dir).await;
                return Err(error);
            }
        }
    }
    let committed = commit(dir, message).await;
    let _ = tokio::fs::remove_file(dir.join(".git").join("SQUASH_MSG")).await;
    match committed {
        Ok(changed) => Ok(Merge::Merged(changed)),
        Err(error) => {
            abort_squash(dir).await;
            Err(error)
        }
    }
}

/// For a doc the folder only appended to since the compaction began: the
/// compacted text, then what was appended.
async fn appended(dir: &Path, path: &str, stages: &[u8]) -> Option<Vec<u8>> {
    if stages != [1, 2, 3] {
        return None;
    }
    let base = stage_text(dir, 1, path).await?;
    let current = stage_text(dir, 2, path).await?;
    let compacted = stage_text(dir, 3, path).await?;
    let added = current.strip_prefix(base.as_slice())?;
    let added = String::from_utf8_lossy(added);
    let added = added.trim_start_matches('\n');
    let mut text = String::from_utf8_lossy(&compacted).trim_end().to_string();
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(added);
    Some(text.into_bytes())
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

    #[tokio::test]
    async fn history_is_head_only() {
        let root = crate::epics::Scratch::new();
        let dir = root.path().join("1");
        let first = create(&dir, "Ship it", "").await.unwrap();
        // A commit on another branch, as a compaction's would be.
        git(&dir, &["checkout", "-q", "-b", "side"]).await.unwrap();
        std::fs::write(dir.join("side.md"), "x").unwrap();
        assert!(commit(&dir, "Side").await.unwrap());
        let side = head(&dir).await.unwrap();
        git(&dir, &["checkout", "-q", "main"]).await.unwrap();
        assert_eq!(in_history(&dir, &first).await.unwrap(), first);
        assert_eq!(in_history(&dir, &first[..8]).await.unwrap(), first);
        for refused in [side.as_str(), "HEAD", "--all", "0123456789"] {
            assert!(in_history(&dir, refused).await.is_err(), "{refused}");
        }
        assert!(revert(&dir, &side).await.is_err());
        let ids = |log: crate::file_git::GitLogResult| {
            log.commits.into_iter().map(|c| c.id).collect::<Vec<_>>()
        };
        let all = ids(crate::file_git::git_log(&dir, 10).await.unwrap());
        assert_eq!(all, [side.clone(), first.clone()]);
        let heads = ids(crate::file_git::git_head_log(&dir, 10).await.unwrap());
        assert_eq!(heads, [first]);
    }
}
