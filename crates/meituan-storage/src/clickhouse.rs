use std::time::Duration;

use anyhow::{Context, Result, bail};
use reqwest::Client;
use serde::Serialize;
use serde_json::{Map, Value};
use url::Url;

use crate::TableCount;
use crate::dynamic::{DynamicBatch, DynamicSchemaDef};
use crate::models::{DatasetKind, TableMapping, validate_table_name};
use crate::schema::{SqlDialect, create_table_statements};

pub struct ClickhouseStore {
    client: Client,
    base_url: Url,
    database: String,
    username: Option<String>,
    password: Option<String>,
}

impl ClickhouseStore {
    pub fn new(dsn: &str, database_override: Option<&str>) -> Result<Self> {
        let mut parsed =
            Url::parse(dsn).with_context(|| format!("invalid ClickHouse URL '{dsn}'"))?;
        let username = if parsed.username().is_empty() {
            None
        } else {
            Some(parsed.username().to_string())
        };
        let password = parsed.password().map(str::to_string);
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);

        let path_db = parsed.path().trim_matches('/').to_string();
        let database = database_override
            .map(str::to_string)
            .filter(|s| !s.is_empty())
            .or_else(|| (!path_db.is_empty()).then_some(path_db))
            .unwrap_or_else(|| "agent_meituan".to_string());
        parsed.set_path("/");

        let client = Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .context("failed to build ClickHouse HTTP client")?;

        Ok(Self {
            client,
            base_url: parsed,
            database,
            username,
            password,
        })
    }

    pub async fn ensure_schema(&self, tables: &TableMapping) -> Result<()> {
        let safe_db = sanitize_identifier(&self.database)?;
        let create_db = format!("CREATE DATABASE IF NOT EXISTS {safe_db}");
        self.exec_sql(None, &create_db).await?;

        for stmt in create_table_statements(SqlDialect::Clickhouse, tables)? {
            self.exec_sql(Some(&safe_db), &stmt).await?;
        }
        Ok(())
    }

    pub async fn ensure_dynamic_schema(
        &self,
        schema_key: &str,
        schema: &DynamicSchemaDef,
    ) -> Result<()> {
        let safe_db = sanitize_identifier(&self.database)?;
        let create_db = format!("CREATE DATABASE IF NOT EXISTS {safe_db}");
        self.exec_sql(None, &create_db).await?;
        let table = schema.validate(schema_key)?;
        let ddl = schema.ddl_for(SqlDialect::Clickhouse, &table)?;
        self.exec_sql(Some(&safe_db), &ddl).await?;
        Ok(())
    }

    pub async fn upsert_dynamic_batch(&self, batch: &DynamicBatch) -> Result<usize> {
        if batch.rows.is_empty() {
            return Ok(0);
        }
        let safe_db = sanitize_identifier(&self.database)?;
        let table = validate_table_name(&batch.table_name)?;
        let json_rows = batch.to_json_rows();
        let lines = serialize_json_each_row(&json_rows)?;
        let query = format!("INSERT INTO {table} FORMAT JSONEachRow\n{lines}");
        self.exec_sql(Some(&safe_db), &query).await?;
        Ok(batch.rows.len())
    }

    pub async fn table_counts(
        &self,
        tables: &TableMapping,
        profile: &str,
    ) -> Result<Vec<TableCount>> {
        let safe_db = sanitize_identifier(&self.database)?;
        let safe_profile = profile.replace('\'', "''");
        let mut out = Vec::with_capacity(DatasetKind::ALL.len());
        for kind in DatasetKind::ALL {
            let table = validate_table_name(&tables.table_for(kind))?;
            let resp = self
                .exec_sql(
                    Some(&safe_db),
                    &format!(
                        "SELECT count(), countIf(account_profile = '{safe_profile}') FROM {table} FORMAT TabSeparated"
                    ),
                )
                .await?;
            let mut parts = resp.trim().split('\t');
            let rows = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            let profile_rows = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            out.push(TableCount {
                dataset: kind.cli_name().to_string(),
                table_name: table,
                rows,
                profile_rows,
            });
        }
        Ok(out)
    }

    pub async fn query_rows(&self, sql: &str) -> Result<Vec<Map<String, Value>>> {
        let safe_db = sanitize_identifier(&self.database)?;
        let query = format!("{sql} FORMAT JSON");
        let resp = self.exec_sql(Some(&safe_db), &query).await?;
        let root: Value =
            serde_json::from_str(&resp).context("invalid JSON response from ClickHouse")?;
        let arr = root
            .get("data")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        Ok(arr
            .into_iter()
            .filter_map(|v| v.as_object().cloned())
            .collect())
    }

    async fn exec_sql(&self, db: Option<&str>, body: &str) -> Result<String> {
        let mut url = self.base_url.clone();
        if let Some(db_name) = db {
            url.query_pairs_mut().append_pair("database", db_name);
        }
        let mut req = self.client.post(url).body(body.to_string());
        if let Some(user) = &self.username {
            req = req.basic_auth(user, self.password.as_deref());
        }
        let resp = req.send().await.context("ClickHouse HTTP request failed")?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            bail!("ClickHouse HTTP {}: {}", status.as_u16(), text.trim());
        }
        Ok(text)
    }
}

fn serialize_json_each_row<T: Serialize>(rows: &[T]) -> Result<String> {
    let mut buf = String::new();
    for row in rows {
        buf.push_str(&serde_json::to_string(row)?);
        buf.push('\n');
    }
    Ok(buf)
}

fn sanitize_identifier(raw: &str) -> Result<String> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        bail!("invalid ClickHouse database identifier '{raw}'");
    }
    Ok(raw.to_string())
}
