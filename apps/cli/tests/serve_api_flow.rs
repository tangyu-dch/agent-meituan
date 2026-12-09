use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct ChildGuard {
    child: Child,
    cleanup_dirs: Vec<PathBuf>,
}

impl Drop for ChildGuard {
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

fn reserve_free_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

#[tokio::test]
async fn serve_rest_api_and_mcp_http_end_to_end() {
    // 1. Start mock upstream Meituan & Webhook server.
    let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    let notify_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let notify_bodies_srv = Arc::clone(&notify_bodies);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = mock_listener.accept().await {
            let notify_log = Arc::clone(&notify_bodies_srv);
            tokio::spawn(async move {
                let req_text = read_http_request(&mut socket).await;
                let first_line = req_text.lines().next().unwrap_or_default();

                if first_line.starts_with("POST /mock/sign") {
                    let body = r#"{"code":200,"signature":"mock_srv_sig"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                } else if first_line.starts_with("GET /mock/stores") {
                    let signed = req_text
                        .lines()
                        .any(|l| l.to_ascii_lowercase().starts_with("mtgsig: mock_srv_sig"));
                    let body = if req_text.contains("token=srv_ok") && signed {
                        r#"{"code":0,"data":{"groups":[{"pois":[{"poiId":"S101","poiName":"测试旗舰店","amountStr":"1234分"}]}]}}"#
                    } else {
                        r#"{"code":401}"#
                    };
                    let status = if req_text.contains("token=srv_ok") && signed {
                        "200 OK"
                    } else {
                        "401 Unauthorized"
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                } else if first_line.starts_with("GET /mock/report.csv") {
                    let csv = "poi_id,amount\nS101,12.34\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/csv; charset=utf-8\r\nContent-Disposition: attachment; filename=\"daily_report.csv\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{csv}",
                        csv.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                } else if first_line.starts_with("POST /mock/notify") {
                    notify_log.lock().unwrap().push(req_text);
                    let body = r#"{"errcode":0,"errmsg":"ok"}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                } else {
                    let body = "not found";
                    let resp = format!(
                        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                }
            });
        }
    });

    // 2. Prepare temp workspace, SQLite DSN, manifest path, and isolated profile name.
    let pid = std::process::id();
    let work_dir = std::env::temp_dir().join(format!("agent_meituan_serve_e2e_{pid}"));
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir).unwrap();

    let download_dir = work_dir.join("downloads");
    let db_path = work_dir.join("serve.sqlite");
    let manifest_path = work_dir.join("manifest.json");
    let home_dir = work_dir.join("home");
    fs::create_dir_all(&home_dir).unwrap();

    fs::write(&manifest_path, r#"{"vars":{},"schemas":{},"targets":[]}"#).unwrap();

    let test_profile = format!("srv_test_{pid}");
    let mut cleanup_dirs = vec![work_dir.clone()];
    if let Ok(data_dir) = meituan_session::default_data_dir() {
        cleanup_dirs.push(data_dir.join("profiles").join(&test_profile));
    }

    let api_port = reserve_free_port();
    let listen_addr = format!("127.0.0.1:{api_port}");
    let base_url = format!("http://{listen_addr}");
    let token = "test-secret-token";

    let child = Command::new(env!("CARGO_BIN_EXE_agent-meituan"))
        .env("HOME", &home_dir)
        .env("XDG_CONFIG_HOME", &home_dir)
        .env("APPDATA", &home_dir)
        .env("LOCALAPPDATA", &home_dir)
        .args([
            "serve",
            "--db-mode",
            "shared",
            "--dsn",
            db_path.to_str().unwrap(),
            "--listen",
            &listen_addr,
            "--token",
            token,
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--download-dir",
            download_dir.to_str().unwrap(),
            "--signer-url",
            &format!("http://127.0.0.1:{mock_port}/mock/sign"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn agent-meituan serve");

    let mut guard = ChildGuard {
        child,
        cleanup_dirs,
    };

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();

    // 3. Wait for /api/v1/health.
    let mut healthy = false;
    for _ in 0..50 {
        if let Some(status) = guard.child.try_wait().unwrap() {
            let mut err_buf = String::new();
            if let Some(mut stderr) = guard.child.stderr.take() {
                use std::io::Read;
                let _ = stderr.read_to_string(&mut err_buf);
            }
            panic!("agent-meituan serve exited early ({status}): {err_buf}");
        }
        if let Ok(resp) = client.get(format!("{base_url}/api/v1/health")).send().await
            && resp.status().is_success()
        {
            let json: serde_json::Value = resp.json().await.unwrap();
            assert_eq!(json["ok"], true);
            assert_eq!(json["auth_required"], true);
            assert_eq!(json["db_mode"], "shared");
            assert_eq!(json["signer_configured"], true);
            healthy = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(
        healthy,
        "agent-meituan serve did not become healthy in time"
    );

    // 4. Service discovery endpoint loads without auth.
    let ui_resp = client.get(format!("{base_url}/")).send().await.unwrap();
    assert_eq!(ui_resp.status(), 200);
    let discovery: serde_json::Value = ui_resp.json().await.unwrap();
    assert_eq!(discovery["service"], "agent-meituan");
    assert_eq!(discovery["mcp"], "/mcp");

    // 5. Protected endpoints require Bearer token.
    let unauth_resp = client
        .get(format!("{base_url}/api/v1/profiles"))
        .send()
        .await
        .unwrap();
    assert_eq!(unauth_resp.status(), 401);

    let auth_header = format!("Bearer {token}");

    // 6. HTTP MCP reuses stdio tool definitions and the server token.
    let mcp_payload = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/list"});
    let mcp_unauthorized = client
        .post(format!("{base_url}/mcp"))
        .json(&mcp_payload)
        .send()
        .await
        .unwrap();
    assert_eq!(mcp_unauthorized.status(), 401);
    let mcp_response: serde_json::Value = client
        .post(format!("{base_url}/mcp"))
        .header("Authorization", &auth_header)
        .json(&mcp_payload)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(mcp_response["jsonrpc"], "2.0");
    assert!(
        mcp_response["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "sync_dataset")
    );
    let notification = client
        .post(format!("{base_url}/mcp"))
        .header("Authorization", &auth_header)
        .json(&serde_json::json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
        .send()
        .await
        .unwrap();
    assert_eq!(notification.status(), 202);

    // 6. Built-in manifest & preview-parse.
    let builtin_resp: serde_json::Value = client
        .get(format!("{base_url}/api/v1/manifest/builtin"))
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(builtin_resp["schemas"].is_object());
    assert!(builtin_resp["targets"].is_array());

    let preview_resp: serde_json::Value = client
        .post(format!("{base_url}/api/v1/manifest/preview-parse"))
        .header("Authorization", &auth_header)
        .json(&serde_json::json!({
            "schema_name": "stores_preview",
            "backend": "sqlite",
            "list_path": "data.groups.*.pois.*",
            "schema": {
                "table": "stores_preview",
                "key_fields": ["store_id"],
                "columns": [
                    { "name": "store_id", "source": "poiId", "type": "text", "nullable": false },
                    { "name": "store_name", "source": "poiName", "type": "text" },
                    { "name": "amount_yuan", "source": "amountStr", "type": "float", "extract_number": true, "scale": 0.01 }
                ]
            },
            "raw_payload": r#"{"data":{"groups":[{"pois":[{"poiId":"P1","poiName":"示例店","amountStr":"1234元"}]}]}}"#
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(preview_resp["ok"], true);
    assert_eq!(preview_resp["count"], 1);
    assert_eq!(preview_resp["rows"][0]["store_id"], "P1");
    assert!((preview_resp["rows"][0]["amount_yuan"].as_f64().unwrap() - 12.34).abs() < 1e-6);
    assert!(
        preview_resp["ddl"]
            .as_str()
            .unwrap()
            .contains("CREATE TABLE")
    );

    // 7. Import profile & offline check.
    let future_exp = meituan_session::now_epoch_secs() + 7200.0;
    let session_payload = serde_json::json!({
        "version": 1,
        "saved_at": "2026-12-08T00:00:00Z",
        "login_url": format!("http://127.0.0.1:{mock_port}/login"),
        "final_url": format!("http://127.0.0.1:{mock_port}/home"),
        "user_agent": "Mozilla/5.0",
        "cookies": [
            {
                "name": "token",
                "value": "srv_ok",
                "domain": "127.0.0.1",
                "path": "/",
                "expires": future_exp,
                "http_only": false,
                "secure": false
            }
        ]
    });

    let import_resp: serde_json::Value = client
        .post(format!("{base_url}/api/v1/profiles/{test_profile}/import"))
        .header("Authorization", &auth_header)
        .json(&session_payload)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(import_resp["ok"], true, "import_resp={import_resp}");
    assert_eq!(import_resp["cookie_count"], 1);

    let check_resp: serde_json::Value = client
        .post(format!("{base_url}/api/v1/profiles/{test_profile}/check"))
        .header("Authorization", &auth_header)
        .json(&serde_json::json!({ "offline": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(check_resp["ok"], true, "check_resp={check_resp}");
    assert_eq!(check_resp["valid"], true, "check_resp={check_resp}");

    // 8. Save manifest via PUT /api/v1/manifest/file and read back via GET.
    let saved_manifest = serde_json::json!({
        "vars": {},
        "schemas": {
            "srv_stores": {
                "table": "srv_stores",
                "key_fields": ["store_id"],
                "columns": [
                    { "name": "store_id", "source": "poiId", "type": "text", "nullable": false },
                    { "name": "store_name", "source": "poiName", "type": "text" },
                    { "name": "amount_yuan", "source": "amountStr", "type": "float", "extract_number": true, "scale": 0.01 }
                ]
            }
        },
        "targets": [
            {
                "dataset": "srv_stores",
                "schema": "srv_stores",
                "table": "srv_stores",
                "fetch_mode": "api",
                "method": "GET",
                "url": format!("http://127.0.0.1:{mock_port}/mock/stores?token={{{{cookie:token}}}}"),
                "mtgsig_placement": "header",
                "list_path": "data.groups.*.pois.*"
            },
            {
                "dataset": "srv_csv",
                "fetch_mode": "download",
                "download_only": true,
                "method": "GET",
                "url": format!("http://127.0.0.1:{mock_port}/mock/report.csv"),
                "save_to": "downloads/daily_report.csv"
            }
        ]
    });

    let put_manifest = client
        .put(format!("{base_url}/api/v1/manifest/file"))
        .header("Authorization", &auth_header)
        .json(&saved_manifest)
        .send()
        .await
        .unwrap();
    assert_eq!(put_manifest.status(), 200);

    let got_manifest: serde_json::Value = client
        .get(format!("{base_url}/api/v1/manifest/file"))
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(got_manifest["targets"].is_array());
    assert_eq!(got_manifest["targets"].as_array().unwrap().len(), 2);

    // 9. Execute sync (default/CSV mode -> writes CSV into download_dir + downloadable via /api/v1/downloads)
    let sync_csv_resp = client
        .post(format!("{base_url}/api/v1/sync"))
        .header("Authorization", &auth_header)
        .json(&serde_json::json!({
            "profile": test_profile,
            "output": "csv",
            "datasets": ["srv_stores"]
        }))
        .send()
        .await
        .unwrap();
    let sync_csv_status = sync_csv_resp.status();
    let sync_csv_json: serde_json::Value = sync_csv_resp.json().await.unwrap();
    assert_eq!(sync_csv_status, 200, "sync_csv_json={sync_csv_json}");
    assert_eq!(sync_csv_json["output"], "csv");
    let generated_csv_name = sync_csv_json["results"][0]["file_name"]
        .as_str()
        .unwrap()
        .to_string();
    let csv_dl_resp = client
        .get(format!("{base_url}/api/v1/downloads/{generated_csv_name}"))
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(csv_dl_resp.status(), 200);
    let generated_csv_text = csv_dl_resp.text().await.unwrap();
    assert!(generated_csv_text.contains("S101,测试旗舰店,12.34"));

    // 9b. Execute sync (API -> SQLite DB + CSV Download).
    let sync_resp = client
        .post(format!("{base_url}/api/v1/sync"))
        .header("Authorization", &auth_header)
        .json(&serde_json::json!({
            "profile": test_profile,
            "datasets": ["srv_stores", "srv_csv"]
        }))
        .send()
        .await
        .unwrap();
    let sync_status = sync_resp.status();
    let sync_json: serde_json::Value = sync_resp.json().await.unwrap();
    assert_eq!(sync_status, 200, "sync_json={sync_json}");
    assert_eq!(sync_json["ok"], true, "sync_json={sync_json}");

    // 10. Query DB & inspect schema/status.
    let schema_resp: serde_json::Value = client
        .post(format!("{base_url}/api/v1/db/schema"))
        .header("Authorization", &auth_header)
        .json(&serde_json::json!({ "backend": "sqlite" }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(schema_resp["ok"], true);
    assert!(!schema_resp["statements"].as_array().unwrap().is_empty());

    let query_resp: serde_json::Value = client
        .post(format!("{base_url}/api/v1/db/query"))
        .header("Authorization", &auth_header)
        .json(&serde_json::json!({
            "profile": test_profile,
            "sql": "SELECT store_id, store_name, amount_yuan FROM srv_stores"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(query_resp["ok"], true);
    assert_eq!(query_resp["count"], 1);
    assert_eq!(query_resp["rows"][0]["store_id"], "S101");
    assert_eq!(query_resp["rows"][0]["store_name"], "测试旗舰店");

    let db_status: serde_json::Value = client
        .get(format!("{base_url}/api/v1/db/status"))
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(db_status["ok"], true);

    // 11. List and download exported CSV, and reject path traversal.
    let dl_list: serde_json::Value = client
        .get(format!("{base_url}/api/v1/downloads"))
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(dl_list["ok"], true);
    assert!(
        dl_list["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["name"] == "daily_report.csv")
    );

    let file_bytes = client
        .get(format!("{base_url}/api/v1/downloads/daily_report.csv"))
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert_eq!(file_bytes.status(), 200);
    let csv_text = file_bytes.text().await.unwrap();
    assert!(csv_text.contains("S101,12.34"));

    let bad_dl = client
        .get(format!("{base_url}/api/v1/downloads/..%2Fmanifest.json"))
        .header("Authorization", &auth_header)
        .send()
        .await
        .unwrap();
    assert!(bad_dl.status() == 400 || bad_dl.status() == 404);

    // 12. Notification test endpoint.
    let notify_resp: serde_json::Value = client
        .post(format!("{base_url}/api/v1/notify/test"))
        .header("Authorization", &auth_header)
        .json(&serde_json::json!({
            "channel": "wecom",
            "webhook_url": format!("http://127.0.0.1:{mock_port}/mock/notify"),
            "summary": "API 集成测试告警"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(notify_resp["ok"], true);
    let recorded = notify_bodies.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].contains("API 集成测试告警"));
}
