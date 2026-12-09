use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};

use meituan_storage::{
    ColumnType, DatasetKind, DbIsolationMode, DynamicColumnDef, DynamicSchemaDef,
    StorageBackendKind, StorageConfig, StorageEngine, TableMapping, TemplateContext,
    parse_dataset_records, parse_dynamic_records,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

#[tokio::test]
async fn sqlite_shared_and_per_account_modes_upsert_cleanly() {
    let work_dir = std::env::temp_dir().join(format!("agent_mt_sqlite_{}", std::process::id()));
    let _ = fs::remove_dir_all(&work_dir);
    let db_path = work_dir.join("nested").join("shared.db");
    let tables = TableMapping::default();

    let cfg = StorageConfig {
        backend: StorageBackendKind::Sqlite,
        dsn: db_path.display().to_string(),
        database: None,
        db_mode: DbIsolationMode::Shared,
        auto_create: true,
        tables: tables.clone(),
    };
    let engine = StorageEngine::connect(&cfg).await.unwrap();

    // Two accounts sharing the same SQLite database without colliding.
    let store_a = parse_dataset_records(
        DatasetKind::Store,
        "shop-a",
        r#"[{"poiId":"1001","displayName":"门店A","cityName":"上海","status":1}]"#,
    )
    .unwrap();
    engine.upsert_batch(&cfg, "shop-a", &store_a).await.unwrap();

    let store_a_v2 = parse_dataset_records(
        DatasetKind::Store,
        "shop-a",
        r#"[{"poiId":"1001","displayName":"门店A-更新","cityName":"上海","status":1}]"#,
    )
    .unwrap();
    engine
        .upsert_batch(&cfg, "shop-a", &store_a_v2)
        .await
        .unwrap();

    let store_b = parse_dataset_records(
        DatasetKind::Store,
        "shop-b",
        r#"[{"poiId":"1001","displayName":"门店B","cityName":"北京","status":1}]"#,
    )
    .unwrap();
    engine.upsert_batch(&cfg, "shop-b", &store_b).await.unwrap();

    let counts_a = engine.table_counts(&tables, "shop-a").await.unwrap();
    let stores_count = counts_a
        .iter()
        .find(|t| t.table_name == "stores")
        .expect("default table name should be 'stores'");
    assert_eq!(stores_count.rows, 2);
    assert_eq!(stores_count.profile_rows, 1);

    // Remaining 6 datasets for shop-a.
    let cases = [
        (
            DatasetKind::IncomeDetail,
            r#"[{"orderNo":"ORD-1","poiId":"1001","customerPaid":58.5,"merchantIncome":52.0,"serviceFee":6.5}]"#,
        ),
        (
            DatasetKind::VoucherSale,
            r#"[{"voucherId":"V-1","verifyPoiId":"1001","status":3,"salePrice":39.9,"settlePrice":35.0}]"#,
        ),
        (
            DatasetKind::Feedback,
            r#"[{"feedbackId":"FB-1","poiId":"1001","score":5.0,"replyCount":1,"content":"不错"}]"#,
        ),
        (
            DatasetKind::StoreRos,
            r#"[{"poiId":"1001","poiName":"门店A","rosScore":4.9,"startTime":"2026-12-07"}]"#,
        ),
        (
            DatasetKind::ProfitDetail,
            r#"[{"reportDate":"2026-12-07","itemName":"堂食团购","orderCount":10,"realPayed":500.0}]"#,
        ),
        (
            DatasetKind::Project,
            r#"[{"productId":"P-1","projectName":"双人套餐","salePrice":99.0,"marketPrice":138.0,"onlineStatus":1}]"#,
        ),
    ];

    for (kind, payload) in cases {
        let batch = parse_dataset_records(kind, "shop-a", payload).unwrap();
        let report = engine.upsert_batch(&cfg, "shop-a", &batch).await.unwrap();
        assert_eq!(report.upserted, 1);
    }

    let final_counts = engine.table_counts(&tables, "shop-a").await.unwrap();
    assert_eq!(final_counts.len(), 7);
    assert_eq!(final_counts[0].table_name, "stores");
    assert_eq!(final_counts[1].table_name, "income_details");

    drop(engine);
    let _ = fs::remove_dir_all(&work_dir);
}

#[tokio::test]
async fn clickhouse_http_backend_supports_custom_table_mapping() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen_queries = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_clone = Arc::clone(&seen_queries);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let log = Arc::clone(&seen_clone);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let mut header_end = None;
                let mut content_len = 0usize;

                loop {
                    let n = socket.read(&mut chunk).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                    if header_end.is_none()
                        && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
                    {
                        header_end = Some(pos);
                        let head = String::from_utf8_lossy(&buf[..pos]);
                        for line in head.lines().skip(1) {
                            if let Some((k, v)) = line.split_once(':')
                                && k.trim().eq_ignore_ascii_case("content-length")
                            {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                    if let Some(end) = header_end
                        && buf.len() >= end + 4 + content_len
                    {
                        break;
                    }
                }

                let body = if let Some(end) = header_end {
                    String::from_utf8_lossy(&buf[end + 4..]).to_string()
                } else {
                    String::new()
                };
                let resp_body = if body.starts_with("SELECT count()") {
                    "2\t1\n".to_string()
                } else {
                    String::new()
                };
                log.lock().unwrap().push(body);

                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp_body.len(),
                    resp_body
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    let mut tables = TableMapping::with_prefix(Some("mt_")).unwrap();
    tables.set(DatasetKind::Store, "custom_shops").unwrap();

    let cfg = StorageConfig {
        backend: StorageBackendKind::Clickhouse,
        dsn: format!("http://127.0.0.1:{port}"),
        database: Some("mt_bi".to_string()),
        db_mode: DbIsolationMode::Shared,
        auto_create: true,
        tables: tables.clone(),
    };
    let engine = StorageEngine::connect(&cfg).await.unwrap();
    let batch = parse_dataset_records(
        DatasetKind::Store,
        "shop-a",
        r#"[{"poiId":"2001","displayName":"望京店","cityName":"北京"}]"#,
    )
    .unwrap();
    let report = engine.upsert_batch(&cfg, "shop-a", &batch).await.unwrap();
    assert_eq!(report.upserted, 1);
    assert_eq!(report.table_name, "custom_shops");

    let counts = engine.table_counts(&tables, "shop-a").await.unwrap();
    assert_eq!(counts[0].table_name, "custom_shops");
    assert_eq!(counts[0].rows, 2);
    assert_eq!(counts[0].profile_rows, 1);
    assert_eq!(counts[1].table_name, "mt_income_details");

    let queries = seen_queries.lock().unwrap();
    assert!(queries[0].contains("CREATE DATABASE IF NOT EXISTS mt_bi"));
    assert!(
        queries
            .iter()
            .any(|q| q.contains("CREATE TABLE IF NOT EXISTS custom_shops"))
    );
    assert!(
        queries
            .iter()
            .any(|q| q.contains("INSERT INTO custom_shops FORMAT JSONEachRow"))
    );
}

#[tokio::test]
async fn dynamic_schema_sqlite_and_clickhouse_mock_upsert() {
    let work_dir = std::env::temp_dir().join(format!("agent_mt_dyn_{}", std::process::id()));
    let _ = fs::remove_dir_all(&work_dir);
    let db_path = work_dir.join("dyn.db");

    let schema = DynamicSchemaDef {
        table: Some("waimai_orders_dyn".to_string()),
        description: Some("动态测试外卖订单".to_string()),
        key_fields: vec!["order_id".to_string()],
        columns: vec![
            DynamicColumnDef {
                name: "order_id".to_string(),
                col_type: ColumnType::String,
                description: Some("订单编号".to_string()),
                source: Some("orderId".to_string()),
                sources: vec![],
                default: None,
                nullable: false,
                strip_prefix: None,
                strip_suffix: None,
                extract_number: false,
                split_delimiter: None,
                split_index: None,
                scale: None,
                map: HashMap::new(),
            },
            DynamicColumnDef {
                name: "amount_yuan".to_string(),
                col_type: ColumnType::Float,
                description: Some("实付金额(元)".to_string()),
                source: Some("fee.rawFen".to_string()),
                sources: vec![],
                default: None,
                nullable: false,
                strip_prefix: None,
                strip_suffix: None,
                extract_number: true,
                split_delimiter: None,
                split_index: None,
                scale: Some(0.01),
                map: HashMap::new(),
            },
            DynamicColumnDef {
                name: "sync_date".to_string(),
                col_type: ColumnType::String,
                description: Some("同步日期".to_string()),
                source: None,
                sources: vec![],
                default: Some("{{today}}".to_string()),
                nullable: false,
                strip_prefix: None,
                strip_suffix: None,
                extract_number: false,
                split_delimiter: None,
                split_index: None,
                scale: None,
                map: HashMap::new(),
            },
        ],
    };

    let ctx = TemplateContext::new("shop-dyn");
    let items = vec![serde_json::json!({
        "orderId": "D-1001",
        "fee": { "rawFen": "¥2590分" }
    })];
    let batch = parse_dynamic_records("waimai_orders", &schema, "shop-dyn", &items, &ctx).unwrap();
    assert_eq!(batch.table_name, "waimai_orders_dyn");
    let json_rows = batch.to_json_rows();
    assert_eq!(json_rows[0]["order_id"], "D-1001");
    let amount = json_rows[0]["amount_yuan"].as_f64().unwrap();
    assert!((amount - 25.9).abs() < 1e-9, "unexpected amount: {amount}");
    assert_eq!(
        json_rows[0]["sync_date"],
        ctx.today_local.format("%Y-%m-%d").to_string()
    );

    let sqlite_cfg = StorageConfig {
        backend: StorageBackendKind::Sqlite,
        dsn: db_path.display().to_string(),
        database: None,
        db_mode: DbIsolationMode::Shared,
        auto_create: true,
        tables: TableMapping::default(),
    };
    let engine = StorageEngine::connect(&sqlite_cfg).await.unwrap();
    engine
        .ensure_dynamic_schema("waimai_orders", &schema)
        .await
        .unwrap();
    let rep1 = engine
        .upsert_dynamic_batch(&sqlite_cfg, "shop-dyn", &batch)
        .await
        .unwrap();
    assert_eq!(rep1.upserted, 1);
    assert_eq!(rep1.table_name, "waimai_orders_dyn");
    let rep2 = engine
        .upsert_dynamic_batch(&sqlite_cfg, "shop-dyn", &batch)
        .await
        .unwrap();
    assert_eq!(rep2.upserted, 1);
    drop(engine);
    let _ = fs::remove_dir_all(&work_dir);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen_queries: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_clone = Arc::clone(&seen_queries);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let log = Arc::clone(&seen_clone);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut tmp = [0u8; 4096];
                loop {
                    let n = socket.read(&mut tmp).await.unwrap_or(0);
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(hdr_end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers_str = String::from_utf8_lossy(&buf[..hdr_end]);
                        let content_len = headers_str
                            .lines()
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                if k.eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        if buf.len() >= hdr_end + 4 + content_len {
                            break;
                        }
                    }
                }
                let req = String::from_utf8_lossy(&buf);
                let body = req.split("\r\n\r\n").nth(1).unwrap_or("").to_string();
                log.lock().unwrap().push(body);
                let resp = "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    let ch_cfg = StorageConfig {
        backend: StorageBackendKind::Clickhouse,
        dsn: format!("http://127.0.0.1:{port}"),
        database: Some("mt_dyn".to_string()),
        db_mode: DbIsolationMode::Shared,
        auto_create: true,
        tables: TableMapping::default(),
    };
    let ch_engine = StorageEngine::connect(&ch_cfg).await.unwrap();
    ch_engine
        .ensure_dynamic_schema("waimai_orders", &schema)
        .await
        .unwrap();
    let ch_rep = ch_engine
        .upsert_dynamic_batch(&ch_cfg, "shop-dyn", &batch)
        .await
        .unwrap();
    assert_eq!(ch_rep.upserted, 1);

    let queries = seen_queries.lock().unwrap();
    assert!(
        queries
            .iter()
            .any(|q| q.contains("CREATE TABLE IF NOT EXISTS waimai_orders_dyn"))
    );
    assert!(
        queries
            .iter()
            .any(|q| q.contains("INSERT INTO waimai_orders_dyn FORMAT JSONEachRow"))
    );
}
