use std::path::Path;

use anyhow::Result;

use crate::cli::LoginArgs;

#[cfg(feature = "login")]
pub async fn run(
    explicit_profile: Option<&str>,
    session_override: Option<&Path>,
    args: &LoginArgs,
    as_json: bool,
) -> Result<String> {
    use meituan_login::{LoginConfig, run_manual_login};
    use meituan_session::{
        AccountPlatform, resolve_session_path, save_session, set_active_profile,
        validate_profile_name,
    };

    let platform: AccountPlatform = args.platform.into();
    let explicit_profile = explicit_profile.map(validate_profile_name).transpose()?;
    let url = args
        .url
        .as_deref()
        .unwrap_or_else(|| platform.default_login_url())
        .to_string();
    let success_prefix = args
        .success_prefix
        .as_deref()
        .unwrap_or_else(|| platform.default_success_prefix())
        .to_string();

    let cfg = LoginConfig {
        profile: explicit_profile.map(str::to_string),
        platform,
        url,
        success_prefix,
        browser: args.browser.clone(),
        system_browser: args.system_browser,
        timeout_secs: args.timeout_secs,
        keep_open: args.keep_open,
        all_domains: args.all_domains,
        quiet: as_json,
    };

    let session = run_manual_login(&cfg).await?;
    let resolved_profile = explicit_profile
        .map(str::to_string)
        .or_else(|| session.account_name.clone())
        .unwrap_or_else(|| platform.cli_name().to_string());
    let resolved_profile = validate_profile_name(&resolved_profile)?.to_string();

    let session_path = resolve_session_path(session_override, Some(&resolved_profile))?;
    save_session(&session_path, &session)?;
    if session_override.is_none() {
        set_active_profile(&resolved_profile)?;
    }

    if as_json {
        let out = serde_json::json!({
            "ok": true,
            "platform": platform.cli_name(),
            "platform_label": platform.label(),
            "profile": resolved_profile,
            "account_name": session.account_name,
            "session_file": session_path.display().to_string(),
            "final_url": session.final_url,
            "cookie_count": session.cookies.len(),
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!(
            "Saved {} cookies for {} account '{}' (--profile '{}') to {}",
            session.cookies.len(),
            platform.label(),
            session.account_name.as_deref().unwrap_or(&resolved_profile),
            resolved_profile,
            session_path.display()
        );
        if session_override.is_none() {
            println!("Active default --profile is now '{resolved_profile}'.");
        }
        println!("To deploy on Linux, run:");
        println!("  agent-meituan --profile \"{resolved_profile}\" auth export -o session.json");
        println!("  # copy session.json to Linux, then:");
        println!("  agent-meituan --profile \"{resolved_profile}\" auth import session.json");
    }
    Ok(resolved_profile)
}

#[cfg(not(feature = "login"))]
pub async fn run(
    _explicit_profile: Option<&str>,
    _session_override: Option<&Path>,
    _args: &LoginArgs,
    _as_json: bool,
) -> Result<String> {
    anyhow::bail!(
        "this binary was built without the 'login' feature (headless Linux mode); \
         export session.json on a desktop machine and run 'agent-meituan auth import <file>'"
    );
}
