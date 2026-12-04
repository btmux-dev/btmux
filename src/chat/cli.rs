//! `btmux chat`: an agent as a chat, in this pane or a new one.

use std::time::Duration;

use reqwest::Method;

use super::event::AgentCli;

#[derive(clap::Args, Clone, Debug)]
pub struct ChatArgs {
    /// claude, codex, or agy; default `[chat] default-agent`.
    #[arg(value_enum)]
    pub agent: Option<AgentCli>,
    /// The model, as the agent names it; default the agent's.
    #[arg(long)]
    pub model: Option<String>,
    /// The reasoning effort, as the agent names it; default the agent's.
    #[arg(long)]
    pub effort: Option<String>,
    /// Continue the agent's session with this ID.
    #[arg(long)]
    pub resume: Option<String>,
    /// Open the chat in a new pane beside this one.
    #[arg(long, conflicts_with = "window")]
    pub split: bool,
    /// Open the chat in a new window.
    #[arg(long)]
    pub window: bool,
    /// The first message.
    #[arg(last = true)]
    pub prompt: Vec<String>,
}

pub async fn run(profile: Option<&str>, args: ChatArgs) -> i32 {
    let Some(pane) = std::env::var("BTMUX_PANE_ID")
        .ok()
        .and_then(|id| uuid::Uuid::parse_str(&id).ok())
    else {
        eprintln!("btmux: btmux chat runs in a btmux pane");
        return 1;
    };
    let prompt = (!args.prompt.is_empty()).then(|| args.prompt.join(" "));
    if args.split || args.window {
        let body = serde_json::json!({
            "agent": args.agent,
            "model": args.model,
            "effort": args.effort,
            "resume": args.resume,
            "prompt": prompt,
            "pane_id": pane,
            "window": args.window,
        });
        let path = "/api/chats";
        return match crate::api_client::request(
            profile,
            Method::POST,
            path,
            Some(body),
            Duration::from_secs(15),
        )
        .await
        {
            Ok(_) => 0,
            Err(error) => {
                eprintln!("btmux: {error}");
                1
            }
        };
    }
    let agent = args.agent.unwrap_or_else(default_agent);
    super::host::run(
        profile,
        super::host::Args {
            agent: Some(agent),
            model: args.model,
            effort: args.effort,
            resume: args.resume,
            chat: None,
            permissions: None,
            prompt: prompt.into_iter().collect(),
        },
    )
    .await
}

/// `[chat] default-agent` from this machine's config, else Claude Code.
fn default_agent() -> AgentCli {
    crate::config::config_path()
        .filter(|path| path.exists())
        .and_then(|path| crate::config::load(&path).ok())
        .map(|config| config.chat.default_agent)
        .unwrap_or_default()
}
