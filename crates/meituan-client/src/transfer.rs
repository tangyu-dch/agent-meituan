use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use meituan_session::{
    SessionData, now_epoch_secs, resolve_session_path, save_session, validate_profile_name,
    validate_session_json,
};
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::Serialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::http::{backoff_duration, verify_session_online};
use meituan_session::validate_http_url;

const MAX_UPLOAD_BODY_BYTES: usize = 1024 * 1024; // 1 MiB

#[derive(Debug, Clone)]
pub struct UploadOptions {
    pub url: String,
    pub method: reqwest::Method,
    pub profile: String,
    pub token: Option<String>,
    pub headers: Vec<String>,
    pub retries: u32,
    pub verify_url: Option<String>,
    pub allow_expired: bool,
}

#[derive(Debug, Serialize)]
pub struct UploadReport {
    pub url: String,
    pub profile: String,
    pub status: u16,
    pub cookie_count: usize,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct ReceiveOptions {
    pub listen: SocketAddr,
    pub profile: String,
    pub session_override: Option<PathBuf>,
    pub token: Option<String>,
    pub allow_no_auth: bool,
    pub allow_profile_header: bool,
    pub once: bool,
    pub quiet: bool,
}

pub async fn upload_session(session: &SessionData, opts: &UploadOptions) -> Result<UploadReport> {
    if !opts.allow_expired {
        let local = session.check_local_validity(now_epoch_secs());
        if !local.valid {
            bail!(
                "refusing to upload invalid/expired session ({}); re-login or pass --force",
                local.reason
            );
        }
    }

    if let Some(verify_url) = &opts.verify_url {
        let check = verify_session_online(session, verify_url).await?;
        if !check.authenticated {
            bail!(
                "online session check failed at {} (HTTP {} -> {}); re-login before uploading",
                verify_url,
                check.status,
                check.final_url
            );
        }
    }

    let parsed = validate_http_url(&opts.url)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()
        .context("failed to build HTTP client")?;

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    if let Ok(profile_val) = HeaderValue::from_str(&opts.profile) {
        headers.insert(HeaderName::from_static("x-meituan-profile"), profile_val);
    }
    if let Some(token) = &opts.token {
        let auth_val = HeaderValue::from_str(&format!("Bearer {token}"))
            .context("upload token contains invalid header characters")?;
        headers.insert(AUTHORIZATION, auth_val);
    }
    for raw in &opts.headers {
        let (name, value) = raw
            .split_once(':')
            .with_context(|| format!("invalid header '{raw}', expected 'Name: Value'"))?;
        let header_name = HeaderName::from_bytes(name.trim().as_bytes())
            .with_context(|| format!("invalid header name '{}'", name.trim()))?;
        let header_value = HeaderValue::from_str(value.trim())
            .with_context(|| format!("invalid header value for '{}'", name.trim()))?;
        headers.insert(header_name, header_value);
    }

    let payload = serde_json::to_vec_pretty(session).context("failed to serialize session JSON")?;

    let mut attempt: u32 = 0;
    loop {
        let res = client
            .request(opts.method.clone(), parsed.clone())
            .headers(headers.clone())
            .body(payload.clone())
            .send()
            .await;

        match res {
            Ok(resp) if resp.status().is_server_error() && attempt < opts.retries => {
                attempt += 1;
                tokio::time::sleep(backoff_duration(attempt)).await;
            }
            Ok(resp) => {
                let status = resp.status();
                let body = resp
                    .text()
                    .await
                    .context("failed to read upload response")?;
                if !status.is_success() {
                    bail!(
                        "upload failed with HTTP {}: {}",
                        status.as_u16(),
                        body.trim()
                    );
                }
                return Ok(UploadReport {
                    url: opts.url.clone(),
                    profile: opts.profile.clone(),
                    status: status.as_u16(),
                    cookie_count: session.cookies.len(),
                    body,
                });
            }
            Err(err) if attempt < opts.retries => {
                let _ = err;
                attempt += 1;
                tokio::time::sleep(backoff_duration(attempt)).await;
            }
            Err(err) => {
                return Err(err).context("HTTP session upload failed");
            }
        }
    }
}

pub async fn receive_session_http(opts: ReceiveOptions) -> Result<()> {
    if opts.token.is_none() && !opts.allow_no_auth {
        bail!(
            "refusing to start HTTP receiver without authentication; pass --token <SECRET> \
             (or --no-auth if running on a strictly trusted network)"
        );
    }
    if opts.token.is_none() && !opts.listen.ip().is_loopback() && !opts.quiet {
        eprintln!(
            "Warning: listening on non-loopback address {} with --no-auth enabled",
            opts.listen
        );
    }

    let listener = TcpListener::bind(opts.listen)
        .await
        .with_context(|| format!("failed to bind HTTP receiver on {}", opts.listen))?;

    serve_listener(listener, opts).await
}

pub async fn serve_listener(listener: TcpListener, opts: ReceiveOptions) -> Result<()> {
    let actual_addr = listener.local_addr()?;
    if !opts.quiet {
        eprintln!(
            "Listening on http://{}/session for profile '{}' (POST/PUT session JSON)...",
            actual_addr, opts.profile
        );
    }

    loop {
        let (mut socket, peer) = listener.accept().await?;
        let outcome = handle_upload_connection(&mut socket, &opts).await;
        match outcome {
            Ok(Some((target_profile, cookie_count))) => {
                if !opts.quiet {
                    eprintln!(
                        "Received {cookie_count} cookies for profile '{target_profile}' from {peer}"
                    );
                }
                if opts.once {
                    return Ok(());
                }
            }
            Ok(None) => {}
            Err(err) => {
                if !opts.quiet {
                    eprintln!("Rejected upload from {peer}: {err}");
                }
            }
        }
    }
}

async fn handle_upload_connection(
    socket: &mut TcpStream,
    opts: &ReceiveOptions,
) -> Result<Option<(String, usize)>> {
    let req = match read_http_request(socket).await {
        Ok(r) => r,
        Err(ReadError::TooLarge) => {
            write_json_response(
                socket,
                "413 Payload Too Large",
                r#"{"error":"payload too large"}"#,
            )
            .await;
            bail!("payload exceeded {MAX_UPLOAD_BODY_BYTES} bytes");
        }
        Err(ReadError::BadRequest(msg)) => {
            write_json_response(socket, "400 Bad Request", r#"{"error":"bad request"}"#).await;
            bail!("{msg}");
        }
    };

    if req.method != "POST" && req.method != "PUT" {
        write_json_response(
            socket,
            "405 Method Not Allowed",
            r#"{"error":"use POST or PUT"}"#,
        )
        .await;
        return Ok(None);
    }

    if let Some(expected_token) = &opts.token {
        let provided = req
            .header("authorization")
            .and_then(|v| {
                v.strip_prefix("Bearer ")
                    .or_else(|| v.strip_prefix("bearer "))
            })
            .unwrap_or("");
        if !constant_time_eq(expected_token.as_bytes(), provided.as_bytes()) {
            write_json_response(socket, "401 Unauthorized", r#"{"error":"unauthorized"}"#).await;
            bail!("invalid bearer token");
        }
    }

    let body_str = match std::str::from_utf8(&req.body) {
        Ok(s) => s,
        Err(_) => {
            write_json_response(
                socket,
                "400 Bad Request",
                r#"{"error":"body must be UTF-8"}"#,
            )
            .await;
            bail!("non-UTF-8 body");
        }
    };

    let session = match validate_session_json(body_str) {
        Ok(s) => s,
        Err(err) => {
            let msg = serde_json::json!({ "error": err.to_string() }).to_string();
            write_json_response(socket, "400 Bad Request", &msg).await;
            return Err(err);
        }
    };

    let target_profile = if opts.allow_profile_header {
        if let Some(hdr) = req.header("x-meituan-profile") {
            match validate_profile_name(hdr) {
                Ok(valid) => valid.to_string(),
                Err(err) => {
                    let msg = serde_json::json!({ "error": err.to_string() }).to_string();
                    write_json_response(socket, "400 Bad Request", &msg).await;
                    return Err(err);
                }
            }
        } else {
            opts.profile.clone()
        }
    } else {
        opts.profile.clone()
    };

    let dest = resolve_session_path(opts.session_override.as_deref(), Some(&target_profile))?;
    save_session(&dest, &session)?;

    let ok_body = serde_json::json!({
        "ok": true,
        "profile": target_profile,
        "session_file": dest.display().to_string(),
        "cookie_count": session.cookies.len(),
    })
    .to_string();
    write_json_response(socket, "200 OK", &ok_body).await;

    Ok(Some((target_profile, session.cookies.len())))
}

struct ParsedRequest {
    method: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl ParsedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

enum ReadError {
    TooLarge,
    BadRequest(String),
}

async fn read_http_request(
    socket: &mut TcpStream,
) -> std::result::Result<ParsedRequest, ReadError> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    loop {
        let n = tokio::time::timeout(Duration::from_secs(10), socket.read(&mut chunk))
            .await
            .map_err(|_| ReadError::BadRequest("read timeout".into()))?
            .map_err(|e| ReadError::BadRequest(e.to_string()))?;

        if n == 0 {
            break;
        }
        if buf.len() + n > MAX_UPLOAD_BODY_BYTES + 16384 {
            return Err(ReadError::TooLarge);
        }
        buf.extend_from_slice(&chunk[..n]);

        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos);
            let head_str = String::from_utf8_lossy(&buf[..pos]);
            for line in head_str.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| ReadError::BadRequest("invalid content-length".into()))?;
                    if content_len > MAX_UPLOAD_BODY_BYTES {
                        return Err(ReadError::TooLarge);
                    }
                }
            }
        }

        if let Some(end) = header_end
            && buf.len() >= end + 4 + content_len
        {
            break;
        }
    }

    let end = header_end.ok_or_else(|| ReadError::BadRequest("missing HTTP headers".into()))?;
    let head_str = String::from_utf8_lossy(&buf[..end]);
    let mut lines = head_str.lines();
    let request_line = lines
        .next()
        .ok_or_else(|| ReadError::BadRequest("empty request line".into()))?;
    let method = request_line
        .split_whitespace()
        .next()
        .ok_or_else(|| ReadError::BadRequest("missing HTTP method".into()))?
        .to_ascii_uppercase();

    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }

    let body_start = end + 4;
    let body_end = (body_start + content_len).min(buf.len());
    let body = buf[body_start..body_end].to_vec();

    Ok(ParsedRequest {
        method,
        headers,
        body,
    })
}

async fn write_json_response(socket: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
