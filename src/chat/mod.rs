//! Chats: agents run headless by `btmux agent-host` in a pane, shown in the
//! browser as a chat. The host is the authority for its chat's events; the
//! server keeps a copy for browsers and automation.

pub mod drivers;
pub mod event;
pub mod host;
pub mod render;
pub mod transcript;
