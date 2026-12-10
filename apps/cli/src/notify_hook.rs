use std::collections::BTreeMap;

use anyhow::Result;
use meituan_client::{
    NotifyChannel, NotifyEventKind, NotifyMessage, NotifyTarget, send_notification,
};
use meituan_storage::{TemplateContext, now_iso_utc};
use serde::Deserialize;

use crate::cli::{Cli, Commands, NotifyChannelArg, NotifyOnArg};

fn default_notify_events() -> Vec<NotifyEventKind> {
    vec![NotifyEventKind::Failure, NotifyEventKind::SessionExpired]
}

fn default_channel() -> NotifyChannel {
    NotifyChannel::Auto
}

#[derive(Debug, Clone, Deserialize)]
pub struct ManifestNotifyConfig {
    #[serde(default = "default_channel")]
    pub channel: NotifyChannel,
    pub webhook_url: String,
    #[serde(default)]
    pub secret: Option<String>,
    #[serde(default)]
    pub headers: Vec<String>,
    #[serde(default)]
    pub mentioned_mobiles: Vec<String>,
    #[serde(default = "default_notify_events")]
    pub events: Vec<NotifyEventKind>,
    #[serde(default)]
    pub title_prefix: Option<String>,
}

pub type ResolvedNotifyRule = (NotifyTarget, Vec<NotifyEventKind>);

pub fn events_for_cli_mode(mode: NotifyOnArg) -> Vec<NotifyEventKind> {
    match mode {
        NotifyOnArg::Failure => vec![NotifyEventKind::Failure, NotifyEventKind::SessionExpired],
        NotifyOnArg::Session => vec![
            NotifyEventKind::SessionExpired,
            NotifyEventKind::SessionExpiring,
        ],
        NotifyOnArg::Success => vec![NotifyEventKind::Success],
        NotifyOnArg::All => vec![
            NotifyEventKind::Failure,
            NotifyEventKind::SessionExpired,
            NotifyEventKind::SessionExpiring,
            NotifyEventKind::Success,
        ],
    }
}

pub fn build_cli_notify_rules(cli: &Cli, profile: &str) -> Result<Vec<ResolvedNotifyRule>> {
    if cli.notify_webhooks.is_empty() {
        return Ok(Vec::new());
    }
    let ctx = TemplateContext::new(profile);
    let events = events_for_cli_mode(cli.notify_on);
    let channel: NotifyChannel = cli.notify_channel.into();
    let secret = cli
        .notify_secret
        .as_deref()
        .map(|s| ctx.render(s))
        .transpose()?;

    let mut rules = Vec::with_capacity(cli.notify_webhooks.len());
    for raw_url in &cli.notify_webhooks {
        let trimmed = raw_url.trim();
        if trimmed.is_empty() {
            continue;
        }
        let webhook_url = ctx.render(trimmed)?;
        rules.push((
            NotifyTarget {
                channel,
                webhook_url,
                secret: secret.clone(),
                headers: Vec::new(),
                mentioned_mobiles: cli.notify_at.clone(),
                title_prefix: None,
            },
            events.clone(),
        ));
    }
    Ok(rules)
}

pub fn build_manifest_notify_rules(
    configs: &[ManifestNotifyConfig],
    ctx: &TemplateContext,
) -> Result<Vec<ResolvedNotifyRule>> {
    let mut out = Vec::with_capacity(configs.len());
    for cfg in configs {
        let webhook_url = ctx.render(cfg.webhook_url.trim())?;
        let secret = cfg.secret.as_deref().map(|s| ctx.render(s)).transpose()?;
        let headers = cfg
            .headers
            .iter()
            .map(|h| ctx.render(h))
            .collect::<Result<Vec<_>>>()?;
        let title_prefix = cfg
            .title_prefix
            .as_deref()
            .map(|t| ctx.render(t))
            .transpose()?;
        let events = if cfg.events.is_empty() {
            default_notify_events()
        } else {
            cfg.events.clone()
        };
        out.push((
            NotifyTarget {
                channel: cfg.channel,
                webhook_url,
                secret,
                headers,
                mentioned_mobiles: cfg.mentioned_mobiles.clone(),
                title_prefix,
            },
            events,
        ));
    }
    Ok(out)
}

pub fn event_for_exit_code(code: u8) -> Option<(NotifyEventKind, &'static str)> {
    match code {
        0 => Some((NotifyEventKind::Success, "执行完成")),
        2 => Some((
            NotifyEventKind::SessionExpired,
            "美团会话已失效、未通过校验或触发登录重定向，请重新登录",
        )),
        3 => Some((
            NotifyEventKind::SessionExpiring,
            "美团会话即将过期（低于预警阈值），请尽快续期",
        )),
        _ => Some((NotifyEventKind::Failure, "命令返回非零退出码")),
    }
}

pub async fn dispatch_notifications(
    rules: &[ResolvedNotifyRule],
    event: NotifyEventKind,
    profile: &str,
    command: &str,
    exit_code: i32,
    summary: &str,
    details: BTreeMap<String, String>,
) {
    let clean_summary = redact_sensitive_tokens(summary);
    let ts = now_iso_utc();
    for (target, subscribed) in rules {
        if !subscribed.contains(&event) {
            continue;
        }
        let prefix = target.title_prefix.as_deref().unwrap_or("[agent-meituan]");
        let title = match event {
            NotifyEventKind::Failure => format!("{prefix} 执行失败告警"),
            NotifyEventKind::SessionExpired => format!("{prefix} 登录态失效告警"),
            NotifyEventKind::SessionExpiring => format!("{prefix} 登录态即将过期预警"),
            NotifyEventKind::Success => format!("{prefix} 执行成功通知"),
        };
        let msg = NotifyMessage {
            event,
            profile: profile.to_string(),
            command: command.to_string(),
            exit_code,
            title,
            summary: clean_summary.clone(),
            details: details.clone(),
            timestamp: ts.clone(),
        };
        if let Err(err) = send_notification(target, &msg).await {
            eprintln!("Warning: notification delivery failed: {err:#}");
        }
    }
}

pub fn command_label(cmd: &Commands) -> &'static str {
    match cmd {
        Commands::Login(_) => "login",
        Commands::Auth(_) => "auth",
        Commands::Request(_) => "request",
        Commands::Sync(_) => "sync",
        Commands::Jobs(_) => "jobs",
        Commands::Db(_) => "db",
        Commands::Analyze(_) => "analyze",
        Commands::Schema(_) => "schema",
        Commands::Browser => "browser",
        Commands::Serve(_) => "serve",
        Commands::Mcp(_) => "mcp",
        Commands::Selftest(_) => "selftest",
        Commands::Rules(_) => "rules",
            Commands::Skill(_) => "skill",
            Commands::Doctor(_) => "doctor",
            Commands::Cache(_) => "cache",
            Commands::Update(_) => "update",
    }
}

fn redact_sensitive_tokens(raw: &str) -> String {
    let mut out = raw.to_string();
    for marker in ["mtgsig=", "token=", "access_token=", "key="] {
        if let Some(idx) = out.find(marker) {
            let start = idx + marker.len();
            let end = out[start..]
                .find(['&', ' ', '\n', '\r', '"', '\''])
                .map(|rel| start + rel)
                .unwrap_or(out.len());
            out.replace_range(start..end, "[REDACTED]");
        }
    }
    out
}

impl From<NotifyChannelArg> for NotifyChannel {
    fn from(v: NotifyChannelArg) -> Self {
        match v {
            NotifyChannelArg::Auto => NotifyChannel::Auto,
            NotifyChannelArg::Wecom => NotifyChannel::Wecom,
            NotifyChannelArg::Dingtalk => NotifyChannel::Dingtalk,
            NotifyChannelArg::Feishu => NotifyChannel::Feishu,
            NotifyChannelArg::Webhook => NotifyChannel::Webhook,
        }
    }
}


