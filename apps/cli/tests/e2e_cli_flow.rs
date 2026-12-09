use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::process::Command;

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

#[tokio::test]
async fn full_cli_import_verify_request_export_logout_flow() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let flaky_hits = Arc::new(AtomicUsize::new(0));
    let order_hits = Arc::new(AtomicUsize::new(0));
    let server_order_hits = Arc::clone(&order_hits);
    let export_poll_hits = Arc::new(AtomicUsize::new(0));
    let waimai_poll_hits = Arc::new(AtomicUsize::new(0));
    let notify_bodies: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let notify_bodies_srv = Arc::clone(&notify_bodies);

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let flaky = Arc::clone(&flaky_hits);
            let orders = Arc::clone(&server_order_hits);
            let export_polls = Arc::clone(&export_poll_hits);
            let waimai_polls = Arc::clone(&waimai_poll_hits);
            let notify_log = Arc::clone(&notify_bodies_srv);
            tokio::spawn(async move {
                let req_text = read_http_request(&mut socket).await;
                let first_line = req_text.lines().next().unwrap_or_default();

                let has_local_cookie = req_text.contains("session_id=local_ok");
                let leaks_meituan_cookie = req_text.contains("eplt=meituan_only");
                let has_ua = req_text
                    .to_ascii_lowercase()
                    .contains("user-agent: custom-agent/1.0");

                let (status, body) = if first_line.starts_with("POST /sign") {
                    let payload: serde_json::Value =
                        serde_json::from_str(req_text.split("\r\n\r\n").nth(1).unwrap_or("{}"))
                            .unwrap();
                    assert!(payload["url"].as_str().unwrap().contains("127.0.0.1"));
                    assert!(
                        payload["headers"]["cookie"]
                            .as_str()
                            .unwrap()
                            .contains("session_id=local_ok")
                    );
                    (
                        "200 OK",
                        r#"{"code":200,"message":"SUCCESS","signature":"sig-auto"}"#.to_string(),
                    )
                } else if first_line.starts_with("GET /meishi/") {
                    if has_local_cookie && !leaks_meituan_cookie {
                        ("200 OK", r#"{"authenticated":true}"#.to_string())
                    } else {
                        ("401 Unauthorized", r#"{"authenticated":false}"#.to_string())
                    }
                } else if first_line.starts_with("POST /api/orders") {
                    orders.fetch_add(1, Ordering::SeqCst);
                    let body_part = req_text.split("\r\n\r\n").nth(1).unwrap_or("");
                    let out = serde_json::json!({
                        "has_local_cookie": has_local_cookie,
                        "leaks_meituan_cookie": leaks_meituan_cookie,
                        "has_ua": has_ua,
                        "has_mtgsig_header": req_text.to_ascii_lowercase().contains("\r\nmtgsig: sig-header\r\n"),
                        "has_auto_mtgsig_header": req_text.to_ascii_lowercase().contains("\r\nmtgsig: sig-auto\r\n"),
                        "echo": body_part,
                    })
                    .to_string();
                    ("200 OK", out)
                } else if first_line.starts_with("GET /flaky") {
                    if flaky.fetch_add(1, Ordering::SeqCst) == 0 {
                        ("503 Service Unavailable", "try again".to_string())
                    } else {
                        ("200 OK", r#"{"recovered":true}"#.to_string())
                    }
                } else if first_line.starts_with("GET /mock/stores/pc") {
                    if has_local_cookie
                        && first_line.contains("token=local_ok")
                        && first_line.contains("mtgsig=sig-query")
                    {
                        (
                            "200 OK",
                            r#"{"data":[{"cityId":"5101","cityName":"成都","pois":[{"poiId":"555","poiName":"春熙店","needCharge":true}]}]}"#.to_string(),
                        )
                    } else {
                        (
                            "400 Bad Request",
                            r#"{"error":"missing token or sig"}"#.to_string(),
                        )
                    }
                } else if first_line.starts_with("GET /mock/stores") {
                    if has_local_cookie
                        && (first_line.contains("mtgsig=sig-query")
                            || first_line.contains("mtgsig=sig-auto"))
                    {
                        (
                            "200 OK",
                            r#"{"data":{"list":[{"poiId":"555","displayName":"测试门店","cityName":"成都","status":1}]}}"#.to_string(),
                        )
                    } else {
                        (
                            "401 Unauthorized",
                            r#"{"error":"unauthorized"}"#.to_string(),
                        )
                    }
                } else if first_line.starts_with("GET /mock/waimai/orders") {
                    if has_local_cookie
                        && first_line.contains("shopId=7788")
                        && first_line.contains("start=20")
                        && first_line.contains("end=20")
                    {
                        if first_line.contains("page=1") {
                            (
                                "200 OK",
                                r#"{"data":{"list":[{"orderId":"ORD-100","meta":{"amountText":"¥1580分"},"status":1}],"hasMore":true,"total":2}}"#.to_string(),
                            )
                        } else if first_line.contains("page=2") {
                            (
                                "200 OK",
                                r#"{"data":{"list":[{"orderId":"ORD-101","meta":{"amountText":"¥2420分"},"status":2}],"hasMore":false,"total":2}}"#.to_string(),
                            )
                        } else {
                            (
                                "200 OK",
                                r#"{"data":{"list":[],"hasMore":false,"total":2}}"#.to_string(),
                            )
                        }
                    } else {
                        (
                            "400 Bad Request",
                            r#"{"error":"missing rendered params"}"#.to_string(),
                        )
                    }
                } else if first_line.starts_with("GET /mock/download/report") {
                    let csv = "order_id,fee_fen,status\nDL-1,1250,1\n";
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/csv; charset=utf-8\r\nContent-Disposition: attachment; filename=\"daily_orders.csv\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        csv.len(),
                        csv
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                } else if first_line.starts_with("GET /mock/download/binary.zip") {
                    let bytes: [u8; 8] = [0x50, 0x4b, 0x03, 0x04, 0xff, 0xfe, 0x00, 0x01];
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Disposition: attachment; filename=\"archive.zip\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        bytes.len()
                    );
                    let _ = socket.write_all(hdr.as_bytes()).await;
                    let _ = socket.write_all(&bytes).await;
                    return;
                } else if first_line.starts_with("POST /mock/export/create") {
                    if has_local_cookie {
                        ("200 OK", r#"{"data":{"taskId":"EXP-42"}}"#.to_string())
                    } else {
                        ("401 Unauthorized", r#"{"error":"expired"}"#.to_string())
                    }
                } else if first_line.starts_with("GET /mock/export/status") {
                    if export_polls.fetch_add(1, Ordering::SeqCst) == 0 {
                        ("200 OK", r#"{"data":{"status":"PENDING"}}"#.to_string())
                    } else {
                        (
                            "200 OK",
                            format!(
                                r#"{{"data":{{"status":"DONE","downloadUrl":"http://127.0.0.1:{port}/mock/export/file?id=EXP-42"}}}}"#
                            ),
                        )
                    }
                } else if first_line.starts_with("POST /mock/op/generate") {
                    (
                        "200 OK",
                        r#"{"resp":{"code":200},"data":{"reportInfo":{"status":1,"fileName":"op_report_today.csv"}}}"#.to_string(),
                    )
                } else if first_line.starts_with("POST /mock/messages") {
                    let body_part = req_text.split("\r\n\r\n").nth(1).unwrap_or("");
                    if body_part.contains("\"start\":0") {
                        (
                            "200 OK",
                            r#"{"resp":{"code":200},"data":{"total":3,"end":false,"nextStart":2,"messageList":[{"messageId":"M1","title":"t1","content":"c1","important":false,"sendTime":"2026-12-08 10:00:00","messageGroupId":0},{"messageId":"M2","title":"t2","content":"c2","important":true,"sendTime":"2026-12-08 09:00:00","messageGroupId":0}]}}"#.to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            r#"{"resp":{"code":200},"data":{"total":3,"end":true,"nextStart":3,"messageList":[{"messageId":"M3","title":"t3","content":"c3","important":false,"sendTime":"2026-12-08 08:00:00","messageGroupId":0}]}}"#.to_string(),
                        )
                    }
                } else if first_line.starts_with("POST /mock/op/records") {
                    let body_part = req_text.split("\r\n\r\n").nth(1).unwrap_or("");
                    if body_part.contains("currPage") {
                        (
                            "200 OK",
                            format!(
                                r#"{{"resp":{{"code":200}},"data":{{"reports":[{{"fileName":"other_old.csv","status":2,"url":"http://127.0.0.1:{port}/mock/wrong"}},{{"fileName":"op_report_today.csv","status":2,"url":"http://127.0.0.1:{port}/mock/export/file?id=OP1"}}]}}}}"#
                            ),
                        )
                    } else {
                        (
                            "400 Bad Request",
                            r#"{"error":"missing poll body"}"#.to_string(),
                        )
                    }
                } else if first_line.starts_with("POST /mock/waimai/generate") {
                    ("200 OK", r#"{"code":0,"data":{"status":1}}"#.to_string())
                } else if first_line.starts_with("GET /mock/waimai/history") {
                    if first_line.contains("token=local_ok") {
                        let now_ms = (meituan_session::now_epoch_secs() * 1000.0) as i64;
                        let hit = waimai_polls.fetch_add(1, Ordering::SeqCst);
                        let today_compact = meituan_storage::TemplateContext::new("p")
                            .today_local
                            .format("%Y%m%d")
                            .to_string();
                        let stale_name =
                            format!("门店_全部门店_{today_compact}_{today_compact}_u1_01");
                        let fresh_name =
                            format!("门店_全部门店_{today_compact}_{today_compact}_u1_02");
                        if hit == 0 {
                            (
                                "200 OK",
                                format!(
                                    r#"{{"code":0,"data":{{"list":[{{"id":100,"name":"{stale_name}","status":2,"operTime":"2020-01-01 00:00:00","url":"http://127.0.0.1:{port}/mock/wrong"}},{{"id":202,"name":"{fresh_name}","status":1,"operTime":{now_ms},"url":""}}]}}}}"#
                                ),
                            )
                        } else {
                            (
                                "200 OK",
                                format!(
                                    r#"{{"code":0,"data":{{"list":[{{"id":100,"name":"{stale_name}","status":2,"operTime":"2020-01-01 00:00:00","url":"http://127.0.0.1:{port}/mock/wrong"}},{{"id":202,"name":"{fresh_name}","status":2,"operTime":{now_ms},"url":"http://127.0.0.1:{port}/mock/export/file?id=WM202"}}]}}}}"#
                                ),
                            )
                        }
                    } else {
                        (
                            "400 Bad Request",
                            r#"{"error":"missing token"}"#.to_string(),
                        )
                    }
                } else if first_line.starts_with("GET /mock/export/file") {
                    let csv = if first_line.contains("id=OP1") {
                        "poi_id,display_name,city_name,status\nOP1,预生成报表店,广州,1\n"
                    } else if first_line.contains("id=WM202") {
                        "poi_id,display_name,city_name,status\nWM202,外卖历史匹配店,深圳,1\n"
                    } else {
                        "poi_id,display_name,city_name,status\nEXP99,导出旗舰店,上海,1\n"
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/csv; charset=utf-8\r\nContent-Disposition: attachment; filename=\"exported_stores.csv\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        csv.len(),
                        csv
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                } else if first_line.starts_with("POST /mock/notify/") {
                    notify_log.lock().unwrap().push(req_text.clone());
                    ("200 OK", r#"{"errcode":0,"errmsg":"ok"}"#.to_string())
                } else if first_line.starts_with("GET /unauth") {
                    ("401 Unauthorized", r#"{"error":"expired"}"#.to_string())
                } else if first_line.starts_with("GET /bizaccount/login.html") {
                    ("200 OK", "<html>login</html>".to_string())
                } else if first_line.starts_with("GET /protected") {
                    let loc = "/bizaccount/login.html";
                    let body = "redirecting";
                    let resp = format!(
                        "HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                    return;
                } else {
                    ("404 Not Found", "not found".to_string())
                };

                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nX-Mock-Header: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    let bin = env!("CARGO_BIN_EXE_agent-meituan");
    let work_dir = std::env::temp_dir().join(format!("agent_meituan_e2e_{}", std::process::id()));
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir).unwrap();

    let input_json = work_dir.join("desktop-export.json");
    let store_json = work_dir.join("linux-session.json");
    let reexport_json = work_dir.join("reexport.json");
    let body_out = work_dir.join("flaky-body.json");
    let h5guard_script = work_dir.join("mock-h5guard.js");
    fs::write(&h5guard_script, r#"window.H5guard = { sign: async target => ({ headers: { mtgsig: target.method === 'POST' ? 'sig-header' : 'sig-query' } }) };"#).unwrap();

    let soon_exp = meituan_session::now_epoch_secs() + 1800.0; // 30m remaining

    let fixture = serde_json::json!({
        "version": 1,
        "saved_at": "2026-12-07T14:00:00Z",
        "login_url": "https://ecom.meituan.com/meishi/",
        "final_url": "https://ecom.meituan.com/meishi/",
        "user_agent": "custom-agent/1.0",
        "cookies": [
            {
                "name": "session_id",
                "value": "local_ok",
                "domain": "127.0.0.1",
                "path": "/",
                "expires": null,
                "http_only": true,
                "secure": false,
                "same_site": "Lax"
            },
            {
                "name": "eplt",
                "value": "meituan_only",
                "domain": ".meituan.com",
                "path": "/",
                "expires": soon_exp,
                "http_only": true,
                "secure": true,
                "same_site": "Lax"
            }
        ]
    });
    fs::write(&input_json, serde_json::to_string_pretty(&fixture).unwrap()).unwrap();

    // 1. Import session (simulating headless Linux server)
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "auth",
            "import",
            input_json.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "import failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 2. Verify status online + expiring soon warning exit code (3)
    let verify_url = format!("http://127.0.0.1:{port}/meishi/");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "auth",
            "status",
            "--verify",
            "--verify-url",
            &verify_url,
            "--warn-before",
            "2",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    let status_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status_val["exists"], true);
    assert_eq!(status_val["local_valid"], true);
    assert_eq!(status_val["expiring_soon"], true);
    assert_eq!(status_val["online_check"]["authenticated"], true);

    // 2b. Client-side auth check (--offline and online)
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "auth",
            "check",
            "--offline",
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let check_offline: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(check_offline["valid"], true);

    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "auth",
            "check",
            "--verify-url",
            &verify_url,
            "--warn-before",
            "2",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(3));

    // 2c. Redirect to login.html should mark session_expired=true and exit 2 with --fail
    let protected_url = format!("http://127.0.0.1:{port}/protected");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "request",
            &protected_url,
            "--fail",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let redir_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(redir_val["session_expired"], true);

    // 3. Authenticated POST request
    let api_url = format!("http://127.0.0.1:{port}/api/orders");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "request",
            &api_url,
            "-X",
            "post",
            "-H",
            "Content-Type: application/json",
            "-d",
            r#"{"page":1}"#,
            "--h5guard-js",
            h5guard_script.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "request failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let req_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(req_val["status"], 200);
    let inner: serde_json::Value = serde_json::from_str(req_val["body"].as_str().unwrap()).unwrap();
    assert_eq!(inner["has_local_cookie"], true);
    assert_eq!(inner["leaks_meituan_cookie"], false);
    assert_eq!(inner["has_ua"], true);
    assert_eq!(inner["has_mtgsig_header"], true);
    assert_eq!(inner["echo"], r#"{"page":1}"#);

    let signer_url = format!("http://127.0.0.1:{port}/sign");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "request",
            &api_url,
            "-X",
            "post",
            "-d",
            r#"{"page":2}"#,
            "--signer-url",
            &signer_url,
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "automatic signing failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let signed: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let signed_body: serde_json::Value =
        serde_json::from_str(signed["body"].as_str().unwrap()).unwrap();
    assert_eq!(signed_body["has_auto_mtgsig_header"], true);

    let sent_before_failure = order_hits.load(Ordering::SeqCst);
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "request",
            &api_url,
            "-X",
            "post",
            "--signer-url",
            "http://127.0.0.1:1/sign",
        ])
        .output()
        .await
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(order_hits.load(Ordering::SeqCst), sent_before_failure);

    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "request",
            &api_url,
            "-X",
            "post",
            "--h5guard-js",
            work_dir.join("missing.js").to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(order_hits.load(Ordering::SeqCst), sent_before_failure);

    // 4. Flaky endpoint with --retries 1, -i (headers), and -o (output file)
    let flaky_url = format!("http://127.0.0.1:{port}/flaky");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "request",
            &flaky_url,
            "--retries",
            "1",
            "-i",
            "-o",
            body_out.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let flaky_meta: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(flaky_meta["status"], 200);
    assert_eq!(flaky_meta["headers"]["x-mock-header"], "yes");
    assert_eq!(
        fs::read_to_string(&body_out).unwrap(),
        r#"{"recovered":true}"#
    );

    // 5. Unauthorized endpoint with --fail returns exit code 2
    let unauth_url = format!("http://127.0.0.1:{port}/unauth");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "request",
            &unauth_url,
            "--fail",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(2));

    // 6. Sync dataset from authenticated HTTP endpoint into SQLite with custom table name & shared DB mode
    let sqlite_db = work_dir.join("sync-test.db");
    let stores_url = format!("http://127.0.0.1:{port}/mock/stores");
    // 6. Sync datasets -> default outputs CSV without creating SQLite
    let csv_out_dir = work_dir.join("csv_default_out");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "store",
            "--url",
            &stores_url,
            "--h5guard-js",
            h5guard_script.to_str().unwrap(),
            "--mtgsig-placement",
            "query",
            "--csv-dir",
            csv_out_dir.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "default csv sync failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let csv_sync_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(csv_sync_val["output"], "csv");
    assert_eq!(csv_sync_val["rows"], 1);
    let csv_written_path = std::path::PathBuf::from(csv_sync_val["file"].as_str().unwrap());
    assert!(csv_written_path.exists());
    let csv_content = fs::read_to_string(&csv_written_path).unwrap();
    assert!(
        csv_content.starts_with("poi_id,store_name,city_name,status,account_profile,synced_at\n")
    );
    assert!(
        csv_content.contains("555,测试门店,成都,1,"),
        "unexpected csv_content: {csv_content}"
    );
    assert!(
        !sqlite_db.exists(),
        "default CSV sync should not create SQLite"
    );

    // 6b. Sync datasets into SQLite using both h5guard-js and external signer HTTP fallback
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "store",
            "--url",
            &stores_url,
            "--h5guard-js",
            h5guard_script.to_str().unwrap(),
            "--mtgsig-placement",
            "query",
            "--db-mode",
            "shared",
            "--table",
            "custom_stores",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "sync failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let sync_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(sync_val["backend"], "sqlite");
    assert_eq!(sync_val["db_mode"], "shared");
    assert_eq!(sync_val["table_name"], "custom_stores");
    assert_eq!(sync_val["upserted"], 1);

    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "store",
            "--url",
            &stores_url,
            "--signer-url",
            &signer_url,
            "--mtgsig-placement",
            "query",
            "--db-mode",
            "shared",
            "--table",
            "custom_stores",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "signed sync failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let auto_sync: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(auto_sync["upserted"], 1);

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "status",
            "--db-mode",
            "shared",
            "--table-map",
            "store=custom_stores",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let db_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(db_val["tables"][0]["table_name"], "custom_stores");
    assert_eq!(db_val["tables"][0]["rows"], 1);
    assert_eq!(db_val["tables"][0]["profile_rows"], 1);

    // 6b. Targeted multi-dataset manifest sync (--manifest + --datasets filter)
    let ros_input = work_dir.join("ros.json");
    fs::write(
        &ros_input,
        r#"[{"poiId":"555","poiName":"测试门店","rosScore":4.7,"startTime":"2026-12-07"}]"#,
    )
    .unwrap();
    let manifest_file = work_dir.join("sync-manifest.json");
    let manifest_json = serde_json::json!({
        "targets": [
            { "dataset": "store", "url": &stores_url, "table": "custom_stores" },
            { "dataset": "ros", "input": "ros.json" },
            { "dataset": "feedback", "input": "should_not_be_read.json" }
        ]
    });
    fs::write(
        &manifest_file,
        serde_json::to_string_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "--manifest",
            manifest_file.to_str().unwrap(),
            "--datasets",
            "store,ros",
            "--h5guard-js",
            h5guard_script.to_str().unwrap(),
            "--mtgsig-placement",
            "query",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "manifest sync failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let batch_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(batch_val["results"].as_array().unwrap().len(), 2);
    assert_eq!(batch_val["results"][0]["table_name"], "custom_stores");
    assert_eq!(batch_val["results"][1]["table_name"], "store_ros");

    // 6c. Bundle JSON multi-dataset sync (--datasets + --input)
    let bundle_file = work_dir.join("bundle.json");
    fs::write(
        &bundle_file,
        r#"{
            "income": [{"orderNo":"ORD-99","poiId":"555","customerPaid":88.0,"merchantIncome":80.0}],
            "project": [{"productId":"P-9","projectName":"单人套餐","salePrice":59.0,"marketPrice":79.0}]
        }"#,
    )
    .unwrap();
    let out = Command::new(bin)
        .args([
            "--json",
            "sync",
            "--datasets",
            "income,project",
            "--input",
            bundle_file.to_str().unwrap(),
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "bundle sync failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let bundle_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(bundle_val["results"].as_array().unwrap().len(), 2);

    // 6d. CSV import into SQLite + db schema + db query (read-only) + --json error consistency
    let csv_file = work_dir.join("more_stores.csv");
    fs::write(
        &csv_file,
        "poi_id,display_name,city_name,status\n777,\"西湖,旗舰店\",杭州,1\n",
    )
    .unwrap();
    let out = Command::new(bin)
        .args([
            "--json",
            "sync",
            "store",
            "--input",
            csv_file.to_str().unwrap(),
            "--table",
            "custom_stores",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "schema",
            "--backend",
            "postgres",
            "--table-prefix",
            "mt_",
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let schema_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        schema_val["statements"][0]
            .as_str()
            .unwrap()
            .contains("CREATE TABLE IF NOT EXISTS mt_stores")
    );

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "query",
            "--sql",
            "SELECT poi_id, store_name, city_name FROM custom_stores ORDER BY poi_id",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let q_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(q_val["count"], 2);
    assert_eq!(q_val["rows"][1]["store_name"], "西湖,旗舰店");

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "query",
            "--sql",
            "DELETE FROM custom_stores",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let err_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(err_val["ok"], false);

    // 6b. Declarative JSON manifest with vars, dynamic schema + transforms, placeholders & pagination
    let manifest_path = work_dir.join("dynamic-manifest.json");
    let manifest_json = serde_json::json!({
        "vars": {
            "shop_id": "9999",
            "page_size": "1"
        },
        "schemas": {
            "waimai_orders": {
                "table": "waimai_orders",
                "key_fields": ["order_id"],
                "columns": [
                    { "name": "order_id", "type": "string", "source": "orderId", "nullable": false },
                    {
                        "name": "amount_yuan",
                        "type": "float",
                        "source": "meta.amountText",
                        "extract_number": true,
                        "scale": 0.01
                    },
                    {
                        "name": "status_label",
                        "type": "string",
                        "source": "status",
                        "map": { "1": "completed", "2": "refunded" }
                    },
                    { "name": "query_date", "type": "string", "default": "{{today}}" }
                ]
            }
        },
        "targets": [
            {
                "schema": "waimai_orders",
                "url": format!(
                    "http://127.0.0.1:{port}/mock/waimai/orders?shopId={{{{shop_id}}}}&start={{{{days_ago:7}}}}&end={{{{today}}}}&page={{{{page}}}}&size={{{{page_size}}}}"
                ),
                "list_path": "data.list",
                "pagination": {
                    "mode": "page",
                    "start_page": 1,
                    "page_size": 1,
                    "max_pages": 5,
                    "has_more_path": "data.hasMore",
                    "total_path": "data.total"
                }
            }
        ]
    });
    fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest_json).unwrap(),
    )
    .unwrap();

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "schema",
            "--backend",
            "postgres",
            "--manifest",
            manifest_path.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let dyn_schema_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let stmts = dyn_schema_val["statements"].as_array().unwrap();
    assert!(stmts.iter().any(|s| {
        s.as_str()
            .unwrap()
            .contains("CREATE TABLE IF NOT EXISTS waimai_orders")
    }));

    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "--manifest",
            manifest_path.to_str().unwrap(),
            "--var",
            "shop_id=7788",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "dynamic manifest sync failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let dyn_sync_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(dyn_sync_val["results"][0]["table_name"], "waimai_orders");
    assert_eq!(dyn_sync_val["results"][0]["upserted"], 2);

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "query",
            "--sql",
            "SELECT order_id, amount_yuan, status_label, query_date FROM waimai_orders ORDER BY order_id",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let dyn_q_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(dyn_q_val["count"], 2);
    assert_eq!(dyn_q_val["rows"][0]["order_id"], "ORD-100");
    assert_eq!(dyn_q_val["rows"][0]["amount_yuan"], 15.8);
    assert_eq!(dyn_q_val["rows"][0]["status_label"], "completed");
    assert!(
        !dyn_q_val["rows"][0]["query_date"]
            .as_str()
            .unwrap()
            .is_empty()
    );
    assert_eq!(dyn_q_val["rows"][1]["order_id"], "ORD-101");
    assert_eq!(dyn_q_val["rows"][1]["amount_yuan"], 24.2);
    assert_eq!(dyn_q_val["rows"][1]["status_label"], "refunded");

    // 6c. Inspect built-in JSON manifest (vars + schemas + targets), nested wildcard flattening, cookie placeholders, download & export filename matching rules
    let out = Command::new(bin)
        .args(["db", "schema", "--builtin-json"])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let builtin_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(builtin_val["vars"].is_object());
    let builtin_targets = builtin_val["targets"].as_array().unwrap();
    for ds in [
        "store", "income", "voucher", "feedback", "ros", "profit", "project",
    ] {
        assert!(
            builtin_val["schemas"].get(ds).is_some(),
            "missing builtin schema {ds}"
        );
        let target_obj = builtin_targets
            .iter()
            .find(|t| t["dataset"] == ds)
            .unwrap_or_else(|| panic!("missing builtin target {ds}"));
        let url_or_trigger = target_obj["url"]
            .as_str()
            .or_else(|| target_obj["export"]["trigger_url"].as_str())
            .unwrap();
        assert!(
            url_or_trigger.contains("ecom.meituan.com"),
            "builtin target {ds} should carry real endpoint template"
        );
    }
    for ds in [
        "waimai_report_risk",
        "waimai_store",
        "waimai_feedback",
        "waimai_order",
        "waimai_finance",
    ] {
        let target_obj = builtin_targets
            .iter()
            .find(|t| t["dataset"] == ds)
            .unwrap_or_else(|| panic!("missing waimai target {ds}"));
        assert_eq!(target_obj["channel"], "waimai");
        assert_eq!(target_obj["channel_label"], "外卖");
    }

    // Inspect scraping configs via `agent-meituan schema list/show/validate` in CLI & --json
    let out = Command::new(bin)
        .args(["--json", "schema", "list", "--channel", "waimai"])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let wm_list: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(wm_list["count"], 5);

    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "schema",
            "show",
            "store_status",
            "--var",
            "shop_id=987654",
            "--render",
            "--backend",
            "postgres",
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let show_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(show_val["dataset"], "store_status");
    assert_eq!(show_val["channel"], "kaidianbao");
    assert_eq!(show_val["placeholders"]["required_vars"][0], "shop_id");
    assert!(
        show_val["rendered"]["url"]
            .as_str()
            .unwrap()
            .contains("shopId=987654")
    );
    assert!(
        show_val["ddl"]
            .as_str()
            .unwrap()
            .contains("COMMENT ON TABLE store_statuses")
    );

    let out = Command::new(bin)
        .args(["--json", "schema", "validate"])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let val_rep: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val_rep["ok"], true);
    assert_eq!(
        val_rep["checked_targets"].as_u64().unwrap() as usize,
        meituan_storage::load_builtin_schemas().unwrap().len()
    );

    // Per-JSON help via both `schema help <DATASET>` and `sync <DATASET> --help`
    let out = Command::new(bin)
        .args(["--json", "schema", "help", "store_detail"])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let help_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(help_val["dataset"], "store_detail");
    assert_eq!(help_val["parameters"][0]["name"], "shop_id");
    assert_eq!(help_val["parameters"][0]["required"], true);
    assert!(!help_val["examples"].as_array().unwrap().is_empty());

    let out = Command::new(bin)
        .args(["--json", "sync", "waimai_store", "--help"])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let wm_help: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(wm_help["dataset"], "waimai_store");
    assert_eq!(wm_help["channel"], "waimai");
    assert_eq!(wm_help["columns"].as_array().unwrap().len(), 112);

    let out = Command::new(bin)
        .args(["sync", "waimai_finance", "--help"])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let wm_help_txt = String::from_utf8_lossy(&out.stdout);
    assert!(wm_help_txt.contains("waimai_finance"));
    assert!(wm_help_txt.contains("USAGE EXAMPLES:"));

    // Dynamic pagination: --first-page fetches 1 page (2 rows), --max-pages 0 fetches until data.end=true (3 rows)
    let msg_var_url = format!("message_url=http://127.0.0.1:{port}/mock/messages?mtgsig=sig-msg");
    let first_page_csv = work_dir.join("msg_first_page_csv");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "message",
            "--var",
            &msg_var_url,
            "--first-page",
            "--csv-dir",
            first_page_csv.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "message --first-page failed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let fp_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(fp_val["results"][0]["rows"], 2);

    let all_pages_csv = work_dir.join("msg_all_pages_csv");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "message",
            "--var",
            &msg_var_url,
            "--max-pages",
            "0",
            "--csv-dir",
            all_pages_csv.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "message --max-pages 0 failed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let all_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(all_val["results"][0]["rows"], 3);

    // Built-in `store` target with --var store_url=... uses data.*.pois.* flattening, {{today_compact}}, and {{cookie:session_id}}
    let builtin_var_url = format!(
        "store_url=http://127.0.0.1:{port}/mock/stores/pc?date={{{{today_compact}}}}&token={{{{cookie:session_id}}}}&mtgsig=sig-query"
    );
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "store",
            "--var",
            &builtin_var_url,
            "--table",
            "builtin_target_stores",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "builtin target var sync failed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let builtin_sync_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        builtin_sync_val["results"][0]["table_name"],
        "builtin_target_stores"
    );
    assert_eq!(builtin_sync_val["results"][0]["upserted"], 1);

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "query",
            "--sql",
            "SELECT poi_id, store_name, city_name FROM builtin_target_stores",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let flat_q_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(flat_q_val["rows"][0]["poi_id"], "555");
    assert_eq!(flat_q_val["rows"][0]["store_name"], "春熙店");
    assert_eq!(flat_q_val["rows"][0]["city_name"], "成都");

    let bin_out = work_dir.join("direct-bin.zip");
    let bin_url = format!("http://127.0.0.1:{port}/mock/download/binary.zip");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "request",
            &bin_url,
            "-o",
            bin_out.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let req_dl_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(req_dl_val["filename"], "archive.zip");
    assert_eq!(req_dl_val["bytes"], 8);
    assert_eq!(
        fs::read(&bin_out).unwrap(),
        vec![0x50, 0x4b, 0x03, 0x04, 0xff, 0xfe, 0x00, 0x01]
    );

    let dl_manifest_path = work_dir.join("download-export-manifest.json");
    let dl_manifest = serde_json::json!({
        "schemas": {
            "dl_orders": {
                "table": "dl_orders",
                "key_fields": ["order_id"],
                "columns": [
                    { "name": "order_id", "type": "string", "source": "order_id", "nullable": false },
                    { "name": "amount_yuan", "type": "float", "source": "fee_fen", "extract_number": true, "scale": 0.01 },
                    { "name": "status_label", "type": "string", "source": "status", "map": { "1": "paid" } }
                ]
            }
        },
        "targets": [
            {
                "schema": "dl_orders",
                "fetch_mode": "download",
                "url": format!("http://127.0.0.1:{port}/mock/download/report"),
                "save_to": "downloads/{{today}}_{{filename}}"
            },
            {
                "dataset": "archive_zip",
                "fetch_mode": "download",
                "download_only": true,
                "url": format!("http://127.0.0.1:{port}/mock/download/binary.zip"),
                "save_to": "downloads/{{filename}}"
            },
            {
                "dataset": "store",
                "fetch_mode": "export",
                "table": "exported_stores",
                "save_to": "downloads/{{task_id}}_{{filename}}",
                "export": {
                    "trigger_url": format!("http://127.0.0.1:{port}/mock/export/create"),
                    "trigger_method": "POST",
                    "trigger_data": "{\"date\":\"{{today}}\"}",
                    "task_id_path": "data.taskId",
                    "poll_url": format!("http://127.0.0.1:{port}/mock/export/status?taskId={{{{task_id}}}}"),
                    "poll_interval_ms": 20,
                    "max_polls": 5,
                    "status_path": "data.status",
                    "ready_values": ["DONE"],
                    "failed_values": ["FAILED"],
                    "download_url_path": "data.downloadUrl"
                }
            },
            {
                "dataset": "store",
                "fetch_mode": "export",
                "table": "exported_stores",
                "export": {
                    "trigger_url": format!("http://127.0.0.1:{port}/mock/op/generate"),
                    "trigger_method": "POST",
                    "trigger_filename_path": "data.reportInfo.fileName",
                    "poll_url": format!("http://127.0.0.1:{port}/mock/op/records"),
                    "poll_method": "POST",
                    "poll_data": "{\"currPage\":1,\"pageSize\":10}",
                    "poll_list_path": "data.reports",
                    "filename_path": "fileName",
                    "status_path": "status",
                    "ready_values": ["2"],
                    "download_url_path": "url"
                }
            },
            {
                "dataset": "store",
                "fetch_mode": "export",
                "table": "exported_stores",
                "vars": { "login_username": "u1" },
                "export": {
                    "trigger_url": format!("http://127.0.0.1:{port}/mock/waimai/generate"),
                    "trigger_method": "POST",
                    "poll_url": format!("http://127.0.0.1:{port}/mock/waimai/history?date={{{{today_compact}}}}&token={{{{cookie:session_id}}}}"),
                    "poll_method": "GET",
                    "poll_list_path": "data.list",
                    "file_id_path": "id",
                    "filename_path": "name",
                    "match_filename_prefix": "门店_全部门店_{{today_compact}}_{{today_compact}}_{{login_username}}_",
                    "time_path": "operTime",
                    "match_after_trigger": true,
                    "match_pick": "latest",
                    "poll_interval_ms": 20,
                    "max_polls": 5,
                    "status_path": "status",
                    "ready_values": ["2"],
                    "download_url_path": "url"
                }
            }
        ]
    });
    fs::write(
        &dl_manifest_path,
        serde_json::to_string_pretty(&dl_manifest).unwrap(),
    )
    .unwrap();

    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "--manifest",
            dl_manifest_path.to_str().unwrap(),
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(
        out.status.success(),
        "download/export manifest sync failed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let dl_sync_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(dl_sync_val["results"][0]["table_name"], "dl_orders");
    assert_eq!(dl_sync_val["results"][0]["upserted"], 1);
    assert_eq!(dl_sync_val["results"][1]["table_name"], "exported_stores");
    assert_eq!(dl_sync_val["results"][1]["upserted"], 1);
    assert_eq!(dl_sync_val["results"][2]["table_name"], "exported_stores");
    assert_eq!(dl_sync_val["results"][2]["upserted"], 1);
    assert_eq!(dl_sync_val["results"][3]["table_name"], "exported_stores");
    assert_eq!(dl_sync_val["results"][3]["upserted"], 1);
    assert_eq!(dl_sync_val["downloads"].as_array().unwrap().len(), 3);

    let archive_saved = work_dir.join("downloads").join("archive.zip");
    assert_eq!(
        fs::read(&archive_saved).unwrap(),
        vec![0x50, 0x4b, 0x03, 0x04, 0xff, 0xfe, 0x00, 0x01]
    );
    let dl_dir_entries: Vec<String> = fs::read_dir(work_dir.join("downloads"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        dl_dir_entries
            .iter()
            .any(|n| n.ends_with("_daily_orders.csv"))
    );
    assert!(
        dl_dir_entries
            .iter()
            .any(|n| n == "EXP-42_exported_stores.csv")
    );

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "query",
            "--sql",
            "SELECT order_id, amount_yuan, status_label FROM dl_orders",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let dl_q_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(dl_q_val["rows"][0]["order_id"], "DL-1");
    assert_eq!(dl_q_val["rows"][0]["amount_yuan"], 12.5);
    assert_eq!(dl_q_val["rows"][0]["status_label"], "paid");

    let out = Command::new(bin)
        .args([
            "--json",
            "db",
            "query",
            "--sql",
            "SELECT poi_id, store_name, city_name FROM exported_stores ORDER BY poi_id",
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    let exp_q_val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(exp_q_val["count"], 3);
    assert_eq!(exp_q_val["rows"][0]["poi_id"], "EXP99");
    assert_eq!(exp_q_val["rows"][0]["store_name"], "导出旗舰店");
    assert_eq!(exp_q_val["rows"][0]["city_name"], "上海");
    assert_eq!(exp_q_val["rows"][1]["poi_id"], "OP1");
    assert_eq!(exp_q_val["rows"][1]["store_name"], "预生成报表店");
    assert_eq!(exp_q_val["rows"][2]["poi_id"], "WM202");
    assert_eq!(exp_q_val["rows"][2]["store_name"], "外卖历史匹配店");

    // 6d. Failure & session-expiring notifications via CLI flags and manifest notifications
    let wecom_hook = format!("http://127.0.0.1:{port}/mock/notify/wecom");
    let ding_hook = format!("http://127.0.0.1:{port}/mock/notify/ding");
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--notify-webhook",
            &wecom_hook,
            "--notify-channel",
            "wecom",
            "--notify-on",
            "session",
            "--json",
            "auth",
            "check",
            "--offline",
            "--warn-before",
            "1",
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(3));

    let fail_manifest_path = work_dir.join("fail-notify-manifest.json");
    let fail_manifest = serde_json::json!({
        "notifications": [
            {
                "channel": "dingtalk",
                "webhook_url": ding_hook,
                "secret": "SEC_E2E_TEST",
                "events": ["failure", "session_expired"],
                "title_prefix": "[BI巡检]"
            }
        ],
        "targets": [
            {
                "dataset": "store",
                "url": format!("http://127.0.0.1:{port}/nonexistent-endpoint")
            }
        ]
    });
    fs::write(
        &fail_manifest_path,
        serde_json::to_string_pretty(&fail_manifest).unwrap(),
    )
    .unwrap();

    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "sync",
            "--manifest",
            fail_manifest_path.to_str().unwrap(),
            "--db-mode",
            "shared",
            "--dsn",
            sqlite_db.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert_eq!(out.status.code(), Some(1));

    let captured_alerts = notify_bodies.lock().unwrap().clone();
    assert!(
        captured_alerts
            .iter()
            .any(|r| r.contains("/mock/notify/wecom") && r.contains("SESSION_EXPIRING")),
        "expected WeCom expiring-session alert, got: {captured_alerts:?}"
    );
    assert!(
        captured_alerts.iter().any(|r| {
            r.contains("/mock/notify/ding")
                && r.contains("sign=")
                && r.contains("[BI巡检]")
                && r.contains("FAILURE")
        }),
        "expected signed DingTalk failure alert, got: {captured_alerts:?}"
    );

    // 7. Export session
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "auth",
            "export",
            "-o",
            reexport_json.to_str().unwrap(),
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    assert!(reexport_json.exists());

    // 7. Logout & cleanup
    let out = Command::new(bin)
        .args([
            "--session-file",
            store_json.to_str().unwrap(),
            "--json",
            "auth",
            "logout",
        ])
        .output()
        .await
        .unwrap();
    assert!(out.status.success());
    assert!(!store_json.exists());

    let _ = fs::remove_dir_all(&work_dir);
}
