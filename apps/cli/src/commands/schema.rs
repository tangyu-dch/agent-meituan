use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use meituan_session::{load_session, now_epoch_secs};
use meituan_storage::{
    DynamicSchemaDef, SqlDialect, StorageBackendKind, TemplateContext, builtin_resources_dir,
    dynamic_schema_statement_for_backend, load_builtin_manifest_value,
};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::cli::{
    SchemaArgs, SchemaCommands, SchemaHelpArgs, SchemaListArgs, SchemaShowArgs, SchemaValidateArgs,
    StorageBackendArg,
};

struct MergedConfig {
    resources_dir: Option<PathBuf>,
    vars: BTreeMap<String, String>,
    schemas: BTreeMap<String, DynamicSchemaDef>,
    targets: Vec<Value>,
}

#[derive(Debug, Serialize)]
struct PlaceholderReport {
    required_vars: Vec<String>,
    optional_vars: Vec<String>,
    cookie_vars: Vec<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct SchemaSummaryItem {
    dataset: String,
    channel: Option<String>,
    channel_label: Option<String>,
    description: Option<String>,
    fetch_mode: String,
    method: String,
    table: Option<String>,
    columns_count: usize,
    mtgsig_placement: Option<String>,
    download_only: bool,
    required_vars: Vec<String>,
}

pub fn run(profile: &str, session_path: &Path, args: &SchemaArgs, as_json: bool) -> Result<u8> {
    match &args.command {
        SchemaCommands::List(list_args) => run_list(list_args, as_json).map(|()| 0),
        SchemaCommands::Show(show_args) => {
            run_show(profile, session_path, show_args, as_json).map(|()| 0)
        }
        SchemaCommands::Help(help_args) => run_help(help_args, as_json).map(|()| 0),
        SchemaCommands::Validate(val_args) => run_validate(val_args, as_json),
    }
}

/// Handles `agent-meituan sync <DATASET> --help/-h` or `agent-meituan help sync <DATASET>`
/// when `<DATASET>` resolves to a known resource JSON or manifest target.
pub fn try_handle_sync_dataset_help(
    raw_args: &[std::ffi::OsString],
    as_json: bool,
) -> Result<bool> {
    let mut saw_help = false;
    let mut manifest: Option<PathBuf> = None;
    let mut backend: Option<StorageBackendArg> = None;
    let mut positionals: Vec<String> = Vec::new();

    let mut i = 1usize;
    while i < raw_args.len() {
        let arg = raw_args[i].to_string_lossy();
        if arg == "--help" || arg == "-h" {
            saw_help = true;
            i += 1;
            continue;
        }
        if arg == "--json"
            || arg == "--first-page"
            || arg == "--download-only"
            || arg == "--allow-expired"
            || arg == "--no-auto-create"
        {
            i += 1;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--manifest=") {
            manifest = Some(PathBuf::from(val));
            i += 1;
            continue;
        }
        if arg == "--manifest" && i + 1 < raw_args.len() {
            manifest = Some(PathBuf::from(&raw_args[i + 1]));
            i += 2;
            continue;
        }
        if let Some(val) = arg.strip_prefix("--backend=") {
            backend = parse_backend_opt(val);
            i += 1;
            continue;
        }
        if arg == "--backend" && i + 1 < raw_args.len() {
            backend = parse_backend_opt(&raw_args[i + 1].to_string_lossy());
            i += 2;
            continue;
        }
        if arg_takes_value(&arg) {
            i += 2;
            continue;
        }
        if arg.starts_with('-') {
            i += 1;
            continue;
        }
        positionals.push(arg.into_owned());
        i += 1;
    }

    let dataset_opt =
        if saw_help && positionals.len() == 2 && positionals[0].eq_ignore_ascii_case("sync") {
            Some(positionals[1].as_str())
        } else if positionals.len() == 3
            && positionals[0].eq_ignore_ascii_case("help")
            && positionals[1].eq_ignore_ascii_case("sync")
        {
            Some(positionals[2].as_str())
        } else {
            None
        };

    let Some(dataset) = dataset_opt else {
        return Ok(false);
    };

    let cfg = load_merged_config(manifest.as_deref())?;
    let exists = find_target_by_name(&cfg.targets, dataset).is_some()
        || cfg
            .schemas
            .keys()
            .any(|k| k.eq_ignore_ascii_case(dataset.trim()));
    if !exists {
        return Ok(false);
    }

    print_dataset_help(&cfg, dataset, backend, as_json)?;
    Ok(true)
}

fn parse_backend_opt(raw: &str) -> Option<StorageBackendArg> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sqlite" | "sqlite3" => Some(StorageBackendArg::Sqlite),
        "postgres" | "postgresql" | "pg" => Some(StorageBackendArg::Postgres),
        "mysql" => Some(StorageBackendArg::Mysql),
        "clickhouse" | "ch" => Some(StorageBackendArg::Clickhouse),
        "mongodb" | "mongo" => Some(StorageBackendArg::Mongodb),
        _ => None,
    }
}

fn arg_takes_value(arg: &str) -> bool {
    matches!(
        arg,
        "-p" | "--profile"
            | "--session-file"
            | "--notify-webhook"
            | "--notify-channel"
            | "--notify-secret"
            | "--notify-on"
            | "--notify-at"
            | "--datasets"
            | "--channel"
            | "--var"
            | "--list-path"
            | "--url"
            | "--input"
            | "--format"
            | "-X"
            | "--method"
            | "-H"
            | "--header"
            | "--h5guard-js"
            | "--signer-url"
            | "--mtgsig-placement"
            | "-d"
            | "--data"
            | "--data-file"
            | "--retries"
            | "--table"
            | "--save-file"
            | "--output"
            | "--csv-dir"
            | "--max-pages"
            | "--page-size"
            | "--db-mode"
            | "--dsn"
            | "--database"
            | "--table-prefix"
            | "--table-map"
    )
}

fn normalize_channel(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "kaidianbao" | "kdb" | "merchant" | "meishi" | "经营宝" => "kaidianbao".to_string(),
        "waimai" | "wm" | "operator" | "外卖" => "waimai".to_string(),
        other => other.to_string(),
    }
}

fn load_merged_config(manifest_override: Option<&Path>) -> Result<MergedConfig> {
    let resources_dir = builtin_resources_dir();
    let mut root = load_builtin_manifest_value()?;

    if let Some(path) = manifest_override {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read manifest '{}'", path.display()))?;
        let user_val: Value = serde_json::from_str(&raw)
            .with_context(|| format!("invalid manifest JSON '{}'", path.display()))?;
        merge_manifest_values(&mut root, user_val);
    }

    let vars: BTreeMap<String, String> = root
        .get("vars")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let schemas: BTreeMap<String, DynamicSchemaDef> = root
        .get("schemas")
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let targets: Vec<Value> = root
        .get("targets")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();

    Ok(MergedConfig {
        resources_dir,
        vars,
        schemas,
        targets,
    })
}

fn merge_manifest_values(base: &mut Value, overlay: Value) {
    match overlay {
        Value::Array(arr) => {
            if let Some(targets) = base.get_mut("targets").and_then(|v| v.as_array_mut()) {
                targets.extend(arr);
            }
        }
        Value::Object(mut obj) => {
            if let Some(Value::Object(vars)) = obj.remove("vars")
                && let Some(base_vars) = base.get_mut("vars").and_then(|v| v.as_object_mut())
            {
                for (k, v) in vars {
                    base_vars.insert(k, v);
                }
            }
            if let Some(Value::Object(schemas)) = obj.remove("schemas")
                && let Some(base_schemas) = base.get_mut("schemas").and_then(|v| v.as_object_mut())
            {
                for (k, v) in schemas {
                    base_schemas.insert(k, v);
                }
            }
            if let Some(Value::Array(targets)) = obj.remove("targets")
                && let Some(base_targets) = base.get_mut("targets").and_then(|v| v.as_array_mut())
            {
                base_targets.extend(targets);
            }
        }
        _ => {}
    }
}

fn find_target_by_name<'a>(targets: &'a [Value], dataset: &str) -> Option<&'a Value> {
    let want = dataset.trim().to_ascii_lowercase();
    targets.iter().rev().find(|t| {
        t.get("dataset")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.to_ascii_lowercase() == want)
            || t.get("schema")
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.to_ascii_lowercase() == want)
    })
}

fn target_dataset_key(target: &Value) -> String {
    target
        .get("dataset")
        .and_then(|v| v.as_str())
        .or_else(|| target.get("schema").and_then(|v| v.as_str()))
        .unwrap_or("unknown")
        .to_string()
}

fn infer_fetch_mode(target: &Value) -> String {
    if let Some(m) = target.get("fetch_mode").and_then(|v| v.as_str()) {
        return m.to_string();
    }
    if target.get("export").is_some_and(|v| !v.is_null()) {
        return "export".to_string();
    }
    if target.get("save_to").is_some_and(|v| !v.is_null())
        || target
            .get("download_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false)
    {
        return "download".to_string();
    }
    "api".to_string()
}

fn infer_method(target: &Value, mode: &str) -> String {
    if mode == "export" {
        return target
            .get("export")
            .and_then(|e| e.get("trigger_method"))
            .and_then(|v| v.as_str())
            .unwrap_or("POST")
            .to_ascii_uppercase();
    }
    target
        .get("method")
        .and_then(|v| v.as_str())
        .unwrap_or("GET")
        .to_ascii_uppercase()
}

pub(crate) fn collect_schema_summaries(
    manifest: Option<&Path>,
    channel: Option<&str>,
) -> Result<(Option<PathBuf>, Vec<SchemaSummaryItem>)> {
    let cfg = load_merged_config(manifest)?;
    let channel_filter = channel.map(normalize_channel);

    let mut seen = BTreeSet::new();
    let mut items = Vec::new();

    for target in cfg.targets.iter().rev() {
        let key = target_dataset_key(target);
        if !seen.insert(key.clone()) {
            continue;
        }
        let ch = target
            .get("channel")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        let ch_label = target
            .get("channel_label")
            .and_then(|v| v.as_str())
            .map(str::to_string);
        if let Some(expected) = channel_filter.as_deref() {
            let matches_ch = ch
                .as_deref()
                .is_some_and(|c| normalize_channel(c) == expected)
                || ch_label
                    .as_deref()
                    .is_some_and(|c| normalize_channel(c) == expected);
            if !matches_ch {
                continue;
            }
        }

        let schema_opt = cfg.schemas.get(&key);
        let description = schema_opt.and_then(|s| s.description.clone()).or_else(|| {
            target
                .get("description")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });
        let mode = infer_fetch_mode(target);
        let method = infer_method(target, &mode);
        let placeholders = collect_placeholders_from_value(target, &cfg.vars);

        items.push(SchemaSummaryItem {
            dataset: key,
            channel: ch,
            channel_label: ch_label,
            description,
            fetch_mode: mode,
            method,
            table: schema_opt.and_then(|s| s.table.clone()),
            columns_count: schema_opt.map_or(0, |s| s.columns.len()),
            mtgsig_placement: target
                .get("mtgsig_placement")
                .and_then(|v| v.as_str())
                .map(str::to_string),
            download_only: target
                .get("download_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(false),
            required_vars: placeholders.required_vars,
        });
    }

    items.sort_by(|a, b| a.channel.cmp(&b.channel).then(a.dataset.cmp(&b.dataset)));
    Ok((cfg.resources_dir, items))
}

pub(crate) fn list_schemas_value(manifest: Option<&Path>, channel: Option<&str>) -> Result<Value> {
    let (resources_dir, items) = collect_schema_summaries(manifest, channel)?;
    Ok(serde_json::json!({
        "resources_dir": resources_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(embedded)".to_string()),
        "count": items.len(),
        "items": items,
    }))
}

fn run_list(args: &SchemaListArgs, as_json: bool) -> Result<()> {
    let (resources_dir, items) =
        collect_schema_summaries(args.manifest.as_deref(), args.channel.as_deref())?;

    if as_json {
        let out = serde_json::json!({
            "resources_dir": resources_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(embedded)".to_string()),
            "count": items.len(),
            "items": items,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!(
        "Resources dir: {}",
        resources_dir
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "(embedded)".to_string())
    );
    println!("Available scraping types ({}):\n", items.len());
    println!(
        "{:<22} {:<8} {:<11} {:<12} {:<24} DESCRIPTION",
        "DATASET", "CHANNEL", "MODE", "SIGN", "TABLE (COLS)"
    );
    println!("{}", "-".repeat(110));
    for item in items {
        let ch = item
            .channel_label
            .as_deref()
            .or(item.channel.as_deref())
            .unwrap_or("自定义");
        let mode = format!(
            "{}({})",
            item.fetch_mode,
            if item.download_only {
                "bin"
            } else {
                &item.method
            }
        );
        let sign = item
            .mtgsig_placement
            .as_deref()
            .map(|s| format!("mtgsig:{s}"))
            .unwrap_or_else(|| "-".to_string());
        let tbl = match &item.table {
            Some(t) => format!("{t} ({})", item.columns_count),
            None => "-".to_string(),
        };
        let desc = item.description.as_deref().unwrap_or("");
        println!(
            "{:<22} {:<8} {:<11} {:<12} {:<24} {}",
            item.dataset, ch, mode, sign, tbl, desc
        );
    }
    println!(
        "\nUse 'agent-meituan schema show <DATASET>' (or add --json / --render / --backend postgres) for details."
    );
    Ok(())
}

fn run_show(
    profile: &str,
    session_path: &Path,
    args: &SchemaShowArgs,
    as_json: bool,
) -> Result<()> {
    let cfg = load_merged_config(args.manifest.as_deref())?;
    let key = args.dataset.trim();

    let target = find_target_by_name(&cfg.targets, key);
    let schema = cfg
        .schemas
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(k, v)| (k.clone(), v.clone()));

    if target.is_none() && schema.is_none() {
        bail!(
            "scraping type '{key}' not found; run 'agent-meituan schema list' to see available types"
        );
    }

    let canonical_key = schema
        .as_ref()
        .map(|(k, _)| k.clone())
        .or_else(|| target.map(target_dataset_key))
        .unwrap_or_else(|| key.to_string());

    let source_file = cfg
        .resources_dir
        .as_ref()
        .map(|d| d.join(format!("{canonical_key}.json")))
        .filter(|p| p.is_file())
        .map(|p| p.display().to_string());

    let channel = target
        .and_then(|t| t.get("channel"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let channel_label = target
        .and_then(|t| t.get("channel_label"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let description = schema
        .as_ref()
        .and_then(|(_, s)| s.description.clone())
        .or_else(|| {
            target
                .and_then(|t| t.get("description"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });

    let placeholders = target
        .map(|t| collect_placeholders_from_value(t, &cfg.vars))
        .unwrap_or(PlaceholderReport {
            required_vars: Vec::new(),
            optional_vars: Vec::new(),
            cookie_vars: Vec::new(),
        });

    let ddl = if let (Some(backend_arg), Some((skey, sdef))) = (args.backend, &schema) {
        let backend: StorageBackendKind = backend_arg.into();
        Some(dynamic_schema_statement_for_backend(backend, skey, sdef)?)
    } else {
        None
    };

    let rendered = if args.render {
        target
            .map(|t| render_target_preview(profile, session_path, t, &cfg.vars, &args.vars))
            .transpose()?
    } else {
        None
    };

    if as_json || args.raw {
        let mut out = serde_json::json!({
            "dataset": canonical_key,
            "channel": channel,
            "channel_label": channel_label,
            "description": description,
            "source_file": source_file.unwrap_or_else(|| "(embedded)".to_string()),
            "placeholders": placeholders,
            "target": target,
            "schema": schema.as_ref().map(|(_, s)| s),
        });
        if let Some(r) = rendered {
            out["rendered"] = r;
        }
        if let Some(d) = ddl {
            out["ddl"] = Value::String(d);
        }
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    let ch_display = match (channel_label.as_deref(), channel.as_deref()) {
        (Some(l), Some(c)) => format!("{l} ({c})"),
        (Some(l), None) => l.to_string(),
        (None, Some(c)) => c.to_string(),
        (None, None) => "自定义".to_string(),
    };
    println!("=== {} [{}] ===", canonical_key, ch_display);
    if let Some(desc) = &description {
        println!("Description  : {desc}");
    }
    println!(
        "Source file  : {}",
        source_file.as_deref().unwrap_or("(embedded)")
    );

    if let Some(t) = target {
        let mode = infer_fetch_mode(t);
        let method = infer_method(t, &mode);
        let download_only = t
            .get("download_only")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        println!(
            "Fetch mode   : {mode} ({method}{})",
            if download_only { ", download_only" } else { "" }
        );
        if let Some(mtgsig) = t.get("mtgsig_placement").and_then(|v| v.as_str()) {
            println!("Signature    : mtgsig in {mtgsig}");
        } else {
            println!("Signature    : none");
        }
        if let Some(url) = t.get("url").and_then(|v| v.as_str()) {
            println!("URL          : {url}");
        }
        if let Some(headers) = t.get("headers").and_then(|v| v.as_array())
            && !headers.is_empty()
        {
            println!("Headers      :");
            for h in headers {
                if let Some(hs) = h.as_str() {
                    println!("  - {hs}");
                }
            }
        }
        if let Some(data) = t.get("data").and_then(|v| v.as_str()) {
            println!("Body         : {data}");
        }
        if let Some(lp) = t.get("list_path").and_then(|v| v.as_str()) {
            println!("List path    : {lp}");
        }
        if let Some(save_to) = t.get("save_to").and_then(|v| v.as_str()) {
            println!("Save to      : {save_to}");
        }
        if let Some(pag) = t.get("pagination").filter(|v| !v.is_null()) {
            println!("Pagination   : {}", serde_json::to_string(pag)?);
        }
        if let Some(exp) = t.get("export").filter(|v| !v.is_null()) {
            println!("Export       : {}", serde_json::to_string_pretty(exp)?);
        }
        if !placeholders.required_vars.is_empty() {
            println!("Required vars: {}", placeholders.required_vars.join(", "));
        }
        if !placeholders.cookie_vars.is_empty() {
            println!("Cookie vars  : {}", placeholders.cookie_vars.join(", "));
        }
        if !placeholders.optional_vars.is_empty() {
            println!("Optional vars: {}", placeholders.optional_vars.join(", "));
        }
    }

    if let Some((_, s)) = &schema {
        println!("\n--- Parsing Schema ---");
        println!(
            "Table        : {}",
            s.table.as_deref().unwrap_or(&canonical_key)
        );
        println!(
            "Key fields   : {}",
            if s.key_fields.is_empty() {
                "(auto)".to_string()
            } else {
                s.key_fields.join(", ")
            }
        );
        println!("Columns ({}):", s.columns.len());
        println!(
            "  {:<26} {:<7} {:<8} {:<28} SOURCES",
            "COLUMN", "TYPE", "NULLABLE", "DESCRIPTION"
        );
        println!("  {}", "-".repeat(100));
        for col in &s.columns {
            let mut srcs = Vec::new();
            if let Some(src) = &col.source {
                srcs.push(src.clone());
            }
            srcs.extend(col.sources.iter().cloned());
            println!(
                "  {:<26} {:<7} {:<8} {:<28} {}",
                col.name,
                format!("{:?}", col.col_type).to_ascii_lowercase(),
                if col.nullable { "yes" } else { "NO" },
                col.description.as_deref().unwrap_or("-"),
                srcs.join(" | ")
            );
        }
    }

    if let Some(r) = rendered {
        println!("\n--- Rendered Preview (profile='{profile}') ---");
        println!("{}", serde_json::to_string_pretty(&r)?);
    }

    if let Some(d) = ddl {
        println!("\n--- DDL Preview ---");
        println!("{d}");
    }

    Ok(())
}

fn run_validate(args: &SchemaValidateArgs, as_json: bool) -> Result<u8> {
    let cfg = load_merged_config(args.manifest.as_deref())?;
    let mut errors = Vec::new();
    let mut validated = 0usize;

    let mut seen = BTreeSet::new();
    for target in &cfg.targets {
        let key = target_dataset_key(target);
        seen.insert(key.clone());

        let has_ch = target
            .get("channel")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        if !has_ch {
            errors.push(format!("target '{key}': missing 'channel'"));
        }

        if let Some(schema) = cfg.schemas.get(&key) {
            match schema.validate(&key) {
                Ok(table) => {
                    for dialect in [
                        SqlDialect::Sqlite,
                        SqlDialect::Postgres,
                        SqlDialect::Mysql,
                        SqlDialect::Clickhouse,
                    ] {
                        if let Err(err) = schema.ddl_statements_for(dialect, &table) {
                            errors.push(format!("schema '{key}' DDL error: {err:#}"));
                        }
                    }
                    if schema
                        .description
                        .as_deref()
                        .map(str::trim)
                        .is_none_or(str::is_empty)
                    {
                        errors.push(format!("schema '{key}': missing root/table 'description'"));
                    }
                    for col in &schema.columns {
                        if col
                            .description
                            .as_deref()
                            .map(str::trim)
                            .is_none_or(str::is_empty)
                        {
                            errors.push(format!(
                                "schema '{key}' column '{}': missing 'description'",
                                col.name
                            ));
                        }
                    }
                }
                Err(err) => errors.push(format!("schema '{key}': {err:#}")),
            }
        } else {
            errors.push(format!("target '{key}': missing parsing 'schema' block"));
        }

        let ctx = TemplateContext::new("validate");
        check_target_placeholder_syntax(&key, target, &mut errors, &ctx);
        validated += 1;
    }

    let ok = errors.is_empty();
    if as_json {
        let out = serde_json::json!({
            "ok": ok,
            "resources_dir": cfg
                .resources_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(embedded)".to_string()),
            "checked_targets": validated,
            "errors": errors,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else if ok {
        println!(
            "Validated {validated} scraping configs cleanly (resources={}).",
            cfg.resources_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "(embedded)".to_string())
        );
    } else {
        println!("Validation failed with {} error(s):", errors.len());
        for err in &errors {
            println!("  - {err}");
        }
    }

    Ok(if ok { 0 } else { 1 })
}

fn check_target_placeholder_syntax(
    key: &str,
    val: &Value,
    errors: &mut Vec<String>,
    _ctx: &TemplateContext,
) {
    match val {
        Value::String(s) => {
            if let Err(msg) = validate_brace_balance(s) {
                errors.push(format!("target '{key}': {msg} in '{s}'"));
            }
        }
        Value::Array(arr) => {
            for item in arr {
                check_target_placeholder_syntax(key, item, errors, _ctx);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                check_target_placeholder_syntax(key, v, errors, _ctx);
            }
        }
        _ => {}
    }
}

fn validate_brace_balance(input: &str) -> Result<(), &'static str> {
    let mut rest = input;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let mut depth = 1usize;
        let bytes = after.as_bytes();
        let mut i = 0;
        let mut matched = None;
        while i + 1 < bytes.len() {
            if bytes[i] == b'{' && bytes[i + 1] == b'{' {
                depth += 1;
                i += 2;
                continue;
            }
            if bytes[i] == b'}' && bytes[i + 1] == b'}' {
                depth -= 1;
                if depth == 0 {
                    matched = Some(i);
                    break;
                }
                i += 2;
                continue;
            }
            i += 1;
        }
        let end = matched.ok_or("unclosed template placeholder '{{'")?;
        rest = &after[end + 2..];
    }
    Ok(())
}

fn is_builtin_placeholder(name: &str) -> bool {
    matches!(
        name,
        "now_ms"
            | "now_ts"
            | "now_iso"
            | "today"
            | "yesterday"
            | "month_start"
            | "today_compact"
            | "yesterday_compact"
            | "today_start_ms"
            | "today_end_ms"
            | "today_end_ts"
            | "trace_id"
            | "page"
            | "page_size"
            | "offset"
            | "cursor"
            | "task_id"
            | "expected_filename"
            | "filename"
            | "row_index"
            | "profile"
    ) || name.starts_with("days_ago:")
        || name.starts_with("days_ago_compact:")
        || name.starts_with("days_ago_ms:")
        || name.starts_with("days_ago_ts:")
        || name.starts_with("env:")
}

fn scan_placeholders_str(
    input: &str,
    default_vars: &BTreeMap<String, String>,
    required: &mut BTreeSet<String>,
    optional: &mut BTreeSet<String>,
    cookies: &mut BTreeSet<String>,
) {
    let mut rest = input;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let mut depth = 1usize;
        let bytes = after.as_bytes();
        let mut i = 0;
        let mut matched = None;
        while i + 1 < bytes.len() {
            if bytes[i] == b'{' && bytes[i + 1] == b'{' {
                depth += 1;
                i += 2;
                continue;
            }
            if bytes[i] == b'}' && bytes[i + 1] == b'}' {
                depth -= 1;
                if depth == 0 {
                    matched = Some(i);
                    break;
                }
                i += 2;
                continue;
            }
            i += 1;
        }
        let Some(end) = matched else {
            break;
        };
        let expr = after[..end].trim();
        let (name, fallback) = match expr.split_once('|') {
            Some((n, fb)) => (n.trim(), Some(fb)),
            None => (expr, None),
        };
        if let Some(cookie_name) = name.strip_prefix("cookie:") {
            cookies.insert(cookie_name.trim().to_string());
        } else if !is_builtin_placeholder(name) {
            if fallback.is_some() || default_vars.contains_key(name) {
                optional.insert(name.to_string());
            } else {
                required.insert(name.to_string());
            }
        }
        if let Some(fb) = fallback
            && fb.contains("{{")
        {
            scan_placeholders_str(fb, default_vars, required, optional, cookies);
        }
        rest = &after[end + 2..];
    }
}

fn collect_placeholders_from_value(
    val: &Value,
    default_vars: &BTreeMap<String, String>,
) -> PlaceholderReport {
    let mut required = BTreeSet::new();
    let mut optional = BTreeSet::new();
    let mut cookies = BTreeSet::new();

    fn walk(
        v: &Value,
        default_vars: &BTreeMap<String, String>,
        required: &mut BTreeSet<String>,
        optional: &mut BTreeSet<String>,
        cookies: &mut BTreeSet<String>,
    ) {
        match v {
            Value::String(s) => scan_placeholders_str(s, default_vars, required, optional, cookies),
            Value::Array(arr) => {
                for item in arr {
                    walk(item, default_vars, required, optional, cookies);
                }
            }
            Value::Object(map) => {
                for val in map.values() {
                    walk(val, default_vars, required, optional, cookies);
                }
            }
            _ => {}
        }
    }

    walk(
        val,
        default_vars,
        &mut required,
        &mut optional,
        &mut cookies,
    );
    PlaceholderReport {
        required_vars: required.into_iter().collect(),
        optional_vars: optional.into_iter().collect(),
        cookie_vars: cookies.into_iter().collect(),
    }
}

fn render_target_preview(
    profile: &str,
    session_path: &Path,
    target: &Value,
    manifest_vars: &BTreeMap<String, String>,
    cli_vars: &[String],
) -> Result<Value> {
    let mut ctx = TemplateContext::new(profile);
    if let Ok(session) = load_session(session_path) {
        let now = now_epoch_secs();
        for c in &session.cookies {
            if c.expires.is_none_or(|exp| exp > now) && !c.value.is_empty() {
                ctx.set_var(format!("cookie:{}", c.name), &c.value);
            }
        }
    }
    for (k, v) in manifest_vars {
        ctx.set_var(k, v);
    }
    if let Some(t_vars) = target.get("vars").and_then(|v| v.as_object()) {
        for (k, v) in t_vars {
            if let Some(s) = v.as_str() {
                ctx.set_var(k, s);
            }
        }
    }
    ctx.parse_var_entries(cli_vars)?;

    let page_size = target
        .get("pagination")
        .and_then(|p| p.get("page_size"))
        .and_then(|v| v.as_u64())
        .unwrap_or(50) as u32;
    let start_page = target
        .get("pagination")
        .and_then(|p| p.get("start_page"))
        .and_then(|v| v.as_u64())
        .unwrap_or(1) as u32;
    let initial_cursor = target
        .get("pagination")
        .and_then(|p| p.get("initial_cursor"))
        .and_then(|v| v.as_str())
        .unwrap_or("0");
    ctx.set_var("page", start_page.to_string());
    ctx.set_var("page_size", page_size.to_string());
    ctx.set_var("offset", "0");
    ctx.set_var("cursor", initial_cursor);

    fn render_val(v: &Value, ctx: &TemplateContext) -> Value {
        match v {
            Value::String(s) => match ctx.render(s) {
                Ok(rendered) => Value::String(rendered),
                Err(err) => Value::String(format!("<UNRESOLVED: {err:#}>")),
            },
            Value::Array(arr) => Value::Array(arr.iter().map(|i| render_val(i, ctx)).collect()),
            Value::Object(map) => {
                let mut out = Map::new();
                for (k, val) in map {
                    out.insert(k.clone(), render_val(val, ctx));
                }
                Value::Object(out)
            }
            other => other.clone(),
        }
    }

    Ok(render_val(target, &ctx))
}

#[derive(Debug, Serialize)]
struct HelpVarEntry {
    name: String,
    required: bool,
    default: Option<String>,
    description: String,
}

#[derive(Debug, Serialize)]
struct HelpColumnEntry {
    name: String,
    #[serde(rename = "type")]
    col_type: String,
    nullable: bool,
    description: String,
    sources: Vec<String>,
}

#[derive(Debug, Serialize)]
struct DatasetHelpReport {
    dataset: String,
    channel: Option<String>,
    channel_label: Option<String>,
    description: Option<String>,
    source_file: String,
    fetch_mode: String,
    method: String,
    url: Option<String>,
    mtgsig_placement: Option<String>,
    download_only: bool,
    save_to: Option<String>,
    list_path: Option<String>,
    pagination: Option<Value>,
    table: Option<String>,
    key_fields: Vec<String>,
    csv_output_example: String,
    examples: Vec<String>,
    parameters: Vec<HelpVarEntry>,
    cookie_vars: Vec<String>,
    columns: Vec<HelpColumnEntry>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ddl: Option<String>,
}

fn describe_known_var(name: &str) -> &'static str {
    match name {
        "shop_id" => "门店 Shop ID（对应 store 返回的 poi_id）",
        "poi_id" => "门店 POI ID（-1 通常表示全部门店）",
        "poi_ids" => "门店 POI ID JSON 数组（如 [\"-1\"]）",
        "product_id" => "团购/商品项目 ID（对应 project 返回的 product_id）",
        "biz_acct_id" => "商业账号 ID（bizAcctId，默认 0 表示按登录态默认账号）",
        "source" => "门店详情来源口径（默认 dp）",
        "begin_time" => "开始时间戳（秒，默认 7 天前）",
        "end_time" => "结束时间戳（秒，默认当日 23:59:59）",
        "start_time" => "开始时间戳（毫秒或 -1 不限制）",
        "start_time_ms" => "开始时间戳（毫秒，默认当日 00:00:00）",
        "end_time_ms" => "结束时间戳（毫秒，默认当日 23:59:59.999）",
        "begin_date" => "报表开始日期（yyyy-MM-dd 或 yyyyMMdd，默认 7 天前）",
        "end_date" => "报表结束日期（yyyy-MM-dd 或 yyyyMMdd，默认今天）",
        "fields" => "外卖导出报表字段编码逗号串（已内置完整字段列表，可按需裁剪）",
        "external_account_id" => "外卖侧账号 ID（默认自动读取 Cookie: acctId）",
        "token" => "外卖登录态 token（默认自动读取 Cookie: token）",
        "device_uuid" => "设备指纹 UUID（默认自动读取 Cookie: device_uuid）",
        "bsid" => "外卖页面 bsid（默认自动读取 Cookie: bsid）",
        "biz_type" => "业务类型编码",
        "download_task_type" => "收益明细导出任务类型（默认 0）",
        "voucher_status" => "券/订单状态筛选（默认 0）",
        "order_id" => "按订单号过滤（默认空）",
        "filter_type" => "订单销售附加筛选类型（默认 null）",
        "summary_type" => "利润汇总类型（默认 1）",
        "star_type" => "评价星级筛选（默认 全部）",
        "time_type" => "评价时间筛选（默认 全部）",
        "user_type" => "评价用户筛选（默认 全部）",
        "reply_type" => "评价回复状态筛选（默认 全部）",
        "source_type" => "评价来源筛选（默认 全部）",
        "platform" => "平台口径（如 2=美团+点评，0=默认）",
        "msg_platform" => "消息盒子平台参数（默认 1=美团经营宝）",
        "message_group_id" => "消息分组 ID（0=全部消息）",
        "granularity" => "统计时间粒度（默认 DAY）",
        "tab" => "流量分析指标页签（默认 0=门店流量）",
        "cmp_type" => "环比对比方式（默认 POP=前一日）",
        "sub_type" => "特价团分析子类型（默认空）",
        "cycle_type" => "经营报表周期类型（默认 1）",
        "brand_id" => "品牌 ID 过滤（默认 null）",
        "all_poi_selected" => "是否全选门店（默认 true）",
        "date_yoy" => "是否包含同比数据（默认 false）",
        "date_ratio" => "是否包含环比数据（默认 false）",
        "show_channel" => "是否分渠道展示（默认 false）",
        "indicators" => "经营报表自定义指标列表 JSON（默认 []）",
        "poi_choose_info" => "经营报表门店筛选 JSON（默认 {\"allPoi\":true}）",
        "yoda_ready" => "风控 SDK 参数 yodaReady（默认 h5）",
        "csec_version" => "风控 SDK 版本 csecversion（默认 4.3.0）",
        "csec_platform" => "风控 SDK 平台 csecplatform（默认 4）",
        _ if name.ends_with("_url") => "覆盖该接口的完整请求 URL（用于私有代理/Mock 测试）",
        _ if name.ends_with("_poll_url") => "覆盖该导出任务轮询列表 URL",
        _ => "模板变量覆盖（可通过 --var KEY=VALUE 传入）",
    }
}

fn scan_var_defaults_in_value(val: &Value, defaults: &mut BTreeMap<String, Option<String>>) {
    fn walk_str(input: &str, defaults: &mut BTreeMap<String, Option<String>>) {
        let mut rest = input;
        while let Some(start) = rest.find("{{") {
            let after = &rest[start + 2..];
            let mut depth = 1usize;
            let bytes = after.as_bytes();
            let mut i = 0;
            let mut matched = None;
            while i + 1 < bytes.len() {
                if bytes[i] == b'{' && bytes[i + 1] == b'{' {
                    depth += 1;
                    i += 2;
                    continue;
                }
                if bytes[i] == b'}' && bytes[i + 1] == b'}' {
                    depth -= 1;
                    if depth == 0 {
                        matched = Some(i);
                        break;
                    }
                    i += 2;
                    continue;
                }
                i += 1;
            }
            let Some(end) = matched else {
                break;
            };
            let expr = after[..end].trim();
            let (name, fallback) = match expr.split_once('|') {
                Some((n, fb)) => (n.trim(), Some(fb.to_string())),
                None => (expr, None),
            };
            if !name.starts_with("cookie:") && !is_builtin_placeholder(name) {
                let entry = defaults.entry(name.to_string()).or_insert(None);
                if entry.is_none() && fallback.is_some() {
                    *entry = fallback.clone();
                }
            }
            if let Some(fb) = fallback
                && fb.contains("{{")
            {
                walk_str(&fb, defaults);
            }
            rest = &after[end + 2..];
        }
    }

    match val {
        Value::String(s) => walk_str(s, defaults),
        Value::Array(arr) => {
            for item in arr {
                scan_var_defaults_in_value(item, defaults);
            }
        }
        Value::Object(map) => {
            for v in map.values() {
                scan_var_defaults_in_value(v, defaults);
            }
        }
        _ => {}
    }
}

fn build_dataset_help_report(
    cfg: &MergedConfig,
    dataset_arg: &str,
    backend_opt: Option<StorageBackendArg>,
) -> Result<DatasetHelpReport> {
    let key = dataset_arg.trim();
    let target = find_target_by_name(&cfg.targets, key);
    let schema = cfg
        .schemas
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(k, v)| (k.clone(), v.clone()));

    if target.is_none() && schema.is_none() {
        bail!(
            "scraping type '{key}' not found; run 'agent-meituan schema list' to see all available types"
        );
    }

    let canonical_key = schema
        .as_ref()
        .map(|(k, _)| k.clone())
        .or_else(|| target.map(target_dataset_key))
        .unwrap_or_else(|| key.to_string());

    let source_file = cfg
        .resources_dir
        .as_ref()
        .map(|d| d.join(format!("{canonical_key}.json")))
        .filter(|p| p.is_file())
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "(embedded)".to_string());

    let channel = target
        .and_then(|t| t.get("channel"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let channel_label = target
        .and_then(|t| t.get("channel_label"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let description = schema
        .as_ref()
        .and_then(|(_, s)| s.description.clone())
        .or_else(|| {
            target
                .and_then(|t| t.get("description"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });

    let mode = target
        .map(infer_fetch_mode)
        .unwrap_or_else(|| "api".to_string());
    let method = target
        .map(|t| infer_method(t, &mode))
        .unwrap_or_else(|| "GET".to_string());
    let download_only = target
        .and_then(|t| t.get("download_only"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mtgsig_placement = target
        .and_then(|t| t.get("mtgsig_placement"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let url = target.and_then(|t| {
        t.get("url")
            .and_then(|v| v.as_str())
            .or_else(|| {
                t.get("export")
                    .and_then(|e| e.get("trigger_url"))
                    .and_then(|v| v.as_str())
            })
            .map(str::to_string)
    });
    let save_to = target
        .and_then(|t| t.get("save_to"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let list_path = target
        .and_then(|t| t.get("list_path"))
        .and_then(|v| v.as_str())
        .map(str::to_string);
    let pagination = target.and_then(|t| t.get("pagination")).cloned();

    let placeholders = target
        .map(|t| collect_placeholders_from_value(t, &cfg.vars))
        .unwrap_or(PlaceholderReport {
            required_vars: Vec::new(),
            optional_vars: Vec::new(),
            cookie_vars: Vec::new(),
        });
    let mut var_defaults = BTreeMap::new();
    if let Some(t) = target {
        scan_var_defaults_in_value(t, &mut var_defaults);
    }

    let mut parameters = Vec::new();
    for req_v in &placeholders.required_vars {
        parameters.push(HelpVarEntry {
            name: req_v.clone(),
            required: true,
            default: None,
            description: describe_known_var(req_v).to_string(),
        });
    }
    for opt_v in &placeholders.optional_vars {
        let def = var_defaults
            .get(opt_v)
            .and_then(|d| d.clone())
            .or_else(|| cfg.vars.get(opt_v).cloned());
        parameters.push(HelpVarEntry {
            name: opt_v.clone(),
            required: false,
            default: def,
            description: describe_known_var(opt_v).to_string(),
        });
    }

    let req_var_flags: String = placeholders
        .required_vars
        .iter()
        .map(|v| format!(" --var {v}=<VALUE>"))
        .collect();
    let sign_flag = if mtgsig_placement.is_some() {
        " --signer-url http://127.0.0.1:9900"
    } else {
        ""
    };

    let mut examples = vec![format!(
        "agent-meituan sync {canonical_key}{req_var_flags}{sign_flag}"
    )];
    if pagination.is_some() {
        examples.push(format!(
            "agent-meituan sync {canonical_key}{req_var_flags}{sign_flag} --first-page"
        ));
        examples.push(format!(
            "agent-meituan sync {canonical_key}{req_var_flags}{sign_flag} --max-pages 0"
        ));
    }
    if !download_only {
        examples.push(format!(
            "agent-meituan sync {canonical_key}{req_var_flags}{sign_flag} --backend sqlite --dsn ./meituan.db"
        ));
    }
    examples.push(format!(
        "agent-meituan schema show {canonical_key}{req_var_flags} --render"
    ));

    let table = schema.as_ref().and_then(|(_, s)| s.table.clone());
    let key_fields = schema
        .as_ref()
        .map(|(_, s)| s.key_fields.clone())
        .unwrap_or_default();
    let csv_output_example = if download_only {
        save_to
            .clone()
            .unwrap_or_else(|| format!("./downloads/{canonical_key}_<YYYY-MM-DD>"))
    } else {
        let tbl = table.as_deref().unwrap_or(&canonical_key);
        format!("./downloads/{tbl}_<YYYY-MM-DD>.csv")
    };

    let columns = schema
        .as_ref()
        .map(|(_, s)| {
            s.columns
                .iter()
                .map(|c| {
                    let mut srcs = Vec::new();
                    if let Some(src) = &c.source {
                        srcs.push(src.clone());
                    }
                    srcs.extend(c.sources.iter().cloned());
                    HelpColumnEntry {
                        name: c.name.clone(),
                        col_type: format!("{:?}", c.col_type).to_ascii_lowercase(),
                        nullable: c.nullable,
                        description: c.description.clone().unwrap_or_default(),
                        sources: srcs,
                    }
                })
                .collect()
        })
        .unwrap_or_default();

    let ddl = if let (Some(b), Some((skey, sdef))) = (backend_opt, &schema) {
        Some(dynamic_schema_statement_for_backend(b.into(), skey, sdef)?)
    } else {
        None
    };

    Ok(DatasetHelpReport {
        dataset: canonical_key,
        channel,
        channel_label,
        description,
        source_file,
        fetch_mode: mode,
        method,
        url,
        mtgsig_placement,
        download_only,
        save_to,
        list_path,
        pagination,
        table,
        key_fields,
        csv_output_example,
        examples,
        parameters,
        cookie_vars: placeholders.cookie_vars,
        columns,
        ddl,
    })
}

fn collect_help_reports(
    cfg: &MergedConfig,
    channel: Option<&str>,
    backend: Option<StorageBackendArg>,
) -> Result<Vec<DatasetHelpReport>> {
    let ch_filter = channel.map(normalize_channel);
    let mut keys = Vec::new();
    let mut seen = BTreeSet::new();
    for target in cfg.targets.iter().rev() {
        let key = target_dataset_key(target);
        if !seen.insert(key.clone()) {
            continue;
        }
        if let Some(expected) = ch_filter.as_deref() {
            let ch = target.get("channel").and_then(|v| v.as_str());
            let label = target.get("channel_label").and_then(|v| v.as_str());
            let matched = ch.is_some_and(|c| normalize_channel(c) == expected)
                || label.is_some_and(|l| normalize_channel(l) == expected);
            if !matched {
                continue;
            }
        }
        keys.push(key);
    }
    keys.sort();

    let mut reports = Vec::with_capacity(keys.len());
    for key in &keys {
        reports.push(build_dataset_help_report(cfg, key, backend)?);
    }
    Ok(reports)
}

pub(crate) fn help_schemas_value(
    manifest: Option<&Path>,
    dataset: Option<&str>,
    channel: Option<&str>,
    backend: Option<StorageBackendArg>,
) -> Result<Value> {
    let cfg = load_merged_config(manifest)?;
    if let Some(ds) = dataset {
        let rep = build_dataset_help_report(&cfg, ds, backend)?;
        return Ok(serde_json::to_value(rep)?);
    }

    let reports = collect_help_reports(&cfg, channel, backend)?;
    Ok(serde_json::json!({
        "count": reports.len(),
        "items": reports,
    }))
}

fn run_help(args: &SchemaHelpArgs, as_json: bool) -> Result<()> {
    let cfg = load_merged_config(args.manifest.as_deref())?;
    if let Some(ds) = args.dataset.as_deref() {
        return print_dataset_help(&cfg, ds, args.backend, as_json);
    }

    let reports = collect_help_reports(&cfg, args.channel.as_deref(), args.backend)?;

    if as_json {
        let out = serde_json::json!({
            "count": reports.len(),
            "items": reports,
        });
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!(
        "=== Meituan JSON Scraping Help Index ({}) ===",
        reports.len()
    );
    println!(
        "Run 'agent-meituan schema help <DATASET>' or 'agent-meituan sync <DATASET> --help' for full details.\n"
    );
    for rep in &reports {
        let ch = rep.channel_label.as_deref().unwrap_or("自定义");
        println!(
            "  {:<22} [{}] {}",
            rep.dataset,
            ch,
            rep.description.as_deref().unwrap_or("")
        );
        println!("    Example: {}", rep.examples[0]);
    }
    Ok(())
}

fn print_dataset_help(
    cfg: &MergedConfig,
    dataset: &str,
    backend_opt: Option<StorageBackendArg>,
    as_json: bool,
) -> Result<()> {
    let rep = build_dataset_help_report(cfg, dataset, backend_opt)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&rep)?);
        return Ok(());
    }

    let ch_disp = match (rep.channel_label.as_deref(), rep.channel.as_deref()) {
        (Some(l), Some(c)) => format!("{l} / {c}"),
        (Some(l), None) => l.to_string(),
        (None, Some(c)) => c.to_string(),
        (None, None) => "自定义".to_string(),
    };
    println!("{} ({}) - JSON Scraping Help", rep.dataset, ch_disp);
    if let Some(desc) = &rep.description {
        println!("  说明     : {desc}");
    }
    println!("  配置文件 : {}", rep.source_file);
    println!(
        "  抓取模式 : {} ({}{})",
        rep.fetch_mode,
        rep.method,
        if rep.download_only {
            ", 仅保存原始文件"
        } else {
            ""
        }
    );
    println!(
        "  签名方式 : {}",
        rep.mtgsig_placement
            .as_deref()
            .map(|p| format!("需要 mtgsig（位置: {p}；请传入 --signer-url 或 --h5guard-js）"))
            .unwrap_or_else(|| "无需 mtgsig".to_string())
    );
    println!("  默认输出 : {}", rep.csv_output_example);
    if let Some(lp) = &rep.list_path {
        println!("  提取路径 : {lp}");
    }
    if let Some(pag) = &rep.pagination
        && !pag.is_null()
    {
        println!("  分页配置 : {}", serde_json::to_string(pag)?);
    }

    println!("\nUSAGE EXAMPLES:");
    for ex in &rep.examples {
        println!("  {ex}");
    }

    if !rep.parameters.is_empty() || !rep.cookie_vars.is_empty() {
        println!("\nPARAMETERS (--var KEY=VALUE):");
        for p in &rep.parameters {
            let status = if p.required {
                "必填".to_string()
            } else {
                match &p.default {
                    Some(d) => format!("可选, 默认={d}"),
                    None => "可选".to_string(),
                }
            };
            println!(
                "  --var {:<22} [{}] {}",
                format!("{}=...", p.name),
                status,
                p.description
            );
        }
        if !rep.cookie_vars.is_empty() {
            println!("  会话 Cookie 依赖: {}", rep.cookie_vars.join(", "));
        }
    }

    if !rep.columns.is_empty() {
        println!(
            "\nPARSED STRUCTURE (table='{}', keys=[{}], {} columns):",
            rep.table.as_deref().unwrap_or(&rep.dataset),
            rep.key_fields.join(", "),
            rep.columns.len()
        );
        for c in &rep.columns {
            println!("  - {:<26} ({:<6}) {}", c.name, c.col_type, c.description);
        }
    }

    if let Some(ddl) = &rep.ddl {
        println!("\nDDL PREVIEW:\n{ddl}");
    }
    println!(
        "\nTip: run 'agent-meituan schema show {} --render' to inspect rendered URL & body without sending HTTP requests.",
        rep.dataset
    );
    Ok(())
}
