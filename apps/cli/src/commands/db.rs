use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use meituan_storage::{
    DatasetKind, DynamicSchemaDef, StorageConfig, StorageEngine, TableMapping, csv_escape,
    dynamic_schema_statement_for_backend, load_builtin_manifest_json, load_builtin_schemas,
    redact_dsn, resolve_storage_target, schema_statements_for_backend, validate_table_name,
};

use crate::cli::{DbArgs, DbCommands, DbQueryArgs, DbTargetArgs, QueryOutputFormat};

pub async fn run(profile: &str, args: &DbArgs, as_json: bool) -> Result<()> {
    match &args.command {
        DbCommands::Init(init_args) => {
            let cfg = build_storage_config(profile, &init_args.target, None, true)?;
            let engine = StorageEngine::connect(&cfg).await?;
            let mut dynamic_tables = Vec::new();
            if init_args.all {
                let builtin = load_builtin_schemas()?;
                for (key, schema) in &builtin {
                    if key.parse::<DatasetKind>().is_ok() {
                        continue;
                    }
                    engine.ensure_dynamic_schema(key, schema).await?;
                    let table_name = schema.table.as_deref().unwrap_or(key).to_string();
                    dynamic_tables.push(table_name);
                }
            }
            if let Some(manifest_path) = &init_args.manifest {
                let schemas = load_manifest_schemas(manifest_path)?;
                for (key, schema) in &schemas {
                    engine.ensure_dynamic_schema(key, schema).await?;
                    let table_name = schema.table.as_deref().unwrap_or(key).to_string();
                    dynamic_tables.push(table_name);
                }
            }
            let counts = engine.table_counts(&cfg.tables, profile).await?;
            if as_json {
                let mut out = serde_json::json!({
                    "ok": true,
                    "backend": cfg.backend,
                    "db_mode": cfg.db_mode,
                    "profile": profile,
                    "database": cfg.database,
                    "dsn": redact_dsn(&cfg.dsn),
                    "tables": counts,
                });
                if !dynamic_tables.is_empty() {
                    out["dynamic_tables"] = serde_json::json!(dynamic_tables);
                }
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!(
                    "Initialized {} schema [mode={}, profile='{}', target='{}']",
                    cfg.backend,
                    cfg.db_mode,
                    profile,
                    redact_dsn(&cfg.dsn)
                );
                for t in counts {
                    println!(
                        "  - {:<24} ({} total, {} for profile)",
                        t.table_name, t.rows, t.profile_rows
                    );
                }
                for tbl in &dynamic_tables {
                    println!("  - {tbl:<24} (custom manifest schema initialized)");
                }
            }
        }
        DbCommands::Status(target) => {
            let cfg = build_storage_config(profile, &target.target, None, !target.no_auto_create)?;
            let engine = StorageEngine::connect(&cfg).await?;
            let counts = engine.table_counts(&cfg.tables, profile).await?;
            if as_json {
                let out = serde_json::json!({
                    "backend": cfg.backend,
                    "db_mode": cfg.db_mode,
                    "profile": profile,
                    "database": cfg.database,
                    "dsn": redact_dsn(&cfg.dsn),
                    "tables": counts,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!(
                    "Storage {} [mode={}, profile='{}', target='{}']:",
                    cfg.backend,
                    cfg.db_mode,
                    profile,
                    redact_dsn(&cfg.dsn)
                );
                for t in counts {
                    println!(
                        "  - {:<24} {} total ({} for profile)",
                        t.table_name, t.rows, t.profile_rows
                    );
                }
            }
        }
        DbCommands::Schema(schema_args) => {
            if schema_args.builtin_json {
                println!("{}", load_builtin_manifest_json()?);
                return Ok(());
            }
            let tables = build_table_mapping(&schema_args.target, None)?;
            let backend = schema_args.target.resolved_backend().into();
            let mut stmts = schema_statements_for_backend(backend, &tables)?;
            if schema_args.all {
                let builtin = load_builtin_schemas()?;
                for (key, schema) in &builtin {
                    if key.parse::<DatasetKind>().is_ok() {
                        continue;
                    }
                    stmts.push(dynamic_schema_statement_for_backend(backend, key, schema)?);
                }
            }
            if let Some(manifest_path) = &schema_args.manifest {
                let schemas = load_manifest_schemas(manifest_path)?;
                for (key, schema) in &schemas {
                    stmts.push(dynamic_schema_statement_for_backend(backend, key, schema)?);
                }
            }
            if as_json {
                let out = serde_json::json!({
                    "backend": backend,
                    "statements": stmts,
                });
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                for stmt in stmts {
                    println!("{stmt};\n");
                }
            }
        }
        DbCommands::Query(q) => run_query(profile, q, as_json).await?,
    }
    Ok(())
}

pub(crate) async fn execute_readonly_query(
    engine: &StorageEngine,
    cfg: &StorageConfig,
    dataset: &str,
    sql: Option<&str>,
    limit: u32,
) -> Result<Vec<serde_json::Map<String, serde_json::Value>>> {
    if sql.is_some() {
        return engine
            .query_readonly(&cfg.tables, sql, DatasetKind::Store, limit)
            .await;
    }
    if let Ok(kind) = dataset.parse::<DatasetKind>() {
        return engine.query_readonly(&cfg.tables, None, kind, limit).await;
    }
    let schemas = load_builtin_schemas()?;
    let trimmed = dataset.trim();
    let schema = schemas.get(trimmed).with_context(|| {
        format!(
            "unknown dataset '{dataset}' for db query (run 'agent-meituan schema list' to view available datasets)"
        )
    })?;
    let table = validate_table_name(schema.table.as_deref().unwrap_or(trimmed))?;
    let clamped = limit.clamp(1, 1000);
    let generated_sql = format!("SELECT * FROM {table} ORDER BY synced_at DESC LIMIT {clamped}");
    engine
        .query_readonly(&cfg.tables, Some(&generated_sql), DatasetKind::Store, limit)
        .await
}

async fn run_query(profile: &str, args: &DbQueryArgs, as_json: bool) -> Result<()> {
    let cfg = build_storage_config(profile, &args.target, None, !args.no_auto_create)?;
    let engine = StorageEngine::connect(&cfg).await?;
    let rows = execute_readonly_query(
        &engine,
        &cfg,
        &args.dataset,
        args.sql.as_deref(),
        args.limit,
    )
    .await?;

    if as_json || matches!(args.out_format, QueryOutputFormat::Json) {
        if as_json {
            let out = serde_json::json!({
                "backend": cfg.backend,
                "count": rows.len(),
                "rows": rows,
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            println!("{}", serde_json::to_string_pretty(&rows)?);
        }
    } else {
        print_csv_rows(&rows);
    }
    Ok(())
}

fn print_csv_rows(rows: &[serde_json::Map<String, serde_json::Value>]) {
    let Some(first) = rows.first() else {
        return;
    };
    let headers: Vec<&str> = first.keys().map(String::as_str).collect();
    println!(
        "{}",
        headers
            .iter()
            .map(|h| csv_escape(h))
            .collect::<Vec<_>>()
            .join(",")
    );
    for row in rows {
        let line: Vec<String> = headers
            .iter()
            .map(|h| match row.get(*h) {
                None | Some(serde_json::Value::Null) => String::new(),
                Some(serde_json::Value::String(s)) => csv_escape(s),
                Some(other) => csv_escape(&other.to_string()),
            })
            .collect();
        println!("{}", line.join(","));
    }
}

pub(crate) fn load_manifest_schemas(
    manifest_path: &Path,
) -> Result<BTreeMap<String, DynamicSchemaDef>> {
    let raw = fs::read_to_string(manifest_path)
        .with_context(|| format!("failed to read manifest '{}'", manifest_path.display()))?;
    parse_manifest_schemas_str(&raw, &manifest_path.display().to_string())
}

pub(crate) fn parse_manifest_schemas_str(
    raw: &str,
    label: &str,
) -> Result<BTreeMap<String, DynamicSchemaDef>> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .with_context(|| format!("failed to parse manifest JSON '{label}'"))?;
    let Some(schemas_val) = val.get("schemas") else {
        return Ok(BTreeMap::new());
    };
    serde_json::from_value(schemas_val.clone())
        .with_context(|| format!("failed to parse 'schemas' section in manifest '{label}'"))
}

pub fn build_table_mapping(
    target: &DbTargetArgs,
    dataset_override: Option<(DatasetKind, &str)>,
) -> Result<TableMapping> {
    let mut tables = TableMapping::with_prefix(target.table_prefix.as_deref())?;
    tables.parse_entries(&target.table_map)?;
    if let Some((kind, tbl)) = dataset_override {
        tables.set(kind, tbl)?;
    }
    Ok(tables)
}

pub fn build_storage_config(
    profile: &str,
    target: &DbTargetArgs,
    dataset_override: Option<(DatasetKind, &str)>,
    auto_create: bool,
) -> Result<StorageConfig> {
    let backend = target.resolved_backend().into();
    let db_mode = target.db_mode.into();
    let (dsn, database) = resolve_storage_target(
        backend,
        target.dsn.as_deref(),
        target.database.as_deref(),
        db_mode,
        profile,
    )?;
    let tables = build_table_mapping(target, dataset_override)?;

    Ok(StorageConfig {
        backend,
        dsn,
        database,
        db_mode,
        auto_create,
        tables,
    })
}
