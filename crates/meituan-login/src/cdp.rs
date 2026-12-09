use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use meituan_session::{AUTH_COOKIE_HINTS, SessionData, StoredCookie};
use serde::Deserialize;
use tokio::process::Child;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use crate::browser::is_login_completed_url;

#[derive(Debug, Deserialize)]
pub struct CdpVersionInfo {
    #[serde(rename = "webSocketDebuggerUrl")]
    pub web_socket_debugger_url: String,
    #[serde(rename = "User-Agent", default)]
    pub user_agent: String,
}

#[derive(Debug, Deserialize)]
pub struct CdpTargetInfo {
    #[serde(rename = "type")]
    pub target_type: String,
    pub url: String,
    #[serde(rename = "webSocketDebuggerUrl", default)]
    pub web_socket_debugger_url: String,
}

#[derive(Debug, Deserialize)]
pub struct CdpCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub expires: Option<f64>,
    #[serde(rename = "httpOnly", default)]
    pub http_only: bool,
    #[serde(default)]
    pub secure: bool,
    #[serde(rename = "sameSite", default)]
    pub same_site: Option<String>,
}

impl From<CdpCookie> for StoredCookie {
    fn from(c: CdpCookie) -> Self {
        Self {
            name: c.name,
            value: c.value,
            domain: c.domain,
            path: c.path,
            expires: c.expires,
            http_only: c.http_only,
            secure: c.secure,
            same_site: c.same_site,
        }
    }
}

pub struct LoginCaptureResult {
    pub final_url: String,
    pub page_ws_url: Option<String>,
}

pub async fn wait_for_cdp_ready(
    client: &reqwest::Client,
    port: u16,
    child: &mut Child,
) -> Result<CdpVersionInfo> {
    let url = format!("http://127.0.0.1:{port}/json/version");
    let deadline = Instant::now() + Duration::from_secs(20);

    loop {
        if let Ok(Some(status)) = child.try_wait() {
            bail!("browser exited prematurely with status {status}");
        }

        if let Ok(resp) = client.get(&url).send().await
            && resp.status().is_success()
            && let Ok(info) = resp.json::<CdpVersionInfo>().await
        {
            return Ok(info);
        }

        if Instant::now() >= deadline {
            bail!("timed out waiting for browser DevTools endpoint on port {port}");
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

pub async fn wait_for_manual_login(
    client: &reqwest::Client,
    port: u16,
    browser_ws_url: &str,
    success_prefix: &str,
    timeout_secs: u64,
    all_domains: bool,
    child: &mut Child,
) -> Result<LoginCaptureResult> {
    let targets_url = format!("http://127.0.0.1:{port}/json/list");
    let started_at = Instant::now();
    let deadline = started_at + Duration::from_secs(timeout_secs);
    let mut enter_rx = spawn_enter_listener();
    let mut enter_open = true;
    let mut last_seen_url = String::new();
    let mut last_page_ws: Option<String> = None;
    let mut saw_login_flow = false;

    loop {
        if let Ok(Some(status)) = child.try_wait() {
            bail!("browser window was closed before login completed (exit status: {status})");
        }

        if let Ok(resp) = client.get(&targets_url).send().await
            && resp.status().is_success()
            && let Ok(targets) = resp.json::<Vec<CdpTargetInfo>>().await
        {
            for target in targets {
                if target.target_type != "page" {
                    continue;
                }
                if !target.url.is_empty() && !target.url.starts_with("devtools://") {
                    last_seen_url = target.url.clone();
                    if !target.web_socket_debugger_url.is_empty() {
                        last_page_ws = Some(target.web_socket_debugger_url.clone());
                    }
                }
                if is_login_flow_url(&target.url) {
                    saw_login_flow = true;
                }

                // Wait briefly after launch so an initial unauthenticated redirect to login.html
                // has time to happen before checking completion.
                let ready_to_check =
                    saw_login_flow || started_at.elapsed() >= Duration::from_secs(3);
                if ready_to_check && is_login_completed_url(&target.url, success_prefix) {
                    let page_ws = if target.web_socket_debugger_url.is_empty() {
                        None
                    } else {
                        Some(target.web_socket_debugger_url.as_str())
                    };
                    if let Ok(cookies) = fetch_cookies_with_fallback(browser_ws_url, page_ws).await
                    {
                        let stored: Vec<StoredCookie> =
                            cookies.into_iter().map(StoredCookie::from).collect();
                        let relevant = if all_domains {
                            stored
                        } else {
                            SessionData::filter_relevant_cookies(stored)
                        };
                        if has_completed_session_cookies(&relevant, saw_login_flow) {
                            return Ok(LoginCaptureResult {
                                final_url: target.url,
                                page_ws_url: page_ws.map(str::to_string),
                            });
                        }
                    }
                }
            }
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            bail!("timed out after {timeout_secs}s waiting for manual login to complete");
        }

        let sleep_dur = remaining.min(Duration::from_millis(800));
        if enter_open {
            tokio::select! {
                _ = tokio::time::sleep(sleep_dur) => {}
                msg = enter_rx.recv() => {
                    match msg {
                        Some(()) => {
                            return Ok(LoginCaptureResult {
                                final_url: if last_seen_url.is_empty() {
                                    success_prefix.to_string()
                                } else {
                                    last_seen_url
                                },
                                page_ws_url: last_page_ws,
                            });
                        }
                        None => {
                            // Stdin reached EOF (non-interactive); keep polling browser URL.
                            enter_open = false;
                        }
                    }
                }
            }
        } else {
            tokio::time::sleep(sleep_dur).await;
        }
    }
}

/// Uses a detached OS thread instead of `tokio::io::stdin()` so Tokio runtime shutdown
/// never blocks waiting on an interactive console/pipe read when login finishes or times out.
fn spawn_enter_listener() -> mpsc::Receiver<()> {
    let (tx, rx) = mpsc::channel(1);
    std::thread::spawn(move || {
        let mut buf = String::new();
        if let Ok(n) = std::io::stdin().read_line(&mut buf)
            && n > 0
        {
            let _ = tx.blocking_send(());
        }
    });
    rx
}

pub fn is_login_flow_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("login.html")
        || lower.contains("epassport.meituan.com")
        || lower.contains("biz-choice.html")
        || lower.contains("#/login")
        || lower.contains("login_gw")
}

pub fn has_completed_session_cookies(cookies: &[StoredCookie], saw_login_flow: bool) -> bool {
    if cookies.is_empty() {
        return false;
    }
    if cookies
        .iter()
        .any(|c| AUTH_COOKIE_HINTS.iter().any(|hint| c.name == *hint) && !c.value.is_empty())
    {
        return true;
    }
    saw_login_flow && !cookies.is_empty()
}

pub async fn fetch_cookies_with_fallback(
    browser_ws_url: &str,
    page_ws_url: Option<&str>,
) -> Result<Vec<CdpCookie>> {
    if let Some(page_ws) = page_ws_url
        && let Ok(cookies) = send_cdp_cookie_command(page_ws, "Network.getAllCookies").await
        && !cookies.is_empty()
    {
        return Ok(cookies);
    }

    send_cdp_cookie_command(browser_ws_url, "Storage.getCookies").await
}

async fn send_cdp_cookie_command(ws_url: &str, method: &str) -> Result<Vec<CdpCookie>> {
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url)
        .await
        .with_context(|| format!("failed to connect to CDP WebSocket '{ws_url}'"))?;

    let req = serde_json::json!({
        "id": 1,
        "method": method
    });
    ws.send(Message::Text(req.to_string().into()))
        .await
        .with_context(|| format!("failed to send {method} over CDP"))?;

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let next = tokio::time::timeout(Duration::from_secs(3), ws.next()).await;
        match next {
            Ok(Some(Ok(Message::Text(txt)))) => {
                let val: serde_json::Value = serde_json::from_str(&txt)
                    .context("invalid JSON received from CDP WebSocket")?;
                if val.get("id").and_then(|v| v.as_u64()) == Some(1) {
                    if let Some(err) = val.get("error") {
                        bail!("CDP {method} returned error: {err}");
                    }
                    let cookies_val = val
                        .get("result")
                        .and_then(|r| r.get("cookies"))
                        .cloned()
                        .context("CDP response missing result.cookies")?;
                    let cookies: Vec<CdpCookie> = serde_json::from_value(cookies_val)
                        .context("failed to decode CDP cookies")?;
                    return Ok(cookies);
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => {
                bail!("CDP WebSocket closed before returning cookies");
            }
            Ok(Some(Err(err))) => {
                return Err(err).context("CDP WebSocket error while reading cookies");
            }
            _ => {}
        }
    }

    bail!("timed out waiting for CDP {method} response");
}

pub async fn close_browser_cdp(ws_url: &str) -> Result<()> {
    let (mut ws, _) = tokio_tungstenite::connect_async(ws_url).await?;
    let req = serde_json::json!({
        "id": 2,
        "method": "Browser.close"
    });
    ws.send(Message::Text(req.to_string().into())).await?;
    Ok(())
}

/// Evaluates a read-only expression on the logged-in page to read the merchant/account name if exposed in storage/window.
pub async fn evaluate_page_account_hint(page_ws_url: &str) -> Result<Option<String>> {
    let (mut ws, _) = tokio_tungstenite::connect_async(page_ws_url)
        .await
        .with_context(|| format!("failed to connect to CDP page '{page_ws_url}'"))?;

    let expr = r#"(() => {
        try {
            const keys = ['acctName','accountName','userName','username','merchantName','brandName','wmPoiName','poiName','shopName'];
            for (const k of keys) {
                const v = window.localStorage && window.localStorage.getItem(k);
                if (v && v.trim() && v.trim() !== 'null' && v.trim() !== 'undefined') return v.trim();
            }
            for (let i = 0; i < (window.localStorage ? window.localStorage.length : 0); i++) {
                const k = window.localStorage.key(i);
                const raw = window.localStorage.getItem(k);
                if (!raw || raw[0] !== '{') continue;
                try {
                    const obj = JSON.parse(raw);
                    for (const f of keys) {
                        if (typeof obj[f] === 'string' && obj[f].trim()) return obj[f].trim();
                    }
                    if (obj.userInfo && typeof obj.userInfo === 'object') {
                        for (const f of keys) {
                            if (typeof obj.userInfo[f] === 'string' && obj.userInfo[f].trim()) return obj.userInfo[f].trim();
                        }
                    }
                } catch (_) {}
            }
        } catch (_) {}
        return '';
    })()"#;

    let req = serde_json::json!({
        "id": 3,
        "method": "Runtime.evaluate",
        "params": {
            "expression": expr,
            "returnByValue": true
        }
    });
    ws.send(Message::Text(req.to_string().into())).await?;

    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match tokio::time::timeout(Duration::from_secs(1), ws.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&txt)
                    && val.get("id").and_then(|v| v.as_u64()) == Some(3)
                {
                    let extracted = val
                        .get("result")
                        .and_then(|r| r.get("result"))
                        .and_then(|r| r.get("value"))
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    return Ok(extracted);
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) => break,
            _ => {}
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_cookie(name: &str, value: &str) -> StoredCookie {
        StoredCookie {
            name: name.into(),
            value: value.into(),
            domain: ".meituan.com".into(),
            path: "/".into(),
            expires: None,
            http_only: true,
            secure: true,
            same_site: None,
        }
    }

    #[test]
    fn detects_login_flow_urls() {
        assert!(is_login_flow_url(
            "https://ecom.meituan.com/bizaccount/login.html"
        ));
        assert!(is_login_flow_url(
            "https://epassport.meituan.com/portal/login"
        ));
        assert!(is_login_flow_url(
            "https://ecom.meituan.com/bizaccount/biz-choice.html"
        ));
        assert!(is_login_flow_url(
            "https://e.waimai.meituan.com/new_fe/login_gw#/login"
        ));
        assert!(!is_login_flow_url("https://ecom.meituan.com/meishi/"));
        assert!(!is_login_flow_url("https://e.waimai.meituan.com/"));
    }

    #[test]
    fn requires_auth_cookie_or_observed_login_flow() {
        assert!(!has_completed_session_cookies(&[], false));
        assert!(!has_completed_session_cookies(&[], true));
        assert!(!has_completed_session_cookies(
            &[mk_cookie("_lxsdk_cuid", "123")],
            false
        ));
        assert!(has_completed_session_cookies(
            &[mk_cookie("eplt", "abc")],
            false
        ));
        assert!(has_completed_session_cookies(
            &[mk_cookie("custom", "xyz")],
            true
        ));
    }
}
