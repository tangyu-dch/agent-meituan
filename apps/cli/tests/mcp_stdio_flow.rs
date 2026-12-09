use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

struct McpChildGuard {
    child: Child,
    cleanup_dirs: Vec<PathBuf>,
}

impl Drop for McpChildGuard {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        for dir in &self.cleanup_dirs {
            let _ = fs::remove_dir_all(dir);
        }
    }
}

async fn read_http_request(socket: &mut TcpStream) -> String {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 2048];
    let mut expected_total_len: Option<usize> = None;

    loop {
        let n = match socket.read(&mut chunk).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        buf.extend_from_slice(&chunk[..n]);

        if expected_total_len.is_none()
            && let Some(header_end) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            let headers = String::from_utf8_lossy(&buf[..header_end]);
            let content_len = headers
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("content-length") {
                        v.trim().parse::<usize>().ok()
                    } else {
                        None
                    }
                })
                .unwrap_or(0);
            expected_total_len = Some(header_end + 4 + content_len);
        }

        if let Some(total) = expected_total_len
            && buf.len() >= total
        {
            break;
        }
    }

    String::from_utf8_lossy(&buf).to_string()
}

fn write_rpc_line(stdin: &mut std::process::ChildStdin, msg: &serde_json::Value) {
    use std::io::Write;
    let line = serde_json::to_string(msg).unwrap();
    writeln!(stdin, "{line}").unwrap();
    stdin.flush().unwrap();
}

async fn read_rpc_line(
    lines: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>,
) -> serde_json::Value {
    let raw = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .expect("timed out waiting for MCP JSON-RPC response")
        .unwrap()
        .expect("unexpected EOF from MCP server");
    serde_json::from_str(&raw).expect("invalid JSON-RPC response line")
}

#[tokio::test]
async fn mcp_stdio_tools_end_to_end() {
    // 1. Start mock upstream (Meituan APIs + /sign mtgsig service).
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    let seen_paths: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_paths_srv = Arc::clone(&seen_paths);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = mock_listener.accept().await {
            let log = Arc::clone(&seen_paths_srv);
            tokio::spawn(async move {
                let req = read_http_request(&mut socket).await;
                let first_line = req.lines().next().unwrap_or_default().to_string();
                log.lock().unwrap().push(first_line.clone());

                let (status, body) = if first_line.starts_with("POST /sign") {
                    ("200 OK", r#"{"code":200,"signature":"mcp_mock_sig"}"#)
                } else if first_line.starts_with("GET /mock/stores") {
                    let has_sig = req
                        .lines()
                        .any(|l| l.to_ascii_lowercase().starts_with("mtgsig: mcp_mock_sig"));
                    if has_sig {
                        (
                            "200 OK",
                            r#"{"code":0,"data":[{"cityId":"1","cityName":"上海","pois":[{"poiId":"-1","poiName":"全部门店"},{"poiId":"P1001","poiName":"AI 智慧旗舰店"}]}]}"#,
                        )
                    } else {
                        ("403 Forbidden", r#"{"code":403}"#)
                    }
                } else if first_line.starts_with("GET /mock/detail") {
                    if first_line.contains("shopId=P1001")
                        && first_line.contains("mtgsig=mcp_mock_sig")
                    {
                        (
                            "200 OK",
                            r#"{"code":200,"data":{"shopId":"P1001","shopName":"品牌Alpha","branchName":"智慧旗舰店","dpShopId":"D1001","mtShopId":"M1001","dpCityId":"1","dpCityName":"上海"}}"#,
                        )
                    } else {
                        ("400 Bad Request", r#"{"code":400}"#)
                    }
                } else if first_line.starts_with("GET /mock/status") {
                    if first_line.contains("shopId=P1001") {
                        (
                            "200 OK",
                            r#"{"code":200,"data":{"show":true,"message":"营业中"}}"#,
                        )
                    } else {
                        ("400 Bad Request", r#"{"code":400}"#)
                    }
                } else if first_line.starts_with("GET /meishi/") {
                    ("200 OK", "<html>ok</html>")
                } else {
                    ("404 Not Found", r#"{"code":404}"#)
                };

                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(resp.as_bytes()).await;
            });
        }
    });

    // 2. Prepare temp workspace, session JSON, manifest overrides, and DB path.
    let pid = std::process::id();
    let work_dir = std::env::temp_dir().join(format!("agent_meituan_mcp_e2e_{pid}"));
    let _ = fs::remove_dir_all(&work_dir);
    let home_dir = work_dir.join("home");
    let download_dir = work_dir.join("downloads");
    fs::create_dir_all(&home_dir).unwrap();
    fs::create_dir_all(&download_dir).unwrap();

    let session_path = work_dir.join("session.json");
    let now_epoch = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let future_exp = now_epoch + 86_400 * 30;
    let session_json = serde_json::json!({
        "version": 1,
        "saved_at": "2026-12-08T00:00:00Z",
        "platform": "kaidianbao",
        "account_name": "mcp_shop",
        "login_url": "https://ecom.meituan.com/meishi/",
        "final_url": "https://ecom.meituan.com/meishi/",
        "user_agent": "Mozilla/5.0 Test",
        "cookies": [
            {
                "name": "bsid",
                "value": "mcp_ok",
                "domain": ".meituan.com",
                "path": "/",
                "expires": future_exp,
                "http_only": true,
                "secure": true
            },
            {
                "name": "token",
                "value": "mcp_local_ok",
                "domain": "127.0.0.1",
                "path": "/",
                "expires": future_exp,
                "http_only": false,
                "secure": false
            }
        ]
    });
    fs::write(
        &session_path,
        serde_json::to_string_pretty(&session_json).unwrap(),
    )
    .unwrap();

    let manifest_path = work_dir.join("manifest.json");
    let manifest_json = serde_json::json!({
        "targets": [
            {
                "dataset": "store",
                "fetch_mode": "api",
                "method": "GET",
                "url": format!("http://127.0.0.1:{mock_port}/mock/stores"),
                "mtgsig_placement": "header",
                "list_path": "data.*.pois.*"
            },
            {
                "dataset": "store_detail",
                "fetch_mode": "api",
                "method": "GET",
                "url": format!("http://127.0.0.1:{mock_port}/mock/detail?shopId={{{{shop_id}}}}"),
                "mtgsig_placement": "query",
                "list_path": "data"
            },
            {
                "dataset": "store_status",
                "fetch_mode": "api",
                "method": "GET",
                "url": format!("http://127.0.0.1:{mock_port}/mock/status?shopId={{{{shop_id}}}}"),
                "list_path": "data"
            }
        ]
    });
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    let db_path = work_dir.join("mcp.sqlite");

    let mut child = Command::new(env!("CARGO_BIN_EXE_agent-meituan"))
        .env("HOME", &home_dir)
        .env("XDG_CONFIG_HOME", &home_dir)
        .env("APPDATA", &home_dir)
        .env("LOCALAPPDATA", &home_dir)
        .args([
            "--profile",
            "mcp_shop",
            "--session-file",
            session_path.to_str().unwrap(),
            "mcp",
            "--signer-url",
            &format!("http://127.0.0.1:{mock_port}/sign"),
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--download-dir",
            download_dir.to_str().unwrap(),
            "--backend",
            "sqlite",
            "--dsn",
            db_path.to_str().unwrap(),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn agent-meituan mcp");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = tokio::process::ChildStdout::from_std(child.stdout.take().unwrap()).unwrap();
    let mut lines = BufReader::new(stdout).lines();

    let _guard = McpChildGuard {
        child,
        cleanup_dirs: vec![work_dir.clone()],
    };

    // 3. Initialize + notification + ping.
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "test-client", "version": "1.0" }
            }
        }),
    );
    let init_resp = read_rpc_line(&mut lines).await;
    assert_eq!(init_resp["id"], 1);
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "agent-meituan");
    assert_eq!(init_resp["result"]["protocolVersion"], "2024-11-05");

    // Notification must not produce any reply line.
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
    );

    write_rpc_line(
        &mut stdin,
        &serde_json::json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    );
    let ping_resp = read_rpc_line(&mut lines).await;
    assert_eq!(ping_resp["id"], 2);
    assert!(ping_resp["result"].is_object());

    // 4. List tools.
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
    );
    let list_resp = read_rpc_line(&mut lines).await;
    assert_eq!(list_resp["id"], 3);
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert!(tools.iter().any(|t| t["name"] == "sync_store_batch"));
    assert!(tools.iter().any(|t| t["name"] == "db_query"));

    // 5. Inspect schema_list & schema_help.
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": { "name": "schema_list", "arguments": { "channel": "kaidianbao" } }
        }),
    );
    let sl_resp = read_rpc_line(&mut lines).await;
    assert_eq!(sl_resp["result"]["isError"], false);
    let sl_json: serde_json::Value =
        serde_json::from_str(sl_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(sl_json["ok"], true);
    assert!(sl_json["count"].as_u64().unwrap() >= 10);

    // 6. Execute offline auth_check.
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": { "name": "auth_check", "arguments": { "verify": false } }
        }),
    );
    let auth_resp = read_rpc_line(&mut lines).await;
    assert_eq!(
        auth_resp["result"]["isError"], false,
        "auth_resp={auth_resp}"
    );
    let auth_json: serde_json::Value =
        serde_json::from_str(auth_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(auth_json["valid"], true, "auth_json={auth_json}");
    assert_eq!(auth_json["exit_code"], 0);

    // 7. Run sync_store_batch -> fetches store, filters '-1', runs store_detail & store_status with signer_url.
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "tools/call",
            "params": {
                "name": "sync_store_batch",
                "arguments": {
                    "datasets": ["store_detail", "store_status"],
                    "output": "db"
                }
            }
        }),
    );
    let batch_resp = read_rpc_line(&mut lines).await;
    assert_eq!(
        batch_resp["result"]["isError"], false,
        "batch_resp={batch_resp}"
    );
    let batch_json: serde_json::Value =
        serde_json::from_str(batch_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(batch_json["ok"], true, "batch_json={batch_json}");
    assert_eq!(batch_json["stores_found"], 1);
    assert_eq!(batch_json["stores_processed"], 1);
    assert_eq!(batch_json["succeeded"], 2);
    assert_eq!(batch_json["failed"], 0);

    // 8. Query store_details via db_query (dynamically registered schema, non-DatasetKind).
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "db_query",
                "arguments": {
                    "dataset": "store_detail",
                    "limit": 10
                }
            }
        }),
    );
    let q_resp = read_rpc_line(&mut lines).await;
    assert_eq!(q_resp["result"]["isError"], false, "q_resp={q_resp}");
    let q_json: serde_json::Value =
        serde_json::from_str(q_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(q_json["ok"], true);
    assert_eq!(q_json["count"], 1);
    assert_eq!(q_json["rows"][0]["shop_id"], "P1001");
    assert_eq!(q_json["rows"][0]["branch_name"], "智慧旗舰店");

    // A failed per-store task must be reported as an MCP tool error.
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 8,
            "method": "tools/call",
            "params": {
                "name": "sync_store_batch",
                "arguments": {
                    "datasets": ["unknown_dataset"],
                    "output": "db"
                }
            }
        }),
    );
    let failed_batch = read_rpc_line(&mut lines).await;
    assert_eq!(failed_batch["result"]["isError"], true);
    let failed_json: serde_json::Value = serde_json::from_str(
        failed_batch["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(failed_json["ok"], false);
    assert_eq!(failed_json["failed"], 1);

    // 9. CSV-first workflow: default sync_store_batch writes CSVs, then data_files / data_query / data_report analyze them.
    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "tools/call",
            "params": {
                "name": "sync_store_batch",
                "arguments": {
                    "datasets": ["store_detail", "store_status"],
                    "reset": true
                }
            }
        }),
    );
    let csv_batch = read_rpc_line(&mut lines).await;
    assert_eq!(
        csv_batch["result"]["isError"], false,
        "csv_batch={csv_batch}"
    );
    let csv_batch_json: serde_json::Value =
        serde_json::from_str(csv_batch["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(csv_batch_json["output"], "csv");
    assert_eq!(csv_batch_json["succeeded"], 2);

    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "tools/call",
            "params": {
                "name": "data_query",
                "arguments": {
                    "sql": "SELECT s.poi_id, s.store_name, st.show, st.platform_status_message FROM stores s LEFT JOIN store_statuses st ON s.poi_id = st.shop_id WHERE s.poi_id != '-1'"
                }
            }
        }),
    );
    let dq_resp = read_rpc_line(&mut lines).await;
    assert_eq!(dq_resp["result"]["isError"], false, "dq_resp={dq_resp}");
    let dq_json: serde_json::Value =
        serde_json::from_str(dq_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(dq_json["count"], 1);
    assert_eq!(dq_json["rows"][0]["poi_id"], "P1001");
    assert_eq!(dq_json["rows"][0]["show"], 1);

    write_rpc_line(
        &mut stdin,
        &serde_json::json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": {
                "name": "data_report",
                "arguments": { "kind": "auto" }
            }
        }),
    );
    let dr_resp = read_rpc_line(&mut lines).await;
    assert_eq!(dr_resp["result"]["isError"], false, "dr_resp={dr_resp}");
    let dr_json: serde_json::Value =
        serde_json::from_str(dr_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(dr_json["ok"], true);
    assert!(
        dr_json["markdown"]
            .as_str()
            .unwrap()
            .contains("门店列表与营业状态巡检")
    );
}
