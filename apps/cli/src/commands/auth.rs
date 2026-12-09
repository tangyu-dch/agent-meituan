use std::fs;
use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::Path;

use anyhow::{Context, Result};
use meituan_client::{
    ReceiveOptions, UploadOptions, VerifyReport, check_session, receive_session_http,
    upload_session, verify_session_online,
};
use meituan_session::{
    default_profile_dir_for, list_profiles, load_session, now_epoch_secs, remove_session,
    save_session, set_active_profile, validate_profile_name, validate_session_json,
};
use serde::Serialize;

use crate::cli::{
    AuthCheckArgs, AuthCommands, AuthExportArgs, AuthImportArgs, AuthLogoutArgs, AuthReceiveArgs,
    AuthStatusArgs, AuthSwitchArgs, AuthUploadArgs,
};

#[derive(Debug, Serialize)]
struct StatusReport {
    profile: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    platform_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    account_name: Option<String>,
    session_file: String,
    exists: bool,
    local_valid: bool,
    reason: String,
    saved_at: Option<String>,
    final_url: Option<String>,
    total_cookies: usize,
    active_cookies: usize,
    expired_cookies: usize,
    expires_in_secs: Option<i64>,
    expiring_soon: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    online_check: Option<VerifyReport>,
}

/// Returns an exit code (0 = ok, 2 = missing/expired/unauthenticated, 3 = expiring soon).
pub async fn run(
    profile: &str,
    session_override: Option<&Path>,
    session_path: &Path,
    command: &AuthCommands,
    as_json: bool,
) -> Result<u8> {
    match command {
        AuthCommands::Status(args) => status(profile, session_path, args, as_json).await,
        AuthCommands::Check(args) => check(profile, session_path, args, as_json).await,
        AuthCommands::List => list(as_json),
        AuthCommands::Switch(args) => switch_profile(args, as_json),
        AuthCommands::Export(args) => export(session_path, args).map(|()| 0),
        AuthCommands::Upload(args) => upload(profile, session_path, args, as_json)
            .await
            .map(|()| 0),
        AuthCommands::Import(args) => import(profile, session_path, args, as_json).map(|()| 0),
        AuthCommands::Receive(args) => receive(profile, session_override, args, as_json)
            .await
            .map(|()| 0),
        AuthCommands::Logout(args) => logout(profile, session_path, args, as_json).map(|()| 0),
    }
}

async fn status(
    profile: &str,
    session_path: &Path,
    args: &AuthStatusArgs,
    as_json: bool,
) -> Result<u8> {
    if !session_path.exists() {
        let report = StatusReport {
            profile: profile.to_string(),
            platform: None,
            platform_label: None,
            account_name: None,
            session_file: session_path.display().to_string(),
            exists: false,
            local_valid: false,
            reason: "session file does not exist".to_string(),
            saved_at: None,
            final_url: None,
            total_cookies: 0,
            active_cookies: 0,
            expired_cookies: 0,
            expires_in_secs: None,
            expiring_soon: false,
            online_check: None,
        };
        if as_json {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            println!(
                "No session stored for profile '{}' at {}",
                profile,
                session_path.display()
            );
        }
        return Ok(if args.verify || args.warn_before.is_some() {
            2
        } else {
            0
        });
    }

    let session = load_session(session_path)?;
    let local = session.check_local_validity(now_epoch_secs());
    let threshold_secs = args.warn_before.map(|h| (h as i64).saturating_mul(3600));
    let expiring_soon = match (local.expires_in_secs, threshold_secs) {
        (Some(rem), Some(thresh)) => rem > 0 && rem <= thresh,
        _ => false,
    };

    let online_check = if args.verify {
        Some(verify_session_online(&session, &args.verify_url).await?)
    } else {
        None
    };

    let exit_code = if !local.valid
        || online_check
            .as_ref()
            .is_some_and(|check| !check.authenticated)
    {
        2
    } else if expiring_soon {
        3
    } else {
        0
    };

    let inferred_platform = session.inferred_platform();
    if as_json {
        let report = StatusReport {
            profile: profile.to_string(),
            platform: inferred_platform.map(|p| p.cli_name().to_string()),
            platform_label: inferred_platform.map(|p| p.label().to_string()),
            account_name: session.account_name.clone(),
            session_file: session_path.display().to_string(),
            exists: true,
            local_valid: local.valid,
            reason: local.reason.clone(),
            saved_at: Some(session.saved_at.to_rfc3339()),
            final_url: Some(session.final_url.clone()),
            total_cookies: local.total_cookies,
            active_cookies: local.active_cookies,
            expired_cookies: local.expired_cookies,
            expires_in_secs: local.expires_in_secs,
            expiring_soon,
            online_check,
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!("Profile      : {profile}");
        if let Some(p) = inferred_platform {
            println!("Platform     : {} ({})", p.label(), p.cli_name());
        }
        if let Some(acct) = &session.account_name {
            println!("Account      : {acct}");
        }
        println!("Session file : {}", session_path.display());
        println!(
            "Local valid  : {}",
            if local.valid {
                "YES".to_string()
            } else {
                format!("NO ({})", local.reason)
            }
        );
        println!("Saved at     : {}", session.saved_at.to_rfc3339());
        println!("Final URL    : {}", session.final_url);
        println!(
            "Cookies      : {} total ({} active, {} expired)",
            local.total_cookies, local.active_cookies, local.expired_cookies
        );
        if let Some(rem) = local.expires_in_secs {
            println!("Key TTL      : {}", format_remaining_ttl(rem));
        }
        if expiring_soon {
            eprintln!("Warning: key session cookie expires within threshold.");
        }
        if let Some(check) = online_check {
            println!(
                "Online check : {} -> HTTP {} ({})",
                if check.authenticated {
                    "AUTHENTICATED"
                } else {
                    "NOT AUTHENTICATED / REDIRECTED"
                },
                check.status,
                check.final_url
            );
        }
        if args.verbose {
            println!("Cookie summary:");
            for c in &session.cookies {
                println!("  - {} (domain={}, path={})", c.name, c.domain, c.path);
            }
        }
    }

    Ok(exit_code)
}

pub(crate) async fn evaluate_session_check(
    profile: &str,
    session_path: &Path,
    verify: bool,
    verify_url: &str,
    warn_before_hours: Option<u64>,
) -> Result<(
    u8,
    serde_json::Value,
    Option<meituan_client::SessionCheckReport>,
)> {
    if !session_path.exists() {
        let out = serde_json::json!({
            "profile": profile,
            "session_file": session_path.display().to_string(),
            "exists": false,
            "valid": false,
            "reason": "session file does not exist",
        });
        return Ok((2, out, None));
    }

    let session = load_session(session_path)?;
    let verify_target = verify.then_some(verify_url);
    let report = check_session(&session, verify_target).await?;
    let threshold_secs = warn_before_hours.map(|h| (h as i64).saturating_mul(3600));
    let expiring_soon = match (report.local.expires_in_secs, threshold_secs) {
        (Some(rem), Some(thresh)) => rem > 0 && rem <= thresh,
        _ => false,
    };

    let exit_code = if !report.valid {
        2
    } else if expiring_soon {
        3
    } else {
        0
    };

    let inferred_platform = session.inferred_platform();
    let mut out = serde_json::json!({
        "profile": profile,
        "session_file": session_path.display().to_string(),
        "exists": true,
        "valid": report.valid,
        "expiring_soon": expiring_soon,
        "local": report.local,
        "online": report.online,
    });
    if let Some(platform) = inferred_platform {
        out["platform"] = serde_json::json!(platform.cli_name());
        out["platform_label"] = serde_json::json!(platform.label());
    }
    if let Some(acct) = &session.account_name {
        out["account_name"] = serde_json::json!(acct);
    }
    Ok((exit_code, out, Some(report)))
}

async fn check(
    profile: &str,
    session_path: &Path,
    args: &AuthCheckArgs,
    as_json: bool,
) -> Result<u8> {
    let (exit_code, out, report_opt) = evaluate_session_check(
        profile,
        session_path,
        !args.offline,
        &args.verify_url,
        args.warn_before,
    )
    .await?;

    let Some(report) = report_opt else {
        if as_json {
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            eprintln!(
                "Session INVALID for profile '{}': file not found at {}",
                profile,
                session_path.display()
            );
        }
        return Ok(exit_code);
    };

    if as_json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        let expiring_soon = out["expiring_soon"].as_bool().unwrap_or(false);
        println!(
            "Session [{}] : {}",
            profile,
            if report.valid { "VALID" } else { "INVALID" }
        );
        println!(
            "Local check    : {} ({} active / {} expired)",
            report.local.reason, report.local.active_cookies, report.local.expired_cookies
        );
        if let Some(rem) = report.local.expires_in_secs {
            println!("Key TTL        : {}", format_remaining_ttl(rem));
        }
        if let Some(online) = &report.online {
            println!(
                "Online check   : {} -> HTTP {} ({})",
                if online.authenticated {
                    "AUTHENTICATED"
                } else {
                    "NOT AUTHENTICATED / REDIRECTED"
                },
                online.status,
                online.final_url
            );
        }
        if expiring_soon {
            eprintln!("Warning: key session cookie expires within threshold.");
        }
    }

    Ok(exit_code)
}

fn list(as_json: bool) -> Result<u8> {
    let profiles = list_profiles()?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&profiles)?);
    } else if profiles.is_empty() {
        println!("No profiles found.");
    } else {
        for p in profiles {
            let marker = if p.active { "*" } else { " " };
            let status = if !p.has_session {
                "no session".to_string()
            } else if let Some(ttl) = p.expires_in_secs {
                format!("{} cookies, {}", p.cookie_count, format_remaining_ttl(ttl))
            } else {
                format!("{} cookies", p.cookie_count)
            };
            println!("{marker} {} ({status})", p.name);
        }
    }
    Ok(0)
}

fn switch_profile(args: &AuthSwitchArgs, as_json: bool) -> Result<u8> {
    let name = validate_profile_name(&args.name)?;
    set_active_profile(name)?;
    if as_json {
        let out = serde_json::json!({
            "ok": true,
            "active_profile": name,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!("Switched active profile to '{name}'");
    }
    Ok(0)
}

fn export(session_path: &Path, args: &AuthExportArgs) -> Result<()> {
    let session = load_session(session_path)?;
    let json = serde_json::to_string_pretty(&session)?;
    match args.output.as_deref() {
        Some(out) if out.as_os_str() != "-" => {
            fs::write(out, format!("{json}\n"))
                .with_context(|| format!("failed to write exported session '{}'", out.display()))?;
            eprintln!("Exported session to {}", out.display());
        }
        _ => {
            let mut stdout = io::stdout().lock();
            writeln!(stdout, "{json}")?;
        }
    }
    Ok(())
}

async fn upload(
    profile: &str,
    session_path: &Path,
    args: &AuthUploadArgs,
    as_json: bool,
) -> Result<()> {
    let session = load_session(session_path)?;
    let opts = UploadOptions {
        url: args.url.clone(),
        method: args.method.into(),
        profile: profile.to_string(),
        token: args.token.clone(),
        headers: args.headers.clone(),
        retries: args.retries,
        verify_url: args.verify.then(|| args.verify_url.clone()),
        allow_expired: args.force,
    };

    let report = upload_session(&session, &opts).await?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
    } else {
        println!(
            "Uploaded {} cookies for profile '{}' to {} (HTTP {})",
            report.cookie_count, report.profile, report.url, report.status
        );
    }
    Ok(())
}

async fn receive(
    profile: &str,
    session_override: Option<&Path>,
    args: &AuthReceiveArgs,
    as_json: bool,
) -> Result<()> {
    let listen: SocketAddr = args
        .listen
        .parse()
        .with_context(|| format!("invalid listen address '{}'", args.listen))?;

    let opts = ReceiveOptions {
        listen,
        profile: profile.to_string(),
        session_override: session_override.map(Path::to_path_buf),
        token: args.token.clone(),
        allow_no_auth: args.no_auth,
        allow_profile_header: args.allow_profile_header,
        once: args.once,
        quiet: as_json,
    };
    receive_session_http(opts).await
}

fn import(profile: &str, session_path: &Path, args: &AuthImportArgs, as_json: bool) -> Result<()> {
    let raw = if args.input.as_os_str() == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .context("failed to read session JSON from stdin")?;
        buf
    } else {
        fs::read_to_string(&args.input)
            .with_context(|| format!("failed to read '{}'", args.input.display()))?
    };

    let session = validate_session_json(&raw)?;
    save_session(session_path, &session)?;

    if as_json {
        let out = serde_json::json!({
            "ok": true,
            "profile": profile,
            "session_file": session_path.display().to_string(),
            "cookie_count": session.cookies.len(),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!(
            "Imported {} cookies for profile '{}' into {}",
            session.cookies.len(),
            profile,
            session_path.display()
        );
    }
    Ok(())
}

fn logout(profile: &str, session_path: &Path, args: &AuthLogoutArgs, as_json: bool) -> Result<()> {
    let removed_session = remove_session(session_path)?;
    let mut removed_profile = false;

    if args.purge_profile {
        let profile_dir = default_profile_dir_for(profile)?;
        if profile_dir.exists() {
            fs::remove_dir_all(&profile_dir).with_context(|| {
                format!(
                    "failed to remove browser profile directory '{}'",
                    profile_dir.display()
                )
            })?;
            removed_profile = true;
        }
    }

    if as_json {
        let out = serde_json::json!({
            "ok": true,
            "profile": profile,
            "removed_session": removed_session,
            "removed_profile": removed_profile,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        if removed_session {
            println!("Removed session file {}", session_path.display());
        } else {
            println!("No session file found at {}", session_path.display());
        }
        if args.purge_profile {
            println!(
                "Browser profile '{}': {}",
                profile,
                if removed_profile {
                    "removed"
                } else {
                    "was not present"
                }
            );
        }
    }
    Ok(())
}

fn format_remaining_ttl(secs: i64) -> String {
    if secs <= 0 {
        return format!("expired {}s ago", secs.abs());
    }
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("{days}d {hours}h remaining")
    } else if hours > 0 {
        format!("{hours}h {mins}m remaining")
    } else {
        format!("{mins}m {}s remaining", secs % 60)
    }
}
