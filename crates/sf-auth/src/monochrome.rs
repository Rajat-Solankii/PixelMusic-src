//! Monochrome interactive verification (visible browser window for the user to complete).
//!
//! Mirrors the Android app's `MonochromeSessions` / `WebCheckRunner`: when Monochrome requires a session
//! check, the user clicks **Verify** in Settings. A visible Edge or Chrome window opens to
//! `https://monochrome.st/challenge` on its own private profile folder. Once **the user** completes the
//! verification and the page populates `cf-turnstile-response`, the window closes and the app exchanges
//! that user-completed token at `POST https://conductor.monochrome.st/session`.
//! The resulting session token is stored in the OS credential store (`Slot::Monochrome`).
//!
//! This module never runs headlessly, never clicks or solves challenges automatically, and never runs
//! without an explicit user action.
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::youtube::{Browser, CALL_TIMEOUT, CONNECT_TIMEOUT, Cdp, browser_path, targets};

pub const CHALLENGE_URL: &str = "https://monochrome.st/challenge";
pub const CONDUCTOR_URL: &str = "https://conductor.monochrome.st";
const TOKEN_FIELD: &str = "cf-turnstile-response";
const POLL_INTERVAL: Duration = Duration::from_millis(500);
const VERIFY_TIMEOUT: Duration = Duration::from_secs(3 * 60);
const DEFAULT_TTL_SECS: i64 = 2400;

/// Stored Monochrome session returned by `POST /session`. Custom `Debug` redacts the token.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonochromeSession {
    pub session: String,
    pub expires: i64,
}

impl std::fmt::Debug for MonochromeSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonochromeSession")
            .field("present", &!self.session.is_empty())
            .field("expires", &self.expires)
            .finish()
    }
}

impl MonochromeSession {
    pub fn is_valid(&self) -> bool {
        !self.session.is_empty() && self.expires > 0
    }

    pub fn is_active(&self) -> bool {
        self.is_valid() && self.expires > now_secs()
    }
}

fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonochromeVerifyError {
    NoBrowser,
    Launch,
    Closed,
    TimedOut,
    Exchange,
}

impl std::fmt::Display for MonochromeVerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let text = match self {
            Self::NoBrowser => mf_i18n::t("Microsoft Edge or Google Chrome is needed to verify Monochrome."),
            Self::Launch => mf_i18n::t("Couldn't open the Monochrome verification window."),
            Self::Closed => mf_i18n::t("The verification window was closed before completing the check."),
            Self::TimedOut => mf_i18n::t("Monochrome verification timed out."),
            Self::Exchange => mf_i18n::t("Monochrome didn't accept the verification token. Try again."),
        };
        f.write_str(&text)
    }
}

impl std::error::Error for MonochromeVerifyError {}

/// Open `https://monochrome.st/challenge` in a visible Edge/Chrome window so the user can complete
/// verification directly. Dropping the future closes the window cleanly.
pub async fn verify_in_browser(profile_dir: &Path) -> Result<String, MonochromeVerifyError> {
    let browser = browser_path().ok_or(MonochromeVerifyError::NoBrowser)?;
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map_err(|_| MonochromeVerifyError::Launch)?
        .port();
    std::fs::create_dir_all(profile_dir).map_err(|_| MonochromeVerifyError::Launch)?;
    let child = Command::new(browser)
        .arg(format!("--remote-debugging-port={port}"))
        .arg(format!("--remote-allow-origins=http://127.0.0.1:{port}"))
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .args(["--no-first-run", "--no-default-browser-check", "--window-size=460,340"])
        .arg(format!("--app={CHALLENGE_URL}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| MonochromeVerifyError::Launch)?;
    let mut browser = Browser(child);
    let http = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(2))
        .timeout(CALL_TIMEOUT)
        .build()
        .map_err(|_| MonochromeVerifyError::Launch)?;
    tokio::time::timeout(VERIFY_TIMEOUT, wait_for_token(&http, port, &mut browser))
        .await
        .map_err(|_| MonochromeVerifyError::TimedOut)?
}

async fn wait_for_token(
    http: &reqwest::Client,
    port: u16,
    browser: &mut Browser,
) -> Result<String, MonochromeVerifyError> {
    let mut seen_browser = false;
    loop {
        tokio::time::sleep(POLL_INTERVAL).await;
        let Some(page_targets) = targets(http, port).await else {
            if seen_browser || browser.exited() {
                return Err(MonochromeVerifyError::Closed);
            }
            continue;
        };
        seen_browser = true;
        let Some(socket) = challenge_page_socket(&page_targets) else {
            if browser.exited() {
                return Err(MonochromeVerifyError::Closed);
            }
            continue;
        };
        if let Some(token) = read_token(&socket).await {
            return Ok(token);
        }
    }
}

fn challenge_page_socket(targets: &[serde_json::Value]) -> Option<String> {
    targets
        .iter()
        .find(|target| {
            target["type"].as_str() == Some("page")
                && target["url"].as_str().is_some_and(|url| url.starts_with(CHALLENGE_URL))
        })
        .and_then(|target| target["webSocketDebuggerUrl"].as_str())
        .map(str::to_owned)
}

async fn read_token(socket_url: &str) -> Option<String> {
    let (socket, _) =
        tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(socket_url)).await.ok()?.ok()?;
    let mut cdp = Cdp { socket, next_id: 0 };
    let script = format!("(function(){{var f=document.getElementsByName('{TOKEN_FIELD}')[0];return f&&f.value?f.value:'';}})()");
    let found = cdp.evaluate(&script).await.filter(|v| !v.trim().is_empty());
    let _ = cdp.socket.close(None).await;
    found
}

/// Exchange a user-completed verification token for a Monochrome session at `POST {base_url}/session`.
pub async fn exchange_token(
    http: &reqwest::Client,
    base_url: &str,
    user_agent: &str,
    token: &str,
) -> Result<MonochromeSession, MonochromeVerifyError> {
    let token = token.trim();
    if token.is_empty() {
        return Err(MonochromeVerifyError::Exchange);
    }
    let url = format!("{}/session", base_url.trim_end_matches('/'));
    let response = http
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(reqwest::header::USER_AGENT, user_agent)
        .json(&json!({ "token": token }))
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| MonochromeVerifyError::Exchange)?;
    if !response.status().is_success() {
        return Err(MonochromeVerifyError::Exchange);
    }
    let body: serde_json::Value = response.json().await.map_err(|_| MonochromeVerifyError::Exchange)?;
    parse_session_response(&body, now_secs())
}

pub fn parse_session_response(body: &serde_json::Value, now: i64) -> Result<MonochromeSession, MonochromeVerifyError> {
    let session = body.get("session").and_then(|v| v.as_str()).unwrap_or("").trim().to_owned();
    if session.is_empty() {
        return Err(MonochromeVerifyError::Exchange);
    }
    let expires = body
        .get("expires")
        .and_then(|v| v.as_i64())
        .filter(|&ts| ts > now)
        .unwrap_or(now + DEFAULT_TTL_SECS);
    Ok(MonochromeSession { session, expires })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_session_response_and_defaults_expiry() {
        let now = 1_700_000_000;
        let parsed = parse_session_response(&json!({ "session": "abc", "expires": now + 3600 }), now).unwrap();
        assert_eq!((parsed.session.as_str(), parsed.expires), ("abc", now + 3600));

        let fallback = parse_session_response(&json!({ "session": "xyz" }), now).unwrap();
        assert_eq!((fallback.session.as_str(), fallback.expires), ("xyz", now + DEFAULT_TTL_SECS));

        assert_eq!(parse_session_response(&json!({ "session": "" }), now), Err(MonochromeVerifyError::Exchange));
        assert_eq!(parse_session_response(&json!({ "session": null }), now), Err(MonochromeVerifyError::Exchange));
    }

    #[test]
    fn matches_only_challenge_page_targets() {
        let targets = vec![
            json!({ "type": "page", "url": "https://example.com/", "webSocketDebuggerUrl": "ws://wrong" }),
            json!({ "type": "page", "url": "https://monochrome.st/challenge?x=1", "webSocketDebuggerUrl": "ws://right" }),
        ];
        assert_eq!(challenge_page_socket(&targets).as_deref(), Some("ws://right"));
    }
}
