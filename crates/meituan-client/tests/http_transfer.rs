use std::fs;

use meituan_client::transfer::serve_listener;
use meituan_client::{ReceiveOptions, UploadOptions, upload_session};
use meituan_session::{SessionData, StoredCookie, load_session};
use tokio::net::TcpListener;

#[tokio::test]
async fn upload_and_receive_session_over_http_with_auth_check() {
    let work_dir =
        std::env::temp_dir().join(format!("agent_mt_http_transfer_{}", std::process::id()));
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir).unwrap();
    let dest_session = work_dir.join("received.json");

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server_opts = ReceiveOptions {
        listen: addr,
        profile: "shop-b".to_string(),
        session_override: Some(dest_session.clone()),
        token: Some("secret-123".to_string()),
        allow_no_auth: false,
        allow_profile_header: false,
        once: true,
        quiet: true,
    };

    let server_task = tokio::spawn(async move { serve_listener(listener, server_opts).await });

    let session = SessionData::new(
        "https://ecom.meituan.com/meishi/".into(),
        "https://ecom.meituan.com/meishi/".into(),
        "Mozilla/5.0".into(),
        vec![StoredCookie {
            name: "eplt".into(),
            value: "token_abc".into(),
            domain: ".meituan.com".into(),
            path: "/".into(),
            expires: Some(2000000000.0),
            http_only: true,
            secure: true,
            same_site: Some("Lax".into()),
        }],
    );

    let url = format!("http://{addr}/session");

    // 1. Wrong token should be rejected with HTTP 401 and leave destination untouched.
    let bad_opts = UploadOptions {
        url: url.clone(),
        method: reqwest::Method::POST,
        profile: "shop-b".into(),
        token: Some("wrong-token".into()),
        headers: vec![],
        retries: 0,
        verify_url: None,
        allow_expired: false,
    };
    let err = upload_session(&session, &bad_opts).await.unwrap_err();
    assert!(err.to_string().contains("401"));
    assert!(!dest_session.exists());

    // 1b. Expired local session should be blocked before uploading unless allow_expired is true.
    let expired_session = SessionData::new(
        "https://ecom.meituan.com/meishi/".into(),
        "https://ecom.meituan.com/meishi/".into(),
        "Mozilla/5.0".into(),
        vec![StoredCookie {
            name: "eplt".into(),
            value: "expired".into(),
            domain: ".meituan.com".into(),
            path: "/".into(),
            expires: Some(100.0),
            http_only: true,
            secure: true,
            same_site: Some("Lax".into()),
        }],
    );
    let expired_opts = UploadOptions {
        url: url.clone(),
        method: reqwest::Method::POST,
        profile: "shop-b".into(),
        token: Some("secret-123".into()),
        headers: vec![],
        retries: 0,
        verify_url: None,
        allow_expired: false,
    };
    let exp_err = upload_session(&expired_session, &expired_opts)
        .await
        .unwrap_err();
    assert!(exp_err.to_string().contains("expired"));
    assert!(!dest_session.exists());

    // 2. Valid token should upload, save session, and let --once server exit cleanly.
    let good_opts = UploadOptions {
        url,
        method: reqwest::Method::POST,
        profile: "shop-b".into(),
        token: Some("secret-123".into()),
        headers: vec![],
        retries: 0,
        verify_url: None,
        allow_expired: false,
    };
    let report = upload_session(&session, &good_opts).await.unwrap();
    assert_eq!(report.status, 200);
    assert_eq!(report.cookie_count, 1);

    server_task.await.unwrap().unwrap();
    let loaded = load_session(&dest_session).unwrap();
    assert_eq!(loaded.cookies.len(), 1);
    assert_eq!(loaded.cookies[0].value, "token_abc");

    let _ = fs::remove_dir_all(&work_dir);
}
