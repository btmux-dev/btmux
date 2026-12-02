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
pub fn launch_args(config: &TasksConfig, agent: &AgentSpec, prompt: String) -> Vec<String> {
    let model = agent.model.clone();
    let effort = agent.effort.clone();
    match agent.cli {
        AgentCli::Claude | AgentCli::Agy => {
            let mut args = if agent.cli == AgentCli::Claude {
                config.claude_args.clone()
            } else {
                config.agy_args.clone()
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
                args.extend(["-c".into(), format!("model_reasoning_effort=\"{effort}\"")]);
            }
            args.extend(["--".into(), prompt]);
            args
        }
    }
}

async fn agent(State(state): State<AppState>, Path(pane_id): Path<Uuid>) -> Response {
    let mgr = state.read().await;
    let Some((task, index)) = mgr.tasks.step_of_pane(pane_id) else {
        return (
            StatusCode::NOT_FOUND,
            "No task step runs in this pane".to_string(),
        )
            .into_response();
    };
    let step = &task.steps[index];
    let prompt = prompts::start(&task, step);
    Json(AgentLaunch {
        cli: step.agent.cli,
        args: launch_args(mgr.tasks_config(), &step.agent, prompt),
    })
    .into_response()
}

#[derive(Deserialize)]
struct ReportRequest {
    kind: ReportKind,
    #[serde(default)]
    summary: String,
    findings: Option<String>,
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
    let mgr = state.read().await;
    match super::report(
        &mgr,
        pane_id,
        body.kind,
        &body.summary,
        body.findings.as_deref(),
    ) {
        Ok(task) => Json(ReportReply {
            task,
            message: format!(
                "Reported to task #{task}. This step is done: stop here, without further changes."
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
            launch_args(&config, &spec(AgentCli::Claude), "p".into()),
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
            launch_args(&config, &spec(AgentCli::Codex), "p".into()),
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
            launch_args(&config, &spec(AgentCli::Agy), "p".into()),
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
        let bare = AgentSpec {
            cli: AgentCli::Claude,
            model: None,
            effort: None,
        };
        assert_eq!(
            launch_args(&config, &bare, "p".into()),
            ["--permission-mode", "auto", "--", "p"]
        );
    }
}
