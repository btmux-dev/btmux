//! Which language servers a file gets: built-in languages and servers,
//! overridden by `[[language]]` and `[language-server.NAME]`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, RwLock};

use crate::config::{FileConfig, LanguageConfig, LanguageServerConfig};

/// (name, language id, extensions, roots, servers)
type Builtin = (
    &'static str,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    &'static [&'static str],
);

const JS_ROOTS: &[&str] = &["package.json", "tsconfig.json", "jsconfig.json"];
const C_ROOTS: &[&str] = &["compile_commands.json", ".clangd", "CMakeLists.txt"];
// Literal names only, so no `*.sln`; Roslyn finds projects below the root.
const CSHARP_ROOTS: &[&str] = &[
    "global.json",
    "Directory.Build.props",
    "Directory.Packages.props",
];
// Windows PATH lookup treats the last dot as an extension.
const ROSLYN_COMMAND: &str = if cfg!(windows) {
    "Microsoft.CodeAnalysis.LanguageServer.exe"
} else {
    "Microsoft.CodeAnalysis.LanguageServer"
};

const LANGUAGES: &[Builtin] = &[
    ("rust", "rust", &["rs"], &["Cargo.toml"], &["rust-analyzer"]),
    (
        "typescript",
        "typescript",
        &["ts", "mts", "cts"],
        JS_ROOTS,
        &["typescript-language-server"],
    ),
    (
        "tsx",
        "typescriptreact",
        &["tsx"],
        JS_ROOTS,
        &["typescript-language-server"],
    ),
    (
        "javascript",
        "javascript",
        &["js", "mjs", "cjs"],
        JS_ROOTS,
        &["typescript-language-server"],
    ),
    (
        "jsx",
        "javascriptreact",
        &["jsx"],
        JS_ROOTS,
        &["typescript-language-server"],
    ),
    (
        "python",
        "python",
        &["py", "pyi"],
        &[
            "pyproject.toml",
            "ty.toml",
            "ruff.toml",
            ".ruff.toml",
            "setup.py",
            "setup.cfg",
            "requirements.txt",
        ],
        &["ty", "ruff"],
    ),
    ("go", "go", &["go"], &["go.mod", "go.work"], &["gopls"]),
    ("c", "c", &["c", "h"], C_ROOTS, &["clangd"]),
    (
        "cpp",
        "cpp",
        &["cc", "cpp", "cxx", "c++", "hh", "hpp", "hxx", "h++"],
        C_ROOTS,
        &["clangd"],
    ),
    (
        "csharp",
        "csharp",
        &["cs", "csx"],
        CSHARP_ROOTS,
        &["roslyn"],
    ),
    (
        "lua",
        "lua",
        &["lua"],
        &[".luarc.json", ".luarc.jsonc"],
        &["lua-language-server"],
    ),
    ("nix", "nix", &["nix"], &["flake.nix"], &["nil"]),
    (
        "bash",
        "shellscript",
        &["sh", "bash"],
        &[],
        &["bash-language-server"],
    ),
    ("toml", "toml", &["toml"], &[], &["taplo"]),
    ("just", "just", &["just"], &[], &["just-lsp"]),
    (
        "yaml",
        "yaml",
        &["yaml", "yml"],
        &[],
        &["yaml-language-server"],
    ),
    (
        "json",
        "json",
        &["json"],
        &[],
        &["vscode-json-language-server"],
    ),
    (
        "jsonc",
        "jsonc",
        &["jsonc"],
        &[],
        &["vscode-json-language-server"],
    ),
    ("css", "css", &["css"], &[], &["vscode-css-language-server"]),
    (
        "scss",
        "scss",
        &["scss"],
        &[],
        &["vscode-css-language-server"],
    ),
    (
        "less",
        "less",
        &["less"],
        &[],
        &["vscode-css-language-server"],
    ),
    (
        "html",
        "html",
        &["html", "htm"],
        &[],
        &["vscode-html-language-server"],
    ),
    (
        "markdown",
        "markdown",
        &["md", "markdown", "mkd"],
        // The worktree, so links resolve across it and Harper finds its dictionary.
        &[],
        &["rumdl", "harper-ls"],
    ),
];

/// Built-in languages' whole file names, matched ignoring case.
const FILE_NAMES: &[(&str, &[&str])] = &[
    ("bash", &[".bashrc", ".bash_profile"]),
    ("just", &["justfile", ".justfile"]),
];

/// (name, command, args)
const SERVERS: &[(&str, &str, &[&str])] = &[
    ("rust-analyzer", "rust-analyzer", &[]),
    (
        "typescript-language-server",
        "typescript-language-server",
        &["--stdio"],
    ),
    // TypeScript 7's own server, which replaces typescript-language-server in
    // workspaces with TypeScript 7 (`typescript_7`).
    ("tsc", "tsc", &["--lsp", "--stdio"]),
    ("ty", "ty", &["server"]),
    ("ruff", "ruff", &["server"]),
    ("gopls", "gopls", &[]),
    ("clangd", "clangd", &[]),
    // btmux sends no `solution/open`, so it loads the projects itself.
    (
        "roslyn",
        ROSLYN_COMMAND,
        &["--stdio", "--autoLoadProjects", "--telemetryLevel=off"],
    ),
    ("lua-language-server", "lua-language-server", &[]),
    ("nil", "nil", &[]),
    ("bash-language-server", "bash-language-server", &["start"]),
    ("taplo", "taplo", &["lsp", "stdio"]),
    ("just-lsp", "just-lsp", &[]),
    ("yaml-language-server", "yaml-language-server", &["--stdio"]),
    (
        "vscode-json-language-server",
        "vscode-json-language-server",
        &["--stdio"],
    ),
    (
        "vscode-css-language-server",
        "vscode-css-language-server",
        &["--stdio"],
    ),
    (
        "vscode-html-language-server",
        "vscode-html-language-server",
        &["--stdio"],
    ),
    ("rumdl", "rumdl", &["server"]),
    ("harper-ls", "harper-ls", &["--stdio"]),
];

/// (server, settings, initialization options) for built-in servers, as TOML.
const SERVER_OPTIONS: &[(&str, &str, &str)] = &[
    // Repo configs can enable code-block tools, which run commands; ignore them.
    // MD013 (80-column lines) is off.
    (
        "rumdl",
        "",
        "configurationPreference = \"editorOnly\"\nsettings = { disable = [\"MD013\"] }",
    ),
    // Harper rejects settings without its section.
    ("harper-ls", "harper-ls = {}", ""),
];

/// Built-in servers' other programs, tried in order when the command isn't
/// found: Roslyn's `dotnet tool` has only its thin client, which takes the
/// same arguments.
const FALLBACKS: &[(&str, &[&str])] = &[("roslyn", &["roslyn-language-server"])];

/// Built-in servers' `timeout`: Roslyn's first restore and design-time build
/// can take minutes.
const TIMEOUTS: &[(&str, u64)] = &[("roslyn", 120)];

fn toml_table(source: &str) -> Option<toml::Value> {
    (!source.is_empty()).then(|| toml::from_str(source).expect("built-in server options"))
}

fn options(name: &str) -> Option<&'static (&'static str, &'static str, &'static str)> {
    SERVER_OPTIONS.iter().find(|(n, _, _)| *n == name)
}

/// Languages and servers, resolved from the config file and the built-ins.
#[derive(Debug, Default)]
pub struct LspConfig {
    pub languages: Vec<LanguageConfig>,
    pub servers: BTreeMap<String, LanguageServerConfig>,
    /// The pane shell, whose `PATH` finds servers missing from btmux's.
    pub shell: String,
    /// Built-in languages whose typescript-language-server gives way to
    /// `tsc` in workspaces with TypeScript 7; none if either is configured.
    pub typescript_7: Vec<String>,
    /// `tsc` is the built-in, so it runs the workspace's TypeScript 7.
    tsc_builtin: bool,
}

impl LspConfig {
    pub fn resolve(file: &FileConfig, shell: &str) -> Self {
        let mut servers: BTreeMap<String, LanguageServerConfig> = SERVERS
            .iter()
            .map(|(name, command, args)| {
                (
                    name.to_string(),
                    LanguageServerConfig {
                        command: command.to_string(),
                        args: args.iter().map(|a| a.to_string()).collect(),
                        config: options(name).and_then(|(_, c, _)| toml_table(c)),
                        initialization_options: options(name).and_then(|(_, _, i)| toml_table(i)),
                        fallbacks: FALLBACKS
                            .iter()
                            .filter(|(n, _)| n == name)
                            .flat_map(|(_, programs)| programs.iter().map(|p| p.to_string()))
                            .collect(),
                        timeout: TIMEOUTS.iter().find(|(n, _)| n == name).map(|(_, t)| *t),
                        ..Default::default()
                    },
                )
            })
            .collect();
        servers.extend(file.language_servers.clone());
        let tsc_builtin = !file.language_servers.contains_key(TSC);
        let swap = tsc_builtin && !file.language_servers.contains_key(TS_LANGUAGE_SERVER);
        let mut typescript_7 = Vec::new();
        let mut languages = file.languages.clone();
        for (name, id, types, roots, names) in LANGUAGES {
            if languages.iter().any(|l| l.name == *name) {
                continue;
            }
            if swap && names.contains(&TS_LANGUAGE_SERVER) {
                typescript_7.push(name.to_string());
            }
            languages.push(LanguageConfig {
                name: name.to_string(),
                language_id: Some(id.to_string()),
                file_types: types.iter().map(|t| t.to_string()).collect(),
                file_names: FILE_NAMES
                    .iter()
                    .filter(|(language, _)| language == name)
                    .flat_map(|(_, names)| names.iter().map(|n| n.to_string()))
                    .collect(),
                roots: roots.iter().map(|r| r.to_string()).collect(),
                language_servers: names.iter().map(|n| n.to_string()).collect(),
            });
        }
        Self {
            languages,
            servers,
            shell: shell.to_owned(),
            typescript_7,
            tsc_builtin,
        }
    }

    /// The language covering `path`: a whole-name match (ignoring case),
    /// else by extension.
    pub fn language(&self, path: &Path) -> Option<&LanguageConfig> {
        let name = path.file_name()?.to_str()?;
        let ext = path.extension().and_then(|e| e.to_str());
        self.languages
            .iter()
            .find(|l| l.file_names.iter().any(|n| n.eq_ignore_ascii_case(name)))
            .or_else(|| {
                let ext = ext?;
                self.languages
                    .iter()
                    .find(|l| l.file_types.iter().any(|t| t == ext))
            })
    }
}

static CONFIG: LazyLock<RwLock<Arc<LspConfig>>> = LazyLock::new(Default::default);

/// Take a loaded config file; servers already running keep theirs.
pub fn configure(file: &FileConfig, shell: &str) {
    *CONFIG.write().unwrap() = Arc::new(LspConfig::resolve(file, shell));
}

pub fn current() -> Arc<LspConfig> {
    CONFIG.read().unwrap().clone()
}

/// A file's language and the servers to give it.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub language_id: String,
    pub servers: Vec<TargetServer>,
    /// The Multipass instance to run them in: the file is in a sandboxed
    /// session's mount, where its toolchain is.
    pub sandbox: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TargetServer {
    pub name: String,
    pub root: PathBuf,
    /// The program to run instead of the configured command (the
    /// workspace's TypeScript 7).
    pub program: Option<PathBuf>,
}

/// Sandboxed sessions' mounts and their instance.
static SANDBOXES: LazyLock<RwLock<Vec<(PathBuf, String)>>> = LazyLock::new(Default::default);

/// Record where sandboxed sessions' files are (on every state change).
pub fn set_sandboxes(mounts: Vec<(PathBuf, String)>) {
    let mut current = SANDBOXES.write().unwrap();
    if *current != mounts {
        *current = mounts;
    }
}

/// The Multipass instance whose mount holds `path`.
pub fn sandbox(path: &Path) -> Option<String> {
    SANDBOXES
        .read()
        .unwrap()
        .iter()
        .find(|(mount, _)| path.starts_with(mount))
        .map(|(_, instance)| instance.clone())
}

/// Where `path`'s servers run. Reads the filesystem.
pub fn target(config: &LspConfig, path: &Path) -> Option<Target> {
    let language = config.language(path)?;
    let dir = path.parent()?;
    let root = find_root(dir, &language.roots);
    let sandbox = sandbox(path);
    let mut typescript = None;
    let mut servers: Vec<TargetServer> = Vec::new();
    for name in &language.language_servers {
        if !config.servers.contains_key(name) {
            continue;
        }
        let legacy = name == TS_LANGUAGE_SERVER && config.typescript_7.contains(&language.name);
        let tsc = name == TSC && config.tsc_builtin;
        let found = if legacy || tsc {
            typescript
                .get_or_insert_with(|| find_typescript(dir, &root, sandbox.is_some()))
                .clone()
        } else {
            None
        };
        let server = match found {
            Some(Typescript {
                home,
                native: Some(program),
            }) => TargetServer {
                name: TSC.into(),
                root: home,
                program: Some(program),
            },
            // Rooted where its TypeScript is, so it finds that one, and
            // projects with their own share no server.
            Some(Typescript { home, native: None }) if legacy => TargetServer {
                name: name.clone(),
                root: home,
                program: None,
            },
            _ => TargetServer {
                name: name.clone(),
                root: root.clone(),
                program: None,
            },
        };
        if !servers.iter().any(|s| s.name == server.name) {
            servers.push(server);
        }
    }
    Some(Target {
        language_id: language
            .language_id
            .clone()
            .unwrap_or_else(|| language.name.clone()),
        servers,
        sandbox,
    })
}

const TS_LANGUAGE_SERVER: &str = "typescript-language-server";
const TSC: &str = "tsc";

/// The TypeScript a file's project uses, found from its directory as Node
/// resolves it.
#[derive(Debug, Clone)]
struct Typescript {
    /// The outermost directory within the file's root whose `node_modules`
    /// holds it (else that root): its servers' root.
    home: PathBuf,
    /// Its native `tsc`, which has its own server, if it is 7 or newer.
    native: Option<PathBuf>,
}

/// `linux` picks a Multipass guest's binary. Reads the filesystem.
fn find_typescript(dir: &Path, root: &Path, linux: bool) -> Option<Typescript> {
    let (home, package) = dir.ancestors().find_map(|ancestor| {
        let package = ancestor.join("node_modules/typescript");
        package
            .join("package.json")
            .is_file()
            .then_some((ancestor, package))
    })?;
    let home = if home.starts_with(root) {
        // Projects above it linking the same package (pnpm links one into
        // each) share its server.
        let real = std::fs::canonicalize(&package).ok();
        home.ancestors()
            .take_while(|ancestor| ancestor.starts_with(root))
            .filter(|ancestor| {
                real.is_some()
                    && std::fs::canonicalize(ancestor.join("node_modules/typescript")).ok() == real
            })
            .last()
            .unwrap_or(home)
    } else {
        root
    };
    let native = typescript_major(&package)
        .is_some_and(|major| major >= 7)
        .then(|| native_tsc(&package, linux))
        .flatten()
        // A guest runs only what its mounts hold.
        .filter(|program| !linux || sandbox(program).is_some());
    Some(Typescript {
        home: home.to_path_buf(),
        native,
    })
}

fn typescript_major(package: &Path) -> Option<u64> {
    let manifest = std::fs::read_to_string(package.join("package.json")).ok()?;
    let manifest: serde_json::Value = serde_json::from_str(&manifest).ok()?;
    manifest["version"]
        .as_str()?
        .split('.')
        .next()?
        .parse()
        .ok()
}

/// The binary `bin/tsc` runs: its platform's package, resolved from the
/// package's real path (pnpm links it from its store), so Node isn't needed.
fn native_tsc(package: &Path, linux: bool) -> Option<PathBuf> {
    let platform = format!("node_modules/{}", native_tsc_path(linux));
    let package = std::fs::canonicalize(package).ok()?;
    package
        .ancestors()
        .map(|ancestor| ancestor.join(&platform))
        .find(|program| crate::agent_limits::is_executable(program))
}

/// The native `tsc` in its platform package, as `getExePath.js` names it.
fn native_tsc_path(linux: bool) -> String {
    let os = match std::env::consts::OS {
        _ if linux => "linux",
        "macos" => "darwin",
        "windows" => "win32",
        os => os,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" => "arm64",
        "x86_64" => "x64",
        "x86" => "ia32",
        arch => arch,
    };
    let exe = if os == "win32" { "tsc.exe" } else { "tsc" };
    format!("@typescript/typescript-{os}-{arch}/lib/{exe}")
}

/// The outermost directory with one of `markers` (as in Helix, so a
/// workspace's members share a server), looking no higher than the Git
/// worktree; else the worktree, else `dir`.
pub fn find_root(dir: &Path, markers: &[String]) -> PathBuf {
    let mut marked = None;
    let mut worktree = None;
    for ancestor in dir.ancestors() {
        if markers.iter().any(|m| ancestor.join(m).exists()) {
            marked = Some(ancestor);
        }
        if ancestor.join(".git").exists() {
            worktree = Some(ancestor);
            break;
        }
    }
    marked.or(worktree).unwrap_or(dir).to_path_buf()
}

const URI_SAFE: &[u8] = b"-._~/!$&'()*+,;=:@";

/// A `file://` URI for an absolute path.
pub fn uri(path: &Path) -> String {
    let path = crate::fs_ops::client_path(path);
    let mut out = String::from("file://");
    if !path.starts_with('/') {
        out.push('/'); // C:/…
    }
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || URI_SAFE.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// The path a `file://` URI names.
pub fn path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let mut bytes = Vec::with_capacity(rest.len());
    let mut iter = rest.bytes();
    while let Some(byte) = iter.next() {
        if byte == b'%' {
            let hex = [iter.next()?, iter.next()?];
            bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
        } else {
            bytes.push(byte);
        }
    }
    let path = String::from_utf8(bytes).ok()?;
    // file:///C:/… on Windows.
    #[cfg(windows)]
    let path = path.strip_prefix('/').unwrap_or(&path).to_string();
    Some(PathBuf::from(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_languages_and_servers_override_builtins() {
        let file: FileConfig = toml::from_str(
            r#"
            [language-server.basedpyright]
            command = "basedpyright-langserver"
            args = ["--stdio"]
            [[language]]
            name = "python"
            file-types = ["py"]
            language-servers = ["basedpyright"]
            "#,
        )
        .unwrap();
        let config = LspConfig::resolve(&file, "/bin/sh");
        let python = config.language(Path::new("/x/a.py")).unwrap();
        assert_eq!(python.language_servers, ["basedpyright"]);
        assert_eq!(
            config.language(Path::new("/x/main.rs")).unwrap().name,
            "rust"
        );
        assert_eq!(
            config.language(Path::new("/x/.bashrc")).unwrap().name,
            "bash"
        );
        for name in ["justfile", "Justfile", ".JUSTFILE", "tasks.just"] {
            let path = Path::new("/x").join(name);
            assert_eq!(config.language(&path).unwrap().name, "just");
        }
        assert!(config.language(Path::new("/x/notes.justfile")).is_none());
        assert!(config.language(Path::new("/x/notes.txt")).is_none());
        assert_eq!(config.servers["ty"].args, ["server"]);
        let builtin = LspConfig::resolve(&FileConfig::default(), "/bin/sh");
        let python = builtin.language(Path::new("/x/a.py")).unwrap();
        assert_eq!(python.language_servers, ["ty", "ruff"]);
        let markdown = builtin.language(Path::new("/x/README.md")).unwrap();
        assert_eq!(markdown.language_servers, ["rumdl", "harper-ls"]);
        assert!(markdown.roots.is_empty());
        let rumdl = &builtin.servers["rumdl"];
        assert_eq!(
            rumdl.initialization_options.as_ref().unwrap()["configurationPreference"].as_str(),
            Some("editorOnly")
        );
        assert_eq!(
            rumdl.initialization_options.as_ref().unwrap()["settings"]["disable"]
                .as_array()
                .unwrap()[0]
                .as_str(),
            Some("MD013")
        );
        assert!(rumdl.config.is_none());
        assert!(builtin.servers["harper-ls"].config.as_ref().unwrap()["harper-ls"].is_table());
    }

    #[test]
    fn csharp_runs_roslyn() {
        let builtin = LspConfig::resolve(&FileConfig::default(), "/bin/sh");
        for name in ["Program.cs", "build.csx"] {
            let csharp = builtin.language(&Path::new("/x").join(name)).unwrap();
            assert_eq!(csharp.language_id.as_deref(), Some("csharp"));
            assert_eq!(csharp.language_servers, ["roslyn"]);
            assert_eq!(
                csharp.roots,
                [
                    "global.json",
                    "Directory.Build.props",
                    "Directory.Packages.props"
                ]
            );
        }
        let roslyn = &builtin.servers["roslyn"];
        #[cfg(windows)]
        assert_eq!(roslyn.command, "Microsoft.CodeAnalysis.LanguageServer.exe");
        #[cfg(not(windows))]
        assert_eq!(roslyn.command, "Microsoft.CodeAnalysis.LanguageServer");
        assert_eq!(
            roslyn.args,
            ["--stdio", "--autoLoadProjects", "--telemetryLevel=off"]
        );
        assert_eq!(roslyn.fallbacks, ["roslyn-language-server"]);
        assert_eq!(
            roslyn.program_names(),
            format!("{} or roslyn-language-server", roslyn.command)
        );
        assert_eq!(roslyn.timeout, Some(120));
        assert!(builtin.servers["rust-analyzer"].fallbacks.is_empty());
        assert_eq!(builtin.servers["rust-analyzer"].timeout, None);
        // A table of the same name replaces it, fallbacks and all.
        let file: FileConfig = toml::from_str(
            r#"
            [language-server.roslyn]
            command = "roslyn-language-server"
            args = ["--stdio"]
            "#,
        )
        .unwrap();
        let roslyn = &LspConfig::resolve(&file, "/bin/sh").servers["roslyn"];
        assert!(roslyn.fallbacks.is_empty());
        assert_eq!(roslyn.timeout, None);
    }

    #[test]
    fn roots_stop_at_the_worktree() {
        let dir = std::env::temp_dir().join(format!("btmux-lsp-{}", uuid::Uuid::new_v4()));
        let src = dir.join("repo/crate/src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(dir.join("repo/.git")).unwrap();
        std::fs::write(dir.join("Cargo.toml"), "").unwrap();
        let markers = vec!["Cargo.toml".to_string()];
        // Above the worktree doesn't count.
        assert_eq!(find_root(&src, &markers), dir.join("repo"));
        std::fs::write(dir.join("repo/crate/Cargo.toml"), "").unwrap();
        assert_eq!(find_root(&src, &markers), dir.join("repo/crate"));
        // A workspace's members share its root.
        std::fs::write(dir.join("repo/Cargo.toml"), "").unwrap();
        assert_eq!(find_root(&src, &markers), dir.join("repo"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn typescript_7_workspaces_run_its_own_server() {
        let dir = std::env::temp_dir().join(format!("btmux-lsp-{}", uuid::Uuid::new_v4()));
        let repo = dir.join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        // A project (package.json) with TypeScript `version`, and its native
        // `tsc` (`Some(executable)`), which this returns.
        let install = |project: &Path, version: &str, native: Option<bool>| {
            std::fs::create_dir_all(project.join("src")).unwrap();
            std::fs::write(project.join("package.json"), "{}").unwrap();
            let package = project.join("node_modules/typescript");
            std::fs::create_dir_all(&package).unwrap();
            let manifest = format!(r#"{{"name":"typescript","version":"{version}"}}"#);
            std::fs::write(package.join("package.json"), manifest).unwrap();
            let program = project.join("node_modules").join(native_tsc_path(false));
            if let Some(executable) = native {
                std::fs::create_dir_all(program.parent().unwrap()).unwrap();
                std::fs::write(&program, "").unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = if executable { 0o755 } else { 0o644 };
                    let permissions = std::fs::Permissions::from_mode(mode);
                    std::fs::set_permissions(&program, permissions).unwrap();
                }
                #[cfg(not(unix))]
                let _ = executable;
            }
            std::fs::canonicalize(project)
                .unwrap()
                .join(program.strip_prefix(project).unwrap())
        };
        // A monorepo with TypeScript 7 at its root, one package with its own
        // TypeScript 5, and one without its own.
        let program = install(&repo, "7.0.2", Some(true));
        let new = repo.join("packages/new");
        std::fs::create_dir_all(new.join("src")).unwrap();
        std::fs::write(new.join("package.json"), "{}").unwrap();
        let old = repo.join("packages/old");
        install(&old, "5.9.3", Some(true));
        // pnpm links the root's into each package that depends on it.
        #[cfg(unix)]
        let linked = {
            let linked = repo.join("packages/linked");
            std::fs::create_dir_all(linked.join("node_modules")).unwrap();
            std::fs::write(linked.join("package.json"), "{}").unwrap();
            std::os::unix::fs::symlink(
                repo.join("node_modules/typescript"),
                linked.join("node_modules/typescript"),
            )
            .unwrap();
            linked
        };
        // Elsewhere, TypeScript 7 without a binary that would run.
        let broken = dir.join("broken");
        std::fs::create_dir_all(broken.join(".git")).unwrap();
        install(&broken, "7.0.2", None);
        let unrunnable = dir.join("unrunnable");
        std::fs::create_dir_all(unrunnable.join(".git")).unwrap();
        install(&unrunnable, "7.0.2", Some(false));

        let builtin = LspConfig::resolve(&FileConfig::default(), "/bin/sh");
        let servers = |config: &LspConfig, file: &Path| {
            let target = target(config, file).unwrap();
            target
                .servers
                .into_iter()
                .map(|s| (s.name, s.root, s.program))
                .collect::<Vec<_>>()
        };
        let tsc = |root: &Path, program: Option<&PathBuf>| {
            vec![("tsc".to_string(), root.to_path_buf(), program.cloned())]
        };
        let language_server = |root: &Path| {
            vec![(
                "typescript-language-server".to_string(),
                root.to_path_buf(),
                None,
            )]
        };
        for file in ["src/a.ts", "src/b.tsx", "src/c.js"] {
            assert_eq!(
                servers(&builtin, &repo.join(file)),
                tsc(&repo, Some(&program))
            );
            assert_eq!(
                servers(&builtin, &new.join(file)),
                tsc(&repo, Some(&program))
            );
            // The nearest TypeScript, in its own server, though the root is
            // the monorepo's.
            assert_eq!(servers(&builtin, &old.join(file)), language_server(&old));
        }
        #[cfg(unix)]
        assert_eq!(
            servers(&builtin, &linked.join("src/a.ts")),
            tsc(&repo, Some(&program))
        );
        // No binary for this platform, or one that won't run: `tsc` couldn't.
        assert_eq!(
            servers(&builtin, &broken.join("src/a.ts")),
            language_server(&broken)
        );
        if cfg!(unix) {
            assert_eq!(
                servers(&builtin, &unrunnable.join("src/a.ts")),
                language_server(&unrunnable)
            );
        }

        // A configured server wins.
        let file: FileConfig = toml::from_str(
            r#"
            [language-server.typescript-language-server]
            command = "typescript-language-server"
            args = ["--stdio"]
            "#,
        )
        .unwrap();
        let configured = LspConfig::resolve(&file, "/bin/sh");
        assert_eq!(
            servers(&configured, &new.join("src/a.ts")),
            language_server(&repo)
        );
        assert_eq!(
            servers(&configured, &old.join("src/a.ts")),
            language_server(&repo)
        );
        // As does a configured language, which may name `tsc` itself.
        let file: FileConfig = toml::from_str(
            r#"
            [[language]]
            name = "typescript"
            file-types = ["ts"]
            roots = ["package.json"]
            language-servers = ["typescript-language-server"]
            [[language]]
            name = "javascript"
            file-types = ["js"]
            roots = ["package.json"]
            language-servers = ["tsc"]
            "#,
        )
        .unwrap();
        let configured = LspConfig::resolve(&file, "/bin/sh");
        assert_eq!(
            servers(&configured, &new.join("src/a.ts")),
            language_server(&repo)
        );
        assert_eq!(
            servers(&configured, &new.join("src/c.js")),
            tsc(&repo, Some(&program))
        );
        assert_eq!(
            servers(&configured, &old.join("src/c.js")),
            tsc(&repo, None)
        );
        assert_eq!(
            servers(&configured, &new.join("src/b.tsx")),
            tsc(&repo, Some(&program))
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    #[cfg(unix)]
    fn uris_round_trip() {
        let p = Path::new("/a b/ü#.rs");
        assert_eq!(uri(p), "file:///a%20b/%C3%BC%23.rs");
        assert_eq!(path(&uri(p)).unwrap(), p);
    }
}
