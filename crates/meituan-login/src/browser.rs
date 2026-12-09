use std::env;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, anyhow, bail};
use tokio::process::{Child, Command};

pub fn detect_browsers() -> Vec<PathBuf> {
    let mut found = Vec::new();

    #[cfg(target_os = "windows")]
    {
        let mut candidates = Vec::new();
        for env_var in ["ProgramFiles(x86)", "ProgramFiles", "LocalAppData"] {
            if let Some(root) = env::var_os(env_var) {
                let root = PathBuf::from(root);
                candidates.push(root.join("Microsoft\\Edge\\Application\\msedge.exe"));
                candidates.push(root.join("Google\\Chrome\\Application\\chrome.exe"));
            }
        }
        for path in candidates {
            if path.is_file() && !found.contains(&path) {
                found.push(path);
            }
        }
        for bin in ["msedge.exe", "chrome.exe"] {
            if let Some(path) = find_in_path(bin)
                && !found.contains(&path)
            {
                found.push(path);
            }
        }
    }

    #[cfg(target_os = "macos")]
    {
        let candidates = [
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
        ];
        for raw in candidates {
            let path = PathBuf::from(raw);
            if path.is_file() && !found.contains(&path) {
                found.push(path);
            }
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        for bin in [
            "microsoft-edge",
            "microsoft-edge-stable",
            "google-chrome",
            "google-chrome-stable",
            "chromium",
            "chromium-browser",
        ] {
            if let Some(path) = find_in_path(bin)
                && !found.contains(&path)
            {
                found.push(path);
            }
        }
    }

    found
}

fn find_in_path(binary: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(binary);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub fn resolve_browser_executable(override_path: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = override_path {
        if !path.is_file() {
            bail!(
                "specified browser executable not found: '{}'",
                path.display()
            );
        }
        return Ok(path.to_path_buf());
    }

    detect_browsers().into_iter().next().ok_or_else(|| {
        anyhow!(
            "no local Edge or Chrome executable was found; install Microsoft Edge/Chrome or pass --browser <path>"
        )
    })
}

pub fn spawn_visible_browser(
    browser_exe: &Path,
    profile_dir: &Path,
    debug_port: u16,
    target_url: &str,
) -> Result<Child> {
    let mut cmd = Command::new(browser_exe);
    cmd.arg(format!("--remote-debugging-port={debug_port}"))
        .arg(format!("--user-data-dir={}", profile_dir.display()))
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg(format!("--app={target_url}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());

    cmd.spawn()
        .with_context(|| format!("failed to launch browser '{}'", browser_exe.display()))
}

pub fn allocate_local_port() -> Result<u16> {
    let listener =
        TcpListener::bind("127.0.0.1:0").context("failed to bind ephemeral local port")?;
    let port = listener
        .local_addr()
        .context("failed to read ephemeral local port")?
        .port();
    Ok(port)
}

pub fn is_login_completed_url(url: &str, success_prefix: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if lower.contains("login.html")
        || lower.contains("epassport.meituan.com")
        || lower.contains("#/login")
        || lower.contains("login_gw")
    {
        return false;
    }
    if !url.starts_with(success_prefix) {
        return false;
    }
    if lower.contains("e.waimai.meituan.com")
        && let Some((_, after_scheme)) = url.split_once("://")
    {
        let path_part = match after_scheme.find('/') {
            Some(idx) => after_scheme[idx..].split(['?', '#']).next().unwrap_or("/"),
            None => "/",
        };
        return path_part.is_empty() || path_part == "/";
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn login_completion_url_ignores_login_and_epassport_pages() {
        let prefix = "https://ecom.meituan.com/meishi";
        assert!(!is_login_completed_url(
            "https://ecom.meituan.com/bizaccount/login.html?continue=https%3A%2F%2Fecom.meituan.com%2Fmeishi%2F",
            prefix
        ));
        assert!(!is_login_completed_url(
            "https://epassport.meituan.com/portal/login?continue=https%3A%2F%2Fecom.meituan.com%2Fmeishi%2F",
            prefix
        ));
        assert!(!is_login_completed_url(
            "https://ecom.meituan.com/bizaccount/biz-choice.html?target=https://ecom.meituan.com/meishi/",
            prefix
        ));
        assert!(is_login_completed_url(
            "https://ecom.meituan.com/meishi/",
            prefix
        ));
        assert!(is_login_completed_url(
            "https://ecom.meituan.com/meishi/home",
            prefix
        ));
    }

    #[test]
    fn waimai_login_completion_enforces_hash_route_leave() {
        let prefix = "https://e.waimai.meituan.com";
        assert!(!is_login_completed_url(
            "https://e.waimai.meituan.com/new_fe/login_gw#/login",
            prefix
        ));
        assert!(!is_login_completed_url(
            "https://e.waimai.meituan.com/#/login",
            prefix
        ));
        assert!(is_login_completed_url(
            "https://e.waimai.meituan.com/",
            prefix
        ));
        assert!(is_login_completed_url(
            "https://e.waimai.meituan.com/#/home",
            prefix
        ));
    }
}
