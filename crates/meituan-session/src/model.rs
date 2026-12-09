use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::matcher::{cookie_header_for_url, is_relevant_domain};

pub const DEFAULT_LOGIN_URL: &str = "https://ecom.meituan.com/meishi/";
pub const DEFAULT_SUCCESS_PREFIX: &str = "https://ecom.meituan.com/meishi";
pub const WAIMAI_LOGIN_URL: &str = "https://e.waimai.meituan.com/new_fe/login_gw#/login";
pub const WAIMAI_SUCCESS_PREFIX: &str = "https://e.waimai.meituan.com";
pub const DEFAULT_PROFILE_NAME: &str = "default";
pub const AUTH_COOKIE_HINTS: &[&str] = &[
    "eplt",
    "com.sankuai.meishi.fe.kdb-bsid",
    "lt",
    "token",
    "bsid",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountPlatform {
    Kaidianbao,
    Waimai,
}

impl AccountPlatform {
    pub fn cli_name(self) -> &'static str {
        match self {
            Self::Kaidianbao => "kaidianbao",
            Self::Waimai => "waimai",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Kaidianbao => "经营宝",
            Self::Waimai => "外卖",
        }
    }

    pub fn default_login_url(self) -> &'static str {
        match self {
            Self::Kaidianbao => DEFAULT_LOGIN_URL,
            Self::Waimai => WAIMAI_LOGIN_URL,
        }
    }

    pub fn default_success_prefix(self) -> &'static str {
        match self {
            Self::Kaidianbao => DEFAULT_SUCCESS_PREFIX,
            Self::Waimai => WAIMAI_SUCCESS_PREFIX,
        }
    }
}

impl std::fmt::Display for AccountPlatform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.cli_name())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StoredCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    #[serde(default)]
    pub expires: Option<f64>,
    #[serde(default)]
    pub http_only: bool,
    #[serde(default)]
    pub secure: bool,
    #[serde(default)]
    pub same_site: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionData {
    pub version: u32,
    pub saved_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<AccountPlatform>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_name: Option<String>,
    pub login_url: String,
    pub final_url: String,
    pub user_agent: String,
    pub cookies: Vec<StoredCookie>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LocalSessionValidity {
    pub valid: bool,
    pub total_cookies: usize,
    pub active_cookies: usize,
    pub expired_cookies: usize,
    pub has_active_auth_cookie: bool,
    pub expires_in_secs: Option<i64>,
    pub reason: String,
}

impl SessionData {
    pub fn new(
        login_url: String,
        final_url: String,
        user_agent: String,
        cookies: Vec<StoredCookie>,
    ) -> Self {
        Self {
            version: 1,
            saved_at: Utc::now(),
            platform: None,
            account_name: None,
            login_url,
            final_url,
            user_agent,
            cookies,
        }
    }

    pub fn with_platform_metadata(
        mut self,
        platform: AccountPlatform,
        account_name: Option<String>,
    ) -> Self {
        self.platform = Some(platform);
        self.account_name = account_name.filter(|s| !s.trim().is_empty());
        self
    }

    pub fn inferred_platform(&self) -> Option<AccountPlatform> {
        if let Some(p) = self.platform {
            return Some(p);
        }
        let lower_final = self.final_url.to_ascii_lowercase();
        let lower_login = self.login_url.to_ascii_lowercase();
        if lower_final.contains("waimai.meituan.com")
            || lower_final.contains("waimaieapp.meituan.com")
            || lower_login.contains("waimai.meituan.com")
        {
            return Some(AccountPlatform::Waimai);
        }
        if lower_final.contains("ecom.meituan.com") || lower_login.contains("ecom.meituan.com") {
            return Some(AccountPlatform::Kaidianbao);
        }
        None
    }

    pub fn filter_relevant_cookies(cookies: Vec<StoredCookie>) -> Vec<StoredCookie> {
        cookies
            .into_iter()
            .filter(|c| is_relevant_domain(&c.domain))
            .collect()
    }

    /// Builds an HTTP `Cookie` header value for `url` using domain, path, scheme, and expiry rules.
    pub fn cookie_header_for_url(&self, url: &Url, now_epoch_secs: f64) -> Option<String> {
        cookie_header_for_url(&self.cookies, url, now_epoch_secs)
    }

    pub fn active_cookie_count(&self, now_epoch_secs: f64) -> usize {
        self.cookies
            .iter()
            .filter(|c| !is_cookie_expired(c, now_epoch_secs))
            .count()
    }

    pub fn expired_cookie_count(&self, now_epoch_secs: f64) -> usize {
        self.cookies
            .iter()
            .filter(|c| is_cookie_expired(c, now_epoch_secs))
            .count()
    }

    /// Returns the shortest remaining TTL (in seconds) across key auth cookies, or across all
    /// persistent cookies if no hint cookie carries an explicit expiry timestamp.
    /// Negative values indicate an already-expired cookie.
    pub fn key_cookie_remaining_secs(&self, now_epoch_secs: f64) -> Option<i64> {
        let auth_ttls: Vec<i64> = self
            .cookies
            .iter()
            .filter(|c| AUTH_COOKIE_HINTS.iter().any(|hint| c.name == *hint))
            .filter_map(|c| c.expires.filter(|&e| e > 0.0))
            .map(|exp| (exp - now_epoch_secs).floor() as i64)
            .collect();

        if let Some(min_auth) = auth_ttls.into_iter().min() {
            return Some(min_auth);
        }

        self.cookies
            .iter()
            .filter_map(|c| c.expires.filter(|&e| e > 0.0))
            .map(|exp| (exp - now_epoch_secs).floor() as i64)
            .min()
    }

    /// Evaluates client-side session validity based on cookie presence, active auth hints, and TTL.
    pub fn check_local_validity(&self, now_epoch_secs: f64) -> LocalSessionValidity {
        let total_cookies = self.cookies.len();
        let active_cookies = self.active_cookie_count(now_epoch_secs);
        let expired_cookies = self.expired_cookie_count(now_epoch_secs);
        let expires_in_secs = self.key_cookie_remaining_secs(now_epoch_secs);
        let has_active_auth_cookie = self.cookies.iter().any(|c| {
            AUTH_COOKIE_HINTS.iter().any(|hint| c.name == *hint)
                && !c.value.is_empty()
                && !is_cookie_expired(c, now_epoch_secs)
        });

        let (valid, reason) = if total_cookies == 0 {
            (false, "session contains zero cookies".to_string())
        } else if active_cookies == 0 {
            (false, "all stored cookies have expired".to_string())
        } else if matches!(expires_in_secs, Some(rem) if rem <= 0) {
            (false, "key session cookie has expired".to_string())
        } else {
            (true, "ok".to_string())
        };

        LocalSessionValidity {
            valid,
            total_cookies,
            active_cookies,
            expired_cookies,
            has_active_auth_cookie,
            expires_in_secs,
            reason,
        }
    }
}

fn is_cookie_expired(cookie: &StoredCookie, now_epoch_secs: f64) -> bool {
    matches!(cookie.expires, Some(exp) if exp > 0.0 && exp <= now_epoch_secs)
}

pub fn validate_http_url(raw: &str) -> Result<Url> {
    let parsed = Url::parse(raw).with_context(|| format!("invalid URL '{raw}'"))?;
    match parsed.scheme() {
        "http" | "https" => Ok(parsed),
        other => bail!("unsupported URL scheme '{other}'; expected http or https"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_cookie(name: &str, expires: Option<f64>) -> StoredCookie {
        StoredCookie {
            name: name.into(),
            value: "val".into(),
            domain: ".meituan.com".into(),
            path: "/".into(),
            expires,
            http_only: true,
            secure: true,
            same_site: None,
        }
    }

    #[test]
    fn local_validity_detects_empty_and_expired_sessions() {
        let empty = SessionData::new(
            DEFAULT_LOGIN_URL.into(),
            DEFAULT_LOGIN_URL.into(),
            "Mozilla/5.0".into(),
            vec![],
        );
        assert!(!empty.check_local_validity(1000.0).valid);

        let expired = SessionData::new(
            DEFAULT_LOGIN_URL.into(),
            DEFAULT_LOGIN_URL.into(),
            "Mozilla/5.0".into(),
            vec![
                mk_cookie("_lxsdk", Some(5000.0)),
                mk_cookie("eplt", Some(900.0)),
            ],
        );
        let res = expired.check_local_validity(1000.0);
        assert!(!res.valid);
        assert!(!res.has_active_auth_cookie);
        assert_eq!(res.expires_in_secs, Some(-100));

        let valid = SessionData::new(
            DEFAULT_LOGIN_URL.into(),
            DEFAULT_LOGIN_URL.into(),
            "Mozilla/5.0".into(),
            vec![mk_cookie("eplt", Some(2500.0))],
        );
        let ok_res = valid.check_local_validity(1000.0);
        assert!(ok_res.valid);
        assert!(ok_res.has_active_auth_cookie);
        assert_eq!(ok_res.expires_in_secs, Some(1500));
    }
}
