use std::collections::HashMap;
use std::fmt;
use std::str::FromStr;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::dynamic::{DynamicBatch, builtin_schema_for, parse_dynamic_records};
use crate::template::TemplateContext;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatasetKind {
    Store,
    IncomeDetail,
    VoucherSale,
    Feedback,
    StoreRos,
    ProfitDetail,
    Project,
}

impl DatasetKind {
    pub const ALL: [DatasetKind; 7] = [
        DatasetKind::Store,
        DatasetKind::IncomeDetail,
        DatasetKind::VoucherSale,
        DatasetKind::Feedback,
        DatasetKind::StoreRos,
        DatasetKind::ProfitDetail,
        DatasetKind::Project,
    ];

    pub fn default_table_name(self) -> &'static str {
        match self {
            DatasetKind::Store => "stores",
            DatasetKind::IncomeDetail => "income_details",
            DatasetKind::VoucherSale => "voucher_sales",
            DatasetKind::Feedback => "feedbacks",
            DatasetKind::StoreRos => "store_ros",
            DatasetKind::ProfitDetail => "profit_details",
            DatasetKind::Project => "projects",
        }
    }

    pub fn cli_name(self) -> &'static str {
        match self {
            DatasetKind::Store => "store",
            DatasetKind::IncomeDetail => "income",
            DatasetKind::VoucherSale => "voucher",
            DatasetKind::Feedback => "feedback",
            DatasetKind::StoreRos => "ros",
            DatasetKind::ProfitDetail => "profit",
            DatasetKind::Project => "project",
        }
    }
}

pub fn validate_table_name(name: &str) -> Result<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        bail!("table name cannot be empty");
    }
    if trimmed.len() > 64 {
        bail!("table name '{trimmed}' cannot exceed 64 characters");
    }
    let mut bytes = trimmed.bytes();
    let first = bytes.next().unwrap_or_default();
    if !(first.is_ascii_alphabetic() || first == b'_')
        || !bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        bail!(
            "invalid table name '{trimmed}': must start with ASCII letter or '_' and contain only letters, digits, or '_'"
        );
    }
    Ok(trimmed.to_string())
}

#[derive(Debug, Clone, Default)]
pub struct TableMapping {
    overrides: HashMap<DatasetKind, String>,
    prefix: String,
}

impl TableMapping {
    pub fn with_prefix(prefix: Option<&str>) -> Result<Self> {
        let prefix = match prefix {
            Some(p) if !p.trim().is_empty() => validate_table_name(p)?,
            _ => String::new(),
        };
        Ok(Self {
            overrides: HashMap::new(),
            prefix,
        })
    }

    pub fn set(&mut self, kind: DatasetKind, table_name: &str) -> Result<()> {
        let valid = validate_table_name(table_name)?;
        self.overrides.insert(kind, valid);
        Ok(())
    }

    pub fn parse_entries(&mut self, entries: &[String]) -> Result<()> {
        for raw in entries {
            for part in raw.split(',') {
                let item = part.trim();
                if item.is_empty() {
                    continue;
                }
                let (ds_raw, tbl_raw) = item.split_once('=').with_context(|| {
                    format!("invalid table mapping '{item}', expected 'dataset=table_name'")
                })?;
                let kind: DatasetKind = ds_raw.parse()?;
                self.set(kind, tbl_raw)?;
            }
        }
        Ok(())
    }

    pub fn table_for(&self, kind: DatasetKind) -> String {
        if let Some(custom) = self.overrides.get(&kind) {
            return custom.clone();
        }
        if self.prefix.is_empty() {
            kind.default_table_name().to_string()
        } else {
            format!("{}{}", self.prefix, kind.default_table_name())
        }
    }
}

impl fmt::Display for DatasetKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.cli_name())
    }
}

impl FromStr for DatasetKind {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "store" | "stores" | "meituan_store" => Ok(DatasetKind::Store),
            "income" | "income_detail" | "meituan_income_detail" => Ok(DatasetKind::IncomeDetail),
            "voucher" | "voucher_sale" | "meituan_voucher_sale_detail" => {
                Ok(DatasetKind::VoucherSale)
            }
            "feedback" | "review" | "meituan_feedback" => Ok(DatasetKind::Feedback),
            "ros" | "store_ros" | "meituan_store_ros" => Ok(DatasetKind::StoreRos),
            "profit" | "profit_detail" | "meituan_profit_detail" => Ok(DatasetKind::ProfitDetail),
            "project" | "product" | "meituan_project" => Ok(DatasetKind::Project),
            other => bail!(
                "unknown dataset '{other}'; expected one of: store, income, voucher, feedback, ros, profit, project"
            ),
        }
    }
}

#[derive(Debug, Clone)]
pub struct DatasetBatch {
    pub kind: DatasetKind,
    pub dynamic: DynamicBatch,
}

impl DatasetBatch {
    pub fn kind(&self) -> DatasetKind {
        self.kind
    }

    pub fn len(&self) -> usize {
        self.dynamic.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.dynamic.rows.is_empty()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFormat {
    Auto,
    Json,
    Csv,
}

pub fn parse_dataset_payload(
    dataset: DatasetKind,
    profile: &str,
    raw: &str,
    format: InputFormat,
) -> Result<DatasetBatch> {
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    match format {
        InputFormat::Json => parse_dataset_records(dataset, profile, trimmed),
        InputFormat::Csv => {
            let json_arr = parse_csv_to_json_array(trimmed)?;
            parse_dataset_value_items(dataset, profile, &json_arr)
        }
        InputFormat::Auto => {
            if trimmed.starts_with('{') || trimmed.starts_with('[') {
                parse_dataset_records(dataset, profile, trimmed)
            } else {
                let json_arr = parse_csv_to_json_array(trimmed)?;
                parse_dataset_value_items(dataset, profile, &json_arr)
            }
        }
    }
}

pub fn parse_dataset_records(
    dataset: DatasetKind,
    profile: &str,
    raw_json: &str,
) -> Result<DatasetBatch> {
    let root: Value =
        serde_json::from_str(raw_json).context("upstream/input payload is not valid JSON")?;
    let items = extract_record_array(&root)?;
    parse_dataset_value_items(dataset, profile, &items)
}

pub fn parse_dataset_value_items(
    dataset: DatasetKind,
    profile: &str,
    items: &[Value],
) -> Result<DatasetBatch> {
    let schema = builtin_schema_for(dataset);
    let ctx = TemplateContext::new(profile);
    let dynamic = parse_dynamic_records(dataset.cli_name(), &schema, profile, items, &ctx)?;
    Ok(DatasetBatch {
        kind: dataset,
        dynamic,
    })
}

pub(crate) fn extract_record_array(root: &Value) -> Result<Vec<Value>> {
    if let Some(arr) = root.as_array() {
        return Ok(arr.clone());
    }
    if let Some(obj) = root.as_object() {
        for key in ["list", "rows", "records", "items", "result"] {
            if let Some(arr) = obj.get(key).and_then(Value::as_array) {
                return Ok(arr.clone());
            }
        }
        if let Some(data) = obj.get("data") {
            if let Some(arr) = data.as_array() {
                return Ok(arr.clone());
            }
            if let Some(inner) = data.as_object() {
                for key in ["list", "rows", "records", "items", "poiList"] {
                    if let Some(arr) = inner.get(key).and_then(Value::as_array) {
                        return Ok(arr.clone());
                    }
                }
            }
        }
        return Ok(vec![root.clone()]);
    }
    bail!("expected a JSON object or array of records")
}

pub fn parse_csv_to_json_array(raw: &str) -> Result<Vec<Value>> {
    let rows = parse_rfc4180_csv(raw)?;
    if rows.is_empty() {
        bail!("CSV input is empty");
    }
    let headers: Vec<String> = rows[0]
        .iter()
        .map(|h| h.trim().trim_start_matches('\u{feff}').to_string())
        .collect();
    if headers.is_empty() || headers.iter().all(|h| h.is_empty()) {
        bail!("CSV header row is empty");
    }

    let mut out = Vec::with_capacity(rows.len().saturating_sub(1));
    for row in rows.iter().skip(1) {
        if row.len() == 1 && row[0].trim().is_empty() {
            continue;
        }
        let mut obj = serde_json::Map::new();
        for (idx, key) in headers.iter().enumerate() {
            if key.is_empty() {
                continue;
            }
            let val = row.get(idx).map(|s| s.trim()).unwrap_or("");
            obj.insert(key.clone(), Value::String(val.to_string()));
        }
        out.push(Value::Object(obj));
    }
    Ok(out)
}

fn parse_rfc4180_csv(input: &str) -> Result<Vec<Vec<String>>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    field.push('"');
                    chars.next();
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(ch);
            }
        } else {
            match ch {
                '"' if field.is_empty() => {
                    in_quotes = true;
                }
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                _ => field.push(ch),
            }
        }
    }

    if in_quotes {
        bail!("unterminated quoted field in CSV input");
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_default_and_custom_table_names() {
        let mut map = TableMapping::with_prefix(Some("mt_")).unwrap();
        assert_eq!(map.table_for(DatasetKind::Store), "mt_stores");
        map.parse_entries(&["store=custom_shops,income=orders_2026".into()])
            .unwrap();
        assert_eq!(map.table_for(DatasetKind::Store), "custom_shops");
        assert_eq!(map.table_for(DatasetKind::IncomeDetail), "orders_2026");
        assert_eq!(map.table_for(DatasetKind::VoucherSale), "mt_voucher_sales");
        assert!(validate_table_name("bad;drop").is_err());
        assert!(validate_table_name("123bad").is_err());
    }

    #[test]
    fn parses_enveloped_store_and_ros_records_via_builtin_json() {
        let store_json = r#"{"data":{"list":[{"poiId":101,"displayName":"朝阳店","cityName":"北京","status":1}]}}"#;
        let batch = parse_dataset_records(DatasetKind::Store, "shop-a", store_json).unwrap();
        let rows = batch.dynamic.to_json_rows();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["record_key"], "shop-a:101");
        assert_eq!(rows[0]["store_name"], "朝阳店");
        assert_eq!(rows[0]["city_name"], "北京");
        assert_eq!(rows[0]["status"], 1);

        let ros_json = r#"[{"poi_id":"101","poi_name":"朝阳店","ros_score":4.8,"start_time":"2026-12-07","decoration":{"obtainScore":"95.5"}}]"#;
        let ros_batch = parse_dataset_records(DatasetKind::StoreRos, "shop-a", ros_json).unwrap();
        let ros_rows = ros_batch.dynamic.to_json_rows();
        assert_eq!(ros_rows.len(), 1);
        assert_eq!(ros_rows[0]["decoration_score"], 95.5);
    }

    #[test]
    fn parses_csv_with_bom_and_quoted_commas() {
        let csv = "\u{feff}poi_id,display_name,city_name,status\r\n101,\"朝阳店,A区\",北京,1\r\n102,\"海淀\"\"旗舰\"\"店\",北京,1\r\n";
        let batch =
            parse_dataset_payload(DatasetKind::Store, "shop-a", csv, InputFormat::Auto).unwrap();
        let rows = batch.dynamic.to_json_rows();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["store_name"], "朝阳店,A区");
        assert_eq!(rows[1]["store_name"], "海淀\"旗舰\"店");
    }
}
