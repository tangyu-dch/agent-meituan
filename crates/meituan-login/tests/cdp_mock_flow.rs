use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use futures_util::{SinkExt, StreamExt};
use meituan_login::cdp::{fetch_cookies_with_fallback, wait_for_manual_login};
use meituan_session::StoredCookie;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::process::Command;
use tokio_tungstenite::tungstenite::Message;

#[tokio::test]
async fn cdp_mock_waits_for_redirect_and_extracts_cookies() {
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_port = ws_listener.local_addr().unwrap().port();
    let ws_url = format!("ws://127.0.0.1:{ws_port}");

    // Spawn mock CDP WebSocket server.
    tokio::spawn(async move {
        while let Ok((stream, _)) = ws_listener.accept().await {
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(Message::Text(txt))) = ws.next().await {
                    let req: serde_json::Value = serde_json::from_str(&txt).unwrap();
                    let id = req["id"].as_u64().unwrap();
                    let resp = serde_json::json!({
                        "id": id,
                        "result": {
                            "cookies": [
                                {
                                    "name": "eplt",
                                    "value": "mock_token_123",
                                    "domain": ".meituan.com",
                                    "path": "/",
                                    "expires": 2000000000.0,
                                    "httpOnly": true,
                                    "secure": true,
                                    "sameSite": "Lax"
                                }
                            ]
                        }
                    });
                    ws.send(Message::Text(resp.to_string().into()))
                        .await
                        .unwrap();
                }
            });
        }
    });

    // Spawn mock CDP HTTP discovery server (/json/list).
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_port = http_listener.local_addr().unwrap().port();
    let poll_count = Arc::new(AtomicUsize::new(0));
    let poll_clone = Arc::clone(&poll_count);
    let ws_url_for_http = ws_url.clone();

    tokio::spawn(async move {
        while let Ok((mut socket, _)) = http_listener.accept().await {
            let poll = Arc::clone(&poll_clone);
            let ws_target = ws_url_for_http.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await;
                let step = poll.fetch_add(1, Ordering::SeqCst);
                let current_url = if step == 0 {
                    "https://epassport.meituan.com/portal/login"
                } else {
                    "https://ecom.meituan.com/meishi/"
                };
                let body = serde_json::json!([
                    {
                        "type": "page",
                        "url": current_url,
                        "webSocketDebuggerUrl": ws_target
                    }
                ])
                .to_string();
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = socket.write_all(response.as_bytes()).await;
            });
        }
    });

    // Spawn a benign long-lived child process to represent the open browser process.
    #[cfg(windows)]
    let mut dummy_browser = Command::new("cmd")
        .args(["/C", "ping -n 30 127.0.0.1 > nul"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    #[cfg(not(windows))]
    let mut dummy_browser = Command::new("sleep")
        .arg("30")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let client = reqwest::Client::new();
    let capture = wait_for_manual_login(
        &client,
        http_port,
        &ws_url,
        "https://ecom.meituan.com/meishi",
        10,
        false,
        &mut dummy_browser,
    )
    .await
    .unwrap();

    assert_eq!(capture.final_url, "https://ecom.meituan.com/meishi/");

    let cookies = fetch_cookies_with_fallback(&ws_url, capture.page_ws_url.as_deref())
        .await
        .unwrap();
    let stored: Vec<StoredCookie> = cookies.into_iter().map(StoredCookie::from).collect();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].name, "eplt");
    assert_eq!(stored[0].value, "mock_token_123");

    let _ = dummy_browser.kill().await;
}
