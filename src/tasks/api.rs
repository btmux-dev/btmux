//! The routes `btmux task` uses from a task's panes: what agent to run, and
//! its report when a step is done. Both are guest routes, so sandboxed
//! panes can use them.

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{prompts, AgentCli, AgentSpec, ReportKind};
use crate::config::TasksConfig;
use crate::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/panes/{pane_id}/task-agent", get(agent))
        .route(
            "/api/panes/{pane_id}/task-report",
            post(report).layer(axum::extract::DefaultBodyLimit::max(
                2 * super::MAX_REPORT + 4096,
            )),
        )
}

/// The agent CLI a step runs, with its arguments.
#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct AgentLaunch {
    pub cli: AgentCli,
    pub args: Vec<String>,
}

/// The configured arguments, the model and effort, then the prompt.
/// `agy_settings` is a `--settings` value for agy (see `trust.rs`).
pub fn launch_args(
    config: &TasksConfig,
    agent: &AgentSpec,
    prompt: String,
    agy_settings: Option<String>,
) -> Vec<String> {
    let model = agent.model.clone();
    let effort = agent.effort.clone();
    match agent.cli {
        AgentCli::Claude | AgentCli::Agy => {
            let mut args = if agent.cli == AgentCli::Claude {
                config.claude_args.clone()
            } else {
                let mut args = config.agy_args.clone();
                // The user's own `--settings` wins.
                if let Some(settings) = agy_settings.filter(|_| {
                    !args
                        .iter()
                        .any(|a| a == "--settings" || a.starts_with("--settings="))
                }) {
                    args.extend(["--settings".into(), settings]);
                }
                args
            };
            if let Some(model) = model {
                args.extend(["--model".into(), model]);
            }
            if let Some(effort) = effort {
                args.extend(["--effort".into(), effort]);
            }
            if agent.cli == AgentCli::Claude {
                args.extend(["--".into(), prompt]);
            } else {
                args.extend(["--prompt-interactive".into(), prompt]);
            }
            args
        }
        AgentCli::Codex => {
            let mut args = config.codex_args.clone();
            if let Some(model) = model {
                args.extend(["--model".into(), model]);
            }
            if let Some(effort) = effort {
                // JSON's quoting is also TOML's.
                let effort = serde_json::to_string(&effort).unwrap();
                args.extend(["-c".into(), format!("model_reasoning_effort={effort}")]);
            }
            args.extend(["--".into(), prompt]);
            args
        }
    }
}

async fn agent(State(state): State<AppState>, Path(pane_id): Path<Uuid>) -> Response {
    let (task, index, config) = {
        let mgr = state.read().await;
        let Some((task, index)) = mgr.tasks.step_of_pane(pane_id) else {
            return (
                StatusCode::NOT_FOUND,
                "No task step runs in this pane".to_string(),
            )
                .into_response();
        };
        (task, index, mgr.tasks_config().clone())
    };
    let step = &task.steps[index];
    let agy_settings = match (&task.worktree, dirs::home_dir()) {
        (Some(worktree), Some(home))
            if step.agent.cli == AgentCli::Agy && config.trust_worktrees =>
        {
            let worktree = std::path::PathBuf::from(worktree);
            tokio::task::spawn_blocking(move || super::trust::agy_settings(&home, &worktree))
                .await
                .ok()
                .flatten()
        }
        _ => None,
    };
    let prompt = prompts::start(&task, step);
    Json(AgentLaunch {
        cli: step.agent.cli,
        args: launch_args(&config, &step.agent, prompt, agy_settings),
    })
    .into_response()
}

#[derive(Deserialize)]
struct ReportRequest {
    kind: ReportKind,
    #[serde(default)]
    summary: String,
    findings: Option<String>,
    step: Option<usize>,
}

#[derive(Serialize)]
struct ReportReply {
    task: u64,
    message: String,
}

async fn report(
    State(state): State<AppState>,
    Path(pane_id): Path<Uuid>,
    Json(body): Json<ReportRequest>,
) -> Response {
    // Not between a reminder's paste and its Enter.
    let prompting = super::prompt_lock(&state, pane_id).await;
    let _submitting = super::submitted(&prompting).await;
    let mgr = state.read().await;
    match super::report(
        &mgr,
        pane_id,
        body.kind,
        &body.summary,
        body.findings.as_deref(),
        body.step,
    ) {
        Ok(task) => Json(ReportReply {
            task,
            message: format!(
                "Reported to task {task}. This step is done: stop here, without further changes."
            ),
        })
        .into_response(),
        Err(error) => (StatusCode::CONFLICT, error).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launches_each_cli_with_its_flags_and_the_prompt_last() {
        let config = TasksConfig::default();
        let spec = |cli| AgentSpec {
            cli,
            model: Some("m".into()),
            effort: Some("high".into()),
        };
        assert_eq!(
            launch_args(&config, &spec(AgentCli::Claude), "p".into(), None),
            [
                "--permission-mode",
                "auto",
                "--model",
                "m",
                "--effort",
                "high",
                "--",
                "p"
            ]
        );
        assert_eq!(
            launch_args(&config, &spec(AgentCli::Codex), "p".into(), None),
            [
                "--approve-for-me",
                "--model",
                "m",
                "-c",
                "model_reasoning_effort=\"high\"",
                "--",
                "p"
            ]
        );
        assert_eq!(
            launch_args(&config, &spec(AgentCli::Agy), "p".into(), None),
            [
                "--mode",
                "auto",
                "--model",
                "m",
                "--effort",
                "high",
                "--prompt-interactive",
                "p"
            ]
        );
        let quoted = AgentSpec {
            cli: AgentCli::Codex,
            model: None,
            effort: Some("a\"b\\c".into()),
        };
        let args = launch_args(&config, &quoted, "p".into(), None);
        let parsed: toml::Table = toml::from_str(&args[2]).unwrap();
        assert_eq!(
            parsed["model_reasoning_effort"].as_str(),
            quoted.effort.as_deref()
        );
        let bare = AgentSpec {
            cli: AgentCli::Claude,
            model: None,
            effort: None,
        };
        assert_eq!(
            launch_args(&config, &bare, "p".into(), None),
            ["--permission-mode", "auto", "--", "p"]
        );
    }

    #[test]
    fn session_trust_goes_to_agy_unless_its_args_set_settings() {
        let mut config = TasksConfig::default();
        let agy = AgentSpec {
            cli: AgentCli::Agy,
            model: None,
            effort: None,
        };
        let trust = || Some("{\"trustedWorkspaces\":[\"/w\"]}".to_string());
        assert_eq!(
            launch_args(&config, &agy, "p".into(), trust()),
            [
                "--mode",
                "auto",
                "--settings",
                "{\"trustedWorkspaces\":[\"/w\"]}",
                "--prompt-interactive",
                "p"
            ]
        );
        config.agy_args = vec!["--settings".into(), "/mine.json".into()];
        assert_eq!(
            launch_args(&config, &agy, "p".into(), trust()),
            ["--settings", "/mine.json", "--prompt-interactive", "p"]
        );
        config.agy_args = vec!["--settings=/mine.json".into()];
        assert_eq!(
            launch_args(&config, &agy, "p".into(), trust()),
            ["--settings=/mine.json", "--prompt-interactive", "p"]
        );
    }
}
