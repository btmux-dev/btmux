//! Claude Code and Codex trust a repository's worktrees once they trust it, so
//! they ask once per repository. Antigravity CLI trusts exact paths only, and
//! would ask again in every task's new worktree. With `[tasks]
//! trust-worktrees`, a worktree of a repository it trusts (any of its
//! worktrees) is trusted for that session through `--settings`, which agy
//! never saves. A repository it doesn't trust still asks, as the others do.

use std::path::{Path, PathBuf};

/// agy's user settings, which list `trustedWorkspaces`.
fn agy_settings_file(home: &Path) -> PathBuf {
    home.join(".gemini")
        .join("antigravity-cli")
        .join("settings.json")
}

fn same(a: &Path, b: &Path) -> bool {
    let canonical = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    a == b || canonical(a) == canonical(b)
}

/// Paths agy trusts, from its settings file's contents.
fn trusted_paths(settings: &str) -> Vec<PathBuf> {
    serde_json::from_str::<serde_json::Value>(settings)
        .ok()
        .and_then(|v| {
            v.get("trustedWorkspaces")?.as_array().map(|list| {
                list.iter()
                    .filter_map(|p| p.as_str().map(PathBuf::from))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// Whether `worktree` needs session trust: agy trusts another worktree of its
/// repository, but not this one.
fn needs_trust(trusted: &[PathBuf], worktree: &Path, worktrees: &[PathBuf]) -> bool {
    !trusted.iter().any(|t| same(t, worktree))
        && worktrees.iter().any(|w| trusted.iter().any(|t| same(t, w)))
}

/// The `--settings` value that trusts `worktree` for one agy session, if agy
/// trusts its repository. Blocking: reads files and runs `git`.
pub fn agy_settings(home: &Path, worktree: &Path) -> Option<String> {
    let settings = std::fs::read_to_string(agy_settings_file(home)).ok()?;
    let trusted = trusted_paths(&settings);
    if trusted.is_empty() {
        return None;
    }
    let worktrees: Vec<PathBuf> = crate::worktree::records(worktree)
        .ok()?
        .into_iter()
        .map(|r| PathBuf::from(r.path))
        .collect();
    if !needs_trust(&trusted, worktree, &worktrees) {
        return None;
    }
    // agy compares its working directory, symlinks resolved.
    let mut paths = vec![worktree.to_path_buf()];
    if let Ok(real) = std::fs::canonicalize(worktree) {
        if real != worktree {
            paths.push(real);
        }
    }
    Some(serde_json::json!({ "trustedWorkspaces": paths }).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_trusted_workspaces() {
        let settings = r#"{"model":"m","trustedWorkspaces":["/r/app","/tmp"]}"#;
        assert_eq!(
            trusted_paths(settings),
            [PathBuf::from("/r/app"), PathBuf::from("/tmp")]
        );
        assert!(trusted_paths("{}").is_empty());
        assert!(trusted_paths("not json").is_empty());
    }

    #[test]
    fn trusts_worktrees_of_trusted_repositories_only() {
        let worktrees = [PathBuf::from("/r/app"), PathBuf::from("/r/app-task-3")];
        let new = Path::new("/r/app-task-3");
        // The main worktree, or any other, counts for the repository.
        assert!(needs_trust(&[PathBuf::from("/r/app")], new, &worktrees));
        let other = [
            PathBuf::from("/r/app-task-1"),
            PathBuf::from("/r/app-task-3"),
        ];
        assert!(needs_trust(&[PathBuf::from("/r/app-task-1")], new, &other));
        // Already trusted, or a repository agy doesn't trust: nothing to add.
        assert!(!needs_trust(
            &[PathBuf::from("/r/app-task-3")],
            new,
            &worktrees
        ));
        assert!(!needs_trust(&[PathBuf::from("/r")], new, &worktrees));
        assert!(!needs_trust(&[], new, &worktrees));
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("btmux-trust-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn session_trust_for_a_real_worktree() {
        let home = TempDir::new();
        let repos = TempDir::new();
        let main = repos.path().join("app");
        let task = repos.path().join("app-task-1");
        let git = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
        };
        std::fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        git(
            &main,
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@e",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "init",
            ],
        );
        git(
            &main,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "task",
                task.to_str().unwrap(),
            ],
        );
        let file = agy_settings_file(home.path());
        assert_eq!(agy_settings(home.path(), &task), None, "no settings file");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let main = std::fs::canonicalize(&main).unwrap();
        std::fs::write(
            &file,
            serde_json::json!({ "trustedWorkspaces": [main] }).to_string(),
        )
        .unwrap();
        let settings = agy_settings(home.path(), &task).expect("trusted through its repository");
        let value: serde_json::Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(value["trustedWorkspaces"][0], task.to_str().unwrap());
        let real = std::fs::canonicalize(&task).unwrap();
        if real != task {
            assert_eq!(value["trustedWorkspaces"][1], real.to_str().unwrap());
        }
        // Once trusted itself, it needs nothing.
        std::fs::write(
            &file,
            serde_json::json!({ "trustedWorkspaces": [main, real] }).to_string(),
        )
        .unwrap();
        assert_eq!(agy_settings(home.path(), &task), None);
    }
}
