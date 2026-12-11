//! `doctor` 自检：一条命令回答「这个二进制能不能用、缺什么」。
//!
//! 依次检查：构建信息 → 本地加签能力 → 签名服务配置 → 登录会话 → 内置资源
//! （schemas / rules.json / skill-clients.json）→ 各 AI 客户端的 Skill 安装状态。
//! 退出码：0 全部正常；3 有警告（可用但需注意）；2 有阻断项（必须先修）。

use std::fs;
use std::path::Path;

use anyhow::Result;
use serde_json::{Value, json};

use crate::cli::DoctorArgs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Level {
    Ok,
    Warn,
    Fail,
    Info,
}

impl Level {
    fn tag(self) -> &'static str {
        match self {
            Level::Ok => "OK  ",
            Level::Warn => "WARN",
            Level::Fail => "FAIL",
            Level::Info => "INFO",
        }
    }
}

#[derive(Debug, Clone)]
struct Check {
    name: String,
    level: Level,
    detail: String,
}

impl Check {
    fn new(name: impl Into<String>, level: Level, detail: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            level,
            detail: detail.into(),
        }
    }
}

fn human_duration(secs: i64) -> String {
    if secs <= 0 {
        return "已过期".to_string();
    }
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    if days > 0 {
        format!("约 {days} 天 {hours} 小时")
    } else {
        format!("约 {hours} 小时")
    }
}

fn check_build() -> Check {
    Check::new(
        "构建",
        Level::Ok,
        format!(
            "agent-meituan {}（{}-{}，{}）",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            if cfg!(debug_assertions) {
                "debug 构建，性能较差，仅适合排查"
            } else {
                "release 构建"
            }
        ),
    )
}

fn check_signer() -> Vec<Check> {
    let mut out = Vec::new();
    let local = meituan_signature::is_available();
    let signer_url = std::env::var("AGENT_MEITUAN_SIGNER_URL")
        .ok()
        .filter(|v| !v.trim().is_empty());

    if local {
        out.push(Check::new(
            "本地加签",
            Level::Ok,
            "已内置本地 mtgsig 加签（本次构建包含私有加签模块），所有接口默认带签发送",
        ));
    } else {
        out.push(Check::new(
            "本地加签",
            Level::Fail,
            "本次构建不含本地 mtgsig 加签模块：带签接口会直接报 SIGNER_MODULE_MISSING 并中断。\
             解决：1) 换用官方发布包；2) 加 --signer-url 指向签名服务；3) 自己编译时把 \
             crates/meituan-signer 放回工作区",
        ));
    }

    match (&signer_url, local) {
        (Some(url), true) => out.push(Check::new(
            "签名服务",
            Level::Warn,
            format!("已配置 AGENT_MEITUAN_SIGNER_URL={url}，但本地加签可用时以本地为准（该配置不会生效）"),
        )),
        (Some(url), false) => out.push(Check::new(
            "签名服务",
            Level::Ok,
            format!("未内置本地加签，但已配置远程签名服务 {url}，请求会走它"),
        )),
        (None, true) => out.push(Check::new(
            "签名服务",
            Level::Info,
            "未配置远程签名服务（本地加签已可用，无需配置）",
        )),
        (None, false) => out.push(Check::new(
            "签名服务",
            Level::Fail,
            "既无本地加签也未配置 --signer-url，带签接口全部不可用",
        )),
    }
    out
}

fn check_session() -> Check {
    let profile = match meituan_session::get_active_profile() {
        Ok(name) => name,
        Err(err) => {
            return Check::new(
                "登录会话",
                Level::Warn,
                format!("读取当前账号失败：{err}（可先跑 agent-meituan auth list）"),
            );
        }
    };
    let path = match meituan_session::resolve_session_path(None, Some(profile.as_str())) {
        Ok(path) => path,
        Err(err) => {
            return Check::new("登录会话", Level::Warn, format!("解析会话路径失败：{err}"));
        }
    };
    if !path.is_file() {
        return Check::new(
            "登录会话",
            Level::Fail,
            format!(
                "账号 {profile} 没有会话文件（{}）。先跑 agent-meituan login --platform kaidianbao",
                path.display()
            ),
        );
    }
    let session = match meituan_session::load_session(&path) {
        Ok(session) => session,
        Err(err) => {
            return Check::new(
                "登录会话",
                Level::Fail,
                format!("会话文件损坏或无法读取（{}）：{err}", path.display()),
            );
        }
    };
    let local = session.check_local_validity(meituan_session::now_epoch_secs());
    let remaining = local
        .expires_in_secs
        .map(human_duration)
        .unwrap_or_else(|| "未知".to_string());
    let detail = format!(
        "账号 {profile}：{}，cookie {}/{} 有效，剩余 {remaining}（{}）",
        local.reason,
        local.active_cookies,
        local.total_cookies,
        path.display()
    );
    let level = if !local.valid {
        Level::Fail
    } else if local.expires_in_secs.is_some_and(|secs| secs < 24 * 3_600) {
        Level::Warn
    } else {
        Level::Ok
    };
    Check::new("登录会话", level, detail)
}

fn count_json_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|ext| ext == "json"))
                .count()
        })
        .unwrap_or(0)
}

fn check_resources() -> Vec<Check> {
    let mut out = Vec::new();
    let Some(schemas) = meituan_storage::builtin_resources_dir() else {
        out.push(Check::new(
            "抓取配置",
            Level::Fail,
            "找不到 resources/schemas：sync 全部数据集不可用。重装发布包或设置 AGENT_MEITUAN_RESOURCES_DIR",
        ));
        out.push(Check::new(
            "规则库",
            Level::Fail,
            "找不到 resources/rules.json：rules 子命令不可用，业务口径无法读取",
        ));
        return out;
    };
    let schema_count = count_json_files(&schemas);
    out.push(Check::new(
        "抓取配置",
        if schema_count > 0 {
            Level::Ok
        } else {
            Level::Fail
        },
        format!("{} 个 JSON（{}）", schema_count, schemas.display()),
    ));

    let resources_dir = schemas.parent().map(Path::to_path_buf).unwrap_or(schemas);
    let rules_path = resources_dir.join("rules.json");
    if rules_path.is_file() {
        match fs::read_to_string(&rules_path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        {
            Some(rules) => {
                let version = rules.get("version").and_then(Value::as_u64).unwrap_or(0);
                let brands = rules
                    .get("brands")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                let intents = rules
                    .get("qa_intents")
                    .and_then(Value::as_array)
                    .map(Vec::len)
                    .unwrap_or(0);
                let overlay = meituan_session::default_data_dir()
                    .map(|dir| dir.join("rules.local.json"))
                    .ok()
                    .filter(|path| path.is_file());
                let overlay_note = overlay
                    .map(|path| format!("，已加载扩展规则 {}", path.display()))
                    .unwrap_or_else(|| "，未使用扩展规则".to_string());
                out.push(Check::new(
                    "规则库",
                    Level::Ok,
                    format!(
                        "v{version}：{brands} 个品牌、{intents} 类问法{overlay_note}（{}）",
                        rules_path.display()
                    ),
                ));
            }
            None => out.push(Check::new(
                "规则库",
                Level::Fail,
                format!("{} 不是合法 JSON，rules 命令会失败", rules_path.display()),
            )),
        }
    } else {
        out.push(Check::new(
            "规则库",
            Level::Fail,
            format!(
                "缺少 {}：rules 子命令不可用（发布包应自带，源码运行需在仓库根目录）",
                rules_path.display()
            ),
        ));
    }

    let clients_path = resources_dir.join("skill-clients.json");
    if clients_path.is_file() {
        let count = fs::read_to_string(&clients_path)
            .ok()
            .and_then(|text| serde_json::from_str::<Value>(&text).ok())
            .and_then(|json| json.get("clients").and_then(Value::as_array).map(Vec::len))
            .unwrap_or(0);
        out.push(Check::new(
            "客户端注册表",
            if count > 0 { Level::Ok } else { Level::Warn },
            format!("{count} 个客户端（{}）", clients_path.display()),
        ));
    } else {
        out.push(Check::new(
            "客户端注册表",
            Level::Warn,
            format!(
                "缺少 {}：skill 子命令需要 --dir 手工指定目录",
                clients_path.display()
            ),
        ));
    }
    out
}

fn check_skills() -> Check {
    let (skill_name, clients) = match crate::commands::skill::load_registry() {
        Ok(value) => value,
        Err(err) => {
            return Check::new(
                "技能安装",
                Level::Warn,
                format!("无法读取客户端注册表，跳过检查：{err}"),
            );
        }
    };
    let mut installed = Vec::new();
    let mut detected = 0usize;
    for client in &clients {
        let mut any_dir = false;
        for dir in &client.dirs {
            if dir.is_dir() {
                any_dir = true;
            }
            if dir.join(&skill_name).join("SKILL.md").is_file() {
                installed.push(client.name.clone());
                break;
            }
        }
        if any_dir {
            detected += 1;
        }
    }

    if installed.is_empty() {
        Check::new(
            "技能安装",
            Level::Warn,
            format!(
                "检测到 {detected} 个客户端，但都没有安装 {skill_name}：跑 agent-meituan skill install --client all"
            ),
        )
    } else if installed.len() < detected {
        Check::new(
            "技能安装",
            Level::Warn,
            format!(
                "已装到 {}；还有 {} 个检测到的客户端未安装（agent-meituan skill list 查看）",
                installed.join("、"),
                detected - installed.len()
            ),
        )
    } else {
        Check::new(
            "技能安装",
            Level::Ok,
            format!(
                "已装到 {}（共 {} 个客户端）",
                installed.join("、"),
                detected
            ),
        )
    }
}

/// 运行宿主命令并取版本串（`python --version` 新旧版本输出可能落在 stdout 或 stderr）
fn probe_version(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let text = if stdout.is_empty() {
        String::from_utf8_lossy(&out.stderr).trim().to_string()
    } else {
        stdout
    };
    if text.is_empty() { None } else { Some(text) }
}

/// 从任意版本串里取 (major, minor, patch)
fn parse_semver(text: &str) -> Option<(u64, u64, u64)> {
    let token = text.split_whitespace().find(|t| {
        t.chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false)
    })?;
    let mut it = token.split('.');
    let major = it
        .next()?
        .trim_matches(|c: char| !c.is_ascii_digit())
        .parse()
        .ok()?;
    let minor = it.next().unwrap_or("0").parse().unwrap_or(0);
    let patch = it
        .next()
        .unwrap_or("0")
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    Some((major, minor, patch))
}

fn python_install_hint() -> &'static str {
    if cfg!(target_os = "windows") {
        "winget install -e --id Python.Python.3.12（或到 python.org 装 3.12，安装时勾选 Add to PATH）"
    } else if cfg!(target_os = "macos") {
        "brew install python@3.12"
    } else {
        "sudo apt install -y python3 python3-pip（或 dnf install python3 python3-pip）"
    }
}

/// Python 与 pip 仅供外部 Excel 分析和绘图；Rust 原生 CSV/JSON 分析无需它们。
fn check_env() -> Vec<Check> {
    let mut out = Vec::new();

    let python = ["python", "python3", "py"]
        .into_iter()
        .find_map(|bin| probe_version(bin, &["--version"]).map(|v| (bin, v)));

    match python {
        Some((bin, version)) => {
            let level = match parse_semver(&version) {
                Some((major, minor, _)) if major > 3 || (major == 3 && minor >= 9) => Level::Ok,
                Some((major, _, _)) if major >= 3 => Level::Warn,
                _ => Level::Warn,
            };
            let detail = if level == Level::Ok {
                format!("{version}（命令：{bin}）")
            } else {
                format!("{version} 版本偏低，建议 3.9+；升级：{}", python_install_hint())
            };
            out.push(Check::new("Python", level, detail));
        }
        None => out.push(Check::new(
            "Python",
            Level::Info,
            format!(
                "未检测到可选 Python；CLI 原生 CSV/JSON 分析不受影响。外部 Excel 分析或绘图需要时可安装：{}",
                python_install_hint()
            ),
        )),
    }

    // pip 只做提示：能确认就 OK，查不到给 INFO，避免误报 FAIL
    let pip = ["pip", "pip3"]
        .into_iter()
        .find_map(|bin| probe_version(bin, &["--version"]));
    let pip_via_module = probe_version("python", &["-m", "pip", "--version"]);
    match pip.or(pip_via_module) {
        Some(v) => out.push(Check::new("pip", Level::Ok, v)),
        None => out.push(Check::new(
            "pip",
            Level::Info,
            "未检测到 pip（装 Python 时通常会一并带上；需要时运行 python -m ensurepip --upgrade）",
        )),
    }

    out
}

pub fn run(_args: &DoctorArgs, json_out: bool) -> Result<u8> {
    let mut checks = vec![check_build()];
    checks.extend(check_env());
    checks.extend(check_signer());
    checks.push(check_session());
    checks.extend(check_resources());
    checks.push(check_skills());

    let fails = checks.iter().filter(|c| c.level == Level::Fail).count();
    let warns = checks.iter().filter(|c| c.level == Level::Warn).count();
    let exit_code = if fails > 0 {
        2
    } else if warns > 0 {
        3
    } else {
        0
    };

    if json_out {
        let items: Vec<Value> = checks
            .iter()
            .map(|c| {
                json!({
                    "check": c.name,
                    "level": match c.level {
                        Level::Ok => "ok",
                        Level::Warn => "warn",
                        Level::Fail => "fail",
                        Level::Info => "info",
                    },
                    "detail": c.detail,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "version": env!("CARGO_PKG_VERSION"),
                "signer_available": meituan_signature::is_available(),
                "checks": items,
                "summary": { "fail": fails, "warn": warns },
                "exit_code": exit_code,
            }))?
        );
        return Ok(exit_code);
    }

    println!("agent-meituan 自检（v{}）\n", env!("CARGO_PKG_VERSION"));
    for check in &checks {
        println!(
            "[{}] {:<12} {}",
            check.level.tag(),
            check.name,
            check.detail
        );
    }
    println!();
    if exit_code == 0 {
        println!("结论：全部正常，可以直接用。");
    } else if exit_code == 2 {
        println!("结论：有 {fails} 项阻断问题（另有 {warns} 项警告），先按提示修复再用。");
    } else {
        println!("结论：可用，但有 {warns} 项需要注意。");
    }
    Ok(exit_code)
}
