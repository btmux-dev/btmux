//! Opt-out reminder that a newer release exists. Never downloads or installs.

use std::sync::Mutex;
use std::time::Duration;

use axum::{extract::State, Json};
use serde::{Deserialize, Serialize};
use tokio::time::Instant;

use crate::config::VERSION;
use crate::session::manager::SessionManager;
use crate::upgrade_status::is_newer;
use crate::ws::control::{NotificationLevel, ServerMessage};
use crate::AppState;

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/btmux-dev/btmux/releases/latest";
const RELEASES_URL: &str = "https://github.com/btmux-dev/btmux/releases/latest";
const STARTUP_DELAY: Duration = Duration::from_secs(60);
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const RETRY_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// How often to look for a viewer when a toast could not be delivered.
const TICK: Duration = Duration::from_secs(5 * 60);
/// How old a fetched release may be before it is fetched again.
const STATUS_MAX_AGE: Duration = Duration::from_secs(10 * 60);

/// The last fetched release tag and when it was fetched.
static LATEST: Mutex<Option<(Instant, String)>> = Mutex::new(None);
/// Held while fetching, so concurrent requests share one fetch.
static FETCHING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Deserialize)]
struct Release {
    tag_name: String,
}

fn cached(max_age: Duration) -> Option<String> {
    LATEST
        .lock()
        .unwrap()
        .as_ref()
        .filter(|(at, _)| at.elapsed() < max_age)
        .map(|(_, tag)| tag.clone())
}

async fn fetch_latest() -> Result<String, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("btmux/{VERSION}"))
        .build()
        .map_err(|e| e.to_string())?;
    let body = client
        .get(LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .and_then(|response| response.error_for_status())
        .map_err(|e| e.to_string())?
        .text()
        .await
        .map_err(|e| e.to_string())?;
    let release: Release = serde_json::from_str(&body).map_err(|e| e.to_string())?;
    *LATEST.lock().unwrap() = Some((Instant::now(), release.tag_name.clone()));
    Ok(release.tag_name)
}

/// The latest release tag, fetched unless one younger than `max_age` is
/// cached, then broadcast to tabs when fetched.
async fn latest(state: &AppState, max_age: Duration) -> Result<String, String> {
    let _fetching = FETCHING.lock().await;
    if let Some(tag) = cached(max_age) {
        return Ok(tag);
    }
    let tag = fetch_latest().await?;
    broadcast(&*state.read().await);
    Ok(tag)
}

fn status_of(tag: &str) -> UpdateStatus {
    let latest = tag.trim_start_matches('v').to_string();
    if is_newer(tag, VERSION) {
        UpdateStatus::Available {
            latest,
            url: RELEASES_URL.to_string(),
        }
    } else {
        UpdateStatus::Current { latest }
    }
}

/// What tabs are told: `None` until a release was fetched.
pub fn status(mgr: &SessionManager) -> Option<UpdateStatus> {
    if !mgr.check_for_updates() {
        return Some(UpdateStatus::Disabled);
    }
    cached(Duration::MAX).map(|tag| status_of(&tag))
}

/// Push the current status to every control socket (on fetch and config reload).
pub fn broadcast(mgr: &SessionManager) {
    if let Some(status) = status(mgr) {
        let _ = mgr
            .events()
            .send(serde_json::to_string(&ServerMessage::Update { status }).unwrap());
    }
}

/// For `/api/update`: how the running version compares to the latest release.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
#[cfg_attr(test, derive(ts_rs::TS))]
pub enum UpdateStatus {
    /// `check-for-updates` is off.
    Disabled,
    Current {
        latest: String,
    },
    Available {
        latest: String,
        url: String,
    },
    Error {
        message: String,
    },
}

/// `GET /api/update`: fetch the latest release unless a recent one is cached.
pub async fn api_status(State(state): State<AppState>) -> Json<UpdateStatus> {
    if !state.read().await.check_for_updates() {
        return Json(UpdateStatus::Disabled);
    }
    Json(match latest(&state, STATUS_MAX_AGE).await {
        Ok(tag) => status_of(&tag),
        Err(message) => UpdateStatus::Error { message },
    })
}

pub fn spawn(state: AppState) {
    tokio::spawn(async move {
        let mut next_fetch = Instant::now() + STARTUP_DELAY;
        let mut notified: Option<String> = None;
        loop {
            tokio::time::sleep(TICK.min(next_fetch.saturating_duration_since(Instant::now())))
                .await;
            // Re-read every tick so config reloads take effect without a restart.
            if !state.read().await.check_for_updates() {
                continue;
            }
            if Instant::now() >= next_fetch {
                match latest(&state, STATUS_MAX_AGE).await {
                    Ok(tag) => {
                        tracing::debug!("latest release is {tag}");
                        next_fetch = Instant::now() + CHECK_INTERVAL;
                    }
                    Err(e) => {
                        tracing::debug!("update check failed: {e}");
                        next_fetch = Instant::now() + RETRY_INTERVAL;
                    }
                }
            }
            // Also fetched when About opens.
            let Some(tag) = cached(Duration::MAX) else {
                continue;
            };
            if notified.as_deref() == Some(&tag) || !is_newer(&tag, VERSION) {
                continue;
            }
            let message = ServerMessage::Toast {
                message: format!(
                    "btmux {} is available (running {VERSION}): {RELEASES_URL}",
                    tag.trim_start_matches('v')
                ),
                level: NotificationLevel::Info,
                persistent: true,
            };
            let json = serde_json::to_string(&message).unwrap();
            // Fails only when no browser is connected; retry on a later tick.
            if state.read().await.events().send(json).is_ok() {
                notified = Some(tag);
            }
        }
    });
}
