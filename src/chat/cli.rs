//! `btmux chat`: an agent as a chat, in this pane or a new one.

use std::time::Duration;

use reqwest::Method;

use super::event::AgentCli;

#[derive(clap::Args, Clone, Debug)]
pub struct ChatArgs {
    /// claude, codex, agy, or grok; default `[chat] default-agent`.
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
    let agent = match args.agent {
        Some(agent) => agent,
        None => match default_agent(profile, pane).await {
            Ok(agent) => agent,
            Err(error) => {
                eprintln!("btmux: {error}");
                return 1;
            }
        },
    };
    super::host::run(
        profile,
        super::host::Args {
            agent: Some(agent),
            model: args.model,
            effort: args.effort,
            resume: args.resume,
            chat: None,
            permissions: None,
            add_dirs: Vec::new(),
            prompt: prompt.into_iter().collect(),
        },
    )
    .await
}

async fn default_agent(profile: Option<&str>, pane: uuid::Uuid) -> Result<AgentCli, String> {
    let reply = crate::api_client::request(
        profile,
        Method::GET,
        &format!("/api/panes/{pane}/chat-launch?default_agent=true"),
        None,
        Duration::from_secs(5),
    )
    .await?;
    serde_json::from_str(&reply).map_err(|error| format!("invalid default chat agent: {error}"))
}
