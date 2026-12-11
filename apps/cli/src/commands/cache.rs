//! `cache` 缓存治理：统计下载/中间数据占了多少盘、最老的文件多大，按「体积上限 + 年限」
//! 给出可执行的清理动作。
//!
//! 规则（与 SKILL.md 一致）：单个缓存目录超过 10 GB，或文件最后修改时间超过 365 天，
//! 就应当清理。`cache clean` 默认演练（只打印要删什么），加 `--yes` 才真删。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::cli::{CacheArgs, CacheCleanArgs, CacheCommand, CacheStatusArgs};

const DAY: u64 = 86_400;

#[derive(Debug, Clone)]
struct FileInfo {
    path: PathBuf,
    bytes: u64,
    age_days: u64,
}

fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut idx = 0;
    while value >= 1024.0 && idx < UNITS.len() - 1 {
        value /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.2} {}", UNITS[idx])
    }
}

/// 解析 `10G` / `512M` / `1T` / 纯字节数
fn parse_size(text: &str) -> Result<u64> {
    let t = text.trim();
    if t.is_empty() {
        anyhow::bail!("体积阈值不能为空");
    }
    let (num, unit) = match t.chars().last() {
        Some(c) if c.is_ascii_alphabetic() => (&t[..t.len() - 1], c.to_ascii_uppercase()),
        _ => (t, 'B'),
    };
    let n: f64 = num
        .trim()
        .parse()
        .with_context(|| format!("体积阈值 `{text}` 不是合法数字"))?;
    let mult = match unit {
        'B' => 1f64,
        'K' => 1024f64,
        'M' => 1024f64.powi(2),
        'G' => 1024f64.powi(3),
        'T' => 1024f64.powi(4),
        other => anyhow::bail!("体积单位 `{other}` 不支持，可用 B/K/M/G/T"),
    };
    Ok((n * mult) as u64)
}

fn age_days(modified: SystemTime) -> u64 {
    match SystemTime::now().duration_since(modified) {
        Ok(d) => d.as_secs() / DAY,
        Err(_) => 0,
    }
}

/// 递归收集文件（跳过 .git 与符号链接）
fn collect(root: &Path, out: &mut Vec<FileInfo>) -> Result<()> {
    let entries =
        fs::read_dir(root).with_context(|| format!("读取目录失败：{}", root.display()))?;
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        let meta = entry.metadata()?;
        if meta.is_dir() {
            if matches!(
                path.file_name().and_then(|n| n.to_str()),
                Some(".git" | ".jobs")
            ) {
                continue;
            }
            collect(&path, out)?;
        } else if meta.is_file() {
            out.push(FileInfo {
                path,
                bytes: meta.len(),
                age_days: meta.modified().map(age_days).unwrap_or(0),
            });
        }
    }
    Ok(())
}

/// 安全清理白名单：这些文件属于配置/登录态/数据库/断点续传状态，任何情况下都不删
fn is_protected(path: &Path) -> bool {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(
        name.as_str(),
        "session.json" | "rules.json" | "rules.local.json"
    ) {
        return true;
    }
    if name.ends_with(".db") || name.ends_with(".db-wal") || name.ends_with(".db-shm") {
        return true;
    }
    path.components().any(|c| {
        matches!(
            c.as_os_str()
                .to_string_lossy()
                .to_ascii_lowercase()
                .as_str(),
            ".batch_state" | ".jobs"
        )
    })
}

/// 安全检查：拒绝在盘符根目录、用户主目录这类位置执行清理
fn assert_safe_dir(dir: &Path) -> Result<()> {
    let abs = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if abs.parent().is_none() {
        anyhow::bail!("拒绝在盘符根目录上执行：{}", abs.display());
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        if let Ok(home_abs) = fs::canonicalize(&home) {
            if abs == home_abs {
                anyhow::bail!("拒绝在用户主目录上执行：{}", abs.display());
            }
        }
    }
    Ok(())
}

fn scan(dirs: &[String], max_bytes: u64, max_age_days: u64) -> Result<Value> {
    let mut per_dir = Vec::new();
    let mut total_bytes = 0u64;
    let mut total_files = 0u64;
    let mut stale_files = 0u64;
    let mut stale_bytes = 0u64;

    for raw in dirs {
        let dir = PathBuf::from(raw);
        if !dir.is_dir() {
            per_dir.push(json!({
                "dir": raw,
                "exists": false,
                "files": 0,
                "bytes": 0,
                "human": "0 B",
                "oldest_days": 0,
            }));
            continue;
        }
        let mut files = Vec::new();
        collect(&dir, &mut files)?;
        let bytes: u64 = files.iter().map(|f| f.bytes).sum();
        let oldest = files.iter().map(|f| f.age_days).max().unwrap_or(0);
        let stale: Vec<&FileInfo> = files.iter().filter(|f| f.age_days > max_age_days).collect();
        total_bytes += bytes;
        total_files += files.len() as u64;
        stale_files += stale.len() as u64;
        stale_bytes += stale.iter().map(|f| f.bytes).sum::<u64>();
        per_dir.push(json!({
            "dir": raw,
            "exists": true,
            "files": files.len(),
            "bytes": bytes,
            "human": human_bytes(bytes),
            "oldest_days": oldest,
            "over_size": bytes > max_bytes,
            "stale_files": stale.len(),
            "stale_bytes": stale.iter().map(|f| f.bytes).sum::<u64>(),
        }));
    }

    Ok(json!({
        "threshold_bytes": max_bytes,
        "threshold_human": human_bytes(max_bytes),
        "max_age_days": max_age_days,
        "total_files": total_files,
        "total_bytes": total_bytes,
        "total_human": human_bytes(total_bytes),
        "over_size": total_bytes > max_bytes,
        "stale_files": stale_files,
        "stale_bytes": stale_bytes,
        "stale_human": human_bytes(stale_bytes),
        "needs_cleanup": total_bytes > max_bytes || stale_files > 0,
        "dirs": per_dir,
    }))
}

fn cmd_status(args: &CacheStatusArgs, json_out: bool) -> Result<()> {
    let max_bytes = parse_size(&args.max_size)?;
    let report = scan(&args.dirs, max_bytes, args.max_age_days)?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    println!(
        "缓存总量：{} / 阈值 {}，文件 {} 个，最多 {} 天",
        report["total_human"].as_str().unwrap_or("-"),
        report["threshold_human"].as_str().unwrap_or("-"),
        report["total_files"].as_u64().unwrap_or(0),
        args.max_age_days
    );
    if let Some(dirs) = report["dirs"].as_array() {
        for d in dirs {
            if d["exists"].as_bool() != Some(true) {
                println!("  · {}（不存在）", d["dir"].as_str().unwrap_or("-"));
                continue;
            }
            println!(
                "  · {}：{}（{} 个文件，最老 {} 天，超龄 {} 个）",
                d["dir"].as_str().unwrap_or("-"),
                d["human"].as_str().unwrap_or("-"),
                d["files"].as_u64().unwrap_or(0),
                d["oldest_days"].as_u64().unwrap_or(0),
                d["stale_files"].as_u64().unwrap_or(0)
            );
        }
    }
    if report["needs_cleanup"].as_bool() == Some(true) {
        println!(
            "\n建议清理：超龄文件 {} 个（{}）。执行 `agent-meituan cache clean --dry-run` 先看清单，确认后加 `--yes`。",
            report["stale_files"].as_u64().unwrap_or(0),
            report["stale_human"].as_str().unwrap_or("0 B")
        );
    } else {
        println!("\n无需清理：体积与文件年龄都在阈值内。");
    }
    Ok(())
}

fn cmd_clean(args: &CacheCleanArgs, json_out: bool) -> Result<()> {
    let max_bytes = parse_size(&args.max_size)?;
    let mut files = Vec::new();
    for raw in &args.dirs {
        let dir = PathBuf::from(raw);
        if !dir.is_dir() {
            continue;
        }
        assert_safe_dir(&dir)?;
        collect(&dir, &mut files)?;
    }

    // 规则一：超过年限的文件一律清理；规则二：总量超阈值时，从最老的开始删，直到压到阈值以下
    // 配置/登录态/数据库/断点续传状态（is_protected）永不参与清理
    let files: Vec<FileInfo> = files
        .into_iter()
        .filter(|f| !is_protected(&f.path))
        .collect();
    let mut victims: Vec<FileInfo> = files
        .iter()
        .filter(|f| f.age_days > args.max_age_days)
        .cloned()
        .collect();
    let mut remaining: u64 = files.iter().map(|f| f.bytes).sum();
    let mut pool: Vec<&FileInfo> = files
        .iter()
        .filter(|f| f.age_days <= args.max_age_days)
        .collect();
    pool.sort_by_key(|f| std::cmp::Reverse(f.age_days));
    let mut idx = 0;
    while remaining > max_bytes && idx < pool.len() {
        let f = pool[idx];
        remaining = remaining.saturating_sub(f.bytes);
        victims.push(f.clone());
        idx += 1;
    }

    victims.sort_by_key(|f| std::cmp::Reverse(f.age_days));
    let freed: u64 = victims.iter().map(|f| f.bytes).sum();

    let mut deleted = Vec::new();
    let mut failed = Vec::new();
    for f in &victims {
        if args.confirm {
            match fs::remove_file(&f.path) {
                Ok(()) => deleted.push(f.path.display().to_string()),
                Err(e) => failed.push(format!("{}：{e}", f.path.display())),
            }
        }
    }

    if json_out {
        let payload = json!({
            "dry_run": !args.confirm,
            "threshold_human": human_bytes(max_bytes),
            "max_age_days": args.max_age_days,
            "candidates": victims.iter().map(|f| json!({
                "path": f.path.display().to_string(),
                "bytes": f.bytes,
                "age_days": f.age_days,
            })).collect::<Vec<_>>(),
            "freed_bytes": freed,
            "freed_human": human_bytes(freed),
            "deleted": deleted,
            "failed": failed,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    if victims.is_empty() {
        println!("没有需要清理的文件。");
        return Ok(());
    }

    if args.confirm {
        println!(
            "已删除 {} 个文件，释放 {}。",
            deleted.len(),
            human_bytes(freed)
        );
        for line in &failed {
            println!("  删除失败：{line}");
        }
    } else {
        println!(
            "演练模式（未删除）：将清理 {} 个文件，预计释放 {}。确认无误后加 `--yes`。",
            victims.len(),
            human_bytes(freed)
        );
        for f in victims.iter().take(20) {
            println!(
                "  - {}（{}，{} 天）",
                f.path.display(),
                human_bytes(f.bytes),
                f.age_days
            );
        }
        if victims.len() > 20 {
            println!("  …… 其余 {} 个略", victims.len() - 20);
        }
    }
    Ok(())
}

pub fn run(args: &CacheArgs, json_out: bool) -> Result<()> {
    match &args.command {
        CacheCommand::Status(a) => cmd_status(a, json_out),
        CacheCommand::Clean(a) => cmd_clean(a, json_out),
    }
}
