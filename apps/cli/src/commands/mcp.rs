use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use meituan_session::{
    DEFAULT_SUCCESS_PREFIX, list_profiles, resolve_profile_name, resolve_session_path,
    validate_profile_name,
};
use meituan_storage::{
    DatasetKind, StorageEngine, load_builtin_manifest_json, parse_csv_to_json_array,
};
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::cli::{
    AnalyzeReportKind, HttpMethod, InputFormatArg, McpArgs, MtgsigPlacementArg, ServeArgs,
    SyncArgs, SyncOutputArg,
};
use crate::commands::analyze::{
    files_report_value, preset_report_value, query_report_value, summary_report_value,
};
use crate::commands::auth::evaluate_session_check;
use crate::commands::db::{build_storage_config, execute_readonly_query};
use crate::commands::schema::{help_schemas_value, list_schemas_value};
use crate::commands::serve::{clone_db_target, parse_backend_arg, resolve_signer_options};
use crate::commands::sync::run_manifest_for_api;

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2024-11-05", "2025-03-26", "2025-06-18"];

struct McpState {
    default_profile: String,
    session_override: Option<PathBuf>,
    args: McpArgs,
}

#[derive(Debug, Deserialize)]
struct JsonRpcReq {
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Option<Value>,
}

/// Runs the stdio JSON-RPC 2.0 MCP server for AI agents.
pub async fn run(profile: &str, session_override: Option<&Path>, args: McpArgs) -> Result<()> {
    fs::create_dir_all(&args.download_dir).with_context(|| {
        format!(
            "failed to create download directory '{}'",
            args.download_dir.display()
        )
    })?;

    let state = McpState {
        default_profile: profile.to_string(),
        session_override: session_override.map(Path::to_path_buf),
        args,
    };

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<std::io::Result<String>>();
    std::thread::spawn(move || {
        let stdin = std::io::stdin();
        for line in stdin.lock().lines() {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    while let Some(line_res) = rx.recv().await {
        let line = line_res?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: JsonRpcReq = match serde_json::from_str(trimmed) {
            Ok(parsed) => parsed,
            Err(err) => {
                let err_resp = jsonrpc_error(Value::Null, -32700, format!("Parse error: {err}"));
                write_jsonrpc_line(&err_resp)?;
                continue;
            }
        };

        // Notifications do not have an `id` and must not receive a response.
        let Some(id) = req.id.clone() else {
            continue;
        };

        if let Some(ref v) = req.jsonrpc
            && v != "2.0"
        {
            let err_resp = jsonrpc_error(id, -32600, "Invalid Request: expected jsonrpc='2.0'");
            write_jsonrpc_line(&err_resp)?;
            continue;
        }

        let resp = dispatch_request(&state, id, &req.method, req.params.as_ref()).await;
        write_jsonrpc_line(&resp)?;
    }

    Ok(())
}

/// Stateless Streamable HTTP JSON response for clients that cannot launch stdio.
/// Notifications have no response body, as required by MCP.
pub(crate) async fn handle_http(
    profile: &str,
    serve_args: &ServeArgs,
    body: &[u8],
) -> Result<Option<Value>> {
    let req: JsonRpcReq = serde_json::from_slice(body).context("invalid MCP JSON-RPC body")?;
    let Some(id) = req.id else {
        return Ok(None);
    };
    if req.jsonrpc.as_deref() != Some("2.0") {
        return Ok(Some(jsonrpc_error(id, -32600, "Invalid JSON-RPC version")));
    }
    let state = McpState {
        default_profile: profile.to_string(),
        session_override: None,
        args: McpArgs {
            h5guard_js: serve_args.h5guard_js.clone(),
            signer_url: serve_args.signer_url.clone(),
            manifest: serve_args.manifest.clone(),
            download_dir: serve_args.download_dir.clone(),
            target: clone_db_target(&serve_args.target),
        },
    };
    Ok(Some(
        dispatch_request(&state, id, &req.method, req.params.as_ref()).await,
    ))
}

fn write_jsonrpc_line(payload: &Value) -> Result<()> {
    let mut bytes = serde_json::to_vec(payload)?;
    bytes.push(b'\n');
    let stdout = std::io::stdout();
    let mut lock = stdout.lock();
    lock.write_all(&bytes)?;
    lock.flush()?;
    Ok(())
}

fn jsonrpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        }
    })
}

async fn dispatch_request(
    state: &McpState,
    id: Value,
    method: &str,
    params: Option<&Value>,
) -> Value {
    match method {
        "initialize" => {
            let requested = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(|v| v.as_str());
            let negotiated = requested
                .filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v))
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);

            jsonrpc_ok(
                id,
                json!({
                    "protocolVersion": negotiated,
                    "capabilities": {
                        "tools": {
                            "listChanged": false
                        }
                    },
                    "serverInfo": {
                        "name": "agent-meituan",
                        "version": env!("CARGO_PKG_VERSION"),
                    },
                    "instructions": concat!(
                        "Meituan merchant & waimai assistant (经营宝 + 外卖).\n",
                        "Recommended CSV-first workflow:\n",
                        "1) Call auth_list / auth_check first. If valid=false, STOP and ask the user to run 'agent-meituan login --platform <kaidianbao|waimai>' manually (never attempt to bypass CAPTCHA/sliders).\n",
                        "2) Use schema_list / schema_help to inspect available datasets, required vars, and Chinese column descriptions.\n",
                        "3) Use sync_dataset or sync_store_batch (saves CSV into download_dir by default; pass output='db' only if DB upsert is requested).\n",
                        "4) Use data_files, data_summary, data_query (read-only SQL JOIN/GROUP BY directly over CSV files), and data_report to analyze and generate statistical reports."
                    )
                }),
            )
        }
        "ping" => jsonrpc_ok(id, json!({})),
        "tools/list" => jsonrpc_ok(id, json!({ "tools": tool_definitions() })),
        "tools/call" => {
            let Some(p) = params else {
                return jsonrpc_error(id, -32602, "Invalid params: missing tools/call object");
            };
            let Some(name) = p.get("name").and_then(|v| v.as_str()) else {
                return jsonrpc_error(id, -32602, "Invalid params: missing tool 'name'");
            };
            let args = p.get("arguments").cloned().unwrap_or_else(|| json!({}));
            let (payload, is_error) = match call_tool(state, name, args).await {
                Ok((val, err_flag)) => (val, err_flag),
                Err(err) => (
                    json!({
                        "ok": false,
                        "tool": name,
                        "error": format!("{err:#}"),
                    }),
                    true,
                ),
            };
            let text =
                serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string());
            jsonrpc_ok(
                id,
                json!({
                    "content": [{
                        "type": "text",
                        "text": text,
                    }],
                    "isError": is_error,
                }),
            )
        }
        _ => jsonrpc_error(id, -32601, format!("Method not found: {method}")),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "auth_list",
            "description": "List all saved local Meituan login profiles (active marker, platform, account name, cookie count, remaining TTL).",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "auth_check",
            "description": "Check whether a Meituan login session is locally valid, expiring soon, and optionally accepted online. Call this before scraping; if valid=false, instruct the user to run login manually.",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile name (defaults to active profile)" },
                    "verify": { "type": "boolean", "description": "Also verify session cookies online (default: true)" },
                    "verify_url": { "type": "string", "description": "Override online check URL" },
                    "warn_before_hours": { "type": "integer", "minimum": 0, "description": "Flag expiring_soon=true when TTL <= N hours (default: 24)" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "schema_list",
            "description": "List all available scraping dataset types across 经营宝 (kaidianbao) and 外卖 (waimai), with descriptions, table names, mtgsig requirements, and required parameters.",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "channel": { "type": "string", "enum": ["kaidianbao", "waimai"], "description": "Optional business channel filter" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "schema_help",
            "description": "Get detailed parameters, placeholders, column definitions (with Chinese remarks), and optional SQL DDL for a dataset (or index if dataset is omitted).",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dataset": { "type": "string", "description": "Target dataset name (e.g. 'store', 'store_detail', 'waimai_store'). Omit to return help index." },
                    "channel": { "type": "string", "enum": ["kaidianbao", "waimai"] },
                    "backend": { "type": "string", "enum": ["sqlite", "postgres", "mysql", "clickhouse", "mongodb"], "description": "Optional SQL DDL dialect preview" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "sync_dataset",
            "description": "Fetch a single Meituan dataset (or export/download) and save parsed results as CSV (default) or into a database. Automatically signs mtgsig when server defaults or per-call signer_url/h5guard_js are configured.",
            "annotations": { "readOnlyHint": false },
            "inputSchema": {
                "type": "object",
                "required": ["dataset"],
                "properties": {
                    "dataset": { "type": "string", "description": "Dataset name from schema_list (e.g. 'store', 'store_detail', 'ros', 'waimai_store')" },
                    "profile": { "type": "string", "description": "Profile name (defaults to active profile)" },
                    "vars": {
                        "type": "object",
                        "description": "Template variables such as {\"shop_id\":\"123\",\"product_id\":\"456\"}",
                        "additionalProperties": { "type": "string" }
                    },
                    "output": { "type": "string", "enum": ["csv", "db"], "description": "Where to save parsed records (default: 'csv')" },
                    "backend": { "type": "string", "enum": ["sqlite", "postgres", "mysql", "clickhouse", "mongodb"] },
                    "dsn": { "type": "string", "description": "Optional DB path or DSN override" },
                    "channel": { "type": "string", "enum": ["kaidianbao", "waimai"] },
                    "first_page": { "type": "boolean", "description": "Fetch only page 1 for paginated endpoints" },
                    "max_pages": { "type": "integer", "minimum": 0, "description": "Max pages to fetch (0 = all pages)" },
                    "page_size": { "type": "integer", "minimum": 1 },
                    "signer_url": { "type": "string", "description": "Optional mtgsig signer service URL override" },
                    "h5guard_js": { "type": "string", "description": "Optional h5guard_raw.js path override (or 'auto')" },
                    "mtgsig": { "type": "string", "description": "Optional static mtgsig value" },
                    "mtgsig_placement": { "type": "string", "enum": ["header", "query"] },
                    "download_only": { "type": "boolean", "description": "Save raw file without DB/CSV parsing" },
                    "allow_expired": { "type": "boolean" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "sync_store_batch",
            "description": "High-level workflow helper: fetches the accessible store list first ('store' for kaidianbao or 'waimai_store' for waimai), then iterates over every store poi_id to run per-store datasets (default: ['store_detail', 'store_status']). Saves to CSV by default so you can analyze directly with data_query / data_report.",
            "annotations": { "readOnlyHint": false },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile name (defaults to active profile)" },
                    "channel": { "type": "string", "enum": ["kaidianbao", "waimai"], "description": "Channel (default: 'kaidianbao')" },
                    "datasets": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Per-store datasets to run for each poi_id (default for kaidianbao: ['store_detail', 'store_status']; for waimai: ['waimai_feedback'])"
                    },
                    "poi_ids": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Optional subset of poi_id values instead of all accessible stores"
                    },
                    "max_stores": { "type": "integer", "minimum": 1, "description": "Optional cap on number of stores to process" },
                    "first_page": { "type": "boolean", "description": "Pass --first-page to paginated per-store datasets (default: true)" },
                    "vars": {
                        "type": "object",
                        "description": "Additional vars forwarded to each per-store call",
                        "additionalProperties": { "type": "string" }
                    },
                    "output": { "type": "string", "enum": ["csv", "db"], "description": "Destination (default: 'csv')" },
                    "signer_url": { "type": "string" },
                    "h5guard_js": { "type": "string" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "data_files",
            "description": "List downloaded CSV/JSON/XLSX data files in download_dir with row counts, column headers, and matched Meituan schema descriptions.",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string", "description": "Directory path (defaults to configured download_dir)" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "data_summary",
            "description": "Compute numeric totals/avg/min/max, category distributions, or SQL GROUP BY rollups directly over local CSV/JSON files without needing a database.",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string", "description": "Directory path (defaults to configured download_dir)" },
                    "inputs": { "type": "array", "items": { "type": "string" }, "description": "Optional explicit CSV/JSON paths (supports 'alias=path.csv')" },
                    "datasets": { "type": "array", "items": { "type": "string" }, "description": "Dataset/table names to resolve from dir (e.g. ['profit', 'store'])" },
                    "all_dates": { "type": "boolean", "description": "Union all dated CSV snapshots per table prefix (default: false, picks latest per table)" },
                    "where": { "type": "string", "description": "Optional SQL WHERE condition before summarizing" },
                    "group_by": { "type": "array", "items": { "type": "string" }, "description": "Optional GROUP BY column names" },
                    "metrics": { "type": "array", "items": { "type": "string" }, "description": "Optional SQL aggregate expressions when group_by is set" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "data_query",
            "description": "Execute read-only SQL (SELECT/WITH/JOIN/GROUP BY/ORDER BY) or flag-based filters directly over CSV/JSON files in download_dir via in-memory SQLite.",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string", "description": "Directory path (defaults to configured download_dir)" },
                    "inputs": { "type": "array", "items": { "type": "string" }, "description": "Optional explicit CSV/JSON paths (supports 'alias=path.csv')" },
                    "datasets": { "type": "array", "items": { "type": "string" }, "description": "Optional subset of datasets/tables to load" },
                    "all_dates": { "type": "boolean", "description": "Union all dated CSV files per table prefix" },
                    "sql": { "type": "string", "description": "Single read-only SQL statement (tables match schema table names like stores, store_statuses, store_ros, profit_details, waimai_store_reports)" },
                    "columns": { "type": "array", "items": { "type": "string" } },
                    "where": { "type": "string" },
                    "group_by": { "type": "array", "items": { "type": "string" } },
                    "metrics": { "type": "array", "items": { "type": "string" } },
                    "sort": { "type": "string" },
                    "desc": { "type": "boolean" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 10000 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "data_report",
            "description": "Generate a multi-section statistical report (KPIs + Markdown tables + anomaly rankings) directly from local CSV files in download_dir.",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "dir": { "type": "string", "description": "Directory path (defaults to configured download_dir)" },
                    "inputs": { "type": "array", "items": { "type": "string" } },
                    "kind": { "type": "string", "enum": ["auto", "store_health", "ros", "feedback", "profit", "flow", "waimai"], "description": "Report scope (default: 'auto')" },
                    "all_dates": { "type": "boolean" },
                    "date": { "type": "string", "description": "Optional YYYY-MM-DD date filter" },
                    "top": { "type": "integer", "minimum": 1, "maximum": 200 }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "db_status",
            "description": "Inspect row counts across tables/collections in the configured database.",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile name (defaults to active profile)" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "db_query",
            "description": "Execute a read-only SQL query (SELECT/WITH/EXPLAIN) or fetch recent rows by dataset from the database.",
            "annotations": { "readOnlyHint": true },
            "inputSchema": {
                "type": "object",
                "properties": {
                    "profile": { "type": "string", "description": "Profile name (defaults to active profile)" },
                    "dataset": { "type": "string", "description": "Dataset name when 'sql' is omitted (default: 'store')" },
                    "sql": { "type": "string", "description": "Read-only SQL SELECT/WITH/EXPLAIN statement" },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 1000, "description": "Max rows returned (default: 50)" }
                },
                "additionalProperties": false
            }
        }
    ])
}

async fn call_tool(state: &McpState, name: &str, args: Value) -> Result<(Value, bool)> {
    match name {
        "auth_list" => {
            let profiles = list_profiles()?;
            let active = profiles.iter().find(|p| p.active).map(|p| p.name.clone());
            Ok((
                json!({
                    "ok": true,
                    "active_profile": active,
                    "count": profiles.len(),
                    "profiles": profiles,
                }),
                false,
            ))
        }
        "auth_check" => tool_auth_check(state, &args).await,
        "schema_list" => {
            let channel = args.get("channel").and_then(|v| v.as_str());
            let mut val = list_schemas_value(state.args.manifest.as_deref(), channel)?;
            val["ok"] = json!(true);
            Ok((val, false))
        }
        "schema_help" => {
            let dataset = args.get("dataset").and_then(|v| v.as_str());
            let channel = args.get("channel").and_then(|v| v.as_str());
            let backend = args
                .get("backend")
                .and_then(|v| v.as_str())
                .map(parse_backend_arg)
                .transpose()?;
            let mut val =
                help_schemas_value(state.args.manifest.as_deref(), dataset, channel, backend)?;
            val["ok"] = json!(true);
            Ok((val, false))
        }
        "sync_dataset" => tool_sync_dataset(state, &args).await,
        "sync_store_batch" => tool_sync_store_batch(state, &args).await,
        "data_files" => {
            let dir = resolve_data_dir(state, args.get("dir").and_then(|v| v.as_str()));
            let val = files_report_value(&dir, &[])?;
            Ok((val, false))
        }
        "data_summary" => {
            let dir = resolve_data_dir(state, args.get("dir").and_then(|v| v.as_str()));
            let inputs = json_str_array(&args, "inputs");
            let datasets = json_str_array(&args, "datasets");
            let all_dates = args.get("all_dates").and_then(|v| v.as_bool()).unwrap_or(false);
            let where_clause = args.get("where").and_then(|v| v.as_str());
            let group_by = json_str_array(&args, "group_by");
            let metrics = json_str_array(&args, "metrics");
            let val = summary_report_value(
                &dir,
                &inputs,
                &datasets,
                all_dates,
                where_clause,
                &group_by,
                &metrics,
            )
            .await?;
            Ok((val, false))
        }
        "data_query" => {
            let dir = resolve_data_dir(state, args.get("dir").and_then(|v| v.as_str()));
            let inputs = json_str_array(&args, "inputs");
            let datasets = json_str_array(&args, "datasets");
            let all_dates = args.get("all_dates").and_then(|v| v.as_bool()).unwrap_or(false);
            let sql = args.get("sql").and_then(|v| v.as_str());
            let columns = json_str_array(&args, "columns");
            let where_clause = args.get("where").and_then(|v| v.as_str());
            let group_by = json_str_array(&args, "group_by");
            let metrics = json_str_array(&args, "metrics");
            let sort = args.get("sort").and_then(|v| v.as_str());
            let desc = args.get("desc").and_then(|v| v.as_bool()).unwrap_or(false);
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|v| v.clamp(1, 10_000) as u32)
                .unwrap_or(100);
            let val = query_report_value(
                &dir,
                &inputs,
                &datasets,
                all_dates,
                sql,
                &columns,
                where_clause,
                &group_by,
                &metrics,
                sort,
                desc,
                limit,
            )
            .await?;
            Ok((val, false))
        }
        "data_report" => {
            let dir = resolve_data_dir(state, args.get("dir").and_then(|v| v.as_str()));
            let inputs = json_str_array(&args, "inputs");
            let kind = parse_report_kind(args.get("kind").and_then(|v| v.as_str()))?;
            let all_dates = args.get("all_dates").and_then(|v| v.as_bool()).unwrap_or(false);
            let date_filter = args.get("date").and_then(|v| v.as_str());
            let top = args
                .get("top")
                .and_then(|v| v.as_u64())
                .map(|v| v.clamp(1, 200) as u32)
                .unwrap_or(20);
            let val = preset_report_value(&dir, &inputs, kind, all_dates, date_filter, top).await?;
            Ok((val, false))
        }
        "db_status" => {
            let profile =
                resolve_tool_profile(state, args.get("profile").and_then(|v| v.as_str()))?;
            let cfg = build_storage_config(&profile, &state.args.target, None, true)?;
            let engine = StorageEngine::connect(&cfg).await?;
            let counts = engine.table_counts(&cfg.tables, &profile).await?;
            Ok((
                json!({
                    "ok": true,
                    "profile": profile,
                    "backend": cfg.backend,
                    "db_mode": cfg.db_mode,
                    "tables": counts,
                }),
                false,
            ))
        }
        "db_query" => {
            let profile =
                resolve_tool_profile(state, args.get("profile").and_then(|v| v.as_str()))?;
            let cfg = build_storage_config(&profile, &state.args.target, None, true)?;
            let engine = StorageEngine::connect(&cfg).await?;
            let dataset = args
                .get("dataset")
                .and_then(|v| v.as_str())
                .unwrap_or("store");
            let sql = args.get("sql").and_then(|v| v.as_str());
            let limit = args
                .get("limit")
                .and_then(|v| v.as_u64())
                .map(|v| v.clamp(1, 1000) as u32)
                .unwrap_or(50);
            let rows = execute_readonly_query(&engine, &cfg, dataset, sql, limit).await?;
            Ok((
                json!({
                    "ok": true,
                    "profile": profile,
                    "backend": cfg.backend,
                    "count": rows.len(),
                    "rows": rows,
                }),
                false,
            ))
        }
        other => bail!("unknown tool '{other}'"),
    }
}

fn resolve_data_dir(state: &McpState, raw: Option<&str>) -> PathBuf {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => PathBuf::from(p),
        None => state.args.download_dir.clone(),
    }
}

fn json_str_array(args: &Value, key: &str) -> Vec<String> {
    args.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn parse_report_kind(raw: Option<&str>) -> Result<AnalyzeReportKind> {
    match raw
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
        .unwrap_or("auto")
    {
        "" | "auto" => Ok(AnalyzeReportKind::Auto),
        "store_health" | "store-health" | "store" => Ok(AnalyzeReportKind::StoreHealth),
        "ros" => Ok(AnalyzeReportKind::Ros),
        "feedback" | "review" => Ok(AnalyzeReportKind::Feedback),
        "profit" | "finance" => Ok(AnalyzeReportKind::Profit),
        "flow" => Ok(AnalyzeReportKind::Flow),
        "waimai" => Ok(AnalyzeReportKind::Waimai),
        other => bail!("unsupported report kind '{other}'"),
    }
}

fn resolve_tool_profile(state: &McpState, requested: Option<&str>) -> Result<String> {
    match requested.map(str::trim).filter(|s| !s.is_empty()) {
        Some(p) => Ok(validate_profile_name(p)?.to_string()),
        None => resolve_profile_name(Some(&state.default_profile)),
    }
}

fn resolve_tool_session_path(
    state: &McpState,
    profile: &str,
    requested: Option<&str>,
) -> Result<PathBuf> {
    let custom = if requested.is_none() {
        state.session_override.as_deref()
    } else {
        None
    };
    resolve_session_path(custom, Some(profile))
}

async fn tool_auth_check(state: &McpState, args: &Value) -> Result<(Value, bool)> {
    let req_profile = args.get("profile").and_then(|v| v.as_str());
    let profile = resolve_tool_profile(state, req_profile)?;
    let session_path = resolve_tool_session_path(state, &profile, req_profile)?;
    let verify = args.get("verify").and_then(|v| v.as_bool()).unwrap_or(true);
    let verify_url = args
        .get("verify_url")
        .and_then(|v| v.as_str())
        .unwrap_or(DEFAULT_SUCCESS_PREFIX);
    let warn_before = Some(
        args.get("warn_before_hours")
            .and_then(|v| v.as_u64())
            .unwrap_or(24),
    );

    let (code, mut out, _) =
        evaluate_session_check(&profile, &session_path, verify, verify_url, warn_before).await?;
    out["ok"] = json!(code != 2);
    out["exit_code"] = json!(code);
    if code == 2 {
        out["action_required"] = json!(
            "Session missing, expired, or rejected online. Ask the user to run 'agent-meituan login --platform kaidianbao' (or '--platform waimai') manually."
        );
    } else if code == 3 {
        out["warning"] =
            json!("Key session cookie is expiring soon; suggest refreshing login soon.");
    }
    Ok((out, false))
}

async fn tool_sync_dataset(state: &McpState, args: &Value) -> Result<(Value, bool)> {
    let dataset = args
        .get("dataset")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .context("missing required argument 'dataset'")?;

    let req_profile = args.get("profile").and_then(|v| v.as_str());
    let profile = resolve_tool_profile(state, req_profile)?;
    let session_path = resolve_tool_session_path(state, &profile, req_profile)?;

    let mut vars_map = BTreeMap::new();
    if let Some(obj) = args.get("vars").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            let s = v
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| v.to_string());
            vars_map.insert(k.clone(), s);
        }
    }

    let output_mode = args.get("output").and_then(|v| v.as_str()).unwrap_or("csv");

    run_single_dataset_sync(
        state,
        &profile,
        &session_path,
        dataset,
        &vars_map,
        output_mode,
        args,
    )
    .await
}

async fn run_single_dataset_sync(
    state: &McpState,
    profile: &str,
    session_path: &Path,
    dataset: &str,
    vars_map: &BTreeMap<String, String>,
    output_mode: &str,
    args: &Value,
) -> Result<(Value, bool)> {
    let (raw_manifest, manifest_dir, source_label) = match &state.args.manifest {
        Some(path) => {
            let raw = fs::read_to_string(path)
                .with_context(|| format!("failed to read manifest '{}'", path.display()))?;
            let dir = path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| state.args.download_dir.clone());
            (raw, dir, path.display().to_string())
        }
        None => (
            load_builtin_manifest_json()?,
            state.args.download_dir.clone(),
            "builtin manifest".to_string(),
        ),
    };

    let single_filter = dataset.parse::<DatasetKind>().ok();
    let datasets = if single_filter.is_some() {
        Vec::new()
    } else {
        vec![dataset.to_string()]
    };

    let (resolved_h5, resolved_signer) = resolve_signer_options(
        args.get("h5guard_js").and_then(|v| v.as_str()),
        args.get("signer_url").and_then(|v| v.as_str()),
        state.args.h5guard_js.as_ref(),
        state.args.signer_url.as_deref(),
    )?;

    let mut target = clone_db_target(&state.args.target);
    if let Some(b) = args.get("backend").and_then(|v| v.as_str()) {
        target.backend = Some(parse_backend_arg(b)?);
    }
    if let Some(d) = args.get("dsn").and_then(|v| v.as_str()) {
        target.dsn = Some(d.to_string());
    }

    let output = match output_mode.trim().to_ascii_lowercase().as_str() {
        "csv" => Some(SyncOutputArg::Csv),
        "db" => Some(SyncOutputArg::Db),
        other => bail!("unsupported output '{other}', expected 'db' or 'csv'"),
    };

    let placement = match args.get("mtgsig_placement").and_then(|v| v.as_str()) {
        Some("query") => MtgsigPlacementArg::Query,
        _ => MtgsigPlacementArg::Header,
    };

    let sync_args = SyncArgs {
        mtgsig: args
            .get("mtgsig")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        dataset: None,
        datasets,
        channel: args
            .get("channel")
            .and_then(|v| v.as_str())
            .map(str::to_string),
        manifest: None,
        vars: vars_map.iter().map(|(k, v)| format!("{k}={v}")).collect(),
        list_path: None,
        url: None,
        input: None,
        format: InputFormatArg::Auto,
        method: HttpMethod::Get,
        headers: Vec::new(),
        h5guard_js: resolved_h5,
        signer_url: resolved_signer,
        mtgsig_placement: placement,
        data: None,
        data_file: None,
        retries: 1,
        allow_expired: args
            .get("allow_expired")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        no_auto_create: false,
        table: None,
        save_file: None,
        download_only: args
            .get("download_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        output,
        csv_dir: state.args.download_dir.clone(),
        first_page: args
            .get("first_page")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        max_pages: args
            .get("max_pages")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32),
        page_size: args
            .get("page_size")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32),
        confirm: args
            .get("confirm")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        write_interval_ms: args
            .get("write_interval_ms")
            .and_then(|v| v.as_u64())
            .unwrap_or(2500),
        target,
    };

    let (code, mut val) = run_manifest_for_api(
        profile,
        session_path,
        &sync_args,
        &raw_manifest,
        &manifest_dir,
        &source_label,
        single_filter,
    )
    .await?;

    val["exit_code"] = json!(code);
    if code == 2 {
        val["action_required"] = json!(
            "Session expired or rejected by Meituan. Ask the user to run 'agent-meituan login --platform <kaidianbao|waimai>' manually."
        );
    }
    let is_error = code != 0 || !val.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
    Ok((val, is_error))
}

async fn tool_sync_store_batch(state: &McpState, args: &Value) -> Result<(Value, bool)> {
    let req_profile = args.get("profile").and_then(|v| v.as_str());
    let profile = resolve_tool_profile(state, req_profile)?;
    let session_path = resolve_tool_session_path(state, &profile, req_profile)?;

    let channel = args
        .get("channel")
        .and_then(|v| v.as_str())
        .unwrap_or("kaidianbao")
        .trim()
        .to_ascii_lowercase();
    if channel != "kaidianbao" && channel != "waimai" {
        bail!("unsupported channel '{channel}', expected 'kaidianbao' or 'waimai'");
    }
    let store_dataset = if channel == "waimai" {
        "waimai_store"
    } else {
        "store"
    };

    let output_mode = args.get("output").and_then(|v| v.as_str()).unwrap_or("csv");

    let mut base_vars = BTreeMap::new();
    if let Some(obj) = args.get("vars").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            let s = v
                .as_str()
                .map(str::to_string)
                .unwrap_or_else(|| v.to_string());
            base_vars.insert(k.clone(), s);
        }
    }

    // 1. Fetch store list first.
    let (store_res, store_err) = run_single_dataset_sync(
        state,
        &profile,
        &session_path,
        store_dataset,
        &base_vars,
        output_mode,
        args,
    )
    .await?;
    if store_err {
        return Ok((
            json!({
                "ok": false,
                "stage": "fetch_store_list",
                "store_dataset": store_dataset,
                "detail": store_res,
            }),
            true,
        ));
    }

    // 2. Determine which poi_id values to iterate.
    let mut poi_list: Vec<(String, String)> =
        if let Some(arr) = args.get("poi_ids").and_then(|v| v.as_array()) {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
                .map(|id| (id.to_string(), String::new()))
                .collect()
        } else {
            extract_store_list(state, &profile, store_dataset, output_mode, &store_res).await?
        };

    if let Some(cap) = args.get("max_stores").and_then(|v| v.as_u64()) {
        poi_list.truncate(cap as usize);
    }

    let per_store_datasets: Vec<String> = match args.get("datasets").and_then(|v| v.as_array()) {
        Some(arr) if !arr.is_empty() => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::trim).filter(|s| !s.is_empty()))
            .map(str::to_string)
            .collect(),
        _ => {
            if channel == "waimai" {
                vec!["waimai_feedback".to_string()]
            } else {
                vec!["store_detail".to_string(), "store_status".to_string()]
            }
        }
    };

    let first_page_default = args
        .get("first_page")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);
    let mut per_call_args = args.clone();
    if let Some(obj) = per_call_args.as_object_mut() {
        obj.entry("first_page".to_string())
            .or_insert_with(|| json!(first_page_default));
    }

    let mut store_outcomes = Vec::with_capacity(poi_list.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut session_expired = false;

    // Resume support: remember which (poi, dataset) pairs already finished so an
    // interrupted batch can continue instead of restarting from store #1.
    let state_dir = state.args.download_dir.join(".batch_state");
    let state_key: String = format!(
        "{}_{}_{}",
        profile,
        channel,
        per_store_datasets.join("-").replace(['/', '\\', ':'], "_")
    );
    let state_file = state_dir.join(format!("{state_key}.json"));
    if args.get("reset").and_then(|v| v.as_bool()).unwrap_or(false) {
        let _ = fs::remove_file(&state_file);
    }
    let mut done: std::collections::BTreeSet<String> = fs::read_to_string(&state_file)
        .ok()
        .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
        .map(|list| list.into_iter().collect())
        .unwrap_or_default();
    if !done.is_empty() {
        eprintln!(
            "note: 断点续传 — 已完成 {} 个 (门店,数据集) 组合，跳过；加 reset=true 可重跑全部",
            done.len()
        );
    }
    let resume = args.get("resume").and_then(|v| v.as_bool()).unwrap_or(true);

    for (poi_id, store_name) in &poi_list {
        let mut store_vars = base_vars.clone();
        store_vars.insert("shop_id".to_string(), poi_id.clone());
        store_vars.insert("poi_id".to_string(), poi_id.clone());

        let mut ds_results = Vec::with_capacity(per_store_datasets.len());
        for ds in &per_store_datasets {
            let pair_key = format!("{poi_id}|{ds}");
            if resume && done.contains(&pair_key) {
                ds_results.push(json!({
                    "dataset": ds,
                    "ok": true,
                    "skipped": true,
                    "reason": "resume: 之前已完成",
                }));
                continue;
            }
            match run_single_dataset_sync(
                state,
                &profile,
                &session_path,
                ds,
                &store_vars,
                output_mode,
                &per_call_args,
            )
            .await
            {
                Ok((val, is_err)) => {
                    if is_err {
                        failed += 1;
                    } else {
                        succeeded += 1;
                        done.insert(pair_key.clone());
                        let _ = fs::create_dir_all(&state_dir);
                        let list: Vec<String> = done.iter().cloned().collect();
                        let _ = fs::write(
                            &state_file,
                            serde_json::to_string_pretty(&list).unwrap_or_default(),
                        );
                    }
                    let code = val.get("exit_code").and_then(|v| v.as_u64()).unwrap_or(0);
                    ds_results.push(json!({
                        "dataset": ds,
                        "ok": !is_err,
                        "result": val,
                    }));
                    if code == 2 {
                        session_expired = true;
                        break;
                    }
                }
                Err(err) => {
                    failed += 1;
                    ds_results.push(json!({
                        "dataset": ds,
                        "ok": false,
                        "error": format!("{err:#}"),
                    }));
                }
            }
        }

        store_outcomes.push(json!({
            "poi_id": poi_id,
            "store_name": store_name,
            "datasets": ds_results,
        }));
        if session_expired {
            break;
        }
    }

    Ok((
        json!({
            "ok": !session_expired && failed == 0,
            "profile": profile,
            "channel": channel,
            "store_dataset": store_dataset,
            "output": output_mode,
            "stores_found": poi_list.len(),
            "stores_processed": store_outcomes.len(),
            "datasets_per_store": per_store_datasets,
            "succeeded": succeeded,
            "failed": failed,
            "session_expired": session_expired,
            "store_list_sync": store_res,
            "details": store_outcomes,
        }),
        session_expired || failed > 0,
    ))
}

async fn extract_store_list(
    state: &McpState,
    profile: &str,
    store_dataset: &str,
    output_mode: &str,
    store_res: &Value,
) -> Result<Vec<(String, String)>> {
    if output_mode.eq_ignore_ascii_case("csv") {
        let csv_path = store_res
            .get("results")
            .and_then(|v| v.as_array())
            .and_then(|arr| arr.first())
            .and_then(|item| item.get("file"))
            .and_then(|v| v.as_str())
            .context("store sync CSV output did not return a file path")?;
        let raw = fs::read_to_string(csv_path)
            .with_context(|| format!("failed to read generated CSV '{csv_path}'"))?;
        return parse_poi_ids_from_csv(&raw);
    }

    let cfg = build_storage_config(profile, &state.args.target, None, true)?;
    let engine = StorageEngine::connect(&cfg).await?;
    let (table, id_col) = if store_dataset == "waimai_store" {
        ("waimai_store_reports", "store_external_id")
    } else {
        ("stores", "poi_id")
    };
    let sql = format!(
        "SELECT {id_col} AS poi_id, store_name FROM {table} ORDER BY synced_at DESC LIMIT 500"
    );
    let rows = execute_readonly_query(&engine, &cfg, store_dataset, Some(&sql), 500).await?;
    Ok(collect_poi_ids(rows.iter()))
}

fn parse_poi_ids_from_csv(raw: &str) -> Result<Vec<(String, String)>> {
    let values = parse_csv_to_json_array(raw)?;
    Ok(collect_poi_ids(values.iter().filter_map(|v| v.as_object())))
}

fn collect_poi_ids<'a>(
    rows: impl Iterator<Item = &'a Map<String, Value>>,
) -> Vec<(String, String)> {
    let mut seen = HashMap::new();
    let mut out = Vec::new();
    for row in rows {
        let Some(poi_id) = row
            .get("poi_id")
            .or_else(|| row.get("store_external_id"))
            .and_then(|v| v.as_str())
        else {
            continue;
        };
        let trimmed = poi_id.trim();
        if trimmed.is_empty() || trimmed == "-1" || seen.contains_key(trimmed) {
            continue;
        }
        let name = row
            .get("store_name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        seen.insert(trimmed.to_string(), ());
        out.push((trimmed.to_string(), name));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_poi_ids_from_csv_and_deduplicates() {
        let csv = "poi_id,store_name,city_name\n-1,全部,\n1001,门店A,上海\n1002,门店B,北京\n1001,门店A,上海\n";
        let list = parse_poi_ids_from_csv(csv).unwrap();
        assert_eq!(
            list,
            vec![
                ("1001".to_string(), "门店A".to_string()),
                ("1002".to_string(), "门店B".to_string()),
            ]
        );

        let waimai_csv = "business_date,store_external_id,store_name\n2026-12-08,2001,外卖店1\n2026-12-08,2001,外卖店1\n";
        let wm_list = parse_poi_ids_from_csv(waimai_csv).unwrap();
        assert_eq!(wm_list, vec![("2001".to_string(), "外卖店1".to_string())]);
    }

    #[test]
    fn tool_definitions_cover_core_workflows() {
        let defs = tool_definitions();
        let arr = defs.as_array().unwrap();
        let names: Vec<&str> = arr.iter().filter_map(|t| t["name"].as_str()).collect();
        for expected in [
            "auth_list",
            "auth_check",
            "schema_list",
            "schema_help",
            "sync_dataset",
            "sync_store_batch",
            "data_files",
            "data_summary",
            "data_query",
            "data_report",
            "db_status",
            "db_query",
        ] {
            assert!(names.contains(&expected), "missing MCP tool {expected}");
        }
    }
}
