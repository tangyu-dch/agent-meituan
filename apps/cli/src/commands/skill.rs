//! 多客户端技能安装：把 SKILL.md + 规则库/抓取配置装进各家 AI 客户端的技能目录。
//!
//! 装到哪些目录由 `resources/skill-clients.json` 决定（新增客户端只改 JSON），
//! 也支持 `--dir` 手工指定任意目录，覆盖没有在注册表里的客户端。

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::Value;

use crate::cli::{SkillArgs, SkillCommand};

#[derive(Debug, Clone)]
pub(crate) struct Client {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) dirs: Vec<PathBuf>,
    pub(crate) notes: String,
}

fn home_dir() -> Option<PathBuf> {
    ["USERPROFILE", "HOME"]
        .iter()
        .filter_map(|key| std::env::var_os(key))
        .map(PathBuf::from)
        .find(|path| !path.as_os_str().is_empty())
}

fn expand_path(raw: &str) -> PathBuf {
    let mut text = raw.trim().to_string();
    if let Some(rest) = text.strip_prefix("~/") {
        let home = home_dir().unwrap_or_else(|| PathBuf::from("."));
        return home.join(rest);
    }
    if let Some(rest) = text.strip_prefix('~') {
        let home = home_dir().unwrap_or_else(|| PathBuf::from("."));
        return home.join(rest.trim_start_matches(['/', '\\']));
    }
    // 支持 %APPDATA% / $HOME 形式的变量，方便注册表里写环境相关路径
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let mut name = String::new();
            for c in chars.by_ref() {
                if c == '%' {
                    break;
                }
                name.push(c);
            }
            if let Ok(value) = std::env::var(&name) {
                out.push_str(&value);
            }
        } else if ch == '$' {
            let mut name = String::new();
            while let Some(&c) = chars.peek() {
                if c.is_alphanumeric() || c == '_' {
                    name.push(c);
                    chars.next();
                } else {
                    break;
                }
            }
            if let Ok(value) = std::env::var(&name) {
                out.push_str(&value);
            }
        } else {
            out.push(ch);
        }
    }
    text = out;
    PathBuf::from(text)
}

fn registry_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(custom) = std::env::var("AGENT_MEITUAN_SKILL_CLIENTS") {
        if !custom.trim().is_empty() {
            out.push(PathBuf::from(custom));
        }
    }
    if let Some(schemas) = meituan_storage::builtin_resources_dir() {
        out.push(schemas.join("skill-clients.json"));
        if let Some(parent) = schemas.parent() {
            out.push(parent.join("skill-clients.json"));
        }
    }
    out.push(PathBuf::from("resources/skill-clients.json"));
    out
}

fn skill_name_from(raw: &Value) -> String {
    raw.get("skill_name")
        .and_then(Value::as_str)
        .unwrap_or("meituan-ops")
        .to_string()
}

pub(crate) fn load_registry() -> Result<(String, Vec<Client>)> {
    let path = registry_candidates()
        .into_iter()
        .find(|p| p.is_file())
        .context(
            "未找到 skill-clients.json（客户端注册表）。请确认随包安装了 resources/skill-clients.json，\
             或用 --dir 直接指定安装目录",
        )?;
    let text = fs::read_to_string(&path)
        .with_context(|| format!("读取客户端注册表失败：{}", path.display()))?;
    let raw: Value = serde_json::from_str(&text)
        .with_context(|| format!("解析客户端注册表失败：{}", path.display()))?;
    let skill_name = skill_name_from(&raw);

    let mut clients = Vec::new();
    for item in raw
        .get("clients")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let dirs = item
            .get("dirs")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(expand_path)
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        clients.push(Client {
            id: id.to_string(),
            name: item
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_string(),
            dirs,
            notes: item
                .get("notes")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        });
    }
    if clients.is_empty() {
        bail!("客户端注册表里没有任何客户端：{}", path.display());
    }
    Ok((skill_name, clients))
}

/// SKILL.md 的来源目录：优先环境变量，其次发布包/仓库/已安装的豆包技能目录。
fn source_candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(custom) = std::env::var("AGENT_MEITUAN_SKILL_SOURCE") {
        if !custom.trim().is_empty() {
            out.push(PathBuf::from(custom));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            // 发布包布局：install.exe 在 bin/，SKILL.md 在上一层
            out.push(dir.to_path_buf());
            if let Some(parent) = dir.parent() {
                out.push(parent.to_path_buf());
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        out.push(cwd.join(".agents/skills/meituan-ops"));
        out.push(cwd.clone());
        if let Some(parent) = cwd.parent() {
            out.push(parent.join(".agents/skills/meituan-ops"));
        }
    }
    if let Some(home) = home_dir() {
        out.push(home.join("Doubao/skills/meituan-ops"));
    }
    out
}

fn resolve_source() -> Result<PathBuf> {
    source_candidates()
        .into_iter()
        .find(|dir| dir.join("SKILL.md").is_file())
        .context(
            "找不到 SKILL.md 源文件。请在发布包目录、仓库根目录或已安装的技能目录下执行，\
             或用环境变量 AGENT_MEITUAN_SKILL_SOURCE=<技能目录> 指定",
        )
}

/// 定位随技能一起安装的 resources 目录。
///
/// `source` 是技能目录本身：发布包里它自带 `resources/`，而源码仓库里
/// `SKILL.md` 位于 `.agents/skills/<name>/`，配置却统一放在仓库根的 `resources/`。
/// 因此先看技能目录，再退回到 CLI 实际使用的 resources 目录的上一级。
fn resolve_resources(source: &Path) -> Option<PathBuf> {
    let local = source.join("resources");
    if local.is_dir() {
        return Some(local);
    }
    meituan_storage::builtin_resources_dir()
        .and_then(|schemas| schemas.parent().map(Path::to_path_buf))
        .filter(|dir| dir.is_dir())
}

/// 复制 SKILL.md 与 resources 下的 JSON（schemas、rules.json、skill-clients.json 等）
fn install_into(source: &Path, target_root: &Path, skill_name: &str) -> Result<PathBuf> {
    let target = target_root.join(skill_name);
    let schemas_target = target.join("resources/schemas");
    fs::create_dir_all(&schemas_target)
        .with_context(|| format!("创建目录失败：{}", schemas_target.display()))?;

    fs::copy(source.join("SKILL.md"), target.join("SKILL.md"))
        .with_context(|| format!("复制 SKILL.md 到 {} 失败", target.display()))?;

    if let Some(resources_source) = resolve_resources(source) {
        fs::create_dir_all(target.join("resources"))
            .with_context(|| format!("创建目录失败：{}", target.join("resources").display()))?;
        for entry in fs::read_dir(&resources_source)?.flatten() {
            let path = entry.path();
            if path.is_file() && path.extension().is_some_and(|ext| ext == "json") {
                if let Some(name) = path.file_name() {
                    fs::copy(&path, target.join("resources").join(name))?;
                }
            }
        }
        let schemas_source = resources_source.join("schemas");
        if schemas_source.is_dir() {
            for entry in fs::read_dir(&schemas_source)?.flatten() {
                let path = entry.path();
                if path.is_file() && path.extension().is_some_and(|ext| ext == "json") {
                    if let Some(name) = path.file_name() {
                        fs::copy(&path, schemas_target.join(name))?;
                    }
                }
            }
        }
    }
    Ok(target)
}

pub fn run(args: &SkillArgs, json_out: bool) -> Result<()> {
    let (skill_name, clients) = load_registry()?;
    match &args.command {
        SkillCommand::List => cmd_list(&skill_name, &clients, json_out),
        SkillCommand::Install { client, dir, force } => {
            cmd_install(&skill_name, &clients, client, dir, *force, json_out)
        }
        SkillCommand::Uninstall { client } => {
            cmd_uninstall(&skill_name, &clients, client, json_out)
        }
    }
}

fn select<'a>(clients: &'a [Client], wanted: &str) -> Result<Vec<&'a Client>> {
    let wanted = wanted.trim();
    if wanted.is_empty() || wanted.eq_ignore_ascii_case("all") {
        return Ok(clients.iter().collect());
    }
    let mut picked = Vec::new();
    for token in wanted.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }
        let client = clients
            .iter()
            .find(|c| c.id.eq_ignore_ascii_case(token) || c.name.contains(token))
            .with_context(|| {
                format!(
                    "未知客户端：{token}（可用：{}）",
                    clients
                        .iter()
                        .map(|c| c.id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
        picked.push(client);
    }
    if picked.is_empty() {
        bail!("没有选中任何客户端");
    }
    Ok(picked)
}

fn cmd_list(skill_name: &str, clients: &[Client], json_out: bool) -> Result<()> {
    let source = resolve_source().ok();
    if json_out {
        let items: Vec<Value> = clients
            .iter()
            .map(|c| {
                let dirs: Vec<Value> = c
                    .dirs
                    .iter()
                    .map(|dir| {
                        let installed = dir.join(skill_name).join("SKILL.md");
                        serde_json::json!({
                            "dir": dir.display().to_string(),
                            "client_dir_exists": dir.is_dir(),
                            "installed": installed.is_file(),
                            "installed_path": if installed.is_file() { Value::String(dir.join(skill_name).display().to_string()) } else { Value::Null },
                        })
                    })
                    .collect();
                serde_json::json!({
                    "id": c.id,
                    "name": c.name,
                    "notes": c.notes,
                    "targets": dirs,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "skill_name": skill_name,
                "source": source.map(|p| p.display().to_string()),
                "clients": items,
            }))?
        );
        return Ok(());
    }

    println!("技能名：{skill_name}");
    match &source {
        Some(path) => println!("安装来源：{}", path.display()),
        None => println!("安装来源：未找到 SKILL.md（可用 AGENT_MEITUAN_SKILL_SOURCE 指定）"),
    }
    println!();
    for client in clients {
        println!("- {} ({})", client.name, client.id);
        for dir in &client.dirs {
            let installed = dir.join(skill_name).join("SKILL.md").is_file();
            let client_dir_exists = dir.is_dir();
            let state = if installed {
                "已安装"
            } else if client_dir_exists {
                "目录存在，未安装"
            } else {
                "客户端未检测到"
            };
            println!("    {}  [{}]", dir.display(), state);
        }
        if !client.notes.is_empty() {
            println!("    说明：{}", client.notes);
        }
    }
    Ok(())
}

fn cmd_install(
    skill_name: &str,
    clients: &[Client],
    wanted: &str,
    extra_dirs: &[PathBuf],
    force: bool,
    json_out: bool,
) -> Result<()> {
    let source = resolve_source()?;
    let mut done: Vec<Value> = Vec::new();
    let mut failures: Vec<String> = Vec::new();

    let mut plan: Vec<(String, String, PathBuf)> = Vec::new();
    for client in select(clients, wanted)? {
        for dir in &client.dirs {
            if !dir.is_dir() && !force {
                continue;
            }
            plan.push((client.id.clone(), client.name.clone(), dir.clone()));
        }
    }
    for dir in extra_dirs {
        plan.push(("custom".to_string(), "自定义目录".to_string(), dir.clone()));
    }

    if plan.is_empty() {
        bail!(
            "没有可安装的客户端目录（各客户端均未检测到）。可加 --force 强制创建，\
             或用 --dir <目录> 指定目标"
        );
    }

    for (id, name, dir) in plan {
        match install_into(&source, &dir, skill_name) {
            Ok(path) => {
                if !json_out {
                    println!("[OK] {} → {}", name, path.display());
                }
                done.push(serde_json::json!({
                    "client": id,
                    "name": name,
                    "path": path.display().to_string(),
                }));
            }
            Err(err) => {
                if !json_out {
                    println!("[!!] {} 安装失败：{err}", name);
                }
                failures.push(format!("{name}: {err}"));
            }
        }
    }

    if json_out {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "source": source.display().to_string(),
                "installed": done,
                "failed": failures,
            }))?
        );
    } else if !done.is_empty() {
        println!();
        println!(
            "已安装 {} 处。多数客户端需要重启后才会重新读取 SKILL.md。",
            done.len()
        );
        println!(
            "WorkBuddy / 千问办公这类只有「上传技能」入口的客户端，用 scripts/package-release.ps1 -SkillOnly 打出的 zip 直接上传即可。"
        );
    }

    if !failures.is_empty() {
        bail!("部分客户端安装失败：{}", failures.join("; "));
    }
    Ok(())
}

fn cmd_uninstall(skill_name: &str, clients: &[Client], wanted: &str, json_out: bool) -> Result<()> {
    let mut removed = 0usize;
    for client in select(clients, wanted)? {
        for dir in &client.dirs {
            let target = dir.join(skill_name);
            if target.is_dir() {
                fs::remove_dir_all(&target)
                    .with_context(|| format!("删除失败：{}", target.display()))?;
                removed += 1;
                if !json_out {
                    println!("[OK] 已删除 {}", target.display());
                }
            }
        }
    }
    if removed == 0 && !json_out {
        println!("没有找到已安装的技能目录，无需卸载");
    }
    Ok(())
}
