use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use meituan_session::validate_http_url;
use reqwest::header::{CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use url::Url;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotifyChannel {
    Auto,
    Wecom,
    Dingtalk,
    Feishu,
    Webhook,
}

impl NotifyChannel {
    pub fn resolve(self, webhook_url: &str) -> Self {
        if self != Self::Auto {
            return self;
        }
        let lower = webhook_url.to_ascii_lowercase();
        if lower.contains("qyapi.weixin.qq.com") {
            Self::Wecom
        } else if lower.contains("oapi.dingtalk.com") {
            Self::Dingtalk
        } else if lower.contains("open.feishu.cn") || lower.contains("open.larksuite.com") {
            Self::Feishu
        } else {
            Self::Webhook
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyEventKind {
    Failure,
    SessionExpired,
    SessionExpiring,
    Success,
}

impl NotifyEventKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Failure => "FAILURE",
            Self::SessionExpired => "SESSION_EXPIRED",
            Self::SessionExpiring => "SESSION_EXPIRING",
            Self::Success => "SUCCESS",
        }
    }

    pub fn severity(self) -> &'static str {
        match self {
            Self::Failure | Self::SessionExpired => "error",
            Self::SessionExpiring => "warning",
            Self::Success => "info",
        }
    }
}

#[derive(Debug, Clone)]
pub struct NotifyTarget {
    pub channel: NotifyChannel,
    pub webhook_url: String,
    pub secret: Option<String>,
    pub headers: Vec<String>,
    pub mentioned_mobiles: Vec<String>,
    pub title_prefix: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NotifyMessage {
    pub event: NotifyEventKind,
    pub profile: String,
    pub command: String,
    pub exit_code: i32,
    pub title: String,
    pub summary: String,
    pub details: BTreeMap<String, String>,
    pub timestamp: String,
}

impl NotifyMessage {
    pub fn format_markdown(&self) -> String {
        let mut lines = vec![
            format!("**{} [{}]**", self.title, self.event.label()),
            format!("- 账号: `{}`", self.profile),
            format!("- 命令: `{}` (exit={})", self.command, self.exit_code),
            format!("- 时间: `{}`", self.timestamp),
            format!("- 说明: {}", self.summary),
        ];
        for (k, v) in &self.details {
            lines.push(format!("- {k}: `{v}`"));
        }
        lines.join("\n")
    }

    pub fn format_plain_text(&self) -> String {
        let mut lines = vec![
            format!("{} [{}]", self.title, self.event.label()),
            format!("账号: {}", self.profile),
            format!("命令: {} (exit={})", self.command, self.exit_code),
            format!("时间: {}", self.timestamp),
            format!("说明: {}", self.summary),
        ];
        for (k, v) in &self.details {
            lines.push(format!("{k}: {v}"));
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct NotifySendReport {
    pub channel: NotifyChannel,
    pub status: u16,
}

pub async fn send_notification(
    target: &NotifyTarget,
    msg: &NotifyMessage,
) -> Result<NotifySendReport> {
    let mut url = validate_http_url(&target.webhook_url)?;
    let resolved_channel = target.channel.resolve(url.as_str());
    let now_ms = current_epoch_millis();

    let payload = match resolved_channel {
        NotifyChannel::Wecom => {
            if target.mentioned_mobiles.is_empty() {
                json!({
                    "msgtype": "markdown",
                    "markdown": {
                        "content": msg.format_markdown()
                    }
                })
            } else {
                json!({
                    "msgtype": "text",
                    "text": {
                        "content": msg.format_plain_text(),
                        "mentioned_mobile_list": target.mentioned_mobiles,
                    }
                })
            }
        }
        NotifyChannel::Dingtalk => {
            if let Some(secret) = target.secret.as_deref().filter(|s| !s.is_empty()) {
                append_dingtalk_signature(&mut url, secret, now_ms);
            }
            let title = format!("{} [{}]", msg.title, msg.event.label());
            let mut text = msg.format_markdown();
            if !target.mentioned_mobiles.is_empty() {
                let at_line: String = target
                    .mentioned_mobiles
                    .iter()
                    .filter(|m| *m != "@all")
                    .map(|m| format!("@{m}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                if !at_line.is_empty() {
                    text.push_str(&format!("\n{at_line}"));
                }
            }
            let is_at_all = target.mentioned_mobiles.iter().any(|m| m == "@all");
            json!({
                "msgtype": "markdown",
                "markdown": {
                    "title": title,
                    "text": text,
                },
                "at": {
                    "atMobiles": target.mentioned_mobiles.iter().filter(|m| *m != "@all").collect::<Vec<_>>(),
                    "isAtAll": is_at_all,
                }
            })
        }
        NotifyChannel::Feishu => {
            let mut body = json!({
                "msg_type": "text",
                "content": {
                    "text": msg.format_plain_text()
                }
            });
            if let Some(secret) = target.secret.as_deref().filter(|s| !s.is_empty()) {
                let ts_secs = (now_ms / 1000).to_string();
                let sign = compute_feishu_signature(secret, &ts_secs);
                body["timestamp"] = Value::String(ts_secs);
                body["sign"] = Value::String(sign);
            }
            body
        }
        NotifyChannel::Webhook | NotifyChannel::Auto => {
            json!({
                "source": "agent-meituan",
                "event": msg.event,
                "severity": msg.event.severity(),
                "profile": msg.profile,
                "command": msg.command,
                "exit_code": msg.exit_code,
                "title": msg.title,
                "summary": msg.summary,
                "details": msg.details,
                "timestamp": msg.timestamp,
            })
        }
    };

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .context("failed to build notification HTTP client")?;

    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    for raw in &target.headers {
        let (name, value) = raw.split_once(':').with_context(|| {
            format!("invalid notification header '{raw}', expected 'Name: Value'")
        })?;
        let h_name = HeaderName::from_bytes(name.trim().as_bytes())
            .with_context(|| format!("invalid notification header name '{}'", name.trim()))?;
        let h_val = HeaderValue::from_str(value.trim())
            .with_context(|| format!("invalid notification header value for '{}'", name.trim()))?;
        headers.insert(h_name, h_val);
    }

    let resp = client
        .post(url)
        .headers(headers)
        .json(&payload)
        .send()
        .await
        .context("failed to send webhook notification")?;

    let status = resp.status().as_u16();
    let resp_body = resp.text().await.unwrap_or_default();
    if status >= 400 {
        bail!(
            "notification webhook returned HTTP {status}: {}",
            resp_body.trim()
        );
    }

    if let Ok(val) = serde_json::from_str::<Value>(&resp_body) {
        if let Some(errcode) = val.get("errcode").and_then(Value::as_i64)
            && errcode != 0
        {
            let errmsg = val
                .get("errmsg")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            bail!("notification API returned errcode={errcode}: {errmsg}");
        }
        if let Some(code) = val
            .get("code")
            .or_else(|| val.get("StatusCode"))
            .and_then(Value::as_i64)
            && code != 0
        {
            let msg_text = val
                .get("msg")
                .or_else(|| val.get("StatusMessage"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            bail!("notification API returned code={code}: {msg_text}");
        }
    }

    Ok(NotifySendReport {
        channel: resolved_channel,
        status,
    })
}

fn current_epoch_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn append_dingtalk_signature(url: &mut Url, secret: &str, timestamp_ms: u64) {
    let ts_str = timestamp_ms.to_string();
    let sign = compute_dingtalk_signature(secret, &ts_str);
    url.query_pairs_mut()
        .append_pair("timestamp", &ts_str)
        .append_pair("sign", &sign);
}

pub fn compute_dingtalk_signature(secret: &str, timestamp_ms: &str) -> String {
    let to_sign = format!("{timestamp_ms}\n{secret}");
    let mac = hmac_sha256(secret.as_bytes(), to_sign.as_bytes());
    base64_encode(&mac)
}

pub fn compute_feishu_signature(secret: &str, timestamp_secs: &str) -> String {
    let key = format!("{timestamp_secs}\n{secret}");
    let mac = hmac_sha256(key.as_bytes(), b"");
    base64_encode(&mac)
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK_SIZE: usize = 64;
    let mut padded_key = [0u8; BLOCK_SIZE];
    if key.len() > BLOCK_SIZE {
        let hashed = sha256(key);
        padded_key[..32].copy_from_slice(&hashed);
    } else {
        padded_key[..key.len()].copy_from_slice(key);
    }

    let mut ipad = [0x36u8; BLOCK_SIZE];
    let mut opad = [0x5cu8; BLOCK_SIZE];
    for i in 0..BLOCK_SIZE {
        ipad[i] ^= padded_key[i];
        opad[i] ^= padded_key[i];
    }

    let mut inner = Vec::with_capacity(BLOCK_SIZE + data.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(data);
    let inner_hash = sha256(&inner);

    let mut outer = Vec::with_capacity(BLOCK_SIZE + 32);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha256(&outer)
}

fn sha256(data: &[u8]) -> [u8; 32] {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() + 8) % 64 != 0 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for (i, word) in chunk.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn base64_encode(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 0x3f) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc4231_and_signs_dingtalk_feishu() {
        // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        let mac = hmac_sha256(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            hex,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );

        let dd_sig = compute_dingtalk_signature("SECtest", "1700000000000");
        assert!(!dd_sig.is_empty());
        let fs_sig = compute_feishu_signature("FSsecret", "1700000000");
        assert!(!fs_sig.is_empty());
    }

    #[test]
    fn auto_detects_channels_from_webhook_url() {
        assert_eq!(
            NotifyChannel::Auto.resolve("https://qyapi.weixin.qq.com/cgi-bin/webhook/send?key=x"),
            NotifyChannel::Wecom
        );
        assert_eq!(
            NotifyChannel::Auto.resolve("https://oapi.dingtalk.com/robot/send?access_token=x"),
            NotifyChannel::Dingtalk
        );
        assert_eq!(
            NotifyChannel::Auto.resolve("https://open.feishu.cn/open-apis/bot/v2/hook/x"),
            NotifyChannel::Feishu
        );
        assert_eq!(
            NotifyChannel::Auto.resolve("https://example.com/alerts"),
            NotifyChannel::Webhook
        );
    }

    #[tokio::test]
    async fn sends_wecom_and_signed_dingtalk_notifications_over_http() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();

        let server = thread::spawn(move || {
            let mut captured = Vec::new();
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = Vec::new();
                let mut tmp = [0u8; 2048];
                loop {
                    let n = stream.read(&mut tmp).unwrap();
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&tmp[..n]);
                    if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        let hdrs = String::from_utf8_lossy(&buf[..end]);
                        let len = hdrs
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length")
                                    .then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        if buf.len() >= end + 4 + len {
                            break;
                        }
                    }
                }
                let ok_body = r#"{"errcode":0,"errmsg":"ok"}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    ok_body.len(),
                    ok_body
                );
                stream.write_all(resp.as_bytes()).unwrap();
                captured.push(String::from_utf8_lossy(&buf).into_owned());
            }
            captured
        });

        let msg = NotifyMessage {
            event: NotifyEventKind::Failure,
            profile: "shop-a".into(),
            command: "sync".into(),
            exit_code: 1,
            title: "[agent-meituan] 执行失败告警".into(),
            summary: "upstream returned HTTP 500".into(),
            details: BTreeMap::from([("dataset".into(), "store".into())]),
            timestamp: "2026-12-08T00:00:00Z".into(),
        };

        let wecom = NotifyTarget {
            channel: NotifyChannel::Wecom,
            webhook_url: format!("http://{addr}/wecom"),
            secret: None,
            headers: vec![],
            mentioned_mobiles: vec!["@all".into()],
            title_prefix: None,
        };
        let rep1 = send_notification(&wecom, &msg).await.unwrap();
        assert_eq!(rep1.channel, NotifyChannel::Wecom);
        assert_eq!(rep1.status, 200);

        let dd = NotifyTarget {
            channel: NotifyChannel::Dingtalk,
            webhook_url: format!("http://{addr}/ding?access_token=abc"),
            secret: Some("SECsecret123".into()),
            headers: vec![],
            mentioned_mobiles: vec![],
            title_prefix: None,
        };
        let rep2 = send_notification(&dd, &msg).await.unwrap();
        assert_eq!(rep2.channel, NotifyChannel::Dingtalk);

        let captured = server.join().unwrap();
        assert!(captured[0].contains("mentioned_mobile_list"));
        assert!(captured[0].contains("@all"));
        assert!(captured[1].contains("timestamp="));
        assert!(captured[1].contains("sign="));
        assert!(captured[1].contains("\"msgtype\":\"markdown\""));
    }
}
