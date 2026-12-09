use anyhow::Result;

use crate::dynamic::builtin_schema_for;
use crate::models::{DatasetKind, TableMapping};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SqlDialect {
    Sqlite,
    Postgres,
    Mysql,
    Clickhouse,
}

pub fn create_table_statements(dialect: SqlDialect, tables: &TableMapping) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(DatasetKind::ALL.len());
    for kind in DatasetKind::ALL {
        let name = tables.table_for(kind);
        out.extend(builtin_schema_for(kind).ddl_statements_for(dialect, &name)?);
    }
    Ok(out)
}

pub fn create_table_sql(
    dialect: SqlDialect,
    kind: DatasetKind,
    table_name: &str,
) -> Result<String> {
    builtin_schema_for(kind).ddl_for(dialect, table_name)
}
