#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;
use tauri::State;

struct AppState {
    cli_path: PathBuf,
}

fn cli_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("AGENT_MEITUAN_CLI") {
        return Ok(PathBuf::from(path));
    }
    let exe = std::env::current_exe().context("cannot locate desktop executable")?;
    let adjacent = exe.with_file_name(if cfg!(windows) {
        "agent-meituan.exe"
    } else {
        "agent-meituan"
    });
    #[cfg(debug_assertions)]
    {
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let sidecar = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("binaries")
            .join(format!(
                "agent-meituan-{}{suffix}",
                env!("TAURI_ENV_TARGET_TRIPLE")
            ));
        if sidecar.is_file() {
            return Ok(sidecar);
        }
    }
    Ok(adjacent)
}

fn hide_console(command: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    #[cfg(not(windows))]
    let _ = command;
}

#[tauri::command]
fn login_profiles() -> std::result::Result<Value, String> {
    let result = (|| -> Result<Value> {
        let now = meituan_session::now_epoch_secs();
        let profiles: Vec<Value> = meituan_session::list_profiles()?
            .into_iter()
            .map(|entry| {
                let session = meituan_session::load_session(Path::new(&entry.session_file)).ok();
                json!({"profile": entry.name,
                "platform": session.as_ref().and_then(|s| s.inferred_platform()),
                "local_valid": session.as_ref().is_some_and(|s| s.check_local_validity(now).valid)})
            })
            .collect();
        Ok(json!(profiles))
    })();
    result.map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn login(
    window: tauri::Window,
    state: State<'_, AppState>,
    platform: String,
    profile: Option<String>,
) -> std::result::Result<Value, String> {
    let result = async {
        if platform != "kaidianbao" && platform != "waimai" {
            bail!("无效平台");
        }
        if !state.cli_path.is_file() {
            bail!("找不到 CLI：{}", state.cli_path.display());
        }
        let mut cmd = Command::new(&state.cli_path);
        if let Some(ref name) = profile
            && !name.trim().is_empty()
        {
            meituan_session::validate_profile_name(name)?;
            cmd.args(["--profile", name]);
        }
        cmd.args(["login", "--platform", &platform]);
        hide_console(&mut cmd);
        window.hide()?;
        let status_result = tauri::async_runtime::spawn_blocking(move || cmd.status()).await;
        let _ = window.show();
        let _ = window.set_focus();
        let status = status_result??;
        if !status.success() {
            bail!("登录未完成，CLI 退出码：{status}");
        }
        Ok(json!({"ok": true}))
    }
    .await;
    result.map_err(|err: anyhow::Error| format!("{err:#}"))
}

fn main() {
    let state = AppState {
        cli_path: cli_path().expect("cannot locate CLI"),
    };
    tauri::Builder::default()
        .manage(state)
        .invoke_handler(tauri::generate_handler![login_profiles, login])
        .run(tauri::generate_context!())
        .expect("failed to run Tauri login window");
}
