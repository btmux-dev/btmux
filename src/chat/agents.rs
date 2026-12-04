//! The agents chats can run: their CLIs on btmux's `PATH` or the pane
//! shell's, which a service's lacks (`~/.local/bin`), as plan limits find them.

use std::ffi::OsString;

use crate::agent_limits::{find_in, programs_paths, AskShell};
use crate::tasks::AgentCli;
use crate::AppState;

const ALL: [AgentCli; 3] = [AgentCli::Claude, AgentCli::Codex, AgentCli::Agy];

/// The agents a sandbox's guest has: its cloud-init installs them
/// (`multipass::CLOUD_INIT`), and chats there run in the guest.
pub const GUEST: [AgentCli; 2] = [AgentCli::Claude, AgentCli::Codex];

/// The pane shell's `PATH`, once asked at startup.
static SHELL_PATH: std::sync::RwLock<Option<OsString>> = std::sync::RwLock::new(None);

/// The agents whose CLI is installed on this host.
pub fn installed() -> Vec<AgentCli> {
    let server = std::env::var_os("PATH");
    let shell = SHELL_PATH.read().unwrap().clone();
    ALL.into_iter()
        .filter(|agent| {
            [server.as_deref(), shell.as_deref()]
                .into_iter()
                .flatten()
                .any(|path| find_in(agent.program().as_ref(), path).is_some())
        })
        .collect()
}

/// At startup, look for CLIs only the pane shell's `PATH` has, and send the
/// config again if that finds any.
pub fn find_programs(state: AppState) {
    tokio::spawn(async move {
        if installed().len() == ALL.len() {
            return;
        }
        let shell = state.read().await.shell().to_owned();
        let before = installed();
        let paths = programs_paths(
            &shell,
            ALL.map(|agent| OsString::from(agent.program())),
            AskShell::Once,
        )
        .await;
        let Some(path) = paths.into_iter().flatten().next() else {
            return;
        };
        *SHELL_PATH.write().unwrap() = Some(path);
        if installed() == before {
            return;
        }
        let mut mgr = state.write().await;
        let config = mgr.refresh_config().clone();
        let json = serde_json::to_string(&crate::ws::control::ServerMessage::Config {
            config: Box::new(config),
        })
        .unwrap();
        let _ = mgr.events().send(json);
    });
}
