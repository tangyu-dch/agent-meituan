use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

struct Server {
    child: Child,
    base: String,
}

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

async fn read_request(socket: &mut TcpStream) -> String {
    let mut data = Vec::new();
    let mut buf = [0u8; 2048];
    loop {
        let n = socket.read(&mut buf).await.unwrap();
        if n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n]);
        if let Some(end) = data.windows(4).position(|w| w == b"\r\n\r\n") {
            let length = String::from_utf8_lossy(&data[..end])
                .lines()
                .find_map(|line| {
                    let (key, value) = line.split_once(':')?;
                    key.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().unwrap())
                })
                .unwrap_or(0);
            if data.len() >= end + 4 + length {
                break;
            }
        }
    }
    String::from_utf8(data).unwrap()
}

async fn start(work: &std::path::Path, mock: &str) -> Server {
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let listen = format!("127.0.0.1:{port}");
    let base = format!("http://{listen}");
    let child = Command::new(env!("CARGO_BIN_EXE_agent-meituan"))
        .args([
            "serve",
            "--listen",
            &listen,
            "--token",
            "jobs-test-token",
            "--download-dir",
            work.to_str().unwrap(),
            "--signer-url",
            &format!("{mock}/sign"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut server = Server { child, base };
    let client = reqwest::Client::new();
    for _ in 0..100 {
        assert!(server.child.try_wait().unwrap().is_none(), "server exited");
        if client
            .get(format!("{}/api/v1/health", server.base))
            .send()
            .await
            .is_ok()
        {
            return server;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("server did not start");
}

async fn request(
    server: &Server,
    method: reqwest::Method,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let mut request = client
        .request(method, format!("{}{path}", server.base))
        .bearer_auth("jobs-test-token");
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap())
}

async fn status(server: &Server, id: &str) -> Value {
    request(
        server,
        reqwest::Method::GET,
        &format!("/api/v1/jobs/{id}"),
        None,
    )
    .await
    .1["job"]
        .clone()
}

async fn wait_for(server: &Server, id: &str, predicate: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..250 {
        let value = status(server, id).await;
        if predicate(&value) {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    panic!("job condition timed out: {}", status(server, id).await);
}

#[tokio::test]
async fn pipeline_overlaps_analysis_exports_and_next_account_and_resumes_without_retrigger() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mock = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::<String>::new()));
    let ready_a = Arc::new(AtomicBool::new(false));
    let ready_b = Arc::new(AtomicBool::new(false));
    let hold_b = Arc::new(AtomicBool::new(true));
    let log_srv = Arc::clone(&log);
    let a_srv = Arc::clone(&ready_a);
    let b_srv = Arc::clone(&ready_b);
    let hold_srv = Arc::clone(&hold_b);
    let mock_srv = mock.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let (log, ready_a, ready_b, hold_b, mock) = (
                Arc::clone(&log_srv),
                Arc::clone(&a_srv),
                Arc::clone(&b_srv),
                Arc::clone(&hold_srv),
                mock_srv.clone(),
            );
            tokio::spawn(async move {
                let request = read_request(&mut socket).await;
                let route = request
                    .lines()
                    .next()
                    .unwrap()
                    .split_whitespace()
                    .nth(1)
                    .unwrap();
                log.lock().unwrap().push(route.to_string());
                let body = if route == "/sign" {
                    json!({"code":200,"signature":"jobs_sig"})
                } else if route == "/bad-trigger" {
                    json!({"code":605,"message":"limited"})
                } else if route.starts_with("/trigger/") {
                    json!({"data":{"id":route.trim_start_matches("/trigger/")}})
                } else if route.starts_with("/poll/") {
                    let account = route.trim_start_matches("/poll/");
                    let ready = if account.ends_with("-a") {
                        ready_a.load(Ordering::SeqCst)
                    } else {
                        ready_b.load(Ordering::SeqCst)
                    };
                    // A stale completed file is deliberately first.
                    json!({"data":[{"id":"old","state":"DONE","url":format!("{mock}/stale")},
                        {"id":account,"state":if ready {"DONE"} else {"PENDING"},
                         "url":if ready {format!("{mock}/file/{account}")} else {String::new()}}]})
                } else if route.starts_with("/data/") {
                    let account = route.trim_start_matches("/data/");
                    while account.ends_with("-b") && hold_b.load(Ordering::SeqCst) {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    json!({"data":[{"id":account,"amount":if account.ends_with("-a") {100} else {900}}]})
                } else {
                    json!({"download":"fixture"})
                };
                let body = body.to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let work =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(format!("../../target/jobs-test-{stamp}"));
    std::fs::create_dir_all(&work).unwrap();
    let mut server = start(&work, &mock).await;
    let a = format!("jobs-{stamp}-a");
    let b = format!("jobs-{stamp}-b");
    for profile in [&a, &b] {
        let session = json!({"version":1,"saved_at":"2026-12-09T00:00:00Z",
            "login_url":format!("{mock}/login"),"final_url":format!("{mock}/home"),
            "user_agent":"jobs-test","cookies":[{"name":"session_id","value":profile,
                "domain":"127.0.0.1","path":"/","secure":false,"http_only":true}]});
        let (code, value) = request(
            &server,
            reqwest::Method::POST,
            &format!("/api/v1/profiles/{profile}/import"),
            Some(session),
        )
        .await;
        assert_eq!(code, 200, "{value}");
    }
    let export = json!({"schema":"export_file","fetch_mode":"export","download_only":true,
        "export":{"trigger_url":format!("{mock}/trigger/{{{{profile}}}}"),
            "task_id_path":"data.id","poll_url":format!("{mock}/poll/{{{{profile}}}}"),
            "poll_list_path":"data","match_field":"id","match_value":"{{task_id}}",
            "status_path":"state","ready_values":["DONE"],"download_url_path":"url"}});
    let plan = json!({"profiles":[a,b],"poll_interval_ms":1000,"export_timeout_secs":30,
        "sync":{"manifest":{"schemas":{"sales":{"table":"sales","key_fields":["id"],
            "columns":[{"name":"id","type":"string","source":"id"},{"name":"amount","type":"float","source":"amount"}]}},
            "targets":[export,{"schema":"sales","url":format!("{mock}/data/{{{{profile}}}}"),"list_path":"data"}]}}});
    let (code, submitted) = request(
        &server,
        reqwest::Method::POST,
        "/api/v1/jobs",
        Some(plan.clone()),
    )
    .await;
    assert_eq!(code, 202, "{submitted}");
    let id = submitted["job"]["id"].as_str().unwrap();
    // The HTTP response is immediate, and duplicate active-account work is rejected.
    let (code, _) = request(
        &server,
        reqwest::Method::POST,
        "/api/v1/jobs",
        Some(plan.clone()),
    )
    .await;
    assert_eq!(code, 400);
    for _ in 0..100 {
        if log
            .lock()
            .unwrap()
            .iter()
            .any(|r| r == &format!("/data/{b}"))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert!(
        log.lock()
            .unwrap()
            .iter()
            .any(|r| r == &format!("/data/{b}")),
        "account B must start while A export is pending"
    );
    assert!(status(&server, id).await["accounts"][0]["report_file"].is_null());
    ready_a.store(true, Ordering::SeqCst);
    let partial = wait_for(&server, id, |s| s["accounts"][0]["status"] == "completed").await;
    assert_ne!(
        partial["accounts"][1]["status"], "completed",
        "A analysis must finish while B is still collecting"
    );
    let report: Value = serde_json::from_slice(
        &std::fs::read(partial["accounts"][0]["report_file"].as_str().unwrap()).unwrap(),
    )
    .unwrap();
    assert_eq!(
        report["sources"][0]["rows"], 1,
        "A report must use only A's files"
    );
    assert!(!report.to_string().contains(&format!("/accounts/{b}/")));
    ready_b.store(true, Ordering::SeqCst);
    hold_b.store(false, Ordering::SeqCst);
    let completed = wait_for(&server, id, |s| s["status"] == "completed").await;
    assert!(completed["accounts"][1]["report_file"].is_string());
    assert!(!log.lock().unwrap().iter().any(|r| r == "/stale"));

    // A bounded wait fails explicitly, and resume keeps its original ticket.
    ready_a.store(false, Ordering::SeqCst);
    let timeout_plan = json!({"profiles":[a],"analyze":false,"poll_interval_ms":1000,"export_timeout_secs":1,
        "sync":{"manifest":{"targets":[export]}}});
    let (_, submitted) = request(
        &server,
        reqwest::Method::POST,
        "/api/v1/jobs",
        Some(timeout_plan),
    )
    .await;
    let timeout_id = submitted["job"]["id"].as_str().unwrap();
    wait_for(&server, timeout_id, |s| s["status"] == "failed").await;
    let count_before = log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| *r == &format!("/trigger/{a}"))
        .count();
    ready_a.store(true, Ordering::SeqCst);
    request(
        &server,
        reqwest::Method::POST,
        &format!("/api/v1/jobs/{timeout_id}/resume"),
        None,
    )
    .await;
    wait_for(&server, timeout_id, |s| s["status"] == "completed").await;
    let count_after = log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| *r == &format!("/trigger/{a}"))
        .count();
    assert_eq!(
        count_before, count_after,
        "timeout resume must not submit again"
    );

    let cli = Command::new(env!("CARGO_BIN_EXE_agent-meituan"))
        .args([
            "jobs",
            "--server",
            &server.base,
            "--token",
            "jobs-test-token",
            "status",
            id,
        ])
        .output()
        .unwrap();
    assert!(
        cli.status.success(),
        "{}",
        String::from_utf8_lossy(&cli.stderr)
    );
    let cli: Value = serde_json::from_slice(&cli.stdout).unwrap();
    assert_eq!(cli["job"]["status"], "completed");

    // Cancel, resume, restart the service mid-poll, then resume the same ticket.
    ready_a.store(false, Ordering::SeqCst);
    let resume_plan = json!({"profiles":[a],"analyze":false,"poll_interval_ms":1000,"export_timeout_secs":30,
        "sync":{"manifest":{"targets":[export]}}});
    let (_, submitted) = request(
        &server,
        reqwest::Method::POST,
        "/api/v1/jobs",
        Some(resume_plan),
    )
    .await;
    let resume_id = submitted["job"]["id"].as_str().unwrap();
    wait_for(&server, resume_id, |s| {
        s["accounts"][0]["targets"][0]["polls"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    })
    .await;
    request(
        &server,
        reqwest::Method::POST,
        &format!("/api/v1/jobs/{resume_id}/cancel"),
        None,
    )
    .await;
    wait_for(&server, resume_id, |s| s["status"] == "cancelled").await;
    request(
        &server,
        reqwest::Method::POST,
        &format!("/api/v1/jobs/{resume_id}/resume"),
        None,
    )
    .await;
    wait_for(&server, resume_id, |s| {
        s["accounts"][0]["targets"][0]["polls"]
            .as_u64()
            .unwrap_or(0)
            >= 2
    })
    .await;
    drop(server);
    server = start(&work, &mock).await;
    assert_eq!(status(&server, resume_id).await["status"], "interrupted");
    let (code, value) = request(
        &server,
        reqwest::Method::POST,
        &format!("/api/v1/jobs/{resume_id}/resume"),
        None,
    )
    .await;
    assert_eq!(code, 202, "{value}");
    ready_a.store(true, Ordering::SeqCst);
    wait_for(&server, resume_id, |s| s["status"] == "completed").await;
    let trigger_count = log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| *r == &format!("/trigger/{a}"))
        .count();
    assert_eq!(
        trigger_count, 3,
        "two distinct jobs submit once each; cancel/restart/resume must not resubmit"
    );

    let mut bad = export.clone();
    bad["export"]["trigger_url"] = json!(format!("{mock}/bad-trigger"));
    let bad_plan = json!({"profiles":[a],"analyze":false,"sync":{"manifest":{"targets":[bad]}}});
    let (_, submitted) = request(
        &server,
        reqwest::Method::POST,
        "/api/v1/jobs",
        Some(bad_plan),
    )
    .await;
    let bad_id = submitted["job"]["id"].as_str().unwrap();
    let failed = wait_for(&server, bad_id, |s| s["status"] == "failed").await;
    assert!(
        failed["accounts"][0]["targets"][0]["error"]
            .as_str()
            .unwrap()
            .contains("taskId")
    );
    assert!(!log.lock().unwrap().iter().any(|r| r == "/stale"));

    // Failed submission left an intent journal; resume must not resubmit.
    let refused_before = log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| *r == "/bad-trigger")
        .count();
    request(
        &server,
        reqwest::Method::POST,
        &format!("/api/v1/jobs/{bad_id}/resume"),
        None,
    )
    .await;
    let unknown = wait_for(&server, bad_id, |s| s["status"] == "failed").await;
    assert!(
        unknown["accounts"][0]["targets"][0]["error"]
            .as_str()
            .unwrap()
            .contains("结果未知")
    );
    let refused_after = log
        .lock()
        .unwrap()
        .iter()
        .filter(|r| *r == "/bad-trigger")
        .count();
    assert_eq!(refused_before, refused_after);

    // Only remove the explicit fixture session files, never a user data directory.
    for profile in [&a, &b] {
        if let Ok(path) = meituan_session::resolve_session_path(None, Some(profile)) {
            let _ = std::fs::remove_file(path);
        }
    }
}
