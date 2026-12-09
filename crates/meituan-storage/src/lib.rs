#[cfg(feature = "clickhouse")]
pub mod clickhouse;
pub mod dynamic;
pub mod models;
#[cfg(feature = "mongodb")]
pub mod mongo;
pub mod schema;
#[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
pub mod sql_store;
pub mod template;

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use meituan_session::{default_data_dir, validate_profile_name};
use serde::Serialize;

pub use dynamic::{
    ColumnType, DynamicBatch, DynamicColumnDef, DynamicSchemaDef, builtin_resources_dir,
    builtin_schema_for, builtin_schemas, csv_escape, dedupe_by_record_key, extract_dot_path,
    extract_items_with_path,
    load_builtin_manifest_from_dir, load_builtin_manifest_json, load_builtin_manifest_value,
    load_builtin_schemas, parse_dynamic_records,
};
pub use models::{
    DatasetBatch, DatasetKind, InputFormat, TableMapping, parse_csv_to_json_array,
    parse_dataset_payload, parse_dataset_records, parse_dataset_value_items, validate_table_name,
};
pub use schema::{SqlDialect, create_table_statements};
#[cfg(feature = "sqlite")]
pub use sql_store::query_in_memory_tables;
pub use sql_store::{MemoryColKind, MemoryTableInput};
pub use template::{TemplateContext, now_iso_utc, parse_timestamp_ms};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StorageBackendKind {
    Sqlite,
    Postgres,
    Mysql,
    Clickhouse,
    Mongodb,
}

impl fmt::Display for StorageBackendKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            StorageBackendKind::Sqlite => "sqlite",
            StorageBackendKind::Postgres => "postgres",
            StorageBackendKind::Mysql => "mysql",
            StorageBackendKind::Clickhouse => "clickhouse",
            StorageBackendKind::Mongodb => "mongodb",
        };
        f.write_str(s)
    }
}

impl FromStr for StorageBackendKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "sqlite" | "sqlite3" => Ok(StorageBackendKind::Sqlite),
            "postgres" | "postgresql" | "pg" => Ok(StorageBackendKind::Postgres),
            "mysql" | "mariadb" => Ok(StorageBackendKind::Mysql),
            "clickhouse" | "ch" => Ok(StorageBackendKind::Clickhouse),
            "mongodb" | "mongo" => Ok(StorageBackendKind::Mongodb),
            other => bail!(
                "unsupported storage backend '{other}'; expected one of: sqlite, postgres, mysql, clickhouse, mongodb"
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DbIsolationMode {
    PerAccount,
    Shared,
}

impl fmt::Display for DbIsolationMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            DbIsolationMode::PerAccount => "per-account",
            DbIsolationMode::Shared => "shared",
        };
        f.write_str(s)
    }
}

#[derive(Debug, Clone)]
pub struct StorageConfig {
    pub backend: StorageBackendKind,
    pub dsn: String,
    pub database: Option<String>,
    pub db_mode: DbIsolationMode,
    pub auto_create: bool,
    pub tables: TableMapping,
}

#[derive(Debug, Clone, Serialize)]
pub struct TableCount {
    pub dataset: String,
    pub table_name: String,
    pub rows: u64,
    pub profile_rows: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct SyncWriteReport {
    pub backend: StorageBackendKind,
    pub db_mode: DbIsolationMode,
    pub account_profile: String,
    pub dataset: String,
    pub table_name: String,
    pub upserted: usize,
}

pub enum StorageEngine {
    #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
    Sql(sql_store::SqlPool),
    #[cfg(feature = "clickhouse")]
    Clickhouse(clickhouse::ClickhouseStore),
    #[cfg(feature = "mongodb")]
    Mongodb(mongo::MongoStore),
}

pub fn default_sqlite_path(db_mode: DbIsolationMode, profile: &str) -> Result<PathBuf> {
    let filename = match db_mode {
        DbIsolationMode::PerAccount => {
            let profile = validate_profile_name(profile)?;
            format!("{profile}.db")
        }
        DbIsolationMode::Shared => "shared.db".to_string(),
    };
    Ok(default_data_dir()?.join("data").join(filename))
}

pub fn default_database_name(db_mode: DbIsolationMode, profile: &str) -> Result<String> {
    match db_mode {
        DbIsolationMode::Shared => Ok("agent_meituan".to_string()),
        DbIsolationMode::PerAccount => {
            let valid = validate_profile_name(profile)?;
            let suffix: String = valid
                .chars()
                .map(|c| if c == '-' { '_' } else { c })
                .collect();
            Ok(format!("agent_meituan_{suffix}"))
        }
    }
}

pub fn redact_dsn(dsn: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(dsn)
        && parsed.password().is_some()
    {
        let _ = parsed.set_password(Some("***"));
        return parsed.to_string();
    }
    dsn.to_string()
}

pub fn resolve_storage_target(
    backend: StorageBackendKind,
    explicit_dsn: Option<&str>,
    explicit_database: Option<&str>,
    db_mode: DbIsolationMode,
    profile: &str,
) -> Result<(String, Option<String>)> {
    let custom_db = explicit_database
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    match backend {
        StorageBackendKind::Sqlite => {
            let dsn = match explicit_dsn.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw) => raw.to_string(),
                None => default_sqlite_path(db_mode, profile)?.display().to_string(),
            };
            Ok((dsn, None))
        }
        StorageBackendKind::Clickhouse => {
            let dsn = explicit_dsn
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("http://127.0.0.1:8123")
                .to_string();
            let db = match custom_db {
                Some(d) => Some(d),
                None => Some(default_database_name(db_mode, profile)?),
            };
            Ok((dsn, db))
        }
        StorageBackendKind::Mongodb => {
            let dsn = explicit_dsn
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("mongodb://127.0.0.1:27017")
                .to_string();
            let db = match custom_db {
                Some(d) => Some(d),
                None => Some(default_database_name(db_mode, profile)?),
            };
            Ok((dsn, db))
        }
        StorageBackendKind::Postgres | StorageBackendKind::Mysql => {
            let raw_dsn = explicit_dsn
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .with_context(|| {
                    format!(
                        "--dsn is required for {backend} (e.g. {backend}://user:pass@host:port/db)"
                    )
                })?;

            let mut parsed =
                url::Url::parse(raw_dsn).with_context(|| format!("invalid {backend} DSN"))?;
            let has_path_db = !parsed.path().trim_matches('/').is_empty();
            if let Some(db) = &custom_db {
                parsed.set_path(&format!("/{db}"));
            } else if !has_path_db {
                let db = default_database_name(db_mode, profile)?;
                parsed.set_path(&format!("/{db}"));
            }
            Ok((parsed.to_string(), custom_db))
        }
    }
}

impl StorageEngine {
    pub async fn connect(cfg: &StorageConfig) -> Result<Self> {
        let engine = match cfg.backend {
            StorageBackendKind::Sqlite => {
                #[cfg(feature = "sqlite")]
                {
                    StorageEngine::Sql(sql_store::connect_sqlite(&cfg.dsn).await?)
                }
                #[cfg(not(feature = "sqlite"))]
                {
                    bail!("compiled without 'sqlite' feature");
                }
            }
            StorageBackendKind::Postgres => {
                #[cfg(feature = "postgres")]
                {
                    StorageEngine::Sql(sql_store::connect_postgres(&cfg.dsn).await?)
                }
                #[cfg(not(feature = "postgres"))]
                {
                    bail!("compiled without 'postgres' feature");
                }
            }
            StorageBackendKind::Mysql => {
                #[cfg(feature = "mysql")]
                {
                    StorageEngine::Sql(sql_store::connect_mysql(&cfg.dsn).await?)
                }
                #[cfg(not(feature = "mysql"))]
                {
                    bail!("compiled without 'mysql' feature");
                }
            }
            StorageBackendKind::Clickhouse => {
                #[cfg(feature = "clickhouse")]
                {
                    StorageEngine::Clickhouse(clickhouse::ClickhouseStore::new(
                        &cfg.dsn,
                        cfg.database.as_deref(),
                    )?)
                }
                #[cfg(not(feature = "clickhouse"))]
                {
                    bail!("compiled without 'clickhouse' feature");
                }
            }
            StorageBackendKind::Mongodb => {
                #[cfg(feature = "mongodb")]
                {
                    StorageEngine::Mongodb(
                        mongo::MongoStore::connect(&cfg.dsn, cfg.database.as_deref()).await?,
                    )
                }
                #[cfg(not(feature = "mongodb"))]
                {
                    bail!("compiled without 'mongodb' feature");
                }
            }
        };

        if cfg.auto_create {
            engine.ensure_schema(&cfg.tables).await?;
        }
        Ok(engine)
    }

    pub async fn ensure_schema(&self, tables: &TableMapping) -> Result<()> {
        match self {
            #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
            StorageEngine::Sql(pool) => sql_store::ensure_sql_schema(pool, tables).await,
            #[cfg(feature = "clickhouse")]
            StorageEngine::Clickhouse(ch) => ch.ensure_schema(tables).await,
            #[cfg(feature = "mongodb")]
            StorageEngine::Mongodb(mg) => mg.ensure_schema(tables).await,
        }
    }

    pub async fn upsert_batch(
        &self,
        cfg: &StorageConfig,
        profile: &str,
        batch: &DatasetBatch,
    ) -> Result<SyncWriteReport> {
        let table_name = validate_table_name(&cfg.tables.table_for(batch.kind()))?;
        let mut dyn_batch = batch.dynamic.clone();
        dyn_batch.table_name = table_name;
        self.upsert_dynamic_batch(cfg, profile, &dyn_batch).await
    }

    pub async fn ensure_dynamic_schema(
        &self,
        schema_key: &str,
        schema: &DynamicSchemaDef,
    ) -> Result<()> {
        match self {
            #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
            StorageEngine::Sql(pool) => {
                sql_store::ensure_dynamic_sql_schema(pool, schema_key, schema).await
            }
            #[cfg(feature = "clickhouse")]
            StorageEngine::Clickhouse(ch) => ch.ensure_dynamic_schema(schema_key, schema).await,
            #[cfg(feature = "mongodb")]
            StorageEngine::Mongodb(mg) => mg.ensure_dynamic_schema(schema_key, schema).await,
        }
    }

    pub async fn upsert_dynamic_batch(
        &self,
        cfg: &StorageConfig,
        profile: &str,
        batch: &DynamicBatch,
    ) -> Result<SyncWriteReport> {
        let upserted = match self {
            #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
            StorageEngine::Sql(pool) => sql_store::upsert_dynamic_sql_batch(pool, batch).await?,
            #[cfg(feature = "clickhouse")]
            StorageEngine::Clickhouse(ch) => ch.upsert_dynamic_batch(batch).await?,
            #[cfg(feature = "mongodb")]
            StorageEngine::Mongodb(mg) => mg.upsert_dynamic_batch(batch).await?,
        };
        Ok(SyncWriteReport {
            backend: cfg.backend,
            db_mode: cfg.db_mode,
            account_profile: profile.to_string(),
            dataset: batch.schema_name.clone(),
            table_name: batch.table_name.clone(),
            upserted,
        })
    }

    pub async fn table_counts(
        &self,
        tables: &TableMapping,
        profile: &str,
    ) -> Result<Vec<TableCount>> {
        match self {
            #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
            StorageEngine::Sql(pool) => {
                sql_store::query_sql_table_counts(pool, tables, profile).await
            }
            #[cfg(feature = "clickhouse")]
            StorageEngine::Clickhouse(ch) => ch.table_counts(tables, profile).await,
            #[cfg(feature = "mongodb")]
            StorageEngine::Mongodb(mg) => mg.table_counts(tables, profile).await,
        }
    }

    pub async fn query_readonly(
        &self,
        tables: &TableMapping,
        sql: Option<&str>,
        dataset: DatasetKind,
        limit: u32,
    ) -> Result<Vec<serde_json::Map<String, serde_json::Value>>> {
        let default_sql = || -> Result<String> {
            let table = validate_table_name(&tables.table_for(dataset))?;
            Ok(format!(
                "SELECT * FROM {table} ORDER BY synced_at DESC LIMIT {limit}"
            ))
        };

        match self {
            #[cfg(any(feature = "sqlite", feature = "postgres", feature = "mysql"))]
            StorageEngine::Sql(pool) => {
                let stmt = match sql {
                    Some(raw) => validate_readonly_sql(raw)?,
                    None => default_sql()?,
                };
                sql_store::query_sql_rows(pool, &stmt).await
            }
            #[cfg(feature = "clickhouse")]
            StorageEngine::Clickhouse(ch) => {
                let stmt = match sql {
                    Some(raw) => validate_readonly_sql(raw)?,
                    None => default_sql()?,
                };
                ch.query_rows(&stmt).await
            }
            #[cfg(feature = "mongodb")]
            StorageEngine::Mongodb(mg) => {
                if sql.is_some() {
                    bail!("MongoDB does not accept --sql; pass --dataset <NAME> --limit <N>");
                }
                let coll = tables.table_for(dataset);
                mg.find_rows(&coll, limit as i64).await
            }
        }
    }
}

pub fn schema_statements_for_backend(
    backend: StorageBackendKind,
    tables: &TableMapping,
) -> Result<Vec<String>> {
    match backend {
        StorageBackendKind::Sqlite => create_table_statements(SqlDialect::Sqlite, tables),
        StorageBackendKind::Postgres => create_table_statements(SqlDialect::Postgres, tables),
        StorageBackendKind::Mysql => create_table_statements(SqlDialect::Mysql, tables),
        StorageBackendKind::Clickhouse => create_table_statements(SqlDialect::Clickhouse, tables),
        StorageBackendKind::Mongodb => Ok(DatasetKind::ALL
            .iter()
            .map(|kind| {
                let coll = tables.table_for(*kind);
                format!("db.createCollection(\"{coll}\"); db.{coll}.createIndex({{\"record_key\": 1}}, {{\"unique\": true}});")
            })
            .collect()),
    }
}

pub fn dynamic_schema_statement_for_backend(
    backend: StorageBackendKind,
    schema_key: &str,
    schema: &DynamicSchemaDef,
) -> Result<String> {
    let table = schema.validate(schema_key)?;
    match backend {
        StorageBackendKind::Sqlite => schema.ddl_for(SqlDialect::Sqlite, &table),
        StorageBackendKind::Postgres => schema.ddl_for(SqlDialect::Postgres, &table),
        StorageBackendKind::Mysql => schema.ddl_for(SqlDialect::Mysql, &table),
        StorageBackendKind::Clickhouse => schema.ddl_for(SqlDialect::Clickhouse, &table),
        StorageBackendKind::Mongodb => Ok(format!(
            "db.createCollection(\"{table}\"); db.{table}.createIndex({{\"record_key\": 1}}, {{\"unique\": true}});"
        )),
    }
}

pub fn validate_readonly_sql(raw: &str) -> Result<String> {
    let trimmed = raw.trim().trim_end_matches(';').trim();
    if trimmed.is_empty() {
        bail!("SQL query cannot be empty");
    }
    if trimmed.contains(';') {
        bail!("only a single SQL statement is permitted");
    }
    let upper = trimmed.to_ascii_uppercase();
    let first_word = upper.split_whitespace().next().unwrap_or_default();
    if !matches!(
        first_word,
        "SELECT" | "WITH" | "EXPLAIN" | "PRAGMA" | "SHOW"
    ) {
        bail!("only read-only SELECT/WITH/EXPLAIN/PRAGMA/SHOW queries are allowed");
    }
    for forbidden in [
        "INSERT", "UPDATE", "DELETE", "DROP", "ALTER", "TRUNCATE", "CREATE", "REPLACE", "ATTACH",
        "DETACH", "VACUUM",
    ] {
        if upper
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .any(|tok| tok == forbidden)
        {
            bail!("read-only query cannot contain '{forbidden}'");
        }
    }
    Ok(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_per_account_and_shared_targets() {
        let (sq_per, _) = resolve_storage_target(
            StorageBackendKind::Sqlite,
            None,
            None,
            DbIsolationMode::PerAccount,
            "shop-a",
        )
        .unwrap();
        assert!(sq_per.ends_with("shop-a.db"));

        let (sq_shared, _) = resolve_storage_target(
            StorageBackendKind::Sqlite,
            None,
            None,
            DbIsolationMode::Shared,
            "shop-a",
        )
        .unwrap();
        assert!(sq_shared.ends_with("shared.db"));

        let (_, ch_per) = resolve_storage_target(
            StorageBackendKind::Clickhouse,
            None,
            None,
            DbIsolationMode::PerAccount,
            "shop-a",
        )
        .unwrap();
        assert_eq!(ch_per.as_deref(), Some("agent_meituan_shop_a"));

        let (pg_per, _) = resolve_storage_target(
            StorageBackendKind::Postgres,
            Some("postgres://user:pass@127.0.0.1:5432"),
            None,
            DbIsolationMode::PerAccount,
            "shop-a",
        )
        .unwrap();
        assert_eq!(
            pg_per,
            "postgres://user:pass@127.0.0.1:5432/agent_meituan_shop_a"
        );
    }

    #[test]
    fn enforces_readonly_sql_queries() {
        assert!(validate_readonly_sql("SELECT * FROM stores LIMIT 10;").is_ok());
        assert!(validate_readonly_sql("WITH cte AS (SELECT 1) SELECT * FROM cte").is_ok());
        assert!(validate_readonly_sql("DELETE FROM stores").is_err());
        assert!(validate_readonly_sql("SELECT 1; DROP TABLE stores").is_err());
        assert!(validate_readonly_sql("WITH d AS (DELETE FROM stores) SELECT * FROM d").is_err());
    }
}
