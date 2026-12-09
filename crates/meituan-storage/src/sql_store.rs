use std::path::Path;
use std::str::FromStr;

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};
#[cfg(feature = "mysql")]
use sqlx::mysql::{MySqlConnectOptions, MySqlPool, MySqlPoolOptions};
#[cfg(feature = "postgres")]
use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
#[cfg(feature = "sqlite")]
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use sqlx::{Column, Row, TypeInfo};

use crate::TableCount;
use crate::dynamic::{DynamicBatch, DynamicCell, DynamicSchemaDef};
use crate::models::{DatasetKind, TableMapping, validate_table_name};
use crate::schema::{SqlDialect, create_table_statements};

pub enum SqlPool {
    #[cfg(feature = "sqlite")]
    Sqlite(SqlitePool),
    #[cfg(feature = "postgres")]
    Postgres(PgPool),
    #[cfg(feature = "mysql")]
    Mysql(MySqlPool),
}

impl SqlPool {
    pub fn dialect(&self) -> SqlDialect {
        match self {
            #[cfg(feature = "sqlite")]
            SqlPool::Sqlite(_) => SqlDialect::Sqlite,
            #[cfg(feature = "postgres")]
            SqlPool::Postgres(_) => SqlDialect::Postgres,
            #[cfg(feature = "mysql")]
            SqlPool::Mysql(_) => SqlDialect::Mysql,
        }
    }
}

#[cfg(feature = "sqlite")]
pub async fn connect_sqlite(dsn: &str) -> Result<SqlPool> {
    let raw_path = dsn.strip_prefix("sqlite://").unwrap_or(dsn);
    if raw_path != ":memory:"
        && let Some(parent) = Path::new(raw_path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create SQLite parent directory '{}'",
                parent.display()
            )
        })?;
    }

    let opts = if dsn.starts_with("sqlite:") {
        SqliteConnectOptions::from_str(dsn)?.create_if_missing(true)
    } else {
        SqliteConnectOptions::new()
            .filename(raw_path)
            .create_if_missing(true)
    };

    let pool = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .with_context(|| format!("failed to open SQLite database '{dsn}'"))?;

    sqlx::query(
        "PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA busy_timeout = 5000;",
    )
    .execute(&pool)
    .await
    .context("failed to configure SQLite WAL pragmas")?;

    Ok(SqlPool::Sqlite(pool))
}

#[cfg(feature = "postgres")]
pub async fn connect_postgres(dsn: &str) -> Result<SqlPool> {
    let opts = PgConnectOptions::from_str(dsn)
        .with_context(|| format!("invalid PostgreSQL DSN '{dsn}'"))?;
    let pool = PgPoolOptions::new()
        .max_connections(5)
        .connect_with(opts)
        .await
        .context("failed to connect to PostgreSQL")?;
    Ok(SqlPool::Postgres(pool))
}

#[cfg(feature = "mysql")]
pub async fn connect_mysql(dsn: &str) -> Result<SqlPool> {
    let opts =
        MySqlConnectOptions::from_str(dsn).with_context(|| format!("invalid MySQL DSN '{dsn}'"))?;
    let pool = MySqlPoolOptions::new()
        .max_connections(5)
        .connect_with(opts)
        .await
        .context("failed to connect to MySQL")?;
    Ok(SqlPool::Mysql(pool))
}

pub async fn ensure_sql_schema(pool: &SqlPool, tables: &TableMapping) -> Result<()> {
    let stmts = create_table_statements(pool.dialect(), tables)?;
    execute_ddl_list(pool, &stmts).await
}

pub async fn ensure_dynamic_sql_schema(
    pool: &SqlPool,
    schema_key: &str,
    schema: &DynamicSchemaDef,
) -> Result<()> {
    let table = schema.validate(schema_key)?;
    let stmts = schema.ddl_statements_for(pool.dialect(), &table)?;
    execute_ddl_list(pool, &stmts).await
}

async fn execute_ddl_list(pool: &SqlPool, stmts: &[String]) -> Result<()> {
    match pool {
        #[cfg(feature = "sqlite")]
        SqlPool::Sqlite(p) => {
            for stmt in stmts {
                sqlx::query(stmt).execute(p).await?;
            }
        }
        #[cfg(feature = "postgres")]
        SqlPool::Postgres(p) => {
            for stmt in stmts {
                sqlx::query(stmt).execute(p).await?;
            }
        }
        #[cfg(feature = "mysql")]
        SqlPool::Mysql(p) => {
            for stmt in stmts {
                sqlx::query(stmt).execute(p).await?;
            }
        }
    }
    Ok(())
}

pub async fn query_sql_table_counts(
    pool: &SqlPool,
    tables: &TableMapping,
    profile: &str,
) -> Result<Vec<TableCount>> {
    let mut out = Vec::with_capacity(DatasetKind::ALL.len());
    for kind in DatasetKind::ALL {
        let table = validate_table_name(&tables.table_for(kind))?;
        let total_sql = format!("SELECT COUNT(*) FROM {table}");
        let pg_prof_sql = format!("SELECT COUNT(*) FROM {table} WHERE account_profile = $1");
        let q_prof_sql = format!("SELECT COUNT(*) FROM {table} WHERE account_profile = ?");

        let (total, prof): (i64, i64) = match pool {
            #[cfg(feature = "sqlite")]
            SqlPool::Sqlite(p) => (
                sqlx::query(&total_sql).fetch_one(p).await?.try_get(0)?,
                sqlx::query(&q_prof_sql)
                    .bind(profile)
                    .fetch_one(p)
                    .await?
                    .try_get(0)?,
            ),
            #[cfg(feature = "postgres")]
            SqlPool::Postgres(p) => (
                sqlx::query(&total_sql).fetch_one(p).await?.try_get(0)?,
                sqlx::query(&pg_prof_sql)
                    .bind(profile)
                    .fetch_one(p)
                    .await?
                    .try_get(0)?,
            ),
            #[cfg(feature = "mysql")]
            SqlPool::Mysql(p) => (
                sqlx::query(&total_sql).fetch_one(p).await?.try_get(0)?,
                sqlx::query(&q_prof_sql)
                    .bind(profile)
                    .fetch_one(p)
                    .await?
                    .try_get(0)?,
            ),
        };
        out.push(TableCount {
            dataset: kind.cli_name().to_string(),
            table_name: table,
            rows: total.max(0) as u64,
            profile_rows: prof.max(0) as u64,
        });
    }
    Ok(out)
}

pub async fn query_sql_rows(pool: &SqlPool, sql: &str) -> Result<Vec<Map<String, Value>>> {
    let mut out = Vec::new();
    match pool {
        #[cfg(feature = "sqlite")]
        SqlPool::Sqlite(p) => {
            let rows = sqlx::query(sql).fetch_all(p).await?;
            for row in rows {
                out.push(decode_sql_row(&row));
            }
        }
        #[cfg(feature = "postgres")]
        SqlPool::Postgres(p) => {
            let rows = sqlx::query(sql).fetch_all(p).await?;
            for row in rows {
                out.push(decode_sql_row(&row));
            }
        }
        #[cfg(feature = "mysql")]
        SqlPool::Mysql(p) => {
            let rows = sqlx::query(sql).fetch_all(p).await?;
            for row in rows {
                out.push(decode_sql_row(&row));
            }
        }
    }
    Ok(out)
}

fn decode_sql_row<R: Row>(row: &R) -> Map<String, Value>
where
    for<'a> &'a str: sqlx::ColumnIndex<R>,
    for<'a> Option<String>: sqlx::Decode<'a, R::Database> + sqlx::Type<R::Database>,
    for<'a> Option<i64>: sqlx::Decode<'a, R::Database> + sqlx::Type<R::Database>,
    for<'a> Option<f64>: sqlx::Decode<'a, R::Database> + sqlx::Type<R::Database>,
    for<'a> Option<bool>: sqlx::Decode<'a, R::Database> + sqlx::Type<R::Database>,
{
    let mut map = Map::new();
    for col in row.columns() {
        let name = col.name();
        let type_name = col.type_info().name().to_ascii_uppercase();
        let val = if type_name.contains("BOOL") {
            match row.try_get::<Option<bool>, _>(name) {
                Ok(Some(b)) => Value::Bool(b),
                Ok(None) => Value::Null,
                Err(_) => fallback_decode(row, name),
            }
        } else if type_name.contains("INT") {
            match row.try_get::<Option<i64>, _>(name) {
                Ok(Some(n)) => json!(n),
                Ok(None) => Value::Null,
                Err(_) => fallback_decode(row, name),
            }
        } else if type_name.contains("REAL")
            || type_name.contains("FLOAT")
            || type_name.contains("DOUBLE")
            || type_name.contains("NUMERIC")
            || type_name.contains("DECIMAL")
        {
            match row.try_get::<Option<f64>, _>(name) {
                Ok(Some(f)) => json!(f),
                Ok(None) => Value::Null,
                Err(_) => fallback_decode(row, name),
            }
        } else {
            fallback_decode(row, name)
        };
        map.insert(name.to_string(), val);
    }
    map
}

fn fallback_decode<R: Row>(row: &R, name: &str) -> Value
where
    for<'a> &'a str: sqlx::ColumnIndex<R>,
    for<'a> Option<String>: sqlx::Decode<'a, R::Database> + sqlx::Type<R::Database>,
    for<'a> Option<i64>: sqlx::Decode<'a, R::Database> + sqlx::Type<R::Database>,
    for<'a> Option<f64>: sqlx::Decode<'a, R::Database> + sqlx::Type<R::Database>,
{
    if let Ok(opt) = row.try_get::<Option<String>, _>(name) {
        return opt.map(Value::String).unwrap_or(Value::Null);
    }
    if let Ok(opt) = row.try_get::<Option<i64>, _>(name) {
        return opt.map(|v| json!(v)).unwrap_or(Value::Null);
    }
    if let Ok(opt) = row.try_get::<Option<f64>, _>(name) {
        return opt.map(|v| json!(v)).unwrap_or(Value::Null);
    }
    Value::Null
}

pub async fn upsert_dynamic_sql_batch(pool: &SqlPool, batch: &DynamicBatch) -> Result<usize> {
    if batch.rows.is_empty() {
        return Ok(0);
    }
    let table = validate_table_name(&batch.table_name)?;
    let mut col_names: Vec<String> = vec!["record_key".into(), "account_profile".into()];
    for c in &batch.columns {
        col_names.push(validate_table_name(&c.name)?);
    }
    col_names.push("raw_json".into());
    col_names.push("synced_at".into());

    let cols_joined = col_names.join(", ");
    let dialect = pool.dialect();
    let placeholders: Vec<String> = (1..=col_names.len())
        .map(|i| match dialect {
            SqlDialect::Postgres => format!("${i}"),
            _ => "?".to_string(),
        })
        .collect();
    let updates: Vec<String> = col_names
        .iter()
        .skip(1)
        .map(|c| match dialect {
            SqlDialect::Postgres => format!("{c} = EXCLUDED.{c}"),
            SqlDialect::Sqlite => format!("{c} = excluded.{c}"),
            SqlDialect::Mysql => format!("{c} = VALUES({c})"),
            SqlDialect::Clickhouse => unreachable!(),
        })
        .collect();

    let sql = match dialect {
        SqlDialect::Postgres => format!(
            "INSERT INTO {table} ({cols_joined}) VALUES ({}) ON CONFLICT (record_key) DO UPDATE SET {}",
            placeholders.join(", "),
            updates.join(", ")
        ),
        SqlDialect::Sqlite => format!(
            "INSERT INTO {table} ({cols_joined}) VALUES ({}) ON CONFLICT(record_key) DO UPDATE SET {}",
            placeholders.join(", "),
            updates.join(", ")
        ),
        SqlDialect::Mysql => format!(
            "INSERT INTO {table} ({cols_joined}) VALUES ({}) ON DUPLICATE KEY UPDATE {}",
            placeholders.join(", "),
            updates.join(", ")
        ),
        SqlDialect::Clickhouse => unreachable!(),
    };

    macro_rules! bind_and_run_dynamic {
        ($p:expr) => {{
            let mut tx = $p.begin().await?;
            for r in &batch.rows {
                let mut q = sqlx::query(&sql)
                    .bind(&r.record_key)
                    .bind(&r.account_profile);
                for cell in &r.values {
                    q = match cell {
                        DynamicCell::String(v) => q.bind(v),
                        DynamicCell::Int(v) => q.bind(v),
                        DynamicCell::Float(v) => q.bind(v),
                        DynamicCell::Bool(v) => q.bind(v),
                    };
                }
                q = q.bind(&r.raw_json).bind(&r.synced_at);
                q.execute(&mut *tx).await?;
            }
            tx.commit().await?;
        }};
    }

    match pool {
        #[cfg(feature = "sqlite")]
        SqlPool::Sqlite(p) => bind_and_run_dynamic!(p),
        #[cfg(feature = "postgres")]
        SqlPool::Postgres(p) => bind_and_run_dynamic!(p),
        #[cfg(feature = "mysql")]
        SqlPool::Mysql(p) => bind_and_run_dynamic!(p),
    }

    Ok(batch.rows.len())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryColKind {
    Text,
    Integer,
    Real,
}

#[derive(Debug, Clone)]
pub struct MemoryTableInput {
    pub table_name: String,
    pub columns: Vec<(String, MemoryColKind)>,
    pub rows: Vec<Map<String, Value>>,
}

fn quote_sqlite_ident(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.contains('\0') {
        anyhow::bail!("invalid SQLite column identifier '{raw}'");
    }
    Ok(format!("\"{}\"", trimmed.replace('"', "\"\"")))
}

fn parse_cell_i64(val: &Value) -> Option<i64> {
    match val {
        Value::Null => None,
        Value::Bool(b) => Some(if *b { 1 } else { 0 }),
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else if t.eq_ignore_ascii_case("true") {
                Some(1)
            } else if t.eq_ignore_ascii_case("false") {
                Some(0)
            } else {
                t.replace(',', "").parse::<i64>().ok()
            }
        }
        other => other.to_string().parse::<i64>().ok(),
    }
}

fn parse_cell_f64(val: &Value) -> Option<f64> {
    match val {
        Value::Null => None,
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        Value::String(s) => {
            let t = s.trim();
            if t.is_empty() {
                None
            } else {
                t.replace(',', "").trim_end_matches('%').parse::<f64>().ok()
            }
        }
        other => other.to_string().parse::<f64>().ok(),
    }
}

fn parse_cell_text(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        Value::Bool(b) => Some(b.to_string()),
        Value::Number(n) => Some(n.to_string()),
        other => Some(other.to_string()),
    }
}

#[cfg(feature = "sqlite")]
pub async fn query_in_memory_tables(
    tables: &[MemoryTableInput],
    readonly_sql: &str,
) -> Result<Vec<Map<String, Value>>> {
    let validated_sql = crate::validate_readonly_sql(readonly_sql)?;

    let opts = SqliteConnectOptions::from_str("sqlite::memory:")?;
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(opts)
        .await
        .context("failed to open in-memory SQLite engine")?;

    let mut tx = pool.begin().await?;
    for tbl in tables {
        if tbl.columns.is_empty() {
            continue;
        }
        let table = validate_table_name(&tbl.table_name)?;
        let mut col_defs = Vec::with_capacity(tbl.columns.len());
        let mut quoted_cols = Vec::with_capacity(tbl.columns.len());
        for (col_name, kind) in &tbl.columns {
            let q = quote_sqlite_ident(col_name)?;
            let sql_ty = match kind {
                MemoryColKind::Text => "TEXT",
                MemoryColKind::Integer => "INTEGER",
                MemoryColKind::Real => "REAL",
            };
            col_defs.push(format!("{q} {sql_ty}"));
            quoted_cols.push(q);
        }

        let create_sql = format!("CREATE TABLE {table} ({})", col_defs.join(", "));
        sqlx::query(&create_sql).execute(&mut *tx).await?;

        if !tbl.rows.is_empty() {
            let placeholders = vec!["?"; quoted_cols.len()].join(", ");
            let insert_sql = format!(
                "INSERT INTO {table} ({}) VALUES ({placeholders})",
                quoted_cols.join(", ")
            );
            for row in &tbl.rows {
                let mut q = sqlx::query(&insert_sql);
                for (col_name, kind) in &tbl.columns {
                    let cell = row.get(col_name).unwrap_or(&Value::Null);
                    q = match kind {
                        MemoryColKind::Integer => q.bind(parse_cell_i64(cell)),
                        MemoryColKind::Real => q.bind(parse_cell_f64(cell)),
                        MemoryColKind::Text => q.bind(parse_cell_text(cell)),
                    };
                }
                q.execute(&mut *tx).await?;
            }
        }
    }
    tx.commit().await?;

    query_sql_rows(&SqlPool::Sqlite(pool), &validated_sql).await
}
