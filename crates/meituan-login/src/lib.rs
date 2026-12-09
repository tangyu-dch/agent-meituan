pub mod browser;
pub mod cdp;
#[cfg(windows)]
mod webview;

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use meituan_session::{
    AccountPlatform, SessionData, StoredCookie, default_data_dir, default_profile_dir_for,
    now_epoch_secs, validate_http_url, validate_profile_name,
};

pub use browser::{detect_browsers, is_login_completed_url, resolve_browser_executable};

#[derive(Debug, Clone)]
pub struct LoginConfig {
    /// Optional explicit profile name; when None, resolves from the logged-in account name.
    pub profile: Option<String>,
    pub platform: AccountPlatform,
    pub url: String,
    pub success_prefix: String,
    pub browser: Option<PathBuf>,
    pub system_browser: bool,
    pub timeout_secs: u64,
    pub keep_open: bool,
    pub all_domains: bool,
    pub quiet: bool,
}

impl Default for LoginConfig {
    fn default() -> Self {
        let platform = AccountPlatform::Kaidianbao;
        Self {
            profile: None,
            platform,
            url: platform.default_login_url().to_string(),
            success_prefix: platform.default_success_prefix().to_string(),
            browser: None,
            system_browser: false,
            timeout_secs: 300,
            keep_open: false,
            all_domains: false,
            quiet: false,
        }
    }
}

/// Sanitizes an arbitrary merchant/account name into a valid `--profile` identifier.
pub fn sanitize_profile_name(raw: &str) -> Option<String> {
    let mut cleaned = String::new();
    let mut last_dash = false;
    for c in raw.trim().chars() {
        if c.is_control()
            || c.is_whitespace()
            || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        {
            if !cleaned.is_empty() && !last_dash {
                cleaned.push('-');
                last_dash = true;
            }
        } else {
            cleaned.push(c);
            last_dash = false;
        }
        if cleaned.chars().count() >= 64 {
            break;
        }
    }
    let trimmed = cleaned.trim_matches(|c| c == '-' || c == '_' || c == '.');
    if trimmed.is_empty() || validate_profile_name(trimmed).is_err() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn brand_prefix_from_poi_name(name: &str) -> String {
    let trimmed = name.trim();
    for sep in ['(', '（'] {
        if let Some((prefix, _)) = trimmed.split_once(sep) {
            let p = prefix.trim();
            if !p.is_empty() {
                return p.to_string();
            }
        }
    }
    trimmed.to_string()
}

fn cookie_account_name_hint(cookies: &[StoredCookie], platform: AccountPlatform) -> Option<String> {
    for key in [
        "acctName",
        "accountName",
        "account_name",
        "userName",
        "user_name",
        "merchantName",
        "wmPoiName",
        "poiName",
        "shopName",
    ] {
        if let Some(val) = cookies
            .iter()
            .find(|c| c.name == key && !c.value.trim().is_empty())
            .map(|c| c.value.trim())
            && let Some(clean) = sanitize_profile_name(val)
        {
            return Some(clean);
        }
    }

    for id_key in ["acctId", "e_b_id", "bizAcctId", "userId", "uid"] {
        if let Some(val) = cookies
            .iter()
            .find(|c| c.name == id_key && !c.value.trim().is_empty())
            .map(|c| c.value.trim())
            && let Some(clean) = sanitize_profile_name(&format!("{}_{val}", platform.cli_name()))
        {
            return Some(clean);
        }
    }
    None
}

async fn lookup_kaidianbao_brand_name(
    cookies: &[StoredCookie],
    user_agent: &str,
) -> Option<String> {
    let Ok(url) = reqwest::Url::parse(&format!(
        "https://ecom.meituan.com/emis/gw/TPcPoiService/getPcPoiList?_tm={}&yodaReady=h5&csecversion=4.3.0&csecplatform=4",
        (now_epoch_secs() * 1000.0) as i64
    )) else {
        return None;
    };
    let cookie_header = SessionData::new(
        url.to_string(),
        url.to_string(),
        user_agent.to_string(),
        cookies.to_vec(),
    )
    .cookie_header_for_url(&url, now_epoch_secs())?;

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    let resp = client
        .get(url)
        .header("Accept", "application/JSON")
        .header("Cookie", cookie_header)
        .header("User-Agent", user_agent)
        .send()
        .await
        .ok()?;
    let json: serde_json::Value = resp.json().await.ok()?;
    let groups = json.get("data")?.as_array()?;
    for g in groups {
        let Some(pois) = g.get("pois").and_then(|v| v.as_array()) else {
            continue;
        };
        for p in pois {
            let poi_id = p.get("poiId").and_then(|v| v.as_i64()).unwrap_or_default();
            if poi_id < 0 {
                continue;
            }
            if let Some(name) = p.get("poiName").and_then(|v| v.as_str()) {
                let brand = brand_prefix_from_poi_name(name);
                if let Some(clean) = sanitize_profile_name(&brand) {
                    return Some(clean);
                }
            }
        }
    }
    None
}

async fn detect_account_name(
    platform: AccountPlatform,
    page_ws_url: Option<&str>,
    cookies: &[StoredCookie],
    user_agent: &str,
) -> String {
    if let Some(ws) = page_ws_url
        && let Ok(Some(raw)) = cdp::evaluate_page_account_hint(ws).await
        && let Some(clean) = sanitize_profile_name(&raw)
    {
        return clean;
    }
    if platform == AccountPlatform::Kaidianbao
        && let Some(brand) = lookup_kaidianbao_brand_name(cookies, user_agent).await
    {
        return brand;
    }
    if let Some(hint) = cookie_account_name_hint(cookies, platform) {
        return hint;
    }
    format!(
        "{}_{}",
        platform.cli_name(),
        chrono::Utc::now().format("%Y%m%d_%H%M%S")
    )
}

/// Opens a WebView2 window on Windows (or an external browser when requested) for
/// manual login, then captures cookies without automating the login flow itself.
pub async fn run_manual_login(cfg: &LoginConfig) -> Result<SessionData> {
    validate_http_url(&cfg.url)?;
    #[cfg(windows)]
    if !cfg.system_browser && cfg.browser.is_none() && !cfg.keep_open {
        return webview::run_embedded_login(cfg).await;
    }
    let browser_exe = resolve_browser_executable(cfg.browser.as_deref())?;
    let profile_dir = match cfg.profile.as_deref() {
        Some(name) => default_profile_dir_for(name)?,
        None => default_data_dir()?
            .join("staging-browser")
            .join(cfg.platform.cli_name()),
    };
    fs::create_dir_all(&profile_dir).with_context(|| {
        format!(
            "failed to create browser profile directory '{}'",
            profile_dir.display()
        )
    })?;

    let debug_port = browser::allocate_local_port()?;
    let mut child =
        browser::spawn_visible_browser(&browser_exe, &profile_dir, debug_port, &cfg.url)?;

    if !cfg.quiet {
        let profile_label = cfg.profile.as_deref().unwrap_or("<auto-detect-account>");
        eprintln!(
            "Browser launched (platform '{}', profile '{}'): {}",
            cfg.platform.label(),
            profile_label,
            browser_exe.display()
        );
        eprintln!(
            "Please complete phone/password login, SMS verification, and slider verification manually in the browser window."
        );
        eprintln!(
            "Waiting for redirect to '{}' (or press Enter here after you finish logging in)...",
            cfg.success_prefix
        );
    }

    let cdp_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .context("failed to build local CDP HTTP client")?;

    let version_info = cdp::wait_for_cdp_ready(&cdp_client, debug_port, &mut child).await?;
    let capture = cdp::wait_for_manual_login(
        &cdp_client,
        debug_port,
        &version_info.web_socket_debugger_url,
        &cfg.success_prefix,
        cfg.timeout_secs,
        cfg.all_domains,
        &mut child,
    )
    .await?;

    let raw_cookies = cdp::fetch_cookies_with_fallback(
        &version_info.web_socket_debugger_url,
        capture.page_ws_url.as_deref(),
    )
    .await?;
    let stored_cookies: Vec<StoredCookie> =
        raw_cookies.into_iter().map(StoredCookie::from).collect();
    let cookies = if cfg.all_domains {
        stored_cookies
    } else {
        SessionData::filter_relevant_cookies(stored_cookies)
    };

    if cookies.is_empty() {
        bail!("captured zero cookies after login; ensure login succeeded before saving");
    }

    let user_agent = if version_info.user_agent.is_empty() {
        "Mozilla/5.0".to_string()
    } else {
        version_info.user_agent
    };

    let detected_account = if let Some(explicit) = cfg.profile.as_deref() {
        explicit.to_string()
    } else {
        detect_account_name(
            cfg.platform,
            capture.page_ws_url.as_deref(),
            &cookies,
            &user_agent,
        )
        .await
    };

    if !cfg.keep_open {
        let _ = cdp::close_browser_cdp(&version_info.web_socket_debugger_url).await;
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill().await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    Ok(
        SessionData::new(cfg.url.clone(), capture.final_url, user_agent, cookies)
            .with_platform_metadata(cfg.platform, Some(detected_account)),
    )
}
