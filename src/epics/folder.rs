//! An epic's docs folder: a Git repository oodi commits to as itself, so
//! it needs no user Git config. Run off every lock.

use std::collections::BTreeMap;
use std::path::{Component, Path};
use std::process::Stdio;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const GIT_TIMEOUT: Duration = Duration::from_secs(60);
const NAME: &str = "oodi";
const EMAIL: &str = "oodi@localhost";
/// Where prompts too long for an argument go (see `context::prompt_file`).
pub const PROMPTS: &str = ".prompts";
/// oodi's own log of finished tasks.
pub const LOG: &str = "log.md";
pub const INDEX: &str = "index.md";

fn command(dir: &Path) -> Command {
    let mut command = Command::new("git");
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
        // No user or system config: no signing, hooks, or templates. Git for
        // Windows maps /dev/null too, and refuses NUL.
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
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
/// rebase, cherry-pick, or revert, or unmerged paths), which oodi leaves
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
    // tokio writes in the background: flush, or Git may commit it empty.
    let written = file.write_all(format!("# {name}\n").as_bytes()).await;
    if let Err(e) = written.and(file.flush().await) {
        drop(file);
        let _ = tokio::fs::remove_file(&path).await;
        return Err(format!("Can't write {doc}: {e}"));
    }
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
    let parent = parent.map(|p| String::from_utf8_lossy(&p).trim().to_string());
    let on_base = match ahead {
        // Not behind it, as a reset could leave it.
        0 => head(path).await.as_deref() == Some(base),
        1 => parent.as_deref() == Some(base),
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

/// Whether the checkout at `path` has changes not committed.
pub async fn dirty(path: &Path) -> Result<bool, String> {
    Ok(!git(path, &["status", "--porcelain", "-z"])
        .await?
        .is_empty())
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

/// What merging a compaction would make.
#[derive(Debug, PartialEq)]
pub enum Merged {
    /// The commit to apply on the folder's head; none if that has it all.
    Commit(Option<String>),
    /// Docs both changed that need a side: nothing was made.
    Conflicts(Vec<String>),
}

/// Runs git with `input` on stdin.
async fn git_stdin(dir: &Path, args: &[&str], input: Vec<u8>) -> Result<Vec<u8>, String> {
    let mut command = command(dir);
    command.args(args).stdin(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|e| format!("Could not run git: {e}"))?;
    let mut stdin = child.stdin.take().ok_or("git has no stdin")?;
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(&input).await;
    });
    let output = tokio::time::timeout(GIT_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| "git timed out".to_string())?
        .map_err(|e| format!("Could not run git: {e}"))?;
    let _ = writer.await;
    if output.status.success() {
        Ok(output.stdout)
    } else {
        Err(failed(&output))
    }
}

/// `path`'s mode and blob at `commit`, if it has it.
async fn entry_at(
    dir: &Path,
    commit: &str,
    path: &str,
) -> Result<Option<(String, String)>, String> {
    let out = git(dir, &["ls-tree", "-z", commit, "--", path]).await?;
    for entry in out.split(|b| *b == 0).filter(|e| !e.is_empty()) {
        let entry = String::from_utf8_lossy(entry);
        let Some((meta, name)) = entry.split_once('\t') else {
            continue;
        };
        let mut fields = meta.split(' ');
        if let (Some(mode), Some("blob"), Some(oid)) = (fields.next(), fields.next(), fields.next())
        {
            if name == path {
                return Ok(Some((mode.to_string(), oid.to_string())));
            }
        }
    }
    Ok(None)
}

async fn text_at(dir: &Path, commit: &str, path: &str) -> Option<Vec<u8>> {
    git(dir, &["cat-file", "blob", &format!("{commit}:{path}")])
        .await
        .ok()
}

/// The paths commit `to` changes since `from`, every file, renames as a
/// deletion and an addition.
pub async fn changed_between(dir: &Path, from: &str, to: &str) -> Result<Vec<String>, String> {
    let out = git(
        dir,
        &["diff", "--name-only", "-z", "--no-renames", from, to, "--"],
    )
    .await?;
    Ok(out
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect())
}

/// Merges `head`, a compaction begun at `base`, with `current`, the
/// folder's head, in Git's object store, never its checkout. A doc both
/// changed takes its side in `resolutions`, which the caller gives only for
/// `current`; the log, if the folder only appended task entries to it, gets
/// the compacted text with them after it. Returns a commit on `current`
/// (`message`), none if `current` has it all. Needs Git 2.38, as task
/// conflict checks do. Run under the folder's Git lock.
pub async fn merge_compaction(
    dir: &Path,
    base: &str,
    current: &str,
    head: &str,
    message: &str,
    resolutions: &BTreeMap<String, Resolution>,
) -> Result<Merged, String> {
    // Then `base`, `head`'s parent, is the merge base Git finds: no need
    // for `--merge-base`, which takes Git 2.40.
    let mut ancestor = command(dir);
    ancestor.args(["merge-base", "--is-ancestor", base, current]);
    if !run(ancestor).await?.status.success() {
        return Err(
            "The folder's history no longer holds the commit the compaction began from: \
discard it and compact again"
                .into(),
        );
    }
    let mut merge = command(dir);
    merge.args([
        "merge-tree",
        "--write-tree",
        "-z",
        "--name-only",
        "--no-messages",
        current,
        head,
    ]);
    let output = run(merge).await?;
    let clean = match output.status.code() {
        Some(0) => true,
        Some(1) => false,
        _ => return Err(failed(&output)),
    };
    let mut fields = output
        .stdout
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .map(|f| String::from_utf8_lossy(f).trim().to_string());
    let tree = fields.next().ok_or("git merge-tree made no tree")?;
    let conflicts: std::collections::BTreeSet<String> = if clean {
        Default::default()
    } else {
        fields.collect()
    };
    // Each conflict's mode and blob, or none to delete it.
    let mut resolved: Vec<(String, Option<(String, String)>)> = Vec::new();
    let mut need_side = Vec::new();
    for path in &conflicts {
        if let Some(text) = appended_log(dir, base, current, head, path).await {
            let oid = git_stdin(dir, &["hash-object", "-w", "--stdin"], text).await?;
            let oid = String::from_utf8_lossy(&oid).trim().to_string();
            resolved.push((path.clone(), Some(("100644".into(), oid))));
        } else {
            need_side.push(path.clone());
        }
    }
    if need_side.iter().any(|path| !resolutions.contains_key(path)) {
        return Ok(Merged::Conflicts(need_side));
    }
    for path in need_side {
        let side = match resolutions[&path] {
            Resolution::Current => current,
            Resolution::Compacted => head,
        };
        resolved.push((path.clone(), entry_at(dir, side, &path).await?));
    }
    let tree = if resolved.is_empty() {
        tree
    } else {
        resolve_tree(dir, &tree, &resolved).await?
    };
    let current_tree = git(dir, &["rev-parse", &format!("{current}^{{tree}}")]).await?;
    if String::from_utf8_lossy(&current_tree).trim() == tree {
        return Ok(Merged::Commit(None));
    }
    let commit = git(dir, &["commit-tree", &tree, "-p", current, "-m", message]).await?;
    Ok(Merged::Commit(Some(
        String::from_utf8_lossy(&commit).trim().to_string(),
    )))
}

/// `tree` with `entries` set, in a scratch index.
async fn resolve_tree(
    dir: &Path,
    tree: &str,
    entries: &[(String, Option<(String, String)>)],
) -> Result<String, String> {
    let index = dir.join(".git").join("oodi-merge-index");
    let _ = tokio::fs::remove_file(&index).await;
    let in_index = |args: &[&str]| {
        let mut command = command(dir);
        command.env("GIT_INDEX_FILE", &index).args(args);
        async move {
            let output = run(command).await?;
            if output.status.success() {
                Ok(output.stdout)
            } else {
                Err(failed(&output))
            }
        }
    };
    let made = async {
        in_index(&["read-tree", tree]).await?;
        for (path, entry) in entries {
            match entry {
                Some((mode, oid)) => {
                    let info = format!("{mode},{oid},{path}");
                    in_index(&["update-index", "--add", "--cacheinfo", &info]).await?;
                }
                None => {
                    in_index(&["update-index", "--force-remove", "--", path]).await?;
                }
            }
        }
        let tree = in_index(&["write-tree"]).await?;
        Ok::<_, String>(String::from_utf8_lossy(&tree).trim().to_string())
    }
    .await;
    let _ = tokio::fs::remove_file(&index).await;
    made
}

/// Makes `commit`, a child of `current`, the folder's head and updates its
/// checkout. Refused, changing nothing, if an edit not yet committed touches
/// a file it changes. Run under the folder's Git lock.
pub async fn apply(dir: &Path, current: &str, commit: &str) -> Result<(), String> {
    git(dir, &["read-tree", "-m", "-u", current, commit])
        .await
        .map_err(|error| format!("A doc it changes was edited just now: try again ({error})"))?;
    // Only if no one moved it; the checkout then shows the compaction as
    // an edit, which the watcher commits.
    git(
        dir,
        &[
            "update-ref",
            "-m",
            "oodi: accept compaction",
            "HEAD",
            commit,
            current,
        ],
    )
    .await
    .map(drop)
}

/// Whether the folder holds `commit`, made by `merge_compaction`: it is in
/// its history, or every file it changed is as it left it (its checkout
/// was updated, then committed as an edit).
pub async fn holds(dir: &Path, commit: &str) -> Result<bool, String> {
    let mut ancestor = command(dir);
    ancestor.args(["merge-base", "--is-ancestor", commit, "HEAD"]);
    if run(ancestor).await?.status.success() {
        return Ok(true);
    }
    let parent = format!("{commit}^");
    for path in changed_between(dir, &parent, commit).await? {
        if entry_at(dir, commit, &path).await? != entry_at(dir, "HEAD", &path).await? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// For the log, if the folder only appended task entries (`## #N …`) to it
/// since the compaction began: the compacted text, then those entries,
/// byte for byte.
async fn appended_log(
    dir: &Path,
    base: &str,
    current: &str,
    head: &str,
    path: &str,
) -> Option<Vec<u8>> {
    if path != LOG {
        return None;
    }
    let base = text_at(dir, base, path).await?;
    let current = text_at(dir, current, path).await?;
    let compacted = text_at(dir, head, path).await?;
    log_with_entries(&base, &current, &compacted)
}

fn log_with_entries(base: &[u8], current: &[u8], compacted: &[u8]) -> Option<Vec<u8>> {
    if !(base.is_empty() || base.ends_with(b"\n")) {
        return None;
    }
    let added = current.strip_prefix(base)?;
    let start = added.iter().position(|b| *b != b'\n')?;
    let added = &added[start..];
    let heading = added.strip_prefix(b"## #")?;
    let digits = heading.iter().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || heading.get(digits) != Some(&b' ') {
        return None;
    }
    let mut text = compacted.trim_ascii_end().to_vec();
    if !text.is_empty() {
        text.extend_from_slice(b"\n\n");
    }
    text.extend_from_slice(added);
    Some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn commits_as_oodi_and_ignores_prompts() {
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
            "oodi <oodi@localhost>"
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

    #[test]
    fn only_appended_task_entries_merge_into_a_compacted_log() {
        let entry = b"## #7 Seven: done 2026-01-03\n\nSeven.\n";
        let base = b"## #5 Five: done\n\nLong.\n".to_vec();
        let current = [base.clone(), b"\n".to_vec(), entry.to_vec()].concat();
        let merged = log_with_entries(&base, &current, b"## Summary of #5\n\nShort.\n");
        assert_eq!(
            merged.unwrap(),
            [b"## Summary of #5\n\nShort.\n\n".to_vec(), entry.to_vec()].concat()
        );
        // Not an entry, or not only appended.
        for current in [
            [base.clone(), b"More text\n".to_vec()].concat(),
            [base.clone(), b"## #x Seven\n".to_vec()].concat(),
            b"## #5 Five: done\n\nEdited.\n".to_vec(),
        ] {
            assert_eq!(log_with_entries(&base, &current, b"Short\n"), None);
        }
        // A line extended in place isn't an appended entry.
        assert_eq!(
            log_with_entries(b"Timeout is ten", b"Timeout is ten seconds.", b"x"),
            None
        );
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
