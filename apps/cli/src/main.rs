#![recursion_limit = "512"]

mod cli;
mod commands;
mod notify_hook;

use std::collections::BTreeMap;
use std::process::ExitCode;

use anyhow::Result;
use clap::Parser;
use meituan_client::NotifyEventKind;
use meituan_session::{AccountPlatform, resolve_profile_name, resolve_session_path};

use crate::cli::{Cli, Commands};
use crate::notify_hook::{
    ResolvedNotifyRule, build_cli_notify_rules, command_label, dispatch_notifications,
    event_for_exit_code,
};

#[tokio::main]
async fn main() -> ExitCode {
    let raw_args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    let wants_json = raw_args.iter().any(|a| a == "--json");
    match commands::schema::try_handle_sync_dataset_help(&raw_args, wants_json) {
        Ok(true) => return ExitCode::SUCCESS,
        Ok(false) => {}
        Err(err) => {
            if wants_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": format!("{err:#}"),
                });
                println!("{payload}");
            } else {
                eprintln!("Error: {err:#}");
            }
            return ExitCode::from(1);
        }
    }
    let cli = Cli::parse();
    let cmd_label = command_label(&cli.command);
    let profile_fallback = cli.profile.clone().unwrap_or_else(|| "default".to_string());

    let (profile, cli_rules, result) = match execute(cli).await {
        Ok(res) => res,
        Err(err) => {
            if wants_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": format!("{err:#}"),
                });
                println!("{payload}");
            } else {
                eprintln!("Error: {err:#}");
            }
            return ExitCode::from(1);
        }
    };

    match result {
        Ok(code) => {
            if !cli_rules.is_empty()
                && let Some((event, default_summary)) = event_for_exit_code(code)
            {
                dispatch_notifications(
                    &cli_rules,
                    event,
                    &profile,
                    cmd_label,
                    i32::from(code),
                    default_summary,
                    BTreeMap::new(),
                )
                .await;
            }
            ExitCode::from(code)
        }
        Err(err) => {
            let err_text = format!("{err:#}");
            if !cli_rules.is_empty() {
                let effective_profile = if profile.is_empty() {
                    profile_fallback.as_str()
                } else {
                    profile.as_str()
                };
                dispatch_notifications(
                    &cli_rules,
                    NotifyEventKind::Failure,
                    effective_profile,
                    cmd_label,
                    1,
                    &err_text,
                    BTreeMap::new(),
                )
                .await;
            }
            if wants_json {
                let payload = serde_json::json!({
                    "ok": false,
                    "error": err_text,
                });
                println!("{payload}");
            } else {
                eprintln!("Error: {err_text}");
            }
            ExitCode::from(1)
        }
    }
}

async fn execute(cli: Cli) -> Result<(String, Vec<ResolvedNotifyRule>, Result<u8>)> {
    if let Commands::Login(ref args) = cli.command {
        let initial_profile = cli
            .profile
            .clone()
            .unwrap_or_else(|| AccountPlatform::from(args.platform).cli_name().to_string());
        let cli_rules = build_cli_notify_rules(&cli, &initial_profile)?;
        return match commands::login::run(
            cli.profile.as_deref(),
            cli.session_file.as_deref(),
            args,
            cli.json,
        )
        .await
        {
            Ok(resolved_profile) => Ok((resolved_profile, cli_rules, Ok(0))),
            Err(err) => Ok((initial_profile, cli_rules, Err(err))),
        };
    }

    let profile = resolve_profile_name(cli.profile.as_deref())?;
    let session_path = resolve_session_path(cli.session_file.as_deref(), cli.profile.as_deref())?;
    let cli_rules = build_cli_notify_rules(&cli, &profile)?;

    let res = match cli.command {
        Commands::Login(_) => unreachable!("handled above"),
        Commands::Auth(auth) => {
            commands::auth::run(
                &profile,
                cli.session_file.as_deref(),
                &session_path,
                &auth.command,
                cli.json,
            )
            .await
        }
        Commands::Request(args) => {
            commands::request::run(&profile, &session_path, &args, cli.json).await
        }
        Commands::Sync(args) => commands::sync::run(&profile, &session_path, &args, cli.json).await,
        Commands::Jobs(args) => commands::jobs::run_cli(&args).await.map(|()| 0),
        Commands::Db(args) => commands::db::run(&profile, &args, cli.json)
            .await
            .map(|()| 0),
        Commands::Analyze(args) => commands::analyze::run(&args, cli.json).await.map(|()| 0),
        Commands::Schema(args) => commands::schema::run(&profile, &session_path, &args, cli.json),
        Commands::Browser => commands::browser::run(cli.json).map(|()| 0),
        Commands::Serve(args) => commands::serve::run(&profile, &args).await.map(|()| 0),
        Commands::Mcp(args) => commands::mcp::run(&profile, cli.session_file.as_deref(), *args)
            .await
            .map(|()| 0),
        Commands::Selftest(args) => commands::selftest::run(
            &profile,
            cli.session_file.as_deref(),
            &args,
            cli.json,
        )
        .map(|code| code.clamp(0, 255) as u8),
        Commands::Rules(args) => commands::rules::run(&args, cli.json).map(|()| 0),
        Commands::Skill(args) => commands::skill::run(&args, cli.json).map(|()| 0),
        Commands::Doctor(args) => commands::doctor::run(&args, cli.json),
        Commands::Cache(args) => commands::cache::run(&args, cli.json).map(|()| 0),
        Commands::Update(args) => commands::update::run(&args, cli.json).await.map(|()| 0),
    };

    Ok((profile, cli_rules, res))
}


