use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

use anyhow::{Context, Result};
use serde_json::Value;

use crate::cli::SelftestArgs;

/// One dataset's outcome inside a selftest run.
struct Outcome {
    dataset: String,
    status: &'static str,
    rows: Option<u64>,
    elapsed_ms: u128,
    note: String,
}

fn resources_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("AGENT_MEITUAN_RESOURCES") {
        return PathBuf::from(dir);
    }
    let local = PathBuf::from("resources").join("schemas");
    if local.is_dir() {
        return local;
    }
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
    {
        let near = exe_dir.join("resources").join("schemas");
        if near.is_dir() {
            return near;
        }
    }
    local
}

fn discover_datasets() -> Result<Vec<String>> {
    let dir = resources_dir();
    let mut names = Vec::new();
    for entry in fs::read_dir(&dir)
        .with_context(|| format!("failed to read schema dir '{}'", dir.display()))?
    {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some("vars.json") {
            continue;
        }
        let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        let val: Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid JSON in {}", path.display()))?;
        if let Some(name) = val.get("dataset").and_then(Value::as_str) {
            names.push(name.to_string());
        }
    }
    names.sort();
    Ok(names)
}

pub fn run(
    profile: &str,
    session_file: Option<&Path>,
    args: &SelftestArgs,
    as_json: bool,
) -> Result<i32> {
    let datasets = if args.datasets.is_empty() {
        discover_datasets()?
    } else {
        args.datasets.clone()
    };
    if datasets.is_empty() {
        anyhow::bail!(
            "no datasets to test (schema dir '{}')",
            resources_dir().display()
        );
    }

    let exe = std::env::current_exe().context("failed to locate current executable")?;
    let csv_dir = args
        .csv_dir
        .clone()
        .unwrap_or_else(|| std::env::temp_dir().join("agent-meituan-selftest"));

    println!(
        "selftest: profile={profile} datasets={} full_page={}{}",
        datasets.len(),
        args.full,
        match session_file {
            Some(path) => format!(" session_file={}", path.display()),
            None => String::new(),
        }
    );
    println!(
        "{:<22} {:<6} {:>6} {:>8}  NOTE",
        "DATASET", "STATE", "ROWS", "ELAPSED"
    );
    println!("{}", "-".repeat(78));

    let mut outcomes = Vec::with_capacity(datasets.len());
    for ds in &datasets {
        let started = Instant::now();
        let mut cmd = Command::new(&exe);
        cmd.arg("sync")
            .arg(ds)
            .arg("--json")
            .arg("--csv-dir")
            .arg(&csv_dir)
            .arg("--profile")
            .arg(profile);
        // 传递全局 --session-file：否则每个子进程都会退回 profile 的默认会话路径。
        if let Some(path) = session_file {
            cmd.arg("--session-file").arg(path);
        }
        if !args.full {
            cmd.arg("--first-page");
            // 冒烟只需确认「能触发、能解析」，导出类不给满等待窗口，避免一次自检耗掉十几分钟。
            cmd.env("AGENT_MEITUAN_EXPORT_MAX_POLLS", "30");
        }
        for pair in &args.vars {
            cmd.arg("--var").arg(pair);
        }
        let elapsed_ms = started.elapsed().as_millis();

        let output = match cmd.output() {
            Ok(o) => o,
            Err(err) => {
                outcomes.push(Outcome {
                    dataset: ds.clone(),
                    status: "FAIL",
                    rows: None,
                    elapsed_ms,
                    note: format!("spawn error: {err}"),
                });
                continue;
            }
        };
        let elapsed_ms = started.elapsed().as_millis();
        let stdout = String::from_utf8_lossy(&output.stdout).to_string();
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();

        let parsed: Option<Value> = serde_json::from_str(stdout.trim()).ok();
        let ok = parsed
            .as_ref()
            .and_then(|v| v.get("ok"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let rows = parsed.as_ref().and_then(|v| {
            v.get("rows").and_then(Value::as_u64).or_else(|| {
                v.get("results")
                    .and_then(Value::as_array)
                    .and_then(|arr| arr.first())
                    .and_then(|item| item.get("rows"))
                    .and_then(Value::as_u64)
            })
        });
        let err_msg = parsed
            .as_ref()
            .and_then(|v| v.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let warn = stderr
            .lines()
            .find(|l| l.starts_with("warn:"))
            .unwrap_or("")
            .to_string();

        let (status, note) = if ok {
            if warn.is_empty() {
                ("OK", String::new())
            } else {
                ("WARN", warn)
            }
        } else if err_msg.contains("unresolved placeholder") {
            if args.skip_var_required {
                ("SKIP", "需要 --var 变量".to_string())
            } else {
                ("FAIL", err_msg)
            }
        } else if err_msg.contains("缺少 mtgsig 加签模块") {
            ("SKIP", "未购买/未启用加签模块，已阻止发送".to_string())
        } else if err_msg.contains("export task timed out") {
            (
                "SKIP",
                "导出任务未在冒烟窗口内就绪（--full 或单独 sync 该数据集重试）".to_string(),
            )
        } else if err_msg.contains("poiId错误")
            || err_msg.contains("已下线")
            || err_msg.contains("deprecated")
        {
            let note = if err_msg.contains("poiId错误") {
                "需要 --var poi_id=<真实门店ID>".to_string()
            } else {
                err_msg
            };
            ("SKIP", note)
        } else if err_msg.is_empty() {
            (
                "FAIL",
                stderr.lines().next().unwrap_or("unknown error").to_string(),
            )
        } else {
            ("FAIL", err_msg)
        };

        println!(
            "{:<22} {:<6} {:>6} {:>7}ms  {}",
            ds,
            status,
            rows.map(|r| r.to_string()).unwrap_or_else(|| "-".into()),
            elapsed_ms,
            note
        );
        outcomes.push(Outcome {
            dataset: ds.clone(),
            status,
            rows,
            elapsed_ms,
            note,
        });
    }

    let failed: Vec<&Outcome> = outcomes.iter().filter(|o| o.status == "FAIL").collect();
    let warned: Vec<&Outcome> = outcomes.iter().filter(|o| o.status == "WARN").collect();
    let skipped = outcomes.iter().filter(|o| o.status == "SKIP").count();
    let passed = outcomes.iter().filter(|o| o.status == "OK").count();
    println!("{}", "-".repeat(78));
    println!(
        "result: ok={passed} warn={} skip={skipped} fail={} total={}",
        warned.len(),
        failed.len(),
        outcomes.len()
    );
    if !failed.is_empty() {
        println!(
            "failed datasets: {}",
            failed
                .iter()
                .map(|o| o.dataset.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }

    if as_json {
        let payload = serde_json::json!({
            "ok": failed.is_empty(),
            "profile": profile,
            "passed": passed,
            "warned": warned.len(),
            "skipped": skipped,
            "failed": failed.len(),
            "results": outcomes.iter().map(|o| serde_json::json!({
                "dataset": o.dataset,
                "status": o.status,
                "rows": o.rows,
                "elapsed_ms": o.elapsed_ms,
                "note": o.note,
            })).collect::<Vec<_>>(),
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    }

    Ok(if failed.is_empty() { 0 } else { 1 })
}
