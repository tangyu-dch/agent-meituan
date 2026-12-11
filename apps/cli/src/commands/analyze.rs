use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use meituan_storage::{
    ColumnType, DynamicSchemaDef, MemoryColKind, MemoryTableInput, csv_escape,
    load_builtin_schemas, parse_csv_to_json_array, query_in_memory_tables, validate_readonly_sql,
    validate_table_name,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::cli::{
    AnalyzeArgs, AnalyzeCommands, AnalyzeFilesArgs, AnalyzeOutputFormat, AnalyzeQueryArgs,
    AnalyzeReportArgs, AnalyzeReportKind, AnalyzeSummaryArgs,
};
use crate::commands::sync::decode_utf8_payload;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DiscoveredFileInfo {
    pub file_name: String,
    pub path: String,
    pub extension: String,
    pub table_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rows: Option<usize>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub columns: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

type MatchedSchemaEntry = (String, DynamicSchemaDef);
type TableFileGroup = BTreeMap<String, (Option<MatchedSchemaEntry>, Vec<PathBuf>)>;
type ParsedRecords = (Vec<String>, Vec<Map<String, Value>>);

#[derive(Debug, Clone)]
struct LoadedTable {
    dataset: Option<String>,
    schema: Option<DynamicSchemaDef>,
    source_files: Vec<String>,
    input: MemoryTableInput,
}

#[derive(Debug, Serialize)]
struct NumericColumnStats {
    column: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    non_null: usize,
    sum: f64,
    avg: f64,
    min: f64,
    max: f64,
}

#[derive(Debug, Serialize)]
struct CategoryBucket {
    value: String,
    count: usize,
    pct: f64,
}

#[derive(Debug, Serialize)]
struct CategoryColumnStats {
    column: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
    distinct_count: usize,
    top_values: Vec<CategoryBucket>,
}

pub async fn run(args: &AnalyzeArgs, as_json: bool) -> Result<()> {
    match &args.command {
        AnalyzeCommands::Files(f) => run_files(f, as_json),
        AnalyzeCommands::Summary(s) => run_summary(s, as_json).await,
        AnalyzeCommands::Query(q) => run_query(q, as_json).await,
        AnalyzeCommands::Report(r) => run_report(r, as_json).await,
    }
}

fn run_files(args: &AnalyzeFilesArgs, as_json: bool) -> Result<()> {
    let report = files_report_value(&args.dir, &args.inputs)?;
    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    let files: Vec<DiscoveredFileInfo> =
        serde_json::from_value(report.get("files").cloned().unwrap_or_else(|| json!([])))
            .unwrap_or_default();
    println!(
        "Data files in '{}' ({}):",
        report["dir"].as_str().unwrap_or("./downloads"),
        files.len()
    );
    if files.is_empty() {
        println!("  (no .csv / .json / .xlsx files found)");
        return Ok(());
    }
    println!(
        "{:<36} {:<22} {:>7} {:>9}  DESCRIPTION",
        "FILE", "TABLE / DATASET", "ROWS", "BYTES"
    );
    println!("{}", "-".repeat(105));
    for f in files {
        let tbl = match &f.dataset {
            Some(ds) if ds != &f.table_name => format!("{} ({ds})", f.table_name),
            _ => f.table_name.clone(),
        };
        let rows_str = f
            .rows
            .map(|r| r.to_string())
            .unwrap_or_else(|| "-".to_string());
        let desc = f
            .error
            .as_deref()
            .or(f.description.as_deref())
            .unwrap_or("");
        println!(
            "{:<36} {:<22} {:>7} {:>9}  {}",
            f.file_name, tbl, rows_str, f.bytes, desc
        );
    }
    Ok(())
}

async fn run_summary(args: &AnalyzeSummaryArgs, as_json: bool) -> Result<()> {
    let val = summary_report_value(
        &args.dir,
        &args.inputs,
        &args.datasets,
        args.all_dates,
        args.where_clause.as_deref(),
        &args.group_by,
        &args.metrics,
    )
    .await?;

    let fmt = resolve_format(args.format, args.out.as_deref(), as_json);
    if let Some(rows_val) = val.get("grouped_rows").and_then(|v| v.as_array()) {
        let rows: Vec<Map<String, Value>> = rows_val
            .iter()
            .filter_map(|v| v.as_object().cloned())
            .collect();
        let meta = json!({
            "ok": true,
            "mode": "grouped_summary",
            "tables": val["tables"],
            "group_by": val["group_by"],
            "count": rows.len(),
            "rows": rows,
        });
        return emit_tabular_result(&meta, &rows, fmt, args.out.as_deref(), as_json);
    }

    let md = format_summary_markdown(&val);
    emit_structured_output(&val, &md, fmt, args.out.as_deref(), as_json)
}

async fn run_query(args: &AnalyzeQueryArgs, as_json: bool) -> Result<()> {
    let val = query_report_value(
        &args.dir,
        &args.inputs,
        &args.datasets,
        args.all_dates,
        args.sql.as_deref(),
        &args.columns,
        args.where_clause.as_deref(),
        &args.group_by,
        &args.metrics,
        args.sort.as_deref(),
        args.desc,
        args.limit,
    )
    .await?;

    let rows: Vec<Map<String, Value>> = val
        .get("rows")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_object().cloned()).collect())
        .unwrap_or_default();
    let fmt = resolve_format(args.format, args.out.as_deref(), as_json);
    emit_tabular_result(&val, &rows, fmt, args.out.as_deref(), as_json)
}

async fn run_report(args: &AnalyzeReportArgs, as_json: bool) -> Result<()> {
    let val = preset_report_value(
        &args.dir,
        &args.inputs,
        args.kind,
        args.all_dates,
        args.date.as_deref(),
        args.top,
    )
    .await?;

    let fmt = resolve_format(args.format, args.out.as_deref(), as_json);
    let md = val
        .get("markdown")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if fmt == AnalyzeOutputFormat::Csv {
        let summary_rows = flatten_report_kpi_rows(&val);
        return emit_tabular_result(&val, &summary_rows, fmt, args.out.as_deref(), as_json);
    }
    emit_structured_output(&val, &md, fmt, args.out.as_deref(), as_json)
}

pub(crate) fn files_report_value(dir: &Path, inputs: &[PathBuf]) -> Result<Value> {
    let schemas = load_builtin_schemas().unwrap_or_default();
    let candidates = if inputs.is_empty() {
        collect_dir_data_files(dir)?
    } else {
        expand_file_paths(inputs)?
    };

    let mut files = Vec::with_capacity(candidates.len());
    for path in candidates {
        files.push(inspect_data_file(&path, &schemas));
    }

    Ok(json!({
        "ok": true,
        "dir": dir.display().to_string(),
        "count": files.len(),
        "files": files,
    }))
}

pub(crate) async fn summary_report_value(
    dir: &Path,
    inputs: &[String],
    datasets: &[String],
    all_dates: bool,
    where_clause: Option<&str>,
    group_by: &[String],
    metrics: &[String],
) -> Result<Value> {
    let loaded = resolve_loaded_tables(dir, inputs, datasets, all_dates)?;
    if loaded.is_empty() {
        bail!(
            "no CSV/JSON data files found in '{}' (pass --input <FILE> or sync data first)",
            dir.display()
        );
    }

    let mem_inputs: Vec<MemoryTableInput> = loaded.iter().map(|t| t.input.clone()).collect();
    if !group_by.is_empty() {
        let primary = &loaded[0];
        let sql = build_flag_sql(
            &primary.input.table_name,
            &[],
            where_clause,
            group_by,
            metrics,
            Some("row_count"),
            true,
            500,
        )?;
        let rows = query_in_memory_tables(&mem_inputs, &sql).await?;
        let table_names: Vec<String> = loaded.iter().map(|t| t.input.table_name.clone()).collect();
        return Ok(json!({
            "ok": true,
            "tables": table_names,
            "sql": sql,
            "group_by": group_by,
            "count": rows.len(),
            "grouped_rows": rows,
        }));
    }

    let mut summaries = Vec::with_capacity(loaded.len());
    for tbl in &loaded {
        let rows = if let Some(w) = where_clause.map(str::trim).filter(|s| !s.is_empty()) {
            let sql = build_flag_sql(
                &tbl.input.table_name,
                &[],
                Some(w),
                &[],
                &[],
                None,
                false,
                100_000,
            )?;
            query_in_memory_tables(&mem_inputs, &sql).await?
        } else {
            tbl.input.rows.clone()
        };
        summaries.push(profile_table(tbl, &rows));
    }

    Ok(json!({
        "ok": true,
        "where": where_clause,
        "table_count": summaries.len(),
        "summaries": summaries,
    }))
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn query_report_value(
    dir: &Path,
    inputs: &[String],
    datasets: &[String],
    all_dates: bool,
    sql: Option<&str>,
    columns: &[String],
    where_clause: Option<&str>,
    group_by: &[String],
    metrics: &[String],
    sort: Option<&str>,
    desc: bool,
    limit: u32,
) -> Result<Value> {
    let loaded = resolve_loaded_tables(dir, inputs, datasets, all_dates)?;
    if loaded.is_empty() {
        bail!(
            "no CSV/JSON data files found in '{}' (pass --input <FILE> or run 'sync' first)",
            dir.display()
        );
    }

    let effective_sql = match sql.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => validate_readonly_sql(raw)?,
        None => {
            let primary = &loaded[0].input.table_name;
            build_flag_sql(
                primary,
                columns,
                where_clause,
                group_by,
                metrics,
                sort,
                desc,
                limit,
            )?
        }
    };

    let mem_inputs: Vec<MemoryTableInput> = loaded.iter().map(|t| t.input.clone()).collect();
    let rows = query_in_memory_tables(&mem_inputs, &effective_sql).await?;
    let loaded_tables: Vec<Value> = loaded
        .iter()
        .map(|t| {
            json!({
                "table": t.input.table_name,
                "dataset": t.dataset,
                "rows": t.input.rows.len(),
                "sources": t.source_files,
            })
        })
        .collect();

    Ok(json!({
        "ok": true,
        "sql": effective_sql,
        "loaded_tables": loaded_tables,
        "count": rows.len(),
        "rows": rows,
    }))
}

pub(crate) async fn preset_report_value(
    dir: &Path,
    inputs: &[String],
    kind: AnalyzeReportKind,
    all_dates: bool,
    date_filter: Option<&str>,
    top: u32,
) -> Result<Value> {
    let mut loaded = resolve_loaded_tables(dir, inputs, &[], all_dates)?;
    if loaded.is_empty() {
        bail!(
            "no CSV/JSON data files found in '{}' to build report",
            dir.display()
        );
    }
    let scope_audit = apply_store_scope(&mut loaded)?;
    let table_names: BTreeSet<String> = loaded.iter().map(|t| t.input.table_name.clone()).collect();
    let mem_inputs: Vec<MemoryTableInput> = loaded.iter().map(|t| t.input.clone()).collect();
    let top_n = top.clamp(1, 200);
    let mut sections: Vec<Value> = Vec::new();
    let mut kpis: Vec<Value> = Vec::new();

    let want = |target: AnalyzeReportKind| kind == AnalyzeReportKind::Auto || kind == target;

    if want(AnalyzeReportKind::StoreHealth) && table_names.contains("stores") {
        let sec = build_store_health_section(&mem_inputs, &table_names, top_n, &mut kpis).await?;
        sections.push(sec);
    }
    if want(AnalyzeReportKind::Ros) && table_names.contains("store_ros") {
        let sec = build_ros_section(&mem_inputs, top_n, &mut kpis).await?;
        sections.push(sec);
    }
    if want(AnalyzeReportKind::Feedback)
        && (table_names.contains("feedback_summaries") || table_names.contains("feedbacks"))
    {
        let sec = build_feedback_section(&mem_inputs, &table_names, top_n, &mut kpis).await?;
        sections.push(sec);
    }
    if want(AnalyzeReportKind::Profit)
        && (table_names.contains("profit_details") || table_names.contains("voucher_sales"))
    {
        let sec =
            build_profit_section(&mem_inputs, &table_names, date_filter, top_n, &mut kpis).await?;
        sections.push(sec);
    }
    if want(AnalyzeReportKind::Flow) && table_names.contains("flow_core_metrics") {
        let sec = build_flow_section(&mem_inputs, date_filter, top_n).await?;
        sections.push(sec);
    }
    if want(AnalyzeReportKind::Waimai) && table_names.contains("waimai_store_reports") {
        let sec = build_waimai_section(&mem_inputs, date_filter, top_n, &mut kpis).await?;
        sections.push(sec);
    }

    if sections.is_empty() {
        // Fall back to generic numeric/category summary of whatever tables were provided.
        let generic = summary_report_value(dir, inputs, &[], all_dates, None, &[], &[]).await?;
        sections.push(json!({
            "id": "generic_summary",
            "title": "通用数据文件汇总",
            "data": generic["summaries"],
        }));
    }

    let sources: Vec<Value> = loaded
        .iter()
        .map(|t| {
            json!({
                "table": t.input.table_name,
                "dataset": t.dataset,
                "rows": t.input.rows.len(),
                "files": t.source_files,
            })
        })
        .collect();

    let mut report = json!({
        "ok": true,
        "dir": dir.display().to_string(),
        "date_filter": date_filter,
        "store_scope": scope_audit,
        "sources": sources,
        "kpis": kpis,
        "sections": sections,
    });
    let md = format_preset_report_markdown(&report);
    report["markdown"] = Value::String(md);
    Ok(report)
}

fn apply_store_scope(loaded: &mut Vec<LoadedTable>) -> Result<Option<Value>> {
    let Some(scope) = loaded.iter().find(|t| t.input.table_name == "store_scope") else {
        return Ok(None);
    };
    let scope_rows = scope.input.rows.clone();
    let included: Vec<&Map<String, Value>> = scope_rows
        .iter()
        .filter(|row| scope_row_included(row))
        .collect();
    let excluded_count = scope_rows.len().saturating_sub(included.len());
    let ids: BTreeSet<String> = scope
        .input
        .rows
        .iter()
        .filter_map(|row| {
            if !scope_row_included(row) {
                return None;
            }
            ["poi_id", "store_external_id", "shop_id"]
                .into_iter()
                .find_map(|key| row.get(key).and_then(value_text))
        })
        .collect();
    let names: BTreeSet<String> = included
        .iter()
        .filter_map(|row| row.get("store_name").and_then(value_text))
        .collect();
    if ids.is_empty() && names.is_empty() {
        bail!("store_scope has no included rows with poi_id or store_name");
    }
    let mut unfilterable_tables = Vec::new();
    for table in loaded
        .iter_mut()
        .filter(|t| t.input.table_name != "store_scope")
    {
        let key = ["poi_id", "verify_poi_id", "shop_id", "store_external_id"]
            .into_iter()
            .find(|key| table.input.columns.iter().any(|(name, _)| name == key));
        if let Some(key) = key {
            table.input.rows.retain(|row| {
                row.get(key)
                    .and_then(value_text)
                    .is_some_and(|id| ids.contains(&id))
            });
        } else if table
            .input
            .columns
            .iter()
            .any(|(name, _)| name == "store_name")
        {
            table.input.rows.retain(|row| {
                row.get("store_name")
                    .and_then(value_text)
                    .is_some_and(|name| names.contains(&name))
            });
        } else if table.input.table_name == "profit_details"
            && table
                .input
                .columns
                .iter()
                .any(|(name, _)| name == "item_name")
        {
            table.input.rows.retain(|row| {
                row.get("item_name")
                    .and_then(value_text)
                    .is_some_and(|name| names.contains(&name))
            });
        } else {
            unfilterable_tables.push(table.input.table_name.clone());
            table.input.rows.clear();
        }
    }
    loaded.retain(|table| table.input.table_name != "store_scope");
    let brands: BTreeSet<String> = included
        .iter()
        .filter_map(|row| row.get("brand_name").and_then(value_text))
        .collect();
    Ok(Some(json!({
        "applied": true,
        "included_store_count": included.len(),
        "excluded_store_count": excluded_count,
        "excluded_stores": scope_rows.iter().filter(|row| !scope_row_included(row)).collect::<Vec<_>>(),
        "included_stores": included.iter().map(|row| json!({
            "poi_id": row.get("poi_id"),
            "store_name": row.get("store_name"),
            "brand_name": row.get("brand_name"),
        })).collect::<Vec<_>>(),
        "brands": brands,
        "unfilterable_tables_excluded": unfilterable_tables,
        "rule": "仅纳入 store_scope 中 include_report=true（或缺省）且门店全名包含 brand_name（若提供）的门店；数据按门店 ID 或全名精确匹配。没有门店键的数据表会从本次报表排除。",
    })))
}

fn scope_row_included(row: &Map<String, Value>) -> bool {
    let explicitly_included = !row.get("include_report").is_some_and(|v| {
        matches!(v, Value::Bool(false))
            || v.as_i64() == Some(0)
            || v.as_str()
                .is_some_and(|s| s == "0" || s.eq_ignore_ascii_case("false"))
    });
    if !explicitly_included {
        return false;
    }
    match (
        row.get("brand_name").and_then(value_text),
        row.get("store_name").and_then(value_text),
    ) {
        (Some(brand), Some(store)) => store.to_lowercase().contains(&brand.to_lowercase()),
        _ => true,
    }
}

fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

async fn build_store_health_section(
    mem: &[MemoryTableInput],
    tables: &BTreeSet<String>,
    top_n: u32,
    kpis: &mut Vec<Value>,
) -> Result<Value> {
    if tables.contains("store_statuses") {
        let summary_rows = query_in_memory_tables(
            mem,
            "SELECT COUNT(*) AS total_stores, \
             SUM(CASE WHEN st.show = 1 THEN 1 ELSE 0 END) AS open_stores, \
             SUM(CASE WHEN st.show = 0 THEN 1 ELSE 0 END) AS offline_stores, \
             SUM(CASE WHEN st.show IS NULL THEN 1 ELSE 0 END) AS unknown_stores \
             FROM stores s LEFT JOIN store_statuses st ON s.poi_id = st.shop_id \
             WHERE s.poi_id != '-1'",
        )
        .await?;
        let offline_rows = query_in_memory_tables(
            mem,
            &format!(
                "SELECT s.poi_id, s.store_name, s.city_name, st.show, st.platform_status_message \
                 FROM stores s LEFT JOIN store_statuses st ON s.poi_id = st.shop_id \
                 WHERE s.poi_id != '-1' AND (st.show = 0 OR st.show IS NULL) \
                 ORDER BY s.city_name, s.store_name LIMIT {top_n}"
            ),
        )
        .await?;
        if let Some(first) = summary_rows.first() {
            kpis.push(json!({"metric": "门店总数", "value": first.get("total_stores").cloned().unwrap_or(json!(0))}));
            kpis.push(json!({"metric": "在营业门店", "value": first.get("open_stores").cloned().unwrap_or(json!(0))}));
            kpis.push(json!({"metric": "未展示/下线门店", "value": first.get("offline_stores").cloned().unwrap_or(json!(0))}));
        }
        return Ok(json!({
            "id": "store_health",
            "title": "门店列表与营业状态巡检",
            "summary": summary_rows.first(),
            "offline_or_unknown": offline_rows,
        }));
    }

    let city_rows = query_in_memory_tables(
        mem,
        &format!(
            "SELECT city_name, COUNT(*) AS store_count FROM stores \
             WHERE poi_id != '-1' GROUP BY city_name ORDER BY store_count DESC LIMIT {top_n}"
        ),
    )
    .await?;
    let total_rows = query_in_memory_tables(
        mem,
        "SELECT COUNT(*) AS total_stores FROM stores WHERE poi_id != '-1'",
    )
    .await?;
    if let Some(first) = total_rows.first() {
        kpis.push(json!({"metric": "门店总数", "value": first.get("total_stores").cloned().unwrap_or(json!(0))}));
    }
    Ok(json!({
        "id": "store_health",
        "title": "门店城市分布汇总",
        "summary": total_rows.first(),
        "by_city": city_rows,
    }))
}

async fn build_ros_section(
    mem: &[MemoryTableInput],
    top_n: u32,
    kpis: &mut Vec<Value>,
) -> Result<Value> {
    let avg_rows = query_in_memory_tables(
        mem,
        "SELECT COUNT(*) AS store_count, \
         ROUND(AVG(ros_score), 2) AS avg_ros, \
         ROUND(AVG(decoration_score), 2) AS avg_decoration, \
         ROUND(AVG(product_score), 2) AS avg_product, \
         ROUND(AVG(marketing_score), 2) AS avg_marketing, \
         ROUND(AVG(service_score), 2) AS avg_service, \
         ROUND(AVG(business_score), 2) AS avg_business \
         FROM store_ros WHERE poi_id != '-1'",
    )
    .await?;
    let bottom_rows = query_in_memory_tables(
        mem,
        &format!(
            "SELECT poi_id, poi_name, city_name, poi_level, ros_score, \
             decoration_score, product_score, marketing_score, service_score, business_score \
             FROM store_ros WHERE poi_id != '-1' ORDER BY ros_score ASC LIMIT {top_n}"
        ),
    )
    .await?;
    if let Some(first) = avg_rows.first() {
        kpis.push(json!({"metric": "ROS 平均分", "value": first.get("avg_ros").cloned().unwrap_or(Value::Null)}));
    }
    Ok(json!({
        "id": "ros",
        "title": "ROS 运营评分与五维短板分析",
        "summary": avg_rows.first(),
        "lowest_stores": bottom_rows,
    }))
}

async fn build_feedback_section(
    mem: &[MemoryTableInput],
    tables: &BTreeSet<String>,
    top_n: u32,
    kpis: &mut Vec<Value>,
) -> Result<Value> {
    let mut summary = Value::Null;
    let mut alerts = Vec::new();
    if tables.contains("feedback_summaries") {
        let agg = query_in_memory_tables(
            mem,
            "SELECT COUNT(*) AS stores, ROUND(AVG(average_score), 2) AS avg_score, \
             SUM(total_count) AS total_reviews, SUM(good_count) AS good_reviews, \
             SUM(mid_bad_count) AS mid_bad_reviews \
             FROM feedback_summaries WHERE poi_id != '-1'",
        )
        .await?;
        if let Some(first) = agg.first() {
            summary = Value::Object(first.clone());
            kpis.push(json!({"metric": "评价平均分", "value": first.get("avg_score").cloned().unwrap_or(Value::Null)}));
            kpis.push(json!({"metric": "中差评总数", "value": first.get("mid_bad_reviews").cloned().unwrap_or(json!(0))}));
        }
        let join_clause = if tables.contains("stores") {
            "SELECT f.poi_id, s.store_name, f.average_score, f.total_count, f.mid_bad_count, \
             ROUND(f.mid_bad_count * 100.0 / NULLIF(f.total_count, 0), 2) AS mid_bad_pct, f.tips \
             FROM feedback_summaries f LEFT JOIN stores s ON f.poi_id = s.poi_id \
             WHERE f.poi_id != '-1' ORDER BY mid_bad_pct DESC, f.mid_bad_count DESC"
        } else {
            "SELECT poi_id, average_score, total_count, mid_bad_count, \
             ROUND(mid_bad_count * 100.0 / NULLIF(total_count, 0), 2) AS mid_bad_pct, tips \
             FROM feedback_summaries WHERE poi_id != '-1' ORDER BY mid_bad_pct DESC, mid_bad_count DESC"
        };
        alerts = query_in_memory_tables(mem, &format!("{join_clause} LIMIT {top_n}")).await?;
    }
    let (detail_stats, low_reviews) = if tables.contains("feedbacks") {
        let stats = query_in_memory_tables(
            mem,
            "SELECT COUNT(*) AS total_reviews, \
             SUM(CASE WHEN score > 3.5 THEN 1 ELSE 0 END) AS good_reviews, \
             SUM(CASE WHEN score <= 3.5 THEN 1 ELSE 0 END) AS mid_bad_reviews, \
             ROUND(SUM(CASE WHEN score > 3.5 THEN 1 ELSE 0 END) * 100.0 / NULLIF(COUNT(*), 0), 2) AS good_rate_pct \
             FROM feedbacks",
        )
        .await?;
        if let Some(first) = stats.first() {
            kpis.push(json!({"metric": "好评率(%)(score>3.5)", "value": first.get("good_rate_pct").cloned().unwrap_or(Value::Null)}));
        }
        let low = query_in_memory_tables(
            mem,
            &format!(
                "SELECT poi_id, poi_name, score, reply_count, add_time, content \
                 FROM feedbacks WHERE score <= 3.5 ORDER BY add_time DESC LIMIT {top_n}"
            ),
        )
        .await?;
        (stats.into_iter().next(), low)
    } else {
        (None, Vec::new())
    };
    Ok(json!({
        "id": "feedback",
        "title": "门店口碑评分与中差评预警（score>3.5为好评）",
        "summary": summary,
        "detail_stats": detail_stats,
        "high_mid_bad_stores": alerts,
        "recent_low_reviews": low_reviews,
    }))
}

async fn build_profit_section(
    mem: &[MemoryTableInput],
    tables: &BTreeSet<String>,
    date_filter: Option<&str>,
    top_n: u32,
    kpis: &mut Vec<Value>,
) -> Result<Value> {
    let mut summary = Value::Null;
    let mut by_date = Vec::new();
    if tables.contains("profit_details") {
        let where_part = date_filter
            .map(sanitize_sql_literal)
            .map(|d| format!("WHERE report_date = '{d}'"))
            .unwrap_or_default();
        let total = query_in_memory_tables(
            mem,
            &format!(
                "SELECT SUM(order_count) AS orders, SUM(consume_count) AS consumed, \
                 ROUND(SUM(real_payed), 2) AS real_payed, ROUND(SUM(due_amount), 2) AS due_amount, \
                 ROUND(SUM(biz_cost), 2) AS biz_cost, ROUND(SUM(service_fee), 2) AS service_fee, \
                 ROUND(SUM(refund_amount), 2) AS refund_amount, \
                 ROUND(SUM(due_amount) * 100.0 / NULLIF(SUM(real_payed), 0), 2) AS net_take_rate_pct, \
                 ROUND(SUM(refund_amount) * 100.0 / NULLIF(SUM(real_payed), 0), 2) AS refund_rate_pct \
                 FROM profit_details {where_part}"
            ),
        )
        .await?;
        by_date = query_in_memory_tables(
            mem,
            &format!(
                "SELECT report_date, SUM(order_count) AS orders, \
                 ROUND(SUM(real_payed), 2) AS real_payed, ROUND(SUM(due_amount), 2) AS due_amount, \
                 ROUND(SUM(refund_amount), 2) AS refund_amount, \
                 ROUND(SUM(due_amount) * 100.0 / NULLIF(SUM(real_payed), 0), 2) AS net_take_rate_pct \
                 FROM profit_details {where_part} GROUP BY report_date ORDER BY report_date DESC LIMIT {top_n}"
            ),
        )
        .await?;
        if let Some(first) = total.first() {
            summary = Value::Object(first.clone());
            kpis.push(json!({"metric": "财务售价总额(元)", "value": first.get("real_payed").cloned().unwrap_or(json!(0))}));
            kpis.push(json!({"metric": "商家应得总额(元)", "value": first.get("due_amount").cloned().unwrap_or(json!(0))}));
            kpis.push(json!({"metric": "商家应得/财务售价(%)", "value": first.get("net_take_rate_pct").cloned().unwrap_or(Value::Null)}));
        }
    }

    let voucher_summary = if tables.contains("voucher_sales") {
        let v_rows = query_in_memory_tables(
            mem,
            "SELECT COUNT(*) AS total_vouchers, \
             SUM(CASE WHEN status != 4 AND refund_money = 0 THEN 1 ELSE 0 END) AS valid_vouchers, \
             SUM(CASE WHEN status = 4 OR refund_money > 0 THEN 1 ELSE 0 END) AS refunded_vouchers, \
             ROUND(SUM(sale_price), 2) AS gross_sale, \
             ROUND(SUM(refund_money), 2) AS total_refund_money, \
             ROUND(SUM(sale_price - refund_money), 2) AS net_sale \
             FROM voucher_sales",
        )
        .await?;
        if let Some(first) = v_rows.first() {
            kpis.push(json!({"metric": "券净售卖额(扣退订)(元)", "value": first.get("net_sale").cloned().unwrap_or(json!(0))}));
            kpis.push(json!({"metric": "券退订笔数", "value": first.get("refunded_vouchers").cloned().unwrap_or(json!(0))}));
        }
        v_rows
    } else {
        Vec::new()
    };

    let mut notes = vec![
        "商家应得与净售卖额是不同指标；收益数量、券记录数和独立订单数分别统计，不能互相替代。",
        "本节汇总所有输入行，未自动限定经营门店名单。套餐适用门店不是经营门店名单；需按账号和门店 ID 预先筛选，名单外的真实交易单独列示。",
        "profit 的 real_payed 对应财务售价，due_amount 对应商家应得，不能据此推算利润。report_date 缺省可能是采集日，应核验实际请求的业务日期范围。",
    ];
    if tables.contains("voucher_sales") {
        notes.push("voucher_summary 是输入文件的售卖记录及采集时的退款状态；valid_vouchers 表示无退款且非退订的记录数，部分退款单独核验；不是当天核销收益，也不是独立订单数。");
        if date_filter.is_some() {
            notes.push("日期筛选未应用于 voucher_summary。需要按 buy_time 筛选输入后再计算售卖统计；核销收益使用收益流水，不能用购买日期代替核销日期。");
        }
    }

    Ok(json!({
        "id": "profit",
        "title": "经营宝核销收益与售卖统计",
        "notes": notes,
        "summary": summary,
        "by_date": by_date,
        "voucher_summary": voucher_summary,
    }))
}

async fn build_flow_section(
    mem: &[MemoryTableInput],
    date_filter: Option<&str>,
    top_n: u32,
) -> Result<Value> {
    let where_part = date_filter
        .map(sanitize_sql_literal)
        .map(|d| format!("WHERE stat_date = '{d}'"))
        .unwrap_or_default();
    let rows = query_in_memory_tables(
        mem,
        &format!(
            "SELECT stat_date, poi_id, metric_name, metric_value, value_label, store_avg, compare_rate \
             FROM flow_core_metrics {where_part} ORDER BY stat_date DESC, metric_name LIMIT {top_n}"
        ),
    )
    .await?;
    Ok(json!({
        "id": "flow",
        "title": "流量曝光与转化指标对比",
        "rows": rows,
    }))
}

async fn build_waimai_section(
    mem: &[MemoryTableInput],
    date_filter: Option<&str>,
    top_n: u32,
    kpis: &mut Vec<Value>,
) -> Result<Value> {
    let date_cond = date_filter
        .map(sanitize_sql_literal)
        .map(|d| format!("AND business_date = '{d}'"))
        .unwrap_or_default();
    let totals = query_in_memory_tables(
        mem,
        &format!(
            "SELECT COUNT(DISTINCT store_external_id) AS stores, SUM(valid_orders) AS valid_orders, \
             ROUND(SUM(customer_paid), 2) AS customer_paid, \
             ROUND(SUM(merchant_activity_expense), 2) AS merchant_activity_expense, \
             ROUND(SUM(platform_service_fee), 2) AS platform_service_fee, \
             ROUND(SUM(customer_paid) / NULLIF(SUM(valid_orders), 0), 2) AS calc_aov \
             FROM waimai_store_reports WHERE store_external_id != '-1' {date_cond}"
        ),
    )
    .await?;
    let by_store = query_in_memory_tables(
        mem,
        &format!(
            "SELECT store_external_id, store_name, store_city, \
             SUM(valid_orders) AS orders, ROUND(SUM(customer_paid), 2) AS customer_paid, \
             ROUND(SUM(merchant_activity_expense), 2) AS activity_expense, \
             ROUND(AVG(order_conversion_rate), 4) AS avg_conversion_rate \
             FROM waimai_store_reports WHERE store_external_id != '-1' {date_cond} \
             GROUP BY store_external_id, store_name, store_city \
             ORDER BY customer_paid DESC LIMIT {top_n}"
        ),
    )
    .await?;
    if let Some(first) = totals.first() {
        kpis.push(json!({"metric": "外卖有效订单", "value": first.get("valid_orders").cloned().unwrap_or(json!(0))}));
        kpis.push(json!({"metric": "外卖顾客实付(元)", "value": first.get("customer_paid").cloned().unwrap_or(json!(0))}));
    }
    Ok(json!({
        "id": "waimai",
        "title": "美团外卖门店多日经营统计",
        "summary": totals.first(),
        "by_store": by_store,
    }))
}

fn sanitize_sql_literal(raw: &str) -> String {
    raw.trim().replace('\'', "''")
}

fn collect_dir_data_files(dir: &Path) -> Result<Vec<PathBuf>> {
    if !dir.exists() {
        return Ok(Vec::new());
    }
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read data directory '{}'", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && is_supported_data_ext(&path) {
            files.push(path);
        }
    }
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    Ok(files)
}

fn expand_file_paths(paths: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            out.extend(collect_dir_data_files(p)?);
        } else if p.exists() {
            out.push(p.clone());
        } else {
            bail!("input file or directory does not exist: '{}'", p.display());
        }
    }
    Ok(out)
}

fn is_supported_data_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("csv" | "json" | "xlsx" | "xls")
    )
}

fn is_tabular_parseable_ext(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("csv" | "json")
    )
}

fn inspect_data_file(
    path: &Path,
    schemas: &BTreeMap<String, DynamicSchemaDef>,
) -> DiscoveredFileInfo {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let bytes = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let stem = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let base_name = strip_date_suffix(&stem);
    let matched = match_schema_for_name(&base_name, schemas);
    let table_name = matched
        .as_ref()
        .and_then(|(_, s)| s.table.clone())
        .unwrap_or_else(|| sanitize_table_ident(&base_name));

    let mut info = DiscoveredFileInfo {
        file_name,
        path: path.display().to_string(),
        extension: ext.clone(),
        table_name,
        dataset: matched.as_ref().map(|(ds, _)| ds.clone()),
        channel_label: None,
        description: matched.as_ref().and_then(|(_, s)| s.description.clone()),
        bytes,
        rows: None,
        columns: Vec::new(),
        error: None,
    };

    if matches!(ext.as_str(), "xlsx" | "xls") {
        info.error = Some("binary Excel file (not SQL-parsed; inspect directly)".to_string());
        return info;
    }

    match load_records_from_file(path) {
        Ok((cols, rows)) => {
            info.rows = Some(rows.len());
            info.columns = cols;
        }
        Err(err) => {
            info.error = Some(format!("{err:#}"));
        }
    }
    info
}

fn resolve_loaded_tables(
    dir: &Path,
    inputs: &[String],
    datasets: &[String],
    all_dates: bool,
) -> Result<Vec<LoadedTable>> {
    let schemas = load_builtin_schemas().unwrap_or_default();
    let mut specs: Vec<(Option<String>, PathBuf)> = Vec::new();

    if !inputs.is_empty() {
        for raw in inputs {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            let (alias_opt, path_str) = match trimmed.split_once('=') {
                Some((a, p)) if !a.contains(['\\', '/']) && Path::new(p).exists() => {
                    (Some(sanitize_table_ident(a)), p)
                }
                _ => (None, trimmed),
            };
            let path = PathBuf::from(path_str);
            if path.is_dir() {
                for child in collect_dir_data_files(&path)? {
                    if is_tabular_parseable_ext(&child) {
                        specs.push((None, child));
                    }
                }
            } else if path.is_file() {
                specs.push((alias_opt, path));
            } else {
                bail!("input file not found: '{}'", path.display());
            }
        }
    } else if !datasets.is_empty() {
        let dir_files: Vec<PathBuf> = collect_dir_data_files(dir)?
            .into_iter()
            .filter(|p| is_tabular_parseable_ext(p))
            .collect();
        for ds in datasets {
            let ds_trim = ds.trim();
            if ds_trim.is_empty() {
                continue;
            }
            let matching = find_matching_files_for_dataset(ds_trim, &dir_files, &schemas);
            if matching.is_empty() {
                bail!(
                    "no CSV/JSON file matching '{ds_trim}' found in '{}'",
                    dir.display()
                );
            }
            if all_dates {
                for m in matching {
                    specs.push((None, m));
                }
            } else {
                specs.push((None, matching[0].clone()));
            }
        }
    } else {
        for child in collect_dir_data_files(dir)? {
            if is_tabular_parseable_ext(&child) {
                specs.push((None, child));
            }
        }
    }

    // Group files by resolved table name (latest file per prefix when !all_dates).
    let mut grouped: TableFileGroup = BTreeMap::new();
    let mut seen_prefixes: BTreeSet<String> = BTreeSet::new();
    for (alias_opt, path) in specs {
        let stem = path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let base_name = strip_date_suffix(&stem);
        if !all_dates && inputs.is_empty() && !seen_prefixes.insert(base_name.to_ascii_lowercase())
        {
            continue;
        }
        let matched = match_schema_for_name(&base_name, &schemas);
        let table_name = alias_opt.unwrap_or_else(|| {
            matched
                .as_ref()
                .and_then(|(_, s)| s.table.clone())
                .unwrap_or_else(|| sanitize_table_ident(&base_name))
        });
        let entry = grouped
            .entry(table_name)
            .or_insert_with(|| (matched.clone(), Vec::new()));
        entry.1.push(path);
    }

    let mut loaded = Vec::with_capacity(grouped.len());
    for (table_name, (matched, paths)) in grouped {
        validate_table_name(&table_name)?;
        let mut all_cols: Vec<String> = Vec::new();
        let mut col_set: BTreeSet<String> = BTreeSet::new();
        let mut all_rows: Vec<Map<String, Value>> = Vec::new();
        let mut source_files = Vec::with_capacity(paths.len());

        for p in &paths {
            source_files.push(p.display().to_string());
            let (cols, rows) = load_records_from_file(p)?;
            for c in cols {
                if col_set.insert(c.clone()) {
                    all_cols.push(c);
                }
            }
            all_rows.extend(rows);
        }

        let schema_opt = matched.as_ref().map(|(_, s)| s.clone());
        let typed_cols: Vec<(String, MemoryColKind)> = all_cols
            .iter()
            .map(|c| {
                let kind = infer_memory_col_kind(c, &all_rows, schema_opt.as_ref());
                (c.clone(), kind)
            })
            .collect();

        loaded.push(LoadedTable {
            dataset: matched.map(|(ds, _)| ds),
            schema: schema_opt,
            source_files,
            input: MemoryTableInput {
                table_name,
                columns: typed_cols,
                rows: all_rows,
            },
        });
    }

    Ok(loaded)
}

fn find_matching_files_for_dataset(
    name: &str,
    dir_files: &[PathBuf],
    schemas: &BTreeMap<String, DynamicSchemaDef>,
) -> Vec<PathBuf> {
    let want = name.trim().to_ascii_lowercase();
    let want_table = schemas
        .iter()
        .find(|(k, s)| {
            k.eq_ignore_ascii_case(&want)
                || s.table
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case(&want))
        })
        .and_then(|(_, s)| s.table.as_deref())
        .map(str::to_ascii_lowercase);

    dir_files
        .iter()
        .filter(|p| {
            let stem = p
                .file_stem()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
                .unwrap_or_default();
            let base = strip_date_suffix(&stem).to_ascii_lowercase();
            if base == want
                || stem == want
                || want_table
                    .as_deref()
                    .is_some_and(|t| base == t || stem == t)
            {
                return true;
            }
            if let Some((matched_ds, matched_schema)) = match_schema_for_name(&base, schemas) {
                let matched_tbl = matched_schema.table.as_deref().map(str::to_ascii_lowercase);
                return matched_ds.eq_ignore_ascii_case(&want)
                    || matched_tbl.as_deref() == Some(want.as_str())
                    || want_table
                        .as_deref()
                        .is_some_and(|t| matched_tbl.as_deref() == Some(t));
            }
            false
        })
        .cloned()
        .collect()
}

fn match_schema_for_name(
    base_name: &str,
    schemas: &BTreeMap<String, DynamicSchemaDef>,
) -> Option<(String, DynamicSchemaDef)> {
    let lower = base_name.trim().to_ascii_lowercase();
    for (ds, s) in schemas {
        if ds.eq_ignore_ascii_case(&lower)
            || s.table
                .as_deref()
                .is_some_and(|t| t.eq_ignore_ascii_case(&lower))
        {
            return Some((ds.clone(), s.clone()));
        }
    }

    // Match '<profile>_<table>' or '<profile>_<dataset>' using longest suffix so
    // e.g. 'shop1_project_stores' resolves to 'project_stores', never 'stores'.
    let mut best: Option<(usize, String, DynamicSchemaDef)> = None;
    for (ds, s) in schemas {
        let ds_lower = ds.to_ascii_lowercase();
        let ds_suffix = format!("_{ds_lower}");
        if lower.ends_with(&ds_suffix) {
            let score = ds_lower.len();
            if best.as_ref().is_none_or(|(b, _, _)| score > *b) {
                best = Some((score, ds.clone(), s.clone()));
            }
        }
        if let Some(tbl) = s.table.as_deref() {
            let tbl_lower = tbl.to_ascii_lowercase();
            let tbl_suffix = format!("_{tbl_lower}");
            if lower.ends_with(&tbl_suffix) {
                let score = tbl_lower.len();
                if best.as_ref().is_none_or(|(b, _, _)| score > *b) {
                    best = Some((score, ds.clone(), s.clone()));
                }
            }
        }
    }
    best.map(|(_, ds, s)| (ds, s))
}

fn strip_date_suffix(stem: &str) -> String {
    if let Some((prefix, tail)) = stem.rsplit_once('_')
        && !prefix.is_empty()
        && is_date_like_suffix(tail)
    {
        return prefix.to_string();
    }
    stem.to_string()
}

fn is_date_like_suffix(s: &str) -> bool {
    let bytes = s.as_bytes();
    (bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && s.chars().filter(|c| *c != '-').all(|c| c.is_ascii_digit()))
        || (bytes.len() == 8 && s.chars().all(|c| c.is_ascii_digit()))
}

fn sanitize_table_ident(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push('_');
        }
    }
    let trimmed = out.trim_matches('_');
    if trimmed.is_empty() {
        return "data_table".to_string();
    }
    if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        format!("t_{trimmed}")
    } else {
        trimmed.to_string()
    }
}

fn load_records_from_file(path: &Path) -> Result<ParsedRecords> {
    const DEFAULT_MAX_ANALYSIS_BYTES: u64 = 64 * 1024 * 1024;
    let max_bytes = std::env::var("AGENT_MEITUAN_MAX_ANALYSIS_BYTES")
        .ok()
        .map(|raw| {
            raw.parse::<u64>()
                .with_context(|| "AGENT_MEITUAN_MAX_ANALYSIS_BYTES must be an unsigned byte count")
        })
        .transpose()?
        .unwrap_or(DEFAULT_MAX_ANALYSIS_BYTES);
    let file_bytes = fs::metadata(path)
        .with_context(|| format!("failed to inspect '{}'", path.display()))?
        .len();
    if file_bytes > max_bytes {
        bail!(
            "input '{}' is {} bytes, above the analysis limit {} bytes; split/filter the file or set AGENT_MEITUAN_MAX_ANALYSIS_BYTES",
            path.display(),
            file_bytes,
            max_bytes
        );
    }
    let bytes = fs::read(path).with_context(|| format!("failed to read '{}'", path.display()))?;
    let text = decode_utf8_payload(&bytes)?;
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    if trimmed.is_empty() {
        return Ok((Vec::new(), Vec::new()));
    }

    let is_json = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        || trimmed.starts_with('[')
        || trimmed.starts_with('{');

    if is_json {
        let val: Value = serde_json::from_str(trimmed)
            .with_context(|| format!("invalid JSON file '{}'", path.display()))?;
        let arr = match val {
            Value::Array(items) => items,
            Value::Object(mut obj) => {
                if let Some(Value::Array(items)) = obj
                    .remove("rows")
                    .or_else(|| obj.remove("items"))
                    .or_else(|| obj.remove("data"))
                {
                    items
                } else {
                    vec![Value::Object(obj)]
                }
            }
            _ => bail!(
                "JSON file '{}' must contain an object or array",
                path.display()
            ),
        };
        let mut cols = Vec::new();
        let mut seen = BTreeSet::new();
        let mut rows = Vec::with_capacity(arr.len());
        for item in arr {
            if let Value::Object(map) = item {
                for k in map.keys() {
                    if seen.insert(k.clone()) {
                        cols.push(k.clone());
                    }
                }
                rows.push(map);
            }
        }
        return Ok((cols, rows));
    }

    let values = parse_csv_to_json_array(trimmed)
        .with_context(|| format!("failed to parse CSV file '{}'", path.display()))?;
    let mut cols = Vec::new();
    let mut seen = BTreeSet::new();
    let mut rows = Vec::with_capacity(values.len());
    for item in values {
        if let Value::Object(map) = item {
            for k in map.keys() {
                if seen.insert(k.clone()) {
                    cols.push(k.clone());
                }
            }
            rows.push(map);
        }
    }
    Ok((cols, rows))
}

fn infer_memory_col_kind(
    col_name: &str,
    rows: &[Map<String, Value>],
    schema: Option<&DynamicSchemaDef>,
) -> MemoryColKind {
    if let Some(s) = schema
        && let Some(col_def) = s.columns.iter().find(|c| c.name == col_name)
    {
        return match col_def.col_type {
            ColumnType::Int | ColumnType::Bool => MemoryColKind::Integer,
            ColumnType::Float => MemoryColKind::Real,
            ColumnType::String | ColumnType::Text => MemoryColKind::Text,
        };
    }

    let lower = col_name.to_ascii_lowercase();
    if lower == "show" {
        return MemoryColKind::Integer;
    }
    if lower.ends_with("_id")
        || lower == "id"
        || lower.ends_with("_no")
        || lower.ends_with("_code")
        || lower.contains("date")
        || lower.contains("time")
        || lower.contains("phone")
    {
        return MemoryColKind::Text;
    }

    let mut saw_non_empty = false;
    let mut all_int_or_bool = true;
    let mut all_float = true;

    for row in rows {
        let Some(val) = row.get(col_name) else {
            continue;
        };
        match val {
            Value::Null => {}
            Value::Bool(_) => {
                saw_non_empty = true;
            }
            Value::Number(n) => {
                saw_non_empty = true;
                if n.as_i64().is_none() {
                    all_int_or_bool = false;
                }
            }
            Value::String(s) => {
                let t = s.trim();
                if t.is_empty() {
                    continue;
                }
                saw_non_empty = true;
                if t.eq_ignore_ascii_case("true") || t.eq_ignore_ascii_case("false") {
                    continue;
                }
                // Preserve leading-zero strings like "0123" as TEXT.
                if t.len() > 1 && t.starts_with('0') && t.chars().all(|c| c.is_ascii_digit()) {
                    return MemoryColKind::Text;
                }
                let cleaned = t.replace(',', "");
                if cleaned.parse::<i64>().is_err() {
                    all_int_or_bool = false;
                }
                if cleaned.trim_end_matches('%').parse::<f64>().is_err() {
                    all_float = false;
                }
            }
            _ => return MemoryColKind::Text,
        }
    }

    if !saw_non_empty {
        MemoryColKind::Text
    } else if all_int_or_bool {
        MemoryColKind::Integer
    } else if all_float {
        MemoryColKind::Real
    } else {
        MemoryColKind::Text
    }
}

#[allow(clippy::too_many_arguments)]
fn build_flag_sql(
    table: &str,
    columns: &[String],
    where_clause: Option<&str>,
    group_by: &[String],
    metrics: &[String],
    sort: Option<&str>,
    desc: bool,
    limit: u32,
) -> Result<String> {
    let valid_table = validate_table_name(table)?;
    let select_list = if !group_by.is_empty() {
        let mut parts: Vec<String> = group_by
            .iter()
            .map(|c| c.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        parts.push("COUNT(*) AS row_count".to_string());
        for m in metrics {
            let trimmed = m.trim();
            if !trimmed.is_empty() {
                parts.push(trimmed.to_string());
            }
        }
        parts.join(", ")
    } else if columns.is_empty() {
        "*".to_string()
    } else {
        columns
            .iter()
            .map(|c| c.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ")
    };

    let mut sql = format!("SELECT {select_list} FROM {valid_table}");
    if let Some(w) = where_clause.map(str::trim).filter(|s| !s.is_empty()) {
        sql.push_str(&format!(" WHERE {w}"));
    }
    if !group_by.is_empty() {
        let gb = group_by
            .iter()
            .map(|c| c.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join(", ");
        sql.push_str(&format!(" GROUP BY {gb}"));
    }
    if let Some(s) = sort.map(str::trim).filter(|s| !s.is_empty()) {
        let dir = if desc { "DESC" } else { "ASC" };
        sql.push_str(&format!(" ORDER BY {s} {dir}"));
    }
    let clamped = limit.clamp(1, 100_000);
    sql.push_str(&format!(" LIMIT {clamped}"));
    validate_readonly_sql(&sql)
}

fn profile_table(tbl: &LoadedTable, rows: &[Map<String, Value>]) -> Value {
    let mut numeric_stats = Vec::new();
    let mut category_stats = Vec::new();
    let mut date_ranges = BTreeMap::new();

    for (col_name, kind) in &tbl.input.columns {
        let desc = tbl
            .schema
            .as_ref()
            .and_then(|s| s.columns.iter().find(|c| c.name == *col_name))
            .and_then(|c| c.description.clone());

        match kind {
            MemoryColKind::Integer | MemoryColKind::Real => {
                if col_name.eq_ignore_ascii_case("show") {
                    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                    for r in rows {
                        if let Some(v) = r.get(col_name) {
                            let label = match v {
                                Value::Bool(true) => "true (营业中)".to_string(),
                                Value::Bool(false) => "false (未展示)".to_string(),
                                Value::String(s) if s == "1" || s.eq_ignore_ascii_case("true") => {
                                    "true (营业中)".to_string()
                                }
                                Value::String(s) if s == "0" || s.eq_ignore_ascii_case("false") => {
                                    "false (未展示)".to_string()
                                }
                                Value::Null => continue,
                                other => other.to_string(),
                            };
                            *counts.entry(label).or_insert(0) += 1;
                        }
                    }
                    category_stats.push(build_category_stats(col_name, desc, rows.len(), counts));
                    continue;
                }
                let mut count = 0usize;
                let mut sum = 0.0f64;
                let mut min = f64::INFINITY;
                let mut max = f64::NEG_INFINITY;
                for r in rows {
                    if let Some(num) = r.get(col_name).and_then(value_to_f64) {
                        count += 1;
                        sum += num;
                        if num < min {
                            min = num;
                        }
                        if num > max {
                            max = num;
                        }
                    }
                }
                if count > 0 {
                    numeric_stats.push(NumericColumnStats {
                        column: col_name.clone(),
                        description: desc,
                        non_null: count,
                        sum: round2(sum),
                        avg: round2(sum / count as f64),
                        min: round2(min),
                        max: round2(max),
                    });
                }
            }
            MemoryColKind::Text => {
                let lower = col_name.to_ascii_lowercase();
                if lower.contains("date") || lower.contains("time") {
                    let mut vals: Vec<String> = rows
                        .iter()
                        .filter_map(|r| r.get(col_name).and_then(|v| v.as_str()))
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    vals.sort();
                    if let (Some(first), Some(last)) = (vals.first(), vals.last()) {
                        date_ranges.insert(col_name.clone(), json!({ "min": first, "max": last }));
                    }
                }
                let mut counts: BTreeMap<String, usize> = BTreeMap::new();
                for r in rows {
                    let raw = match r.get(col_name) {
                        None | Some(Value::Null) => continue,
                        Some(Value::String(s)) => s.trim().to_string(),
                        Some(other) => other.to_string(),
                    };
                    if raw.is_empty() {
                        continue;
                    }
                    *counts.entry(raw).or_insert(0) += 1;
                }
                if !counts.is_empty() && counts.len() <= 30 {
                    category_stats.push(build_category_stats(col_name, desc, rows.len(), counts));
                }
            }
        }
    }

    json!({
        "table": tbl.input.table_name,
        "dataset": tbl.dataset,
        "description": tbl.schema.as_ref().and_then(|s| s.description.clone()),
        "sources": tbl.source_files,
        "row_count": rows.len(),
        "column_count": tbl.input.columns.len(),
        "date_ranges": date_ranges,
        "numeric_columns": numeric_stats,
        "category_columns": category_stats,
    })
}

fn build_category_stats(
    col_name: &str,
    description: Option<String>,
    total_rows: usize,
    counts: BTreeMap<String, usize>,
) -> CategoryColumnStats {
    let distinct_count = counts.len();
    let mut pairs: Vec<(String, usize)> = counts.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let top_values = pairs
        .into_iter()
        .take(5)
        .map(|(value, count)| CategoryBucket {
            value,
            count,
            pct: if total_rows == 0 {
                0.0
            } else {
                round2(count as f64 * 100.0 / total_rows as f64)
            },
        })
        .collect();
    CategoryColumnStats {
        column: col_name.to_string(),
        description,
        distinct_count,
        top_values,
    }
}

fn value_to_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.replace(',', "").trim_end_matches('%').parse::<f64>().ok()
            }
        }
        _ => None,
    }
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn resolve_format(
    explicit: AnalyzeOutputFormat,
    out_path: Option<&Path>,
    as_json: bool,
) -> AnalyzeOutputFormat {
    if explicit != AnalyzeOutputFormat::Auto {
        return explicit;
    }
    if as_json {
        return AnalyzeOutputFormat::Json;
    }
    if let Some(ext) = out_path
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
    {
        return match ext.as_str() {
            "csv" => AnalyzeOutputFormat::Csv,
            "md" | "markdown" => AnalyzeOutputFormat::Markdown,
            "json" => AnalyzeOutputFormat::Json,
            _ => AnalyzeOutputFormat::Table,
        };
    }
    AnalyzeOutputFormat::Table
}

fn emit_tabular_result(
    meta: &Value,
    rows: &[Map<String, Value>],
    fmt: AnalyzeOutputFormat,
    out_path: Option<&Path>,
    as_json: bool,
) -> Result<()> {
    let rendered = match fmt {
        AnalyzeOutputFormat::Json => serde_json::to_string_pretty(meta)?,
        AnalyzeOutputFormat::Csv => format_rows_csv(rows),
        AnalyzeOutputFormat::Markdown => format_rows_markdown(rows),
        AnalyzeOutputFormat::Table | AnalyzeOutputFormat::Auto => format_rows_markdown(rows),
    };

    if let Some(path) = out_path {
        write_text_output(path, &rendered)?;
        if as_json {
            let receipt = json!({
                "ok": true,
                "saved_file": path.display().to_string(),
                "bytes": rendered.len(),
                "rows": rows.len(),
            });
            println!("{}", serde_json::to_string_pretty(&receipt)?);
        } else {
            println!("Saved {} row(s) to {}", rows.len(), path.display());
        }
        return Ok(());
    }

    println!("{rendered}");
    Ok(())
}

fn emit_structured_output(
    json_val: &Value,
    markdown_text: &str,
    fmt: AnalyzeOutputFormat,
    out_path: Option<&Path>,
    as_json: bool,
) -> Result<()> {
    let rendered = match fmt {
        AnalyzeOutputFormat::Json => serde_json::to_string_pretty(json_val)?,
        AnalyzeOutputFormat::Markdown | AnalyzeOutputFormat::Table | AnalyzeOutputFormat::Auto => {
            markdown_text.to_string()
        }
        AnalyzeOutputFormat::Csv => {
            let rows = flatten_report_kpi_rows(json_val);
            format_rows_csv(&rows)
        }
    };

    if let Some(path) = out_path {
        write_text_output(path, &rendered)?;
        if as_json {
            let receipt = json!({
                "ok": true,
                "saved_file": path.display().to_string(),
                "bytes": rendered.len(),
            });
            println!("{}", serde_json::to_string_pretty(&receipt)?);
        } else {
            println!("Saved report to {}", path.display());
        }
        return Ok(());
    }

    println!("{rendered}");
    Ok(())
}

fn write_text_output(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create output directory '{}'", parent.display()))?;
    }
    fs::write(path, text.as_bytes())
        .with_context(|| format!("failed to write '{}'", path.display()))
}

fn format_rows_csv(rows: &[Map<String, Value>]) -> String {
    let Some(first) = rows.first() else {
        return String::new();
    };
    let headers: Vec<&str> = first.keys().map(String::as_str).collect();
    let mut lines = Vec::with_capacity(rows.len() + 1);
    lines.push(
        headers
            .iter()
            .map(|h| csv_escape(h))
            .collect::<Vec<_>>()
            .join(","),
    );
    for row in rows {
        let cells: Vec<String> = headers
            .iter()
            .map(|h| match row.get(*h) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => csv_escape(s),
                Some(other) => csv_escape(&other.to_string()),
            })
            .collect();
        lines.push(cells.join(","));
    }
    lines.join("\n")
}

fn format_rows_markdown(rows: &[Map<String, Value>]) -> String {
    let Some(first) = rows.first() else {
        return "(0 rows)".to_string();
    };
    let headers: Vec<&str> = first.keys().map(String::as_str).collect();
    let mut out = String::new();
    out.push_str("| ");
    out.push_str(&headers.join(" | "));
    out.push_str(" |\n| ");
    out.push_str(&vec!["---"; headers.len()].join(" | "));
    out.push_str(" |\n");
    for row in rows {
        let cells: Vec<String> = headers
            .iter()
            .map(|h| match row.get(*h) {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(s)) => s.replace('|', "\\|").replace('\n', " "),
                Some(other) => other.to_string(),
            })
            .collect();
        out.push_str("| ");
        out.push_str(&cells.join(" | "));
        out.push_str(" |\n");
    }
    out
}

fn format_summary_markdown(val: &Value) -> String {
    let mut out = String::from("# CSV 数据汇总分析\n\n");
    let Some(summaries) = val.get("summaries").and_then(|v| v.as_array()) else {
        return out;
    };
    for s in summaries {
        let table = s["table"].as_str().unwrap_or("table");
        let rows = s["row_count"].as_u64().unwrap_or(0);
        let cols = s["column_count"].as_u64().unwrap_or(0);
        out.push_str(&format!("## {table}（{rows} 行 / {cols} 列）\n"));
        if let Some(desc) = s["description"].as_str() {
            out.push_str(&format!("- 说明：{desc}\n"));
        }
        if let Some(nums) = s["numeric_columns"].as_array()
            && !nums.is_empty()
        {
            out.push_str("\n| 数值字段 | 中文说明 | 有效条数 | 合计 | 均值 | 最小 | 最大 |\n");
            out.push_str("| :--- | :--- | ---: | ---: | ---: | ---: | ---: |\n");
            for n in nums {
                out.push_str(&format!(
                    "| {} | {} | {} | {} | {} | {} | {} |\n",
                    n["column"].as_str().unwrap_or(""),
                    n["description"].as_str().unwrap_or(""),
                    n["non_null"],
                    n["sum"],
                    n["avg"],
                    n["min"],
                    n["max"]
                ));
            }
        }
        if let Some(cats) = s["category_columns"].as_array()
            && !cats.is_empty()
        {
            out.push_str("\n**高频分布**：\n");
            for c in cats {
                let top_str = c["top_values"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .map(|b| {
                                format!(
                                    "{} ({}, {}%)",
                                    b["value"].as_str().unwrap_or(""),
                                    b["count"],
                                    b["pct"]
                                )
                            })
                            .collect::<Vec<_>>()
                            .join("，")
                    })
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- `{}`（去重 {}）：{}\n",
                    c["column"].as_str().unwrap_or(""),
                    c["distinct_count"],
                    top_str
                ));
            }
        }
        out.push('\n');
    }
    out
}

fn format_preset_report_markdown(report: &Value) -> String {
    let mut out = String::from("# 美团数据统计分析报表\n\n");
    out.push_str(&format!(
        "- 数据目录：`{}`\n",
        report["dir"].as_str().unwrap_or("./downloads")
    ));
    if let Some(d) = report["date_filter"].as_str() {
        out.push_str(&format!("- 统计日期筛选：`{d}`\n"));
    }
    if let Some(scope) = report.get("store_scope").filter(|v| !v.is_null()) {
        out.push_str(&format!(
            "\n## 报表门店范围\n\n纳入 {} 家，排除 {} 家。\n\n{}\n\n",
            scope["included_store_count"],
            scope["excluded_store_count"],
            scope["rule"].as_str().unwrap_or_default()
        ));
        for (key, title) in [
            ("included_stores", "纳入门店"),
            ("excluded_stores", "排除门店"),
        ] {
            if let Some(rows) = scope[key].as_array() {
                let rows: Vec<Map<String, Value>> =
                    rows.iter().filter_map(|v| v.as_object().cloned()).collect();
                out.push_str(&format!("### {title}\n\n"));
                out.push_str(&format_rows_markdown(&rows));
                out.push('\n');
            }
        }
        if let Some(tables) = scope["unfilterable_tables_excluded"]
            .as_array()
            .filter(|v| !v.is_empty())
        {
            out.push_str(&format!(
                "无法按门店筛选，已排除的数据表：{}。\n\n",
                tables
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("、")
            ));
        }
    }
    if let Some(kpis) = report["kpis"].as_array()
        && !kpis.is_empty()
    {
        out.push_str("\n## 核心 KPI 概览\n\n| 指标 | 数值 |\n| :--- | ---: |\n");
        for k in kpis {
            out.push_str(&format!(
                "| {} | {} |\n",
                k["metric"].as_str().unwrap_or(""),
                k["value"]
            ));
        }
    }
    if let Some(sections) = report["sections"].as_array() {
        for sec in sections {
            out.push_str(&format!(
                "\n## {}\n\n",
                sec["title"].as_str().unwrap_or("分析板块")
            ));
            if let Some(notes) = sec.get("notes").and_then(Value::as_array) {
                for note in notes.iter().filter_map(Value::as_str) {
                    out.push_str(&format!("- {note}\n"));
                }
                out.push('\n');
            }
            for key in [
                "offline_or_unknown",
                "by_city",
                "lowest_stores",
                "high_mid_bad_stores",
                "recent_low_reviews",
                "by_date",
                "voucher_summary",
                "rows",
                "by_store",
            ] {
                if let Some(arr) = sec.get(key).and_then(|v| v.as_array())
                    && !arr.is_empty()
                {
                    let rows: Vec<Map<String, Value>> =
                        arr.iter().filter_map(|v| v.as_object().cloned()).collect();
                    out.push_str(&format_rows_markdown(&rows));
                    out.push('\n');
                }
            }
        }
    }
    out
}

fn flatten_report_kpi_rows(report: &Value) -> Vec<Map<String, Value>> {
    report
        .get("kpis")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_object().cloned()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn store_scope_does_not_multiply_sales_by_package_coverage() {
        let dir =
            std::env::temp_dir().join(format!("agent_meituan_scope_test_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("voucher_sales.csv"),
            "account_profile,voucher_id,order_no,product_id,project_name,verify_poi_id,verify_poi_name,buy_time,status,sale_price,refund_money\nshop,v1,o1,2720958410,草莓套餐,001,经营店,1796659200,3,100,0\nshop,v2,o1,2720958410,草莓套餐,002,关联店,1796659201,3,40,0\nshop,v3,o2,2720958410,草莓套餐,,,1796659202,1,20,0\nshop,v4,o3,2720958410,草莓套餐,001,经营店,1796745600,1,30,0\nother,v5,o4,2720958410,草莓套餐,001,经营店,1796659200,3,500,0\n").unwrap();
        fs::write(
            dir.join("scope.csv"),
            "account_profile,poi_id,include_report\nshop,001,1\nshop,001,1\nshop,002,0\n",
        )
        .unwrap();
        let inputs = vec![
            format!("voucher_sales={}", dir.join("voucher_sales.csv").display()),
            format!("scope={}", dir.join("scope.csv").display()),
        ];
        let sql = "SELECT v.product_id, MAX(v.project_name) AS project_name, COUNT(*) AS sale_records, SUM(v.sale_price - v.refund_money) AS net_sale FROM voucher_sales v WHERE v.account_profile = 'shop' AND CAST(v.buy_time AS INTEGER) >= 1796659200 AND CAST(v.buy_time AS INTEGER) < 1796745600 AND EXISTS (SELECT 1 FROM scope s WHERE s.account_profile = v.account_profile AND s.poi_id = v.verify_poi_id AND s.include_report = 1) GROUP BY v.product_id";
        let result = query_report_value(
            &dir,
            &inputs,
            &[],
            false,
            Some(sql),
            &[],
            None,
            &[],
            &[],
            None,
            false,
            100,
        )
        .await
        .unwrap();
        assert_eq!(result["rows"][0]["product_id"], "2720958410");
        assert_eq!(result["rows"][0]["project_name"], "草莓套餐");
        assert_eq!(result["rows"][0]["sale_records"], 1);
        assert_eq!(result["rows"][0]["net_sale"], 100.0);
        let outside = sql.replace("AND EXISTS", "AND NOT EXISTS");
        let result = query_report_value(
            &dir,
            &inputs,
            &[],
            false,
            Some(&outside),
            &[],
            None,
            &[],
            &[],
            None,
            false,
            100,
        )
        .await
        .unwrap();
        assert_eq!(result["rows"][0]["sale_records"], 2);
        assert_eq!(result["rows"][0]["net_sale"], 60.0);
        let report = preset_report_value(
            &dir,
            &inputs,
            AnalyzeReportKind::Profit,
            false,
            Some("2026-12-08"),
            10,
        )
        .await
        .unwrap();
        assert!(
            report["markdown"]
                .as_str()
                .unwrap()
                .contains("日期筛选未应用于 voucher_summary")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn analyzes_joins_summarizes_and_reports_over_csv_files() {
        let dir =
            std::env::temp_dir().join(format!("agent_meituan_analyze_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        fs::write(
            dir.join("stores_2026-12-08.csv"),
            "poi_id,store_name,city_name,status\n-1,全部,,0\n00123,旗舰一店,上海,1\n00456,科技二店,北京,0\n",
        )
        .unwrap();
        fs::write(
            dir.join("store_statuses_2026-12-08.csv"),
            "shop_id,show,platform_status_message\n00123,true,营业中\n00456,false,门店休息\n",
        )
        .unwrap();
        fs::write(
            dir.join("profit_details_2026-12-08.csv"),
            "report_date,item_name,order_count,consume_count,real_payed,due_amount,biz_cost,service_fee,refund_amount\n2026-12-08,旗舰一店,10,8,1000,850,50,100,20\n",
        )
        .unwrap();

        let files_val = files_report_value(&dir, &[]).unwrap();
        assert_eq!(files_val["count"], 3);

        // JOIN stores + store_statuses via SQL directly on CSV files (preserving leading zeros on poi_id/shop_id!).
        let join_val = query_report_value(
            &dir,
            &[],
            &[],
            false,
            Some(
                "SELECT s.poi_id, s.store_name, st.show, st.platform_status_message \
                 FROM stores s LEFT JOIN store_statuses st ON s.poi_id = st.shop_id \
                 WHERE s.poi_id != '-1' ORDER BY s.poi_id",
            ),
            &[],
            None,
            &[],
            &[],
            None,
            false,
            50,
        )
        .await
        .unwrap();
        assert_eq!(join_val["count"], 2);
        assert_eq!(join_val["rows"][0]["poi_id"], "00123");
        assert_eq!(join_val["rows"][0]["show"], 1);
        assert_eq!(join_val["rows"][1]["poi_id"], "00456");
        assert_eq!(join_val["rows"][1]["show"], 0);

        // Summary + group-by without raw SQL.
        let sum_val =
            summary_report_value(&dir, &[], &["profit".to_string()], false, None, &[], &[])
                .await
                .unwrap();
        assert_eq!(sum_val["summaries"][0]["table"], "profit_details");
        assert_eq!(sum_val["summaries"][0]["row_count"], 1);

        fs::write(
            dir.join("feedbacks_2026-12-08.csv"),
            "feedback_id,poi_id,poi_name,score,reply_count,add_time,content\nf1,00123,旗舰一店,3.5,0,2026-12-08,一般\nf2,00123,旗舰一店,4.0,1,2026-12-08,不错\nf3,00123,旗舰一店,5.0,1,2026-12-08,很好\n",
        )
        .unwrap();
        fs::write(
            dir.join("voucher_sales_2026-12-08.csv"),
            "voucher_id,verify_poi_id,status,buy_time,sale_price,settle_price,refund_money\nv1,00123,3,1796600000,100,90,0\nv2,,4,1796600001,68,68,68\n",
        )
        .unwrap();

        // Auto statistical report across all CSVs in directory.
        let rep_val = preset_report_value(&dir, &[], AnalyzeReportKind::Auto, false, None, 10)
            .await
            .unwrap();
        assert_eq!(rep_val["ok"], true);
        let fb_sec = rep_val["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "feedback")
            .unwrap();
        assert_eq!(fb_sec["detail_stats"]["good_reviews"], 2);
        assert_eq!(fb_sec["detail_stats"]["mid_bad_reviews"], 1);
        assert_eq!(fb_sec["detail_stats"]["good_rate_pct"], 66.67);
        let profit_sec = rep_val["sections"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "profit")
            .unwrap();
        assert_eq!(profit_sec["voucher_summary"][0]["valid_vouchers"], 1);
        assert_eq!(profit_sec["voucher_summary"][0]["refunded_vouchers"], 1);
        assert_eq!(profit_sec["voucher_summary"][0]["net_sale"], 100.0);
        let md = rep_val["markdown"].as_str().unwrap();
        assert!(md.contains("门店列表与营业状态巡检"));
        assert!(md.contains("经营宝核销收益与售卖统计"));
        assert!(md.contains("套餐适用门店不是经营门店名单"));
        assert!(md.contains("财务售价总额(元)"));
        assert!(!md.contains("顾客实付总额(元)"));
        assert!(md.contains("00456"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn matches_prefixed_profile_csv_names_by_longest_suffix() {
        let schemas = load_builtin_schemas().unwrap();
        let (ds1, s1) = match_schema_for_name("mcp_shop_stores", &schemas).unwrap();
        assert_eq!(ds1, "store");
        assert_eq!(s1.table.as_deref(), Some("stores"));

        let (ds2, s2) = match_schema_for_name("mcp_shop_project_stores", &schemas).unwrap();
        assert_eq!(ds2, "project_stores");
        assert_eq!(s2.table.as_deref(), Some("project_stores"));

        let files = vec![
            PathBuf::from("mcp_shop_stores_2026-12-08.csv"),
            PathBuf::from("mcp_shop_project_stores_2026-12-08.csv"),
        ];
        let store_only = find_matching_files_for_dataset("store", &files, &schemas);
        assert_eq!(
            store_only,
            vec![PathBuf::from("mcp_shop_stores_2026-12-08.csv")]
        );
    }
}
