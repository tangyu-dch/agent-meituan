use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::Serialize;

use crate::model::{DEFAULT_PROFILE_NAME, SessionData};

const APP_DIR_NAME: &str = "agent-meituan";
const SESSION_FILE_NAME: &str = "session.json";
const PROFILE_DIR_NAME: &str = "browser-profile";
const PROFILES_DIR_NAME: &str = "profiles";
const ACTIVE_PROFILE_FILE: &str = "active-profile";

#[derive(Debug, Clone, Serialize)]
pub struct ProfileSummary {
    pub name: String,
    pub active: bool,
    pub session_file: String,
    pub has_session: bool,
    pub has_browser_profile: bool,
    pub saved_at: Option<String>,
    pub cookie_count: usize,
    pub expires_in_secs: Option<i64>,
}

pub fn default_data_dir() -> Result<PathBuf> {
    let base = dirs::config_dir()
        .or_else(dirs::home_dir)
        .context("could not determine user config or home directory")?;
    Ok(base.join(APP_DIR_NAME))
}

pub fn validate_profile_name(name: &str) -> Result<&str> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        bail!("profile name cannot be empty");
    }
    if trimmed == "." || trimmed == ".." {
        bail!("invalid profile name '{trimmed}'");
    }
    if trimmed.chars().count() > 64 {
        bail!("profile name cannot exceed 64 characters");
    }
    if trimmed.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
    }) {
        bail!(
            "invalid profile name '{trimmed}': whitespace, control characters, and path characters (/ \\ : * ? \" < > |) are not allowed"
        );
    }
    Ok(trimmed)
}

pub fn get_active_profile_in(data_dir: &Path) -> Result<String> {
    let marker = data_dir.join(ACTIVE_PROFILE_FILE);
    if marker.exists() {
        let raw = fs::read_to_string(&marker).with_context(|| {
            format!("failed to read active profile file '{}'", marker.display())
        })?;
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(validate_profile_name(trimmed)?.to_string());
        }
    }

    let profiles_root = data_dir.join(PROFILES_DIR_NAME);
    if profiles_root.is_dir() {
        let mut session_profiles = Vec::new();
        if let Ok(entries) = fs::read_dir(&profiles_root) {
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|t| t.is_dir())
                    && let Some(name) = entry.file_name().to_str()
                    && validate_profile_name(name).is_ok()
                    && entry.path().join(SESSION_FILE_NAME).is_file()
                {
                    session_profiles.push(name.to_string());
                }
            }
        }
        session_profiles.sort();
        if let Some(non_default) = session_profiles
            .iter()
            .find(|name| name.as_str() != DEFAULT_PROFILE_NAME)
        {
            return Ok(non_default.clone());
        }
    }

    Ok(DEFAULT_PROFILE_NAME.to_string())
}

pub fn get_active_profile() -> Result<String> {
    get_active_profile_in(&default_data_dir()?)
}

pub fn set_active_profile_in(data_dir: &Path, profile: &str) -> Result<()> {
    let profile = validate_profile_name(profile)?;
    fs::create_dir_all(data_dir)
        .with_context(|| format!("failed to create directory '{}'", data_dir.display()))?;
    let marker = data_dir.join(ACTIVE_PROFILE_FILE);
    write_restricted_file(&marker, format!("{profile}\n").as_bytes())
}

pub fn set_active_profile(profile: &str) -> Result<()> {
    set_active_profile_in(&default_data_dir()?, profile)
}

pub fn resolve_profile_name(explicit_profile: Option<&str>) -> Result<String> {
    match explicit_profile {
        Some(name) => Ok(validate_profile_name(name)?.to_string()),
        None => get_active_profile(),
    }
}

pub fn session_path_for_profile_in(data_dir: &Path, profile: &str) -> Result<PathBuf> {
    let profile = validate_profile_name(profile)?;
    let profile_session = data_dir
        .join(PROFILES_DIR_NAME)
        .join(profile)
        .join(SESSION_FILE_NAME);

    // Keep compatibility with an existing single-profile session.json at root for "default".
    if profile == DEFAULT_PROFILE_NAME && !profile_session.exists() {
        let legacy = data_dir.join(SESSION_FILE_NAME);
        if legacy.exists() {
            return Ok(legacy);
        }
    }
    Ok(profile_session)
}

pub fn resolve_session_path(
    override_path: Option<&Path>,
    explicit_profile: Option<&str>,
) -> Result<PathBuf> {
    if let Some(path) = override_path {
        return Ok(path.to_path_buf());
    }
    let data_dir = default_data_dir()?;
    let profile = match explicit_profile {
        Some(name) => validate_profile_name(name)?.to_string(),
        None => get_active_profile_in(&data_dir)?,
    };
    session_path_for_profile_in(&data_dir, &profile)
}

pub fn default_profile_dir_for_in(data_dir: &Path, profile: &str) -> Result<PathBuf> {
    let profile = validate_profile_name(profile)?;
    Ok(data_dir
        .join(PROFILES_DIR_NAME)
        .join(profile)
        .join(PROFILE_DIR_NAME))
}

pub fn default_profile_dir_for(profile: &str) -> Result<PathBuf> {
    default_profile_dir_for_in(&default_data_dir()?, profile)
}

pub fn list_profiles_in(data_dir: &Path, now_secs: f64) -> Result<Vec<ProfileSummary>> {
    let active = get_active_profile_in(data_dir)?;
    let profiles_root = data_dir.join(PROFILES_DIR_NAME);
    let mut names = Vec::new();

    if profiles_root.is_dir() {
        for entry in fs::read_dir(&profiles_root).with_context(|| {
            format!(
                "failed to read profiles directory '{}'",
                profiles_root.display()
            )
        })? {
            let entry = entry?;
            if entry.file_type()?.is_dir()
                && let Some(name) = entry.file_name().to_str()
                && validate_profile_name(name).is_ok()
            {
                names.push(name.to_string());
            }
        }
    }

    if !names.iter().any(|n| n == DEFAULT_PROFILE_NAME) {
        let legacy = data_dir.join(SESSION_FILE_NAME);
        if legacy.exists() {
            names.push(DEFAULT_PROFILE_NAME.to_string());
        }
    }
    if active != DEFAULT_PROFILE_NAME && !names.iter().any(|n| n == &active) {
        names.push(active.clone());
    }
    names.sort();

    let mut summaries = Vec::with_capacity(names.len());
    for name in names {
        let session_path = session_path_for_profile_in(data_dir, &name)?;
        let browser_dir = default_profile_dir_for_in(data_dir, &name)?;
        let has_session = session_path.is_file();
        let (saved_at, cookie_count, expires_in_secs) = if has_session {
            match load_session(&session_path) {
                Ok(s) => (
                    Some(s.saved_at.to_rfc3339()),
                    s.cookies.len(),
                    s.key_cookie_remaining_secs(now_secs),
                ),
                Err(_) => (None, 0, None),
            }
        } else {
            (None, 0, None)
        };

        summaries.push(ProfileSummary {
            active: name == active,
            name,
            session_file: session_path.display().to_string(),
            has_session,
            has_browser_profile: browser_dir.is_dir(),
            saved_at,
            cookie_count,
            expires_in_secs,
        });
    }

    Ok(summaries)
}

pub fn list_profiles() -> Result<Vec<ProfileSummary>> {
    list_profiles_in(&default_data_dir()?, now_epoch_secs())
}

pub fn load_session(path: &Path) -> Result<SessionData> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read session file '{}'", path.display()))?;
    let session: SessionData = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse session JSON '{}'", path.display()))?;
    Ok(session)
}

pub fn save_session(path: &Path, session: &SessionData) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create directory '{}'", parent.display()))?;
    }

    let json = serde_json::to_string_pretty(session).context("failed to serialize session")?;
    write_restricted_file(path, json.as_bytes())
}

pub fn remove_session(path: &Path) -> Result<bool> {
    if !path.exists() {
        return Ok(false);
    }
    fs::remove_file(path)
        .with_context(|| format!("failed to remove session file '{}'", path.display()))?;
    Ok(true)
}

pub fn now_epoch_secs() -> f64 {
    Utc::now().timestamp_millis() as f64 / 1000.0
}

pub fn validate_session_json(raw: &str) -> Result<SessionData> {
    let session: SessionData =
        serde_json::from_str(raw).context("input is not valid agent-meituan session JSON")?;
    if session.cookies.is_empty() {
        bail!("session JSON contains zero cookies");
    }
    Ok(session)
}

fn write_restricted_file(path: &Path, content: &[u8]) -> Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;

        let mut file = fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("failed to open '{}' for writing", path.display()))?;
        file.write_all(content)
            .with_context(|| format!("failed to write '{}'", path.display()))?;
        Ok(())
    }

    #[cfg(not(unix))]
    {
        fs::write(path, content)
            .with_context(|| format!("failed to write '{}'", path.display()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::StoredCookie;

    fn mk_cookie(name: &str, expires: Option<f64>) -> StoredCookie {
        StoredCookie {
            name: name.into(),
            value: "token".into(),
            domain: ".meituan.com".into(),
            path: "/".into(),
            expires,
            http_only: true,
            secure: true,
            same_site: Some("Lax".into()),
        }
    }

    #[test]
    fn session_json_roundtrip() {
        let data = SessionData::new(
            "https://ecom.meituan.com/meishi/".into(),
            "https://ecom.meituan.com/meishi/".into(),
            "Mozilla/5.0".into(),
            vec![mk_cookie("eplt", None)],
        );
        let raw = serde_json::to_string(&data).unwrap();
        let parsed = validate_session_json(&raw).unwrap();
        assert_eq!(parsed.cookies.len(), 1);
        assert_eq!(parsed.cookies[0].name, "eplt");
    }

    #[test]
    fn validates_profile_names() {
        assert_eq!(validate_profile_name("shop-1_a").unwrap(), "shop-1_a");
        assert_eq!(validate_profile_name("品牌A").unwrap(), "品牌A");
        assert_eq!(validate_profile_name("外卖运营_01").unwrap(), "外卖运营_01");
        assert!(validate_profile_name("").is_err());
        assert!(validate_profile_name(".").is_err());
        assert!(validate_profile_name("..").is_err());
        assert!(validate_profile_name("../evil").is_err());
        assert!(validate_profile_name("a/b").is_err());
        assert!(validate_profile_name("a b").is_err());
    }

    #[test]
    fn resolves_non_default_account_name_when_active_marker_missing() {
        let dir =
            std::env::temp_dir().join(format!("agent_mt_auto_prof_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let acct_session = session_path_for_profile_in(&dir, "品牌A").unwrap();
        let s1 = SessionData::new(
            "https://ecom.meituan.com/meishi/".into(),
            "https://ecom.meituan.com/meishi/".into(),
            "Mozilla/5.0".into(),
            vec![mk_cookie("eplt", Some(5000.0))],
        );
        save_session(&acct_session, &s1).unwrap();

        assert_eq!(get_active_profile_in(&dir).unwrap(), "品牌A");
        let list = list_profiles_in(&dir, 1000.0).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "品牌A");
        assert!(list[0].active);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn manages_multiple_profiles_and_active_marker() {
        let dir = std::env::temp_dir().join(format!("agent_mt_prof_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);

        let p_default = session_path_for_profile_in(&dir, "default").unwrap();
        let p_shop_b = session_path_for_profile_in(&dir, "shop-b").unwrap();

        let s1 = SessionData::new(
            "https://ecom.meituan.com/meishi/".into(),
            "https://ecom.meituan.com/meishi/".into(),
            "Mozilla/5.0".into(),
            vec![mk_cookie("eplt", Some(5000.0))],
        );
        save_session(&p_default, &s1).unwrap();
        save_session(&p_shop_b, &s1).unwrap();
        set_active_profile_in(&dir, "shop-b").unwrap();

        assert_eq!(get_active_profile_in(&dir).unwrap(), "shop-b");
        let list = list_profiles_in(&dir, 1000.0).unwrap();
        assert_eq!(list.len(), 2);
        let shop_b = list.iter().find(|p| p.name == "shop-b").unwrap();
        assert!(shop_b.active);
        assert!(shop_b.has_session);
        assert_eq!(shop_b.expires_in_secs, Some(4000));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn computes_key_cookie_ttl() {
        let data = SessionData::new(
            "https://ecom.meituan.com/meishi/".into(),
            "https://ecom.meituan.com/meishi/".into(),
            "Mozilla/5.0".into(),
            vec![
                mk_cookie("other", Some(1100.0)),
                mk_cookie("eplt", Some(2000.0)),
            ],
        );
        // Prioritizes auth cookie hints over generic cookies.
        assert_eq!(data.key_cookie_remaining_secs(1500.0), Some(500));
        assert_eq!(data.key_cookie_remaining_secs(2100.0), Some(-100));
    }
}
