use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::models::{
    DatasetKind, InputFormat, extract_record_array, parse_csv_to_json_array, validate_table_name,
};
use crate::schema::SqlDialect;
use crate::template::TemplateContext;

include!(concat!(env!("OUT_DIR"), "/embedded_schemas.rs"));

#[derive(Deserialize)]
struct BuiltinResourceFile {
    #[serde(default)]
    dataset: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    channel_label: Option<String>,
    #[serde(default)]
    vars: BTreeMap<String, String>,
    #[serde(default)]
    schema: Option<DynamicSchemaDef>,
    #[serde(default)]
    schemas: BTreeMap<String, DynamicSchemaDef>,
    #[serde(default)]
    target: Option<Value>,
    #[serde(default)]
    targets: Vec<Value>,
    #[serde(default)]
    notifications: Vec<Value>,
}

#[derive(Deserialize)]
struct BuiltinSchemaDoc {
    #[serde(default)]
    schemas: BTreeMap<String, DynamicSchemaDef>,
}

fn find_schemas_subdir(base: &Path) -> Option<PathBuf> {
    let direct = base.join("schemas");
    if direct.is_dir() {
        return Some(direct);
    }
    if base.is_dir()
        && fs::read_dir(base).ok()?.any(|entry| {
            entry
                .ok()
                .map(|e| e.path().extension().and_then(|ext| ext.to_str()) == Some("json"))
                .unwrap_or(false)
        })
    {
        return Some(base.to_path_buf());
    }
    None
}

/// Discovers the default root `resources/schemas` directory if present on disk.
/// Checks `AGENT_MEITUAN_RESOURCES_DIR`, then ancestor directories of `cwd` and `current_exe()`.
pub fn builtin_resources_dir() -> Option<PathBuf> {
    if let Some(env_dir) = env::var_os("AGENT_MEITUAN_RESOURCES_DIR")
        && !env_dir.is_empty()
        && let Some(found) = find_schemas_subdir(Path::new(&env_dir))
    {
        return Some(found);
    }

    for anchor in [env::current_dir().ok(), env::current_exe().ok()]
        .into_iter()
        .flatten()
    {
        let start = if anchor.is_file() {
            anchor.parent().unwrap_or(&anchor)
        } else {
            &anchor
        };
        for ancestor in start.ancestors().take(7) {
            let candidate = ancestor.join("resources").join("schemas");
            if candidate.is_dir() {
                return Some(candidate);
            }
        }
    }
    None
}

fn merge_resource_entry(
    file_name: &str,
    raw: &str,
    vars: &mut BTreeMap<String, String>,
    schemas: &mut BTreeMap<String, DynamicSchemaDef>,
    targets: &mut Vec<Value>,
    notifications: &mut Vec<Value>,
) -> Result<()> {
    let parsed: BuiltinResourceFile = serde_json::from_str(raw)
        .with_context(|| format!("invalid resource JSON '{file_name}'"))?;

    vars.extend(parsed.vars);

    let default_key = parsed.dataset.clone().or_else(|| {
        Path::new(file_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::to_string)
    });

    if let Some(mut schema) = parsed.schema {
        let key = default_key
            .clone()
            .filter(|s| !s.trim().is_empty())
            .with_context(|| {
                format!("resource '{file_name}' defines 'schema' without a dataset name")
            })?;
        if schema.description.is_none() {
            schema.description = parsed.description.clone();
        }
        schemas.insert(key, schema);
    }

    for (k, v) in parsed.schemas {
        schemas.insert(k, v);
    }

    let apply_target_defaults = |target: &mut Value| {
        if let Some(obj) = target.as_object_mut() {
            if !obj.contains_key("dataset")
                && !obj.contains_key("schema")
                && let Some(key) = &default_key
            {
                obj.insert("dataset".to_string(), Value::String(key.clone()));
            }
            if !obj.contains_key("channel")
                && let Some(ch) = &parsed.channel
            {
                obj.insert("channel".to_string(), Value::String(ch.clone()));
            }
            if !obj.contains_key("channel_label")
                && let Some(label) = &parsed.channel_label
            {
                obj.insert("channel_label".to_string(), Value::String(label.clone()));
            }
        }
    };

    if let Some(mut target) = parsed.target {
        apply_target_defaults(&mut target);
        targets.push(target);
    }

    for mut target in parsed.targets {
        apply_target_defaults(&mut target);
        targets.push(target);
    }
    notifications.extend(parsed.notifications);
    Ok(())
}

fn assemble_manifest_value<'a>(
    entries: impl IntoIterator<Item = (&'a str, String)>,
) -> Result<Value> {
    let mut vars = BTreeMap::new();
    let mut schemas = BTreeMap::new();
    let mut targets = Vec::new();
    let mut notifications = Vec::new();

    for (name, raw) in entries {
        merge_resource_entry(
            name,
            &raw,
            &mut vars,
            &mut schemas,
            &mut targets,
            &mut notifications,
        )?;
    }

    let mut root = Map::new();
    root.insert("vars".to_string(), serde_json::to_value(vars)?);
    root.insert("schemas".to_string(), serde_json::to_value(schemas)?);
    root.insert("targets".to_string(), Value::Array(targets));
    if !notifications.is_empty() {
        root.insert("notifications".to_string(), Value::Array(notifications));
    }
    Ok(Value::Object(root))
}

/// Loads and merges all per-type `*.json` resource files from `dir` into a unified manifest JSON value.
pub fn load_builtin_manifest_from_dir(dir: &Path) -> Result<Value> {
    let mut files = Vec::new();
    for entry in fs::read_dir(dir)
        .with_context(|| format!("failed to read resource directory '{}'", dir.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !path.is_file() || path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(name) = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if name.starts_with('.') {
            continue;
        }
        files.push((name, path));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    let mut loaded = Vec::with_capacity(files.len());
    for (name, path) in &files {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read resource file '{}'", path.display()))?;
        loaded.push((name.as_str(), raw));
    }
    assemble_manifest_value(loaded)
}

/// Loads the built-in manifest JSON from the root `resources/schemas` directory if available,
/// falling back to the compile-time embedded per-type resource files.
pub fn load_builtin_manifest_value() -> Result<Value> {
    if let Some(dir) = builtin_resources_dir() {
        return load_builtin_manifest_from_dir(&dir);
    }
    assemble_manifest_value(
        EMBEDDED_SCHEMA_RESOURCES
            .iter()
            .map(|(name, raw)| (*name, (*raw).to_string())),
    )
}

/// Returns the formatted JSON string of the built-in manifest loaded from `resources/schemas`.
pub fn load_builtin_manifest_json() -> Result<String> {
    serde_json::to_string_pretty(&load_builtin_manifest_value()?)
        .context("failed to serialize built-in manifest JSON")
}

/// Loads built-in schemas from `resources/schemas` (with embedded fallback).
pub fn load_builtin_schemas() -> Result<BTreeMap<String, DynamicSchemaDef>> {
    let val = load_builtin_manifest_value()?;
    let doc: BuiltinSchemaDoc = serde_json::from_value(val)
        .context("built-in schema resources must contain a valid 'schemas' object")?;
    Ok(doc.schemas)
}

pub fn builtin_schemas() -> &'static BTreeMap<String, DynamicSchemaDef> {
    static CACHE: OnceLock<BTreeMap<String, DynamicSchemaDef>> = OnceLock::new();
    CACHE.get_or_init(|| load_builtin_schemas().expect("built-in schema resources must be valid"))
}

pub fn builtin_schema_for(kind: DatasetKind) -> DynamicSchemaDef {
    builtin_schemas()
        .get(kind.cli_name())
        .cloned()
        .expect("every DatasetKind must exist in resources/schemas")
}

const RESERVED_COLUMNS: &[&str] = &["record_key", "account_profile", "raw_json", "synced_at"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ColumnType {
    String,
    Text,
    Int,
    Float,
    Bool,
}

fn default_col_type() -> ColumnType {
    ColumnType::String
}

fn default_nullable() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicColumnDef {
    pub name: String,
    #[serde(rename = "type", default = "default_col_type")]
    pub col_type: ColumnType,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default = "default_nullable")]
    pub nullable: bool,
    #[serde(default)]
    pub strip_prefix: Option<String>,
    #[serde(default)]
    pub strip_suffix: Option<String>,
    #[serde(default)]
    pub extract_number: bool,
    #[serde(default)]
    pub split_delimiter: Option<String>,
    #[serde(default)]
    pub split_index: Option<usize>,
    #[serde(default)]
    pub scale: Option<f64>,
    #[serde(default)]
    pub map: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DynamicSchemaDef {
    #[serde(default)]
    pub table: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub key_fields: Vec<String>,
    pub columns: Vec<DynamicColumnDef>,
}

fn escape_sql_comment_literal(raw: &str) -> String {
    raw.replace(['\r', '\n'], " ").replace('\'', "''")
}

fn sanitize_sqlite_line_comment(raw: &str) -> String {
    raw.replace(['\r', '\n'], " ")
}

impl DynamicSchemaDef {
    pub fn validate(&self, schema_key: &str) -> Result<String> {
        let table = validate_table_name(self.table.as_deref().unwrap_or(schema_key))?;
        if self.columns.is_empty() {
            bail!("schema '{schema_key}' must define at least one column");
        }
        for col in &self.columns {
            let name = validate_table_name(&col.name)?;
            if RESERVED_COLUMNS.contains(&name.as_str()) {
                bail!(
                    "column '{name}' in schema '{schema_key}' is reserved (record_key, account_profile, raw_json, synced_at are added automatically)"
                );
            }
        }
        Ok(table)
    }

    pub fn ddl_for(&self, dialect: SqlDialect, table_name: &str) -> Result<String> {
        Ok(self.ddl_statements_for(dialect, table_name)?.join(";\n"))
    }

    /// Generates all DDL statements (including `COMMENT ON TABLE/COLUMN` for Postgres).
    pub fn ddl_statements_for(&self, dialect: SqlDialect, table_name: &str) -> Result<Vec<String>> {
        let table = validate_table_name(table_name)?;
        if dialect == SqlDialect::Clickhouse {
            return Ok(vec![self.clickhouse_ddl(&table)]);
        }

        let (str_pk, str_sm, str_md, text_lg) = match dialect {
            SqlDialect::Sqlite => ("TEXT", "TEXT", "TEXT", "TEXT"),
            SqlDialect::Postgres => ("VARCHAR(255)", "VARCHAR(128)", "VARCHAR(255)", "TEXT"),
            SqlDialect::Mysql => ("VARCHAR(255)", "VARCHAR(128)", "VARCHAR(255)", "LONGTEXT"),
            SqlDialect::Clickhouse => unreachable!(),
        };

        if dialect == SqlDialect::Sqlite {
            let mut lines = Vec::new();
            if let Some(desc) = self.description.as_deref().filter(|s| !s.trim().is_empty()) {
                lines.push(format!(
                    "  -- {}",
                    sanitize_sqlite_line_comment(desc.trim())
                ));
            }
            let mut raw_cols = vec![
                (
                    format!("  record_key {str_pk} PRIMARY KEY"),
                    Some("幂等主键".to_string()),
                ),
                (
                    format!("  account_profile {str_sm} NOT NULL"),
                    Some("账号 Profile".to_string()),
                ),
            ];
            for col in &self.columns {
                let name = validate_table_name(&col.name)?;
                let sql_ty = match col.col_type {
                    ColumnType::String | ColumnType::Text => "TEXT",
                    ColumnType::Int | ColumnType::Bool => "INTEGER",
                    ColumnType::Float => "REAL",
                };
                let null_clause = if col.nullable { "" } else { " NOT NULL" };
                raw_cols.push((
                    format!("  {name} {sql_ty}{null_clause}"),
                    col.description
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                ));
            }
            raw_cols.push((
                format!("  raw_json {text_lg} NOT NULL"),
                Some("原始数据 JSON".to_string()),
            ));
            raw_cols.push((
                format!("  synced_at {str_sm} NOT NULL"),
                Some("同步时间 (RFC3339)".to_string()),
            ));

            let total_cols = raw_cols.len();
            for (idx, (def, comment)) in raw_cols.into_iter().enumerate() {
                let comma = if idx + 1 < total_cols { "," } else { "" };
                if let Some(cmt) = comment {
                    lines.push(format!(
                        "{def}{comma} -- {}",
                        sanitize_sqlite_line_comment(&cmt)
                    ));
                } else {
                    lines.push(format!("{def}{comma}"));
                }
            }
            return Ok(vec![format!(
                "CREATE TABLE IF NOT EXISTS {table} (\n{}\n)",
                lines.join("\n")
            )]);
        }

        let mysql_comment = |desc: Option<&str>| -> String {
            if dialect == SqlDialect::Mysql
                && let Some(text) = desc.map(str::trim).filter(|s| !s.is_empty())
            {
                return format!(" COMMENT '{}'", escape_sql_comment_literal(text));
            }
            String::new()
        };

        let mut col_defs = vec![
            format!(
                "record_key {str_pk} PRIMARY KEY{}",
                mysql_comment(Some("幂等主键"))
            ),
            format!(
                "account_profile {str_sm} NOT NULL{}",
                mysql_comment(Some("账号 Profile"))
            ),
        ];

        for col in &self.columns {
            let name = validate_table_name(&col.name)?;
            let sql_ty = match (dialect, col.col_type) {
                (SqlDialect::Postgres, ColumnType::String) => str_md,
                (SqlDialect::Postgres, ColumnType::Text) => "TEXT",
                (SqlDialect::Postgres, ColumnType::Int) => "BIGINT",
                (SqlDialect::Postgres, ColumnType::Float) => "DOUBLE PRECISION",
                (SqlDialect::Postgres, ColumnType::Bool) => "BOOLEAN",
                (SqlDialect::Mysql, ColumnType::String) => str_md,
                (SqlDialect::Mysql, ColumnType::Text) => "LONGTEXT",
                (SqlDialect::Mysql, ColumnType::Int) => "BIGINT",
                (SqlDialect::Mysql, ColumnType::Float) => "DOUBLE",
                (SqlDialect::Mysql, ColumnType::Bool) => "TINYINT(1)",
                (SqlDialect::Sqlite | SqlDialect::Clickhouse, _) => unreachable!(),
            };
            let null_clause = if col.nullable { "" } else { " NOT NULL" };
            let cmt = mysql_comment(col.description.as_deref());
            col_defs.push(format!("{name} {sql_ty}{null_clause}{cmt}"));
        }

        col_defs.push(format!(
            "raw_json {text_lg} NOT NULL{}",
            mysql_comment(Some("原始数据 JSON"))
        ));
        col_defs.push(format!(
            "synced_at {str_sm} NOT NULL{}",
            mysql_comment(Some("同步时间 (RFC3339)"))
        ));

        let suffix = match dialect {
            SqlDialect::Mysql => {
                let tbl_cmt = self
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| format!(" COMMENT='{}'", escape_sql_comment_literal(s)))
                    .unwrap_or_default();
                format!(" ENGINE=InnoDB DEFAULT CHARSET=utf8mb4{tbl_cmt}")
            }
            SqlDialect::Postgres => String::new(),
            SqlDialect::Sqlite | SqlDialect::Clickhouse => unreachable!(),
        };

        let mut stmts = vec![format!(
            "CREATE TABLE IF NOT EXISTS {table} ({}){suffix}",
            col_defs.join(", ")
        )];

        if dialect == SqlDialect::Postgres {
            if let Some(desc) = self
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                stmts.push(format!(
                    "COMMENT ON TABLE {table} IS '{}'",
                    escape_sql_comment_literal(desc)
                ));
            }
            for col in &self.columns {
                if let Some(desc) = col
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let name = validate_table_name(&col.name)?;
                    stmts.push(format!(
                        "COMMENT ON COLUMN {table}.{name} IS '{}'",
                        escape_sql_comment_literal(desc)
                    ));
                }
            }
        }

        Ok(stmts)
    }

    fn clickhouse_ddl(&self, table: &str) -> String {
        let mut col_defs = vec![
            "record_key String COMMENT '幂等主键'".to_string(),
            "account_profile String COMMENT '账号 Profile'".to_string(),
        ];
        for col in &self.columns {
            let base = match col.col_type {
                ColumnType::String | ColumnType::Text => "String",
                ColumnType::Int => "Int64",
                ColumnType::Float => "Float64",
                ColumnType::Bool => "Bool",
            };
            let ty = if col.nullable {
                format!("Nullable({base})")
            } else {
                base.to_string()
            };
            let cmt = col
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| format!(" COMMENT '{}'", escape_sql_comment_literal(s)))
                .unwrap_or_default();
            col_defs.push(format!("{} {ty}{cmt}", col.name));
        }
        col_defs.push("raw_json String COMMENT '原始数据 JSON'".to_string());
        col_defs.push("synced_at String COMMENT '同步时间 (RFC3339)'".to_string());
        let tbl_cmt = self
            .description
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| format!(" COMMENT '{}'", escape_sql_comment_literal(s)))
            .unwrap_or_default();
        format!(
            "CREATE TABLE IF NOT EXISTS {table} ({}) ENGINE = ReplacingMergeTree() ORDER BY record_key{tbl_cmt}",
            col_defs.join(", ")
        )
    }
}

#[derive(Debug, Clone)]
pub enum DynamicCell {
    String(Option<String>),
    Int(Option<i64>),
    Float(Option<f64>),
    Bool(Option<bool>),
}

impl DynamicCell {
    pub fn to_json_value(&self) -> Value {
        match self {
            DynamicCell::String(Some(s)) => Value::String(s.clone()),
            DynamicCell::Int(Some(n)) => Value::from(*n),
            DynamicCell::Float(Some(f)) => Value::from(*f),
            DynamicCell::Bool(Some(b)) => Value::Bool(*b),
            _ => Value::Null,
        }
    }

    pub fn to_csv_cell(&self) -> String {
        match self {
            DynamicCell::String(Some(s)) => s.clone(),
            DynamicCell::Int(Some(n)) => n.to_string(),
            DynamicCell::Float(Some(f)) => f.to_string(),
            DynamicCell::Bool(Some(b)) => b.to_string(),
            _ => String::new(),
        }
    }
}

pub fn csv_escape(raw: &str) -> String {
    if raw.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", raw.replace('"', "\"\""))
    } else {
        raw.to_string()
    }
}

#[derive(Debug, Clone)]
pub struct DynamicRow {
    pub record_key: String,
    pub account_profile: String,
    pub values: Vec<DynamicCell>,
    pub raw_json: String,
    pub synced_at: String,
}

#[derive(Debug, Clone)]
pub struct DynamicBatch {
    pub schema_name: String,
    pub table_name: String,
    pub columns: Vec<DynamicColumnDef>,
    pub rows: Vec<DynamicRow>,
}

impl DynamicBatch {
    pub fn to_json_rows(&self) -> Vec<Map<String, Value>> {
        self.rows
            .iter()
            .map(|r| {
                let mut m = Map::new();
                m.insert("record_key".into(), Value::String(r.record_key.clone()));
                m.insert(
                    "account_profile".into(),
                    Value::String(r.account_profile.clone()),
                );
                for (col, val) in self.columns.iter().zip(r.values.iter()) {
                    m.insert(col.name.clone(), val.to_json_value());
                }
                m.insert("raw_json".into(), Value::String(r.raw_json.clone()));
                m.insert("synced_at".into(), Value::String(r.synced_at.clone()));
                m
            })
            .collect()
    }

    /// Serializes parsed rows as UTF-8 CSV (schema columns + `account_profile` + `synced_at`).
    pub fn to_csv_string(&self) -> String {
        let mut out = String::new();
        let mut headers: Vec<&str> = self.columns.iter().map(|c| c.name.as_str()).collect();
        headers.push("account_profile");
        headers.push("synced_at");
        out.push_str(
            &headers
                .iter()
                .map(|h| csv_escape(h))
                .collect::<Vec<_>>()
                .join(","),
        );
        out.push('\n');

        for row in &self.rows {
            let mut cells: Vec<String> = row
                .values
                .iter()
                .map(|cell| csv_escape(&cell.to_csv_cell()))
                .collect();
            cells.push(csv_escape(&row.account_profile));
            cells.push(csv_escape(&row.synced_at));
            out.push_str(&cells.join(","));
            out.push('\n');
        }
        out
    }
}

pub fn extract_dot_path<'a>(root: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = root;
    for part in path.split('.').map(str::trim).filter(|s| !s.is_empty()) {
        if let Some(obj) = cur.as_object() {
            cur = obj.get(part)?;
        } else if let Ok(idx) = part.parse::<usize>()
            && let Some(arr) = cur.as_array()
        {
            cur = arr.get(idx)?;
        } else {
            return None;
        }
    }
    Some(cur)
}

fn find_keyed_array_entry<'a>(arr: &'a [Value], key: &str) -> Option<&'a Value> {
    arr.iter().find_map(|elem| {
        let obj = elem.as_object()?;
        let row_key = obj
            .get("rowKey")
            .or_else(|| obj.get("key"))
            .or_else(|| obj.get("name"))
            .and_then(Value::as_str)?;
        if row_key == key {
            obj.get("content").or_else(|| obj.get("value"))
        } else {
            None
        }
    })
}

fn step_value<'a>(cur: Cow<'a, Value>, part: &str) -> Option<Cow<'a, Value>> {
    let cur = if let Value::String(s) = cur.as_ref() {
        let trimmed = s.trim();
        if trimmed.starts_with('{') || trimmed.starts_with('[') {
            Cow::Owned(serde_json::from_str::<Value>(trimmed).ok()?)
        } else {
            return None;
        }
    } else {
        cur
    };

    match cur {
        Cow::Borrowed(val) => {
            if let Some(obj) = val.as_object() {
                obj.get(part).map(Cow::Borrowed)
            } else if let Some(arr) = val.as_array() {
                if let Ok(idx) = part.parse::<usize>() {
                    arr.get(idx).map(Cow::Borrowed)
                } else {
                    find_keyed_array_entry(arr, part).map(Cow::Borrowed)
                }
            } else {
                None
            }
        }
        Cow::Owned(mut val) => match &mut val {
            Value::Object(obj) => obj.remove(part).map(Cow::Owned),
            Value::Array(arr) => {
                if let Ok(idx) = part.parse::<usize>() {
                    if idx < arr.len() {
                        Some(Cow::Owned(arr.swap_remove(idx)))
                    } else {
                        None
                    }
                } else {
                    find_keyed_array_entry(arr, part).cloned().map(Cow::Owned)
                }
            }
            _ => None,
        },
    }
}

fn extract_dot_path_resolved<'a>(root: &'a Value, path: &str) -> Option<Cow<'a, Value>> {
    let mut cur = Cow::Borrowed(root);
    for part in path.split('.').map(str::trim).filter(|s| !s.is_empty()) {
        cur = step_value(cur, part)?;
    }
    Some(cur)
}

pub fn extract_items_with_path(
    raw: &str,
    format: InputFormat,
    list_path: Option<&str>,
) -> Result<(Option<Value>, Vec<Value>)> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    let use_csv = matches!(format, InputFormat::Csv)
        || (matches!(format, InputFormat::Auto)
            && !trimmed.starts_with('{')
            && !trimmed.starts_with('['));

    if use_csv {
        return Ok((None, parse_csv_to_json_array(trimmed)?));
    }

    let root: Value =
        serde_json::from_str(trimmed).context("upstream/input payload is not valid JSON")?;
    if let Some(path) = list_path {
        if path.contains('*') {
            let normalized = path.replace("[*]", ".*");
            let segments: Vec<&str> = normalized
                .split('.')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .collect();
            let mut items = Vec::new();
            let mut inherited = Map::new();
            collect_wildcard_items(&root, &segments, &mut inherited, &mut items)?;
            return Ok((Some(root), items));
        }

        let items = {
            let Some(target) = extract_dot_path(&root, path) else {
                bail!("list_path '{path}' was not found in response JSON");
            };
            if let Some(arr) = target.as_array() {
                arr.clone()
            } else if let Some(obj) = target.as_object() {
                vec![Value::Object(obj.clone())]
            } else if let Some(s) = target.as_str() {
                let nested: Value = serde_json::from_str(s).with_context(|| {
                    format!("list_path '{path}' resolved to a string that is not valid JSON")
                })?;
                extract_record_array(&nested)?
            } else {
                bail!("list_path '{path}' did not resolve to a JSON array or object");
            }
        };
        return Ok((Some(root), items));
    }

    let items = extract_record_array(&root)?;
    Ok((Some(root), items))
}

fn collect_wildcard_items(
    cur: &Value,
    segments: &[&str],
    inherited: &mut Map<String, Value>,
    out: &mut Vec<Value>,
) -> Result<()> {
    if segments.is_empty() {
        match cur {
            Value::Array(arr) => {
                for elem in arr {
                    out.push(merge_inherited(inherited, elem));
                }
            }
            Value::Object(_) => out.push(merge_inherited(inherited, cur)),
            Value::String(s) => {
                let nested: Value = serde_json::from_str(s)
                    .context("wildcard list_path resolved to a string that is not valid JSON")?;
                for item in extract_record_array(&nested)? {
                    out.push(merge_inherited(inherited, &item));
                }
            }
            Value::Null => {}
            other => out.push(other.clone()),
        }
        return Ok(());
    }

    let head = segments[0];
    let tail = &segments[1..];
    if head == "*" {
        match cur {
            Value::Array(arr) => {
                for elem in arr {
                    collect_wildcard_items(elem, tail, inherited, out)?;
                }
            }
            Value::Object(_) => {
                collect_wildcard_items(cur, tail, inherited, out)?;
            }
            Value::Null => {}
            _ => {}
        }
        return Ok(());
    }

    if let Some(obj) = cur.as_object() {
        let mut next_inherited = inherited.clone();
        for (k, v) in obj {
            if k != head && !v.is_object() && !v.is_array() && !v.is_null() {
                next_inherited.insert(k.clone(), v.clone());
            }
        }
        if let Some(child) = obj.get(head) {
            collect_wildcard_items(child, tail, &mut next_inherited, out)?;
        }
    } else if let Ok(idx) = head.parse::<usize>()
        && let Some(arr) = cur.as_array()
        && let Some(child) = arr.get(idx)
    {
        collect_wildcard_items(child, tail, inherited, out)?;
    }

    Ok(())
}

fn merge_inherited(inherited: &Map<String, Value>, item: &Value) -> Value {
    if inherited.is_empty() {
        return item.clone();
    }
    if let Some(obj) = item.as_object() {
        let mut merged = inherited.clone();
        for (k, v) in obj {
            merged.insert(k.clone(), v.clone());
        }
        Value::Object(merged)
    } else {
        item.clone()
    }
}

pub fn parse_dynamic_records(
    schema_name: &str,
    schema: &DynamicSchemaDef,
    profile: &str,
    items: &[Value],
    ctx: &TemplateContext,
) -> Result<DynamicBatch> {
    let table_name = schema.validate(schema_name)?;
    let now = Utc::now().to_rfc3339();
    let mut rows = Vec::with_capacity(items.len());

    for (idx, item) in items.iter().enumerate() {
        let mut cells = Vec::with_capacity(schema.columns.len());
        let mut extracted_by_col: Vec<(&str, Option<String>)> =
            Vec::with_capacity(schema.columns.len());

        for col in &schema.columns {
            let raw_val = find_column_value(item, col);
            let default_rendered = match &col.default {
                Some(tmpl) => Some(ctx.render_with_row_index(tmpl, idx)?),
                None => None,
            };
            let cell = coerce_cell(col, raw_val.as_deref(), default_rendered.as_deref())?;
            let as_str = match &cell {
                DynamicCell::String(s) => s.clone(),
                DynamicCell::Int(n) => n.map(|v| v.to_string()),
                DynamicCell::Float(f) => f.map(|v| v.to_string()),
                DynamicCell::Bool(b) => b.map(|v| v.to_string()),
            };
            extracted_by_col.push((&col.name, as_str));
            cells.push(cell);
        }

        let key_suffix = build_record_key_suffix(item, &schema.key_fields, &extracted_by_col, idx);
        rows.push(DynamicRow {
            record_key: format!("{profile}:{key_suffix}"),
            account_profile: profile.to_string(),
            values: cells,
            raw_json: serde_json::to_string(item)?,
            synced_at: now.clone(),
        });
    }

    Ok(DynamicBatch {
        schema_name: schema_name.to_string(),
        table_name,
        columns: schema.columns.clone(),
        rows,
    })
}

/// Drop duplicate rows sharing the same record key (upstream may repeat a row across
/// pages when data shifts during pagination). Keeps the first occurrence.
pub fn dedupe_by_record_key(rows: &mut Vec<DynamicRow>) -> usize {
    let mut seen = std::collections::HashSet::new();
    let before = rows.len();
    rows.retain(|row| seen.insert(row.record_key.clone()));
    before - rows.len()
}

fn is_present_value(v: &Value, col_type: ColumnType) -> bool {
    if v.is_null() {
        return false;
    }
    if let Some(s) = v.as_str()
        && s.is_empty()
    {
        return false;
    }
    if (v.is_object() || v.is_array()) && !matches!(col_type, ColumnType::String | ColumnType::Text)
    {
        return false;
    }
    true
}

fn find_column_value<'a>(item: &'a Value, col: &DynamicColumnDef) -> Option<Cow<'a, Value>> {
    if let Some(src) = &col.source
        && let Some(v) = extract_dot_path_resolved(item, src)
        && is_present_value(v.as_ref(), col.col_type)
    {
        return Some(v);
    }
    for src in &col.sources {
        if let Some(v) = extract_dot_path_resolved(item, src)
            && is_present_value(v.as_ref(), col.col_type)
        {
            return Some(v);
        }
    }
    if col.source.is_none()
        && col.sources.is_empty()
        && let Some(v) = item.get(&col.name)
        && is_present_value(v, col.col_type)
    {
        return Some(Cow::Borrowed(v));
    }
    None
}

fn coerce_cell(
    col: &DynamicColumnDef,
    raw: Option<&Value>,
    default_val: Option<&str>,
) -> Result<DynamicCell> {
    let raw_str_opt: Option<String> = match raw {
        Some(v) if v.is_string() => v.as_str().filter(|s| !s.is_empty()).map(str::to_string),
        Some(v) if !v.is_null() => Some(v.to_string()),
        _ => None,
    }
    .or_else(|| default_val.map(str::to_string));

    let transformed = match raw_str_opt {
        Some(s) => {
            let t = apply_column_transforms(col, &s);
            if t.is_none()
                && default_val == Some("")
                && matches!(col.col_type, ColumnType::String | ColumnType::Text)
            {
                Some(String::new())
            } else {
                t
            }
        }
        None => None,
    };

    let cell = match col.col_type {
        ColumnType::String | ColumnType::Text => DynamicCell::String(transformed),
        ColumnType::Int => {
            let parsed = transformed
                .as_deref()
                .and_then(|s| s.trim().replace(',', "").parse::<f64>().ok())
                .map(|v| {
                    let scaled = if let Some(factor) = col.scale {
                        v * factor
                    } else {
                        v
                    };
                    scaled.round() as i64
                });
            DynamicCell::Int(parsed)
        }
        ColumnType::Float => {
            let parsed = transformed
                .as_deref()
                .and_then(|s| s.trim().replace(',', "").parse::<f64>().ok())
                .map(|v| {
                    if let Some(factor) = col.scale {
                        v * factor
                    } else {
                        v
                    }
                });
            DynamicCell::Float(parsed)
        }
        ColumnType::Bool => {
            let parsed = transformed.as_deref().and_then(parse_bool_str);
            DynamicCell::Bool(parsed)
        }
    };

    if !col.nullable
        && matches!(
            cell,
            DynamicCell::String(None)
                | DynamicCell::Int(None)
                | DynamicCell::Float(None)
                | DynamicCell::Bool(None)
        )
    {
        bail!("non-nullable column '{}' resolved to null", col.name);
    }

    Ok(cell)
}

fn apply_column_transforms(col: &DynamicColumnDef, raw: &str) -> Option<String> {
    let mut s = raw.trim().to_string();
    if let Some(prefix) = &col.strip_prefix
        && let Some(stripped) = s.strip_prefix(prefix.as_str())
    {
        s = stripped.trim().to_string();
    }
    if let Some(suffix) = &col.strip_suffix
        && let Some(stripped) = s.strip_suffix(suffix.as_str())
    {
        s = stripped.trim().to_string();
    }
    if let Some(delim) = &col.split_delimiter {
        let idx = col.split_index.unwrap_or(0);
        s = s.split(delim.as_str()).nth(idx)?.trim().to_string();
    }
    if col.extract_number {
        s = extract_first_number(&s)?;
    }
    if let Some(mapped) = col.map.get(&s) {
        s = mapped.clone();
    }
    if s.is_empty() { None } else { Some(s) }
}

fn extract_first_number(input: &str) -> Option<String> {
    let cleaned = input.replace(',', "");
    let mut started = false;
    let mut seen_dot = false;
    let mut out = String::new();

    for ch in cleaned.chars() {
        if !started {
            if ch == '-' || ch.is_ascii_digit() {
                started = true;
                out.push(ch);
            }
        } else if ch.is_ascii_digit() {
            out.push(ch);
        } else if ch == '.' && !seen_dot {
            seen_dot = true;
            out.push(ch);
        } else {
            break;
        }
    }

    if out.is_empty() || out == "-" || out == "." {
        None
    } else {
        Some(out)
    }
}

fn parse_bool_str(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

fn build_record_key_suffix(
    item: &Value,
    key_fields: &[String],
    extracted: &[(&str, Option<String>)],
    idx: usize,
) -> String {
    if !key_fields.is_empty() {
        let mut parts = Vec::with_capacity(key_fields.len());
        for kf in key_fields {
            if let Some((_, Some(v))) = extracted.iter().find(|(n, _)| *n == kf) {
                parts.push(v.clone());
            } else if let Some(v) = extract_dot_path(item, kf) {
                if let Some(s) = v.as_str() {
                    parts.push(s.to_string());
                } else if !v.is_null() {
                    parts.push(v.to_string());
                }
            }
        }
        if !parts.is_empty() {
            return parts.join(":");
        }
    }

    for candidate in ["id", "order_no", "orderId", "poi_id", "poiId"] {
        if let Some(v) = item.get(candidate) {
            if let Some(s) = v.as_str()
                && !s.is_empty()
            {
                return s.to_string();
            }
            if v.is_number() {
                return v.to_string();
            }
        }
    }

    format!("row-{idx}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_voucher_product_and_actual_verification_without_inferring_store() {
        let schemas = load_builtin_schemas().unwrap();
        let items = vec![
            serde_json::json!({"couponCode":"00123", "orderId":"ORDER-1",
                "dealId":-1574008886_i64, "longDealId":2720958410_i64,
                "dealName":"草莓套餐", "verifyPoiId":"00999", "verifyPoi":"关联店",
                "verifyTime":1796659200_i64, "status":3}),
            serde_json::json!({"couponCode":"00124", "orderId":"ORDER-1",
                "longDealId":2720958410_i64, "dealName":"草莓套餐",
                "verifyPoiId":null, "verifyPoi":null, "verifyTime":0, "status":1}),
        ];
        let ctx = TemplateContext::new("fixture-account");
        let batch = parse_dynamic_records(
            "voucher",
            &schemas["voucher"],
            "fixture-account",
            &items,
            &ctx,
        )
        .unwrap();
        let rows = batch.to_json_rows();
        assert_eq!(rows[0]["product_id"], "2720958410");
        assert_eq!(rows[0]["project_name"], "草莓套餐");
        assert_eq!(rows[0]["verify_poi_id"], "00999");
        assert_eq!(rows[0]["verify_poi_name"], "关联店");
        assert_eq!(rows[0]["verify_time"], "1796659200");
        assert_eq!(rows[0]["order_no"], rows[1]["order_no"]);
        assert_ne!(batch.rows[0].record_key, batch.rows[1].record_key);
        assert_eq!(rows[1]["verify_poi_id"], "");
        assert!(rows[1]["verify_poi_name"].is_null());

        let mut ctx = ctx;
        ctx.set_var("report_date", "2026-12-08");
        let profit = parse_dynamic_records(
            "profit",
            &schemas["profit"],
            "fixture-account",
            &[serde_json::json!({"name":"套餐", "due":"19.16"})],
            &ctx,
        )
        .unwrap();
        assert_eq!(profit.to_json_rows()[0]["report_date"], "2026-12-08");
    }

    #[test]
    fn builds_dynamic_ddl_and_parses_nested_json_with_defaults() {
        let schema: DynamicSchemaDef = serde_json::from_str(
            r#"{
                "table": "waimai_orders",
                "key_fields": ["order_id"],
                "columns": [
                    { "name": "order_id", "type": "string", "sources": ["orderId", "id"], "nullable": false },
                    { "name": "shop_name", "type": "string", "source": "shop.name" },
                    { "name": "amount", "type": "float", "source": "payAmount" },
                    { "name": "biz_date", "type": "string", "default": "{{today}}" }
                ]
            }"#,
        )
        .unwrap();

        let ddl = schema
            .ddl_for(SqlDialect::Postgres, "waimai_orders")
            .unwrap();
        assert!(ddl.contains("CREATE TABLE IF NOT EXISTS waimai_orders"));
        assert!(ddl.contains("order_id VARCHAR(255) NOT NULL"));
        assert!(ddl.contains("amount DOUBLE PRECISION"));

        let mut ctx = TemplateContext::new("shop-a");
        ctx.today_local = chrono::NaiveDate::from_ymd_opt(2026, 12, 7).unwrap();

        let raw =
            r#"{"data":{"list":[{"orderId":"WM-1","shop":{"name":"国贸店"},"payAmount":"42.5"}]}}"#;
        let (_, items) =
            extract_items_with_path(raw, InputFormat::Auto, Some("data.list")).unwrap();
        let batch =
            parse_dynamic_records("waimai_orders", &schema, "shop-a", &items, &ctx).unwrap();

        assert_eq!(batch.rows.len(), 1);
        assert_eq!(batch.rows[0].record_key, "shop-a:WM-1");
        let rows = batch.to_json_rows();
        assert_eq!(rows[0]["shop_name"], "国贸店");
        assert_eq!(rows[0]["amount"], 42.5);
        assert_eq!(rows[0]["biz_date"], "2026-12-07");
    }

    #[test]
    fn parses_cents_scale_number_extraction_split_and_dictionary_map() {
        let schema: DynamicSchemaDef = serde_json::from_str(
            r#"{
                "table": "parsed_orders",
                "key_fields": ["order_id"],
                "columns": [
                    { "name": "order_id", "type": "string", "source": "id" },
                    { "name": "price_yuan", "type": "float", "source": "priceText", "extract_number": true },
                    { "name": "cents_to_yuan", "type": "float", "source": "cents", "scale": 0.01 },
                    { "name": "city", "type": "string", "source": "region", "split_delimiter": "/", "split_index": 1 },
                    { "name": "status_label", "type": "string", "source": "statusCode", "map": { "1": "待核销", "3": "已核销" } }
                ]
            }"#,
        )
        .unwrap();

        let ctx = TemplateContext::new("shop-a");
        let raw = r#"{"data":{"payload":"[{\"id\":\"O1\",\"priceText\":\"¥1,234.50元\",\"cents\":4250,\"region\":\"华东/上海/浦东\",\"statusCode\":3}]"}}"#;
        let (_, items) =
            extract_items_with_path(raw, InputFormat::Auto, Some("data.payload")).unwrap();
        let batch =
            parse_dynamic_records("parsed_orders", &schema, "shop-a", &items, &ctx).unwrap();
        let rows = batch.to_json_rows();
        assert_eq!(rows[0]["price_yuan"], 1234.5);
        assert_eq!(rows[0]["cents_to_yuan"], 42.5);
        assert_eq!(rows[0]["city"], "上海");
        assert_eq!(rows[0]["status_label"], "已核销");
    }

    #[test]
    fn loads_per_type_schema_files_from_resource_directory() {
        let dir =
            std::env::temp_dir().join(format!("agent_meituan_res_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        fs::write(
            dir.join("vars.json"),
            r#"{"vars":{"base_url":"https://example.com"}}"#,
        )
        .unwrap();
        fs::write(
            dir.join("waimai_order.json"),
            r#"{
                "dataset": "waimai_order",
                "schema": {
                    "table": "waimai_orders",
                    "key_fields": ["order_id"],
                    "columns": [
                        { "name": "order_id", "type": "string", "source": "id", "nullable": false }
                    ]
                },
                "target": {
                    "fetch_mode": "api",
                    "method": "GET",
                    "url": "{{base_url}}/waimai/orders"
                }
            }"#,
        )
        .unwrap();

        let merged = load_builtin_manifest_from_dir(&dir).unwrap();
        let _ = fs::remove_dir_all(&dir);

        assert_eq!(merged["vars"]["base_url"], "https://example.com");
        assert!(merged["schemas"]["waimai_order"].is_object());
        assert_eq!(merged["targets"].as_array().unwrap().len(), 1);
        assert_eq!(merged["targets"][0]["dataset"], "waimai_order");

        let default_manifest = load_builtin_manifest_value().unwrap();
        let targets = default_manifest["targets"].as_array().unwrap();
        assert_eq!(targets.len(), 23);
        for target in targets {
            let ds = target["dataset"].as_str().unwrap();
            let ch = target["channel"]
                .as_str()
                .expect("missing channel on target");
            let label = target["channel_label"]
                .as_str()
                .expect("missing channel_label on target");
            match ch {
                "kaidianbao" => assert_eq!(label, "经营宝", "mismatch for {ds}"),
                "waimai" => assert_eq!(label, "外卖", "mismatch for {ds}"),
                other => panic!("unexpected channel '{other}' on {ds}"),
            }
        }
        let msg_target = targets.iter().find(|t| t["dataset"] == "message").unwrap();
        assert_eq!(msg_target["pagination"]["stop_when_true_path"], "data.end");

        let all_schemas = load_builtin_schemas().unwrap();
        assert_eq!(all_schemas.len(), targets.len());
        for target in targets {
            let ds = target["dataset"].as_str().unwrap();
            let schema = all_schemas
                .get(ds)
                .unwrap_or_else(|| panic!("missing parsing schema for target '{ds}'"));
            let tbl = schema.validate(ds).unwrap();
            let table_desc = schema
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| panic!("missing root description for '{ds}'"));
            for col in &schema.columns {
                let col_desc = col
                    .description
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        panic!("missing description on column '{}.{}'", ds, col.name)
                    });
                assert!(!col_desc.is_empty());
            }

            let mysql_ddl = schema.ddl_for(SqlDialect::Mysql, &tbl).unwrap();
            assert!(mysql_ddl.contains(&format!(
                "COMMENT='{}'",
                escape_sql_comment_literal(table_desc)
            )));
            let pg_stmts = schema
                .ddl_statements_for(SqlDialect::Postgres, &tbl)
                .unwrap();
            assert!(pg_stmts.iter().any(|s| s.starts_with("COMMENT ON TABLE ")));
            assert!(pg_stmts.iter().any(|s| s.starts_with("COMMENT ON COLUMN ")));
            let ch_ddl = schema.ddl_for(SqlDialect::Clickhouse, &tbl).unwrap();
            assert!(ch_ddl.contains(&format!(
                "COMMENT '{}'",
                escape_sql_comment_literal(table_desc)
            )));
            let sqlite_ddl = schema.ddl_for(SqlDialect::Sqlite, &tbl).unwrap();
            assert!(sqlite_ddl.contains("-- "));
        }
    }

    #[test]
    fn parses_flow_metrics_from_sub_base_module_summaries() {
        let schemas = load_builtin_schemas().unwrap();
        let schema = schemas.get("special_groupon_flow").unwrap();
        let raw = r#"{"data":{"subBaseModule":{"summaries":[{"rows":[[{"name":"曝光人数","value":"128","tip":"曝光数提示"},{"value":"+12.5%"}],[{"value":"96"}]]}]}}}"#;
        let (_, items) = extract_items_with_path(
            raw,
            InputFormat::Json,
            Some("data.subBaseModule.summaries.*"),
        )
        .unwrap();
        let ctx = TemplateContext::new("default");
        let batch =
            parse_dynamic_records("special_groupon_flow", schema, "default", &items, &ctx).unwrap();
        let rows = batch.to_json_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["metric_name"], "曝光人数");
        assert_eq!(rows[0]["metric_value"], 128.0);
        assert_eq!(rows[0]["compare_rate"], 12.5);
        assert_eq!(rows[0]["store_avg"], 96.0);
        assert_eq!(rows[0]["metric_tip"], "曝光数提示");
    }

    #[test]
    fn parses_keyed_table_contents_with_embedded_json_strings() {
        let ros_schema = builtin_schema_for(DatasetKind::StoreRos);
        let raw = r#"{"data":{"tableContent":[{"tableContents":[{"rowKey":"poi_city_name","content":"毕节市"},{"rowKey":"poi_name","content":"{\"poiName\":\"测试花园店\",\"poiId\":\"1873668407\"}"},{"rowKey":"poi_ros_score","content":"61"},{"rowKey":"poi_level","content":"4"},{"rowKey":"poi_decoration","content":"{\"obtainScore\":\"3\"}"}]}]}}"#;
        let (_, items) =
            extract_items_with_path(raw, InputFormat::Json, Some("data.tableContent")).unwrap();
        let ctx = TemplateContext::new("default");
        let batch = parse_dynamic_records("ros", &ros_schema, "default", &items, &ctx).unwrap();
        let rows = batch.to_json_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["poi_id"], "1873668407");
        assert_eq!(rows[0]["poi_name"], "测试花园店");
        assert_eq!(rows[0]["city_name"], "毕节市");
        assert_eq!(rows[0]["ros_score"], 61.0);
        assert_eq!(rows[0]["poi_level"], 4);
        assert_eq!(rows[0]["decoration_score"], 3.0);
    }
}
