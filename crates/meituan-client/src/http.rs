use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use meituan_session::{
    LocalSessionValidity, SessionData, default_data_dir, now_epoch_secs, validate_http_url,
};
use meituan_signature::{SignRequest, is_available, sign};
use reqwest::header::{COOKIE, HeaderMap, HeaderName, HeaderValue, USER_AGENT};
use reqwest::redirect::Policy;
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone)]
pub struct RequestOptions {
    pub url: String,
    pub method: reqwest::Method,
    pub headers: Vec<String>,
    pub mtgsig: Option<String>,
    pub h5guard_script: Option<H5guardSource>,
    pub signer_url: Option<String>,
    pub mtgsig_placement: MtgsigPlacement,
    pub data: Option<String>,
    pub data_file: Option<PathBuf>,
    pub no_redirect: bool,
    pub retries: u32,
    pub allow_expired: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum MtgsigPlacement {
    Header,
    Query,
}

#[derive(Debug, Clone)]
pub enum H5guardSource {
    Auto,
    File(PathBuf),
}

const H5GUARD_DOWNLOAD_URL: &str = "https://msp.meituan.net/h5guard/H5guard.js";
const MAX_H5GUARD_BYTES: usize = 2 * 1024 * 1024;
/// How long a host+path stays paused after an upstream 403.
const SIGN_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Debug, Serialize)]
pub struct VerifyReport {
    pub url: String,
    pub status: u16,
    pub final_url: String,
    pub authenticated: bool,
}

#[derive(Debug, Serialize)]
pub struct SessionCheckReport {
    pub valid: bool,
    pub local: LocalSessionValidity,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub online: Option<VerifyReport>,
}

#[derive(Debug, Serialize)]
pub struct HttpBytesReport {
    pub url: String,
    pub status: u16,
    pub final_url: String,
    pub session_expired: bool,
    pub headers: BTreeMap<String, String>,
    #[serde(skip_serializing)]
    pub body: Vec<u8>,
}

impl HttpBytesReport {
    pub fn suggested_filename(&self) -> Option<String> {
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case("content-disposition")
                && let Some(name) = parse_content_disposition_filename(v)
            {
                return Some(name);
            }
        }
        if let Ok(parsed) = Url::parse(&self.final_url)
            && let Some(seg) = parsed.path_segments().and_then(|mut s| s.next_back())
            && !seg.is_empty()
            && seg.contains('.')
        {
            return sanitize_filename(seg);
        }
        None
    }
}

#[derive(Debug, Serialize)]
pub struct HttpResponseReport {
    pub url: String,
    pub status: u16,
    pub final_url: String,
    pub session_expired: bool,
    pub headers: BTreeMap<String, String>,
    pub body: String,
}

pub fn is_login_redirect_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("login.html") || lower.contains("epassport.meituan.com")
}

pub async fn check_session(
    session: &SessionData,
    verify_url: Option<&str>,
) -> Result<SessionCheckReport> {
    let local = session.check_local_validity(now_epoch_secs());
    let online = match verify_url {
        Some(url) if local.valid => Some(verify_session_online(session, url).await?),
        _ => None,
    };
    let valid = local.valid && online.as_ref().is_none_or(|r| r.authenticated);
    Ok(SessionCheckReport {
        valid,
        local,
        online,
    })
}

pub async fn verify_session_online(
    session: &SessionData,
    verify_url: &str,
) -> Result<VerifyReport> {
    let parsed = validate_http_url(verify_url)?;
    let client = build_http_client(false)?;
    let mut headers = HeaderMap::new();
    attach_session_headers(session, &parsed, &mut headers)?;

    let resp = client
        .get(parsed)
        .headers(headers)
        .send()
        .await
        .context("failed to send online session verification request")?;

    let status = resp.status().as_u16();
    let final_url = resp.url().to_string();
    let authenticated = resp.status().is_success() && !is_login_redirect_url(&final_url);

    Ok(VerifyReport {
        url: verify_url.to_string(),
        status,
        final_url,
        authenticated,
    })
}

pub async fn execute_authenticated_request(
    session: &SessionData,
    opts: &RequestOptions,
) -> Result<HttpResponseReport> {
    let bytes_report = execute_authenticated_bytes_request(session, opts, true).await?;
    Ok(HttpResponseReport {
        url: bytes_report.url,
        status: bytes_report.status,
        final_url: bytes_report.final_url,
        session_expired: bytes_report.session_expired,
        headers: bytes_report.headers,
        body: String::from_utf8_lossy(&bytes_report.body).into_owned(),
    })
}

pub async fn execute_authenticated_bytes_request(
    session: &SessionData,
    opts: &RequestOptions,
    require_matching_cookies: bool,
) -> Result<HttpBytesReport> {
    if !opts.allow_expired {
        let local = session.check_local_validity(now_epoch_secs());
        if !local.valid {
            bail!(
                "local session is invalid ({}); re-login or pass --allow-expired",
                local.reason
            );
        }
    }

    let mut parsed = validate_http_url(&opts.url)?;
    ensure_not_cooling_down(&parsed)?;
    let client = build_http_client(
        opts.no_redirect
            || opts.mtgsig.is_some()
            || opts.signer_url.is_some()
            || opts.h5guard_script.is_some(),
    )?;

    let mut headers = HeaderMap::new();
    attach_session_headers_with_mode(session, &parsed, &mut headers, require_matching_cookies)?;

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

    if [
        opts.mtgsig.is_some(),
        opts.signer_url.is_some(),
        opts.h5guard_script.is_some(),
    ]
    .into_iter()
    .filter(|enabled| *enabled)
    .count()
        > 1
    {
        bail!("choose one mtgsig source: supplied value, --signer-url, or --h5guard-js");
    }
    if let Some(signature) = &opts.mtgsig {
        if signature.trim().is_empty() {
            bail!("--mtgsig must not be empty");
        }
        match opts.mtgsig_placement {
            MtgsigPlacement::Header => {
                if headers.contains_key("mtgsig") {
                    bail!("--header already specifies 'mtgsig'; pass it in only one place");
                }
                let value = HeaderValue::from_str(signature)
                    .context("--mtgsig is not a valid HTTP header value")?;
                headers.insert("mtgsig", value);
            }
            MtgsigPlacement::Query => {
                if parsed.query_pairs().any(|(name, _)| name == "mtgsig") {
                    bail!("URL already contains an mtgsig query parameter");
                }
                parsed.query_pairs_mut().append_pair("mtgsig", signature);
            }
        }
    }

    let body_bytes =
        if let Some(body) = &opts.data {
            Some(body.as_bytes().to_vec())
        } else if let Some(path) = &opts.data_file {
            Some(fs::read(path).with_context(|| {
                format!("failed to read request body file '{}'", path.display())
            })?)
        } else {
            None
        };

    // 降级：本次构建没有本地加签模块时，忽略 --h5guard-js；
    // 若同时给了远程签名地址则自动走远程，否则给出可操作的提示。
    let mut local_h5guard_enabled = opts.h5guard_script.is_some();
    if local_h5guard_enabled && !is_available() {
        local_h5guard_enabled = false;
        if opts.signer_url.is_none() {
            bail!(
                "本地 mtgsig 加签模块未随本次构建提供（--h5guard-js 不可用）。\
                 请加 --signer-url 指向签名服务，或改用官方发布包。"
            );
        }
    }

    let h5guard_path = if local_h5guard_enabled {
        match opts.h5guard_script.as_ref() {
            Some(source) => Some(resolve_h5guard_script(source).await?),
            None => None,
        }
    } else {
        None
    };

    let mut attempt: u32 = 0;
    loop {
        let mut attempt_url = parsed.clone();
        let mut attempt_headers = headers.clone();
        let signature = if let Some(script) = &h5guard_path {
            Some(
                sign_with_script(
                    script,
                    &opts.method,
                    &parsed,
                    &headers,
                    body_bytes.as_deref(),
                )
                .await?,
            )
        } else if let Some(signer_url) = &opts.signer_url {
            Some(
                sign_with_service(
                    signer_url,
                    session,
                    &opts.method,
                    &parsed,
                    &headers,
                    body_bytes.as_deref(),
                )
                .await?,
            )
        } else {
            None
        };
        if let Some(signature) = signature {
            match opts.mtgsig_placement {
                MtgsigPlacement::Header => {
                    if attempt_headers.contains_key("mtgsig") {
                        bail!("--header already specifies 'mtgsig'; pass it in only one place");
                    }
                    attempt_headers.insert("mtgsig", HeaderValue::from_str(&signature)?);
                }
                MtgsigPlacement::Query => {
                    if attempt_url.query_pairs().any(|(name, _)| name == "mtgsig") {
                        bail!("URL already contains an mtgsig query parameter");
                    }
                    attempt_url
                        .query_pairs_mut()
                        .append_pair("mtgsig", &signature);
                }
            }
        }
        let mut builder = client
            .request(opts.method.clone(), attempt_url.clone())
            .headers(attempt_headers);
        if let Some(bytes) = &body_bytes {
            builder = builder.body(bytes.clone());
        }

        match builder.send().await {
            Ok(resp)
                if (resp.status().is_server_error() || resp.status().as_u16() == 429)
                    && attempt < opts.retries =>
            {
                attempt += 1;
                tokio::time::sleep(backoff_duration(attempt)).await;
            }
            Ok(resp)
                if resp.status().as_u16() == 403
                    && (h5guard_path.is_some() || opts.signer_url.is_some())
                    && attempt < opts.retries =>
            {
                // 403 with a signer configured usually means the signature was stale or
                // rejected; regenerate it once before giving up.
                attempt += 1;
                tokio::time::sleep(backoff_duration(attempt)).await;
            }
            Ok(resp) => {
                let status = resp.status().as_u16();
                if status == 403 {
                    mark_sign_cooldown(resp.url());
                }
                let safe_request_url = redact_mtgsig(&attempt_url);
                let final_url = redact_mtgsig(resp.url());
                let session_expired = status == 401 || is_login_redirect_url(&final_url);
                let resp_headers = collect_headers(resp.headers());
                let body = resp
                    .bytes()
                    .await
                    .context("failed to read response body")?
                    .to_vec();

                return Ok(HttpBytesReport {
                    url: safe_request_url,
                    status,
                    final_url,
                    session_expired,
                    headers: resp_headers,
                    body,
                });
            }
            Err(err) if attempt < opts.retries => {
                let _ = err;
                attempt += 1;
                tokio::time::sleep(backoff_duration(attempt)).await;
            }
            Err(err) => {
                return Err(err.without_url()).context("HTTP request failed");
            }
        }
    }
}

/// 403 responses mean the signature was rejected or the endpoint is being rate limited.
/// Remember the host+path for a while so a multi-store loop does not hammer it.
fn cooldown_key(url: &Url) -> String {
    format!("{}{}", url.host_str().unwrap_or_default(), url.path())
}

fn mark_sign_cooldown(url: &Url) {
    let map = sign_cooldowns();
    let mut guard = map.lock().expect("cooldown mutex poisoned");
    guard.insert(cooldown_key(url), std::time::Instant::now());
}

fn ensure_not_cooling_down(url: &Url) -> Result<()> {
    let map = sign_cooldowns();
    let guard = map.lock().expect("cooldown mutex poisoned");
    if let Some(started) = guard.get(&cooldown_key(url))
        && started.elapsed() < SIGN_COOLDOWN
    {
        let left = SIGN_COOLDOWN.saturating_sub(started.elapsed()).as_secs();
        drop(guard);
        anyhow::bail!(
            "上游对该接口返回 403（签名被拒/风控），{} 秒内不再重试：{}{}；可等待后重跑或换登录态",
            left,
            url.host_str().unwrap_or_default(),
            url.path()
        );
    }
    Ok(())
}

fn sign_cooldowns()
-> &'static std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>> {
    static MAP: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    > = std::sync::OnceLock::new();
    MAP.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

async fn sign_with_script(
    script: &std::path::Path,
    method: &reqwest::Method,
    url: &Url,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Result<String> {
    let body = body
        .map(std::str::from_utf8)
        .transpose()
        .context("H5guard signing requires a UTF-8 request body")?
        .unwrap_or_default()
        .to_string();
    let header_pairs = headers
        .iter()
        .map(|(name, value)| {
            Ok((
                name.as_str().to_string(),
                value
                    .to_str()
                    .context("request header is not UTF-8")?
                    .to_string(),
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    let cookie = headers
        .get(COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let user_agent = headers
        .get(USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let referer = headers
        .get("referer")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let script = script.to_path_buf();
    let method = method.as_str().to_string();
    let url = url.as_str().to_string();
    tokio::task::spawn_blocking(move || {
        let refs = header_pairs
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()))
            .collect::<Vec<_>>();
        sign(
            &script,
            &SignRequest {
                method: &method,
                url: &url,
                headers: &refs,
                body: &body,
                cookie: &cookie,
                user_agent: &user_agent,
                referer: &referer,
            },
        )
    })
    .await
    .context("H5guard signing task failed")?
}

async fn resolve_h5guard_script(source: &H5guardSource) -> Result<PathBuf> {
    match source {
        H5guardSource::File(path) => {
            if !path.is_file() {
                bail!("H5guard script is not a file: '{}'", path.display());
            }
            Ok(path.clone())
        }
        H5guardSource::Auto => {
            let path = default_data_dir()?.join("h5guard_raw.js");
            ensure_cached_h5guard(&path, H5GUARD_DOWNLOAD_URL).await
        }
    }
}

async fn ensure_cached_h5guard(path: &std::path::Path, source_url: &str) -> Result<PathBuf> {
    if path.is_file() {
        return Ok(path.to_path_buf());
    }
    if path.exists() {
        bail!("H5guard cache path is not a file: '{}'", path.display());
    }
    let source = validate_http_url(source_url)?;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(20))
        .redirect(Policy::none())
        .build()
        .context("failed to build H5guard downloader")?;
    let mut response = client
        .get(source)
        .send()
        .await
        .context("failed to download H5guard script")?;
    if !response.status().is_success() {
        bail!("H5guard download returned HTTP {}", response.status());
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .context("failed to read H5guard download")?
    {
        if bytes.len() + chunk.len() > MAX_H5GUARD_BYTES {
            bail!("H5guard download exceeds {} bytes", MAX_H5GUARD_BYTES);
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() || std::str::from_utf8(&bytes).is_err() {
        bail!("H5guard download is empty or not UTF-8 JavaScript");
    }
    let parent = path
        .parent()
        .context("H5guard cache path has no parent directory")?;
    fs::create_dir_all(parent).with_context(|| {
        format!(
            "failed to create H5guard cache directory '{}'",
            parent.display()
        )
    })?;
    let nonce = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let temporary = parent.join(format!(".h5guard_raw.{}.{nonce}.tmp", std::process::id()));
    fs::write(&temporary, &bytes).with_context(|| {
        format!(
            "failed to save H5guard download to '{}'",
            temporary.display()
        )
    })?;
    let validation_path = temporary.clone();
    let validation = tokio::task::spawn_blocking(move || {
        sign(
            &validation_path,
            &SignRequest {
                method: "GET",
                url: "https://ecom.meituan.com/api/test",
                headers: &[],
                body: "",
                cookie: "",
                user_agent: "Mozilla/5.0",
                referer: "https://ecom.meituan.com/",
            },
        )
    })
    .await
    .context("H5guard validation task failed")?;
    if let Err(error) = validation {
        let _ = fs::remove_file(&temporary);
        return Err(error).context("downloaded H5guard script failed validation");
    }
    if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(error)
            .with_context(|| format!("failed to install H5guard script at '{}'", path.display()));
    }
    Ok(path.to_path_buf())
}

#[derive(Deserialize)]
struct SignerResponse {
    code: u16,
    signature: Option<String>,
}

async fn sign_with_service(
    signer_url: &str,
    session: &SessionData,
    method: &reqwest::Method,
    url: &Url,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Result<String> {
    let mut endpoint = validate_http_url(signer_url).context("invalid --signer-url")?;
    if endpoint.path().is_empty() || endpoint.path() == "/" {
        endpoint.set_path("/sign");
    }
    let body = body
        .map(std::str::from_utf8)
        .transpose()
        .context("automatic mtgsig signing requires a UTF-8 request body")?;
    let mut signer_headers = BTreeMap::new();
    for (name, value) in headers {
        signer_headers.insert(
            name.as_str(),
            value.to_str().context("request header is not UTF-8")?,
        );
    }
    let payload = serde_json::json!({
        "method": method.as_str(),
        "url": url.as_str(),
        "headers": signer_headers,
        "body": body.unwrap_or(""),
        "sessionState": session,
    });
    let signer_client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .redirect(Policy::none())
        .build()
        .context("failed to build mtgsig signer client")?;
    let response = signer_client
        .post(endpoint)
        .json(&payload)
        .send()
        .await
        .context("mtgsig signer request failed")?;
    if !response.status().is_success() {
        bail!("mtgsig signer returned HTTP {}", response.status());
    }
    let result: SignerResponse = response
        .json()
        .await
        .context("invalid mtgsig signer response")?;
    if result.code != 200 {
        bail!("mtgsig signer returned code {}", result.code);
    }
    let signature = result
        .signature
        .filter(|value| !value.trim().is_empty())
        .context("mtgsig signer returned no signature")?;
    Ok(signature)
}

fn redact_mtgsig(url: &Url) -> String {
    let mut safe = url.clone();
    let pairs: Vec<(String, String)> = safe
        .query_pairs()
        .map(|(key, value)| {
            if key == "mtgsig" {
                (key.into_owned(), "[REDACTED]".to_string())
            } else {
                (key.into_owned(), value.into_owned())
            }
        })
        .collect();
    if !pairs.is_empty() {
        safe.query_pairs_mut().clear().extend_pairs(pairs);
    }
    safe.to_string()
}

pub(crate) fn backoff_duration(attempt: u32) -> Duration {
    let factor = 1u64 << attempt.saturating_sub(1).min(5);
    Duration::from_millis(200 * factor)
}

fn collect_headers(map: &HeaderMap) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (name, value) in map {
        let val = value.to_str().unwrap_or("<non-utf8>").to_string();
        out.entry(name.as_str().to_string())
            .and_modify(|existing: &mut String| {
                existing.push_str(", ");
                existing.push_str(&val);
            })
            .or_insert(val);
    }
    out
}

fn build_http_client(no_redirect: bool) -> Result<reqwest::Client> {
    let policy = if no_redirect {
        Policy::none()
    } else {
        Policy::limited(10)
    };
    reqwest::Client::builder()
        .redirect(policy)
        .timeout(Duration::from_secs(30))
        .build()
        .context("failed to build HTTP client")
}

fn attach_session_headers(session: &SessionData, url: &Url, headers: &mut HeaderMap) -> Result<()> {
    attach_session_headers_with_mode(session, url, headers, true)
}

fn attach_session_headers_with_mode(
    session: &SessionData,
    url: &Url,
    headers: &mut HeaderMap,
    require_matching_cookies: bool,
) -> Result<()> {
    if !session.user_agent.is_empty()
        && let Ok(ua) = HeaderValue::from_str(&session.user_agent)
    {
        headers.insert(USER_AGENT, ua);
    }

    let Some(cookie_header) = session.cookie_header_for_url(url, now_epoch_secs()) else {
        if require_matching_cookies {
            bail!(
                "no valid non-expired session cookies match host '{}'",
                url.host_str().unwrap_or_default()
            );
        }
        return Ok(());
    };
    let cookie_val = HeaderValue::from_str(&cookie_header)
        .context("session cookies contain invalid characters")?;
    headers.insert(COOKIE, cookie_val);
    Ok(())
}

fn parse_content_disposition_filename(header_val: &str) -> Option<String> {
    let mut plain_name: Option<String> = None;
    for part in header_val.split(';').map(str::trim) {
        let lower = part.to_ascii_lowercase();
        if let Some(rest) = lower
            .strip_prefix("filename*=")
            .and_then(|_| part.split_once('=').map(|(_, v)| v.trim()))
        {
            let encoded = rest
                .split_once("''")
                .map(|(_, v)| v)
                .unwrap_or(rest)
                .trim_matches('"');
            let decoded = percent_decode_utf8(encoded);
            if let Some(clean) = sanitize_filename(&decoded) {
                return Some(clean);
            }
        } else if lower.starts_with("filename=")
            && let Some((_, v)) = part.split_once('=')
        {
            let trimmed = v.trim().trim_matches('"').trim_matches('\'');
            if let Some(clean) = sanitize_filename(trimmed) {
                plain_name = Some(clean);
            }
        }
    }
    plain_name
}

fn percent_decode_utf8(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(b) = u8::from_str_radix(hex, 16)
        {
            out.push(b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn sanitize_filename(raw: &str) -> Option<String> {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw).trim();
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && *c != '<' && *c != '>' && *c != ':' && *c != '"')
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        return None;
    }
    Some(trimmed.to_string())
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use meituan_session::StoredCookie;

    use super::*;

    #[tokio::test]
    async fn downloads_valid_h5guard_once_and_uses_cache() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let source =
            r#"window.H5guard = { sign: async () => ({ headers: { mtgsig: 'downloaded' } }) };"#;
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut bytes = [0u8; 2048];
            let _ = stream.read(&mut bytes).unwrap();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{source}",
                source.len()
            );
            stream.write_all(response.as_bytes()).unwrap();
        });
        let folder = std::env::temp_dir().join(format!(
            "agent-meituan-h5guard-cache-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let target = folder.join("h5guard_raw.js");
        let url = format!("http://{address}/H5guard.js");
        assert_eq!(ensure_cached_h5guard(&target, &url).await.unwrap(), target);
        server.join().unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), source);
        assert_eq!(
            ensure_cached_h5guard(&target, "http://127.0.0.1:1/missing")
                .await
                .unwrap(),
            target
        );
        fs::remove_file(target).unwrap();
        fs::remove_dir(folder).unwrap();
    }

    async fn captured_request(
        mtgsig: Option<&str>,
        placement: MtgsigPlacement,
    ) -> (String, HttpResponseReport) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut bytes = Vec::new();
            let mut chunk = [0u8; 2048];
            loop {
                let count = stream.read(&mut chunk).unwrap();
                bytes.extend_from_slice(&chunk[..count]);
                if count == 0 || bytes.windows(4).any(|part| part == b"\r\n\r\n") {
                    break;
                }
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
            String::from_utf8(bytes).unwrap()
        });
        let session = SessionData::new(
            format!("http://{address}/"),
            format!("http://{address}/"),
            "test-agent".to_string(),
            vec![StoredCookie {
                name: "eplt".to_string(),
                value: "session".to_string(),
                domain: "127.0.0.1".to_string(),
                path: "/".to_string(),
                expires: None,
                http_only: true,
                secure: false,
                same_site: None,
            }],
        );
        let options = RequestOptions {
            url: format!("http://{address}/api?foo=1"),
            method: reqwest::Method::GET,
            headers: vec![],
            mtgsig: mtgsig.map(str::to_string),
            h5guard_script: None,
            signer_url: None,
            mtgsig_placement: placement,
            data: None,
            data_file: None,
            no_redirect: true,
            retries: 0,
            allow_expired: false,
        };
        let report = execute_authenticated_request(&session, &options)
            .await
            .unwrap();
        (server.join().unwrap(), report)
    }

    #[tokio::test]
    async fn mtgsig_is_sent_in_selected_location_and_optional() {
        let (plain, _) = captured_request(None, MtgsigPlacement::Header).await;
        assert!(!plain.to_ascii_lowercase().contains("mtgsig"));

        let (header, _) = captured_request(Some("sig-value"), MtgsigPlacement::Header).await;
        assert!(
            header
                .to_ascii_lowercase()
                .contains("\r\nmtgsig: sig-value\r\n")
        );
        assert!(header.starts_with("GET /api?foo=1 HTTP/1.1"));

        let (query, report) =
            captured_request(Some("{\"a9\":\"v1\"}"), MtgsigPlacement::Query).await;
        let target = query
            .lines()
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap();
        let url = Url::parse(&format!("http://localhost{target}")).unwrap();
        assert_eq!(
            url.query_pairs()
                .find(|(key, _)| key == "mtgsig")
                .unwrap()
                .1,
            "{\"a9\":\"v1\"}"
        );
        assert_eq!(
            url.query_pairs().find(|(key, _)| key == "foo").unwrap().1,
            "1"
        );
        assert!(!report.final_url.contains("v1"));
        assert!(report.final_url.contains("mtgsig=%5BREDACTED%5D"));
        assert!(report.url.contains("mtgsig=%5BREDACTED%5D"));
    }

    #[tokio::test]
    async fn rejects_duplicate_mtgsig_header_and_redacts_direct_query_param() {
        let mut opts = RequestOptions {
            url: "http://127.0.0.1:9/echo?mtgsig=secret-inline".into(),
            method: reqwest::Method::GET,
            headers: vec!["mtgsig: from-header".into()],
            mtgsig: Some("from-flag".into()),
            h5guard_script: None,
            signer_url: None,
            mtgsig_placement: MtgsigPlacement::Header,
            data: None,
            data_file: None,
            no_redirect: false,
            retries: 0,
            allow_expired: false,
        };
        let session = SessionData::new(
            "https://ecom.meituan.com/meishi/".into(),
            "https://ecom.meituan.com/meishi/".into(),
            "test-agent/1.0".into(),
            vec![StoredCookie {
                name: "eplt".into(),
                value: "ok".into(),
                domain: "127.0.0.1".into(),
                path: "/".into(),
                expires: None,
                http_only: true,
                secure: false,
                same_site: None,
            }],
        );
        let err = execute_authenticated_request(&session, &opts)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("already specifies"));

        opts.headers.clear();
        opts.mtgsig = None;
        let safe = redact_mtgsig(&Url::parse(&opts.url).unwrap());
        assert_eq!(safe, "http://127.0.0.1:9/echo?mtgsig=%5BREDACTED%5D");
    }

    #[tokio::test]
    async fn downloads_binary_bytes_and_parses_content_disposition() {
        let std_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = std_listener.local_addr().unwrap();
        let binary_payload: Vec<u8> = vec![0x50, 0x4b, 0x03, 0x04, 0xff, 0xfe, 0x00, 0x01];
        let payload_clone = binary_payload.clone();

        let server = thread::spawn(move || {
            let (mut stream, _) = std_listener.accept().unwrap();
            let mut req_buf = [0u8; 2048];
            let _ = stream.read(&mut req_buf).unwrap();
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"../../evil/report_2026.zip\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                payload_clone.len()
            );
            stream.write_all(header.as_bytes()).unwrap();
            stream.write_all(&payload_clone).unwrap();
        });

        let session = SessionData::new(
            "https://ecom.meituan.com/meishi/".into(),
            "https://ecom.meituan.com/meishi/".into(),
            "test-agent/1.0".into(),
            vec![],
        );
        let opts = RequestOptions {
            url: format!("http://{addr}/cdn/signed-download?token=abc"),
            method: reqwest::Method::GET,
            headers: vec![],
            mtgsig: None,
            h5guard_script: None,
            signer_url: None,
            mtgsig_placement: MtgsigPlacement::Header,
            data: None,
            data_file: None,
            no_redirect: false,
            retries: 0,
            allow_expired: true,
        };
        let bytes_rep = execute_authenticated_bytes_request(&session, &opts, false)
            .await
            .unwrap();
        server.join().unwrap();

        assert_eq!(bytes_rep.status, 200);
        assert_eq!(bytes_rep.body, binary_payload);
        assert_eq!(
            bytes_rep.suggested_filename().as_deref(),
            Some("report_2026.zip")
        );

        let utf8_disp = HttpBytesReport {
            url: "http://example.com/dl".into(),
            status: 200,
            final_url: "http://example.com/dl".into(),
            session_expired: false,
            headers: BTreeMap::from([(
                "content-disposition".into(),
                "attachment; filename*=UTF-8''%E8%AE%A2%E5%8D%95.xlsx".into(),
            )]),
            body: vec![],
        };
        assert_eq!(utf8_disp.suggested_filename().as_deref(), Some("订单.xlsx"));
    }
}
