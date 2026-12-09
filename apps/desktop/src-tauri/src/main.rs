#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::Serialize;
use serde_json::{Value, json};
use tauri::{Manager, State};

struct Backend {
    child: Child,
    base_url: String,
    token: String,
}

struct AppState {
    cli_path: PathBuf,
    download_dir: PathBuf,
    backend: Mutex<Option<Backend>>,
}

#[derive(Serialize)]
struct Connection {
    cli_path: String,
    download_dir: String,
    mcp_command: String,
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

impl AppState {
    fn new() -> Result<Self> {
        let data_dir = meituan_session::default_data_dir()?;
        let download_dir = data_dir.join("downloads");
        std::fs::create_dir_all(&download_dir)?;
        Ok(Self {
            cli_path: cli_path()?,
            download_dir,
            backend: Mutex::new(None),
        })
    }

    fn connection(&self) -> Result<(String, String)> {
        let mut guard = self
            .backend
            .lock()
            .map_err(|_| anyhow::anyhow!("backend lock poisoned"))?;
        if let Some(current) = guard.as_mut()
            && current.child.try_wait()?.is_none()
        {
            return Ok((current.base_url.clone(), current.token.clone()));
        }
        *guard = None;
        if !self.cli_path.is_file() {
            bail!(
                "未找到 CLI：{}。请先运行 npm run sidecar，或设置 AGENT_MEITUAN_CLI",
                self.cli_path.display()
            );
        }
        let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
        let mut random = [0u8; 32];
        getrandom::fill(&mut random)
            .map_err(|error| anyhow::anyhow!("failed to generate API token: {error}"))?;
        let token = random
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let mut cmd = Command::new(&self.cli_path);
        cmd.args([
            "serve",
            "--listen",
            &format!("127.0.0.1:{port}"),
            "--token",
            &token,
            "--download-dir",
            &self.download_dir.to_string_lossy(),
        ]);
        if std::env::var_os("AGENT_MEITUAN_SIGNER_URL").is_none()
            && std::env::var_os("AGENT_MEITUAN_H5GUARD_JS").is_none()
        {
            cmd.arg("--h5guard-js");
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        hide_console(&mut cmd);
        let mut child = cmd.spawn().context("无法启动本地服务")?;
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            if let Some(status) = child.try_wait()? {
                bail!("本地服务提前退出：{status}");
            }
            if TcpStream::connect_timeout(
                &format!("127.0.0.1:{port}").parse()?,
                Duration::from_millis(150),
            )
            .is_ok()
            {
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                bail!("等待本地服务启动超时");
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let base_url = format!("http://127.0.0.1:{port}");
        *guard = Some(Backend {
            child,
            base_url: base_url.clone(),
            token: token.clone(),
        });
        Ok((base_url, token))
    }

    fn stop_backend(&self) {
        if let Ok(mut guard) = self.backend.lock()
            && let Some(mut backend) = guard.take()
        {
            let _ = backend.child.kill();
            let _ = backend.child.wait();
        }
    }
}

impl Drop for AppState {
    fn drop(&mut self) {
        self.stop_backend();
    }
}

#[tauri::command]
fn connection_info(state: State<'_, AppState>) -> std::result::Result<Connection, String> {
    Ok(Connection {
        cli_path: state.cli_path.display().to_string(),
        download_dir: state.download_dir.display().to_string(),
        mcp_command: format!("\"{}\" mcp --h5guard-js", state.cli_path.display()),
    })
}

#[tauri::command]
async fn api_request(
    state: State<'_, AppState>,
    path: String,
    method: String,
    body: Option<Value>,
) -> std::result::Result<Value, String> {
    async fn call(
        state: &AppState,
        path: &str,
        method: &str,
        body: Option<Value>,
    ) -> Result<Value> {
        if !path.starts_with("/api/v1/") || path.contains("..") || path.contains('#') {
            bail!("无效的 API 路径");
        }
        let (base, token) = state.connection()?;
        let client = reqwest::Client::new();
        let verb = match method {
            "GET" => reqwest::Method::GET,
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            _ => bail!("不支持的请求方法"),
        };
        let mut request = client
            .request(verb, format!("{base}{path}"))
            .bearer_auth(token);
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.context("本地 API 连接失败")?;
        let status = response.status();
        let value: Value = response.json().await.context("本地 API 响应不是 JSON")?;
        if !status.is_success() {
            bail!(
                "{}",
                value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("请求失败")
            );
        }
        Ok(value)
    }
    call(&state, &path, &method, body)
        .await
        .map_err(|err| format!("{err:#}"))
}

#[tauri::command]
async fn login(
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
        let status = tauri::async_runtime::spawn_blocking(move || cmd.status()).await??;
        if !status.success() {
            bail!("登录未完成，CLI 退出码：{status}");
        }
        Ok(json!({"ok": true}))
    }
    .await;
    result.map_err(|err: anyhow::Error| format!("{err:#}"))
}

#[tauri::command]
fn open_download_dir(state: State<'_, AppState>) -> std::result::Result<(), String> {
    let result = (|| -> Result<()> {
        let mut cmd = if cfg!(windows) {
            Command::new("explorer.exe")
        } else if cfg!(target_os = "macos") {
            Command::new("open")
        } else {
            Command::new("xdg-open")
        };
        cmd.arg(&state.download_dir).spawn()?;
        Ok(())
    })();
    result.map_err(|err| err.to_string())
}

#[tauri::command]
fn export_skill(state: State<'_, AppState>) -> std::result::Result<String, String> {
    let result = (|| -> Result<String> {
        let path = state.download_dir.join("meituan-ops-skill.zip");
        let file = std::fs::File::create(&path)?;
        let mut archive = zip::ZipWriter::new(file);
        archive.start_file(
            "SKILL.md",
            zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated),
        )?;
        archive.write_all(
            include_str!("../../../../.agents/skills/meituan-ops/SKILL.md").as_bytes(),
        )?;
        archive.finish()?;
        Ok(path.display().to_string())
    })();
    result.map_err(|err| format!("{err:#}"))
}

fn main() {
    let state = AppState::new().expect("desktop state initialization failed");
    tauri::Builder::default()
        .manage(state)
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, tauri::WindowEvent::Destroyed) {
                window.app_handle().state::<AppState>().stop_backend();
            }
        })
        .invoke_handler(tauri::generate_handler![
            connection_info,
            api_request,
            login,
            open_download_dir,
            export_skill
        ])
        .run(tauri::generate_context!())
        .expect("failed to run Tauri desktop application");
}
