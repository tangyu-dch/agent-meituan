use anyhow::{Context, Result};
use futures_util::TryStreamExt;
use mongodb::bson::{Document, doc, to_document};
use mongodb::options::{ClientOptions, IndexOptions};
use mongodb::{Client, Database, IndexModel};
use serde::Serialize;
use serde_json::{Map, Value};

use crate::TableCount;
use crate::dynamic::{DynamicBatch, DynamicSchemaDef};
use crate::models::{DatasetKind, TableMapping, validate_table_name};

pub struct MongoStore {
    db: Database,
}

impl MongoStore {
    pub async fn connect(dsn: &str, database_override: Option<&str>) -> Result<Self> {
        let opts = ClientOptions::parse(dsn)
            .await
            .with_context(|| format!("invalid MongoDB DSN '{dsn}'"))?;
        let default_db = opts.default_database.clone();
        let db_name = database_override
            .map(str::to_string)
            .filter(|s| !s.is_empty())
            .or(default_db)
            .unwrap_or_else(|| "agent_meituan".to_string());

        let client = Client::with_options(opts).context("failed to create MongoDB client")?;
        Ok(Self {
            db: client.database(&db_name),
        })
    }

    pub async fn ensure_schema(&self, tables: &TableMapping) -> Result<()> {
        let existing = self
            .db
            .list_collection_names()
            .await
            .context("failed to list MongoDB collections")?;

        for kind in DatasetKind::ALL {
            let name = validate_table_name(&tables.table_for(kind))?;
            self.ensure_collection_with_key_index(&existing, &name)
                .await?;
        }
        Ok(())
    }

    pub async fn ensure_dynamic_schema(
        &self,
        schema_key: &str,
        schema: &DynamicSchemaDef,
    ) -> Result<()> {
        let name = schema.validate(schema_key)?;
        let existing = self
            .db
            .list_collection_names()
            .await
            .context("failed to list MongoDB collections")?;
        self.ensure_collection_with_key_index(&existing, &name)
            .await
    }

    async fn ensure_collection_with_key_index(
        &self,
        existing: &[String],
        name: &str,
    ) -> Result<()> {
        if !existing.iter().any(|c| c == name) {
            self.db
                .create_collection(name)
                .await
                .with_context(|| format!("failed to create MongoDB collection '{name}'"))?;
        }
        let coll = self.db.collection::<Document>(name);
        let index = IndexModel::builder()
            .keys(doc! { "record_key": 1 })
            .options(IndexOptions::builder().unique(true).build())
            .build();
        coll.create_index(index).await.with_context(|| {
            format!("failed to create unique index on MongoDB collection '{name}'")
        })?;
        Ok(())
    }

    pub async fn upsert_dynamic_batch(&self, batch: &DynamicBatch) -> Result<usize> {
        let coll_name = validate_table_name(&batch.table_name)?;
        let json_rows = batch.to_json_rows();
        upsert_docs(&self.db, &coll_name, &json_rows, |r| {
            r.get("record_key")
                .and_then(Value::as_str)
                .unwrap_or_default()
        })
        .await
    }

    pub async fn table_counts(
        &self,
        tables: &TableMapping,
        profile: &str,
    ) -> Result<Vec<TableCount>> {
        let mut out = Vec::with_capacity(DatasetKind::ALL.len());
        for kind in DatasetKind::ALL {
            let table = validate_table_name(&tables.table_for(kind))?;
            let coll = self.db.collection::<Document>(&table);
            let rows = coll.count_documents(doc! {}).await.unwrap_or(0);
            let profile_rows = coll
                .count_documents(doc! { "account_profile": profile })
                .await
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

    pub async fn find_rows(&self, collection: &str, limit: i64) -> Result<Vec<Map<String, Value>>> {
        let coll_name = validate_table_name(collection)?;
        let coll = self.db.collection::<Document>(&coll_name);
        let cursor = coll
            .find(doc! {})
            .sort(doc! { "synced_at": -1 })
            .limit(limit)
            .await
            .with_context(|| format!("failed to query MongoDB collection '{coll_name}'"))?;
        let docs: Vec<Document> = cursor.try_collect().await?;
        let mut out = Vec::with_capacity(docs.len());
        for d in docs {
            if let Ok(Value::Object(mut obj)) = serde_json::to_value(&d) {
                obj.remove("_id");
                out.push(obj);
            }
        }
        Ok(out)
    }
}

async fn upsert_docs<T: Serialize>(
    db: &Database,
    collection: &str,
    rows: &[T],
    key_fn: impl Fn(&T) -> &str,
) -> Result<usize> {
    let coll = db.collection::<Document>(collection);
    for row in rows {
        let key = key_fn(row);
        let doc_val = to_document(row).context("failed to encode record as BSON document")?;
        coll.replace_one(doc! { "record_key": key }, doc_val)
            .upsert(true)
            .await
            .with_context(|| format!("failed to upsert document into '{collection}'"))?;
    }
    Ok(rows.len())
}
