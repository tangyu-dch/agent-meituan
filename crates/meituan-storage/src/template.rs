use std::collections::HashMap;
use std::env;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Duration, Local, NaiveDate, NaiveDateTime, TimeZone, Utc};
use serde_json::Value;

#[derive(Debug, Clone)]
pub struct TemplateContext {
    pub now_utc: DateTime<Utc>,
    pub today_local: NaiveDate,
    pub profile: String,
    pub vars: HashMap<String, String>,
    pub page: Option<u32>,
    pub page_size: Option<u32>,
    pub cursor: Option<String>,
}

impl TemplateContext {
    pub fn new(profile: impl Into<String>) -> Self {
        let now_utc = Utc::now();
        let today_local = Local::now().date_naive();
        Self {
            now_utc,
            today_local,
            profile: profile.into(),
            vars: HashMap::new(),
            page: None,
            page_size: None,
            cursor: None,
        }
    }

    pub fn set_var(&mut self, key: impl Into<String>, value: impl Into<String>) {
        self.vars.insert(key.into(), value.into());
    }

    pub fn parse_var_entries(&mut self, entries: &[String]) -> Result<()> {
        for raw in entries {
            let (k, v) = raw
                .split_once('=')
                .with_context(|| format!("invalid --var '{raw}', expected 'key=value'"))?;
            let key = k.trim();
            if key.is_empty() {
                bail!("--var key cannot be empty");
            }
            self.vars.insert(key.to_string(), v.to_string());
        }
        Ok(())
    }

    /// Renders `{{placeholder}}` tokens in `input`.
    /// Supports `{{name|fallback}}`, built-in time/context tokens, `{{env:VAR}}`, custom vars, and nested placeholders.
    pub fn render(&self, input: &str) -> Result<String> {
        self.render_inner(input, None, 0)
    }

    pub fn render_with_row_index(&self, input: &str, row_index: usize) -> Result<String> {
        self.render_inner(input, Some(row_index), 0)
    }

    fn render_inner(&self, input: &str, row_index: Option<usize>, depth: u8) -> Result<String> {
        if depth > 4 {
            bail!("template placeholder recursion limit exceeded in '{input}'");
        }
        let mut out = String::with_capacity(input.len());
        let mut rest = input;

        while let Some(start) = rest.find("{{") {
            out.push_str(&rest[..start]);
            let after_open = &rest[start + 2..];
            let Some(end) = find_matching_placeholder_end(after_open) else {
                bail!("unclosed template placeholder '{{{{' in '{input}'");
            };
            let expr = after_open[..end].trim();
            let resolved = self.resolve_expr(expr, row_index, depth)?;
            out.push_str(&resolved);
            rest = &after_open[end + 2..];
        }

        out.push_str(rest);
        Ok(out)
    }

    fn resolve_expr(&self, expr: &str, row_index: Option<usize>, depth: u8) -> Result<String> {
        let (name, fallback) = match expr.split_once('|') {
            Some((n, fb)) => (n.trim(), Some(fb)),
            None => (expr.trim(), None),
        };

        if let Some(val) = self.resolve_builtin_or_var(name, row_index)? {
            if val.contains("{{") {
                return self.render_inner(&val, row_index, depth + 1);
            }
            return Ok(val);
        }
        if let Some(fb) = fallback {
            if fb.contains("{{") {
                return self.render_inner(fb, row_index, depth + 1);
            }
            return Ok(fb.to_string());
        }
        bail!(
            "unresolved placeholder '{{{{{name}}}}}' (pass --var {name}=<value> or define it in manifest 'vars')"
        )
    }

    fn resolve_builtin_or_var(
        &self,
        name: &str,
        row_index: Option<usize>,
    ) -> Result<Option<String>> {
        if let Some(v) = self.vars.get(name) {
            return Ok(Some(v.clone()));
        }

        if let Some(days_raw) = name.strip_prefix("days_ago:") {
            let days: i64 = days_raw
                .trim()
                .parse()
                .with_context(|| format!("invalid days_ago offset in '{{{{{name}}}}}'"))?;
            let date = self.today_local - Duration::days(days);
            return Ok(Some(date.format("%Y-%m-%d").to_string()));
        }

        if let Some(days_raw) = name.strip_prefix("days_ago_compact:") {
            let days: i64 = days_raw
                .trim()
                .parse()
                .with_context(|| format!("invalid days_ago_compact offset in '{{{{{name}}}}}'"))?;
            let date = self.today_local - Duration::days(days);
            return Ok(Some(date.format("%Y%m%d").to_string()));
        }

        if let Some(days_raw) = name.strip_prefix("days_ago_ts:") {
            let days: i64 = days_raw
                .trim()
                .parse()
                .with_context(|| format!("invalid days_ago_ts offset in '{{{{{name}}}}}'"))?;
            let (start_ts, _, _, _) = day_bounds_local(self.today_local - Duration::days(days));
            return Ok(Some(start_ts.to_string()));
        }

        if let Some(days_raw) = name.strip_prefix("days_ago_end_ts:") {
            let days: i64 = days_raw
                .trim()
                .parse()
                .with_context(|| format!("invalid days_ago_end_ts offset in '{{{{{name}}}}}'"))?;
            let (_, end_ts, _, _) = day_bounds_local(self.today_local - Duration::days(days));
            return Ok(Some(end_ts.to_string()));
        }

        if let Some(days_raw) = name.strip_prefix("days_ago_ms:") {
            let days: i64 = days_raw
                .trim()
                .parse()
                .with_context(|| format!("invalid days_ago_ms offset in '{{{{{name}}}}}'"))?;
            let (_, _, start_ms, _) = day_bounds_local(self.today_local - Duration::days(days));
            return Ok(Some(start_ms.to_string()));
        }

        if let Some(days_raw) = name.strip_prefix("days_ago_end_ms:") {
            let days: i64 = days_raw
                .trim()
                .parse()
                .with_context(|| format!("invalid days_ago_end_ms offset in '{{{{{name}}}}}'"))?;
            let (_, _, _, end_ms) = day_bounds_local(self.today_local - Duration::days(days));
            return Ok(Some(end_ms.to_string()));
        }

        if let Some(env_name) = name.strip_prefix("env:") {
            let key = env_name.trim();
            return Ok(env::var(key).ok());
        }

        let (today_start_ts, today_end_ts, today_start_ms, today_end_ms) =
            day_bounds_local(self.today_local);
        let (yest_start_ts, yest_end_ts, yest_start_ms, yest_end_ms) =
            day_bounds_local(self.today_local - Duration::days(1));

        let builtin = match name {
            "today" => Some(self.today_local.format("%Y-%m-%d").to_string()),
            "today_compact" => Some(self.today_local.format("%Y%m%d").to_string()),
            "today_start_ts" => Some(today_start_ts.to_string()),
            "today_end_ts" => Some(today_end_ts.to_string()),
            "today_start_ms" => Some(today_start_ms.to_string()),
            "today_end_ms" => Some(today_end_ms.to_string()),
            "yesterday" => Some(
                (self.today_local - Duration::days(1))
                    .format("%Y-%m-%d")
                    .to_string(),
            ),
            "yesterday_compact" => Some(
                (self.today_local - Duration::days(1))
                    .format("%Y%m%d")
                    .to_string(),
            ),
            "yesterday_start_ts" => Some(yest_start_ts.to_string()),
            "yesterday_end_ts" => Some(yest_end_ts.to_string()),
            "yesterday_start_ms" => Some(yest_start_ms.to_string()),
            "yesterday_end_ms" => Some(yest_end_ms.to_string()),
            "month_start" => Some(self.today_local.format("%Y-%m-01").to_string()),
            "now_ts" => Some(self.now_utc.timestamp().to_string()),
            "now_ms" => Some(self.now_utc.timestamp_millis().to_string()),
            "now_iso" => Some(self.now_utc.to_rfc3339()),
            "trace_id" => Some(format!("-{}", self.now_utc.timestamp_millis())),
            "profile" => Some(self.profile.clone()),
            "page" => self.page.map(|p| p.to_string()),
            "page_size" => self.page_size.map(|s| s.to_string()),
            "offset" => match (self.page, self.page_size) {
                (Some(p), Some(s)) => Some((p.saturating_sub(1) * s).to_string()),
                _ => None,
            },
            "cursor" => self.cursor.clone(),
            "row_index" => Some(row_index.unwrap_or(0).to_string()),
            _ => None,
        };

        Ok(builtin)
    }
}

pub fn now_iso_utc() -> String {
    Utc::now().to_rfc3339()
}

/// Parses epoch seconds/ms, RFC3339, `YYYY-MM-DD HH:MM:SS`, `YYYY-MM-DD`, or `YYYYMMDD` into UTC epoch milliseconds.
pub fn parse_timestamp_ms(val: &Value) -> Option<i64> {
    match val {
        Value::Number(n) => n.as_i64().map(|v| {
            if v.abs() >= 100_000_000_000 {
                v
            } else {
                v * 1000
            }
        }),
        Value::String(raw) => {
            let s = raw.trim();
            if s.is_empty() {
                return None;
            }
            if let Ok(num) = s.parse::<i64>() {
                return Some(if num.abs() >= 100_000_000_000 {
                    num
                } else {
                    num * 1000
                });
            }
            if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
                return Some(dt.timestamp_millis());
            }
            for fmt in ["%Y-%m-%d %H:%M:%S", "%Y/%m/%d %H:%M:%S", "%Y%m%d%H%M%S"] {
                if let Ok(ndt) = NaiveDateTime::parse_from_str(s, fmt)
                    && let Some(local_dt) = Local.from_local_datetime(&ndt).single()
                {
                    return Some(local_dt.timestamp_millis());
                }
            }
            for fmt in ["%Y-%m-%d", "%Y%m%d"] {
                if let Ok(nd) = NaiveDate::parse_from_str(s, fmt)
                    && let Some(ndt) = nd.and_hms_opt(0, 0, 0)
                    && let Some(local_dt) = Local.from_local_datetime(&ndt).single()
                {
                    return Some(local_dt.timestamp_millis());
                }
            }
            None
        }
        _ => None,
    }
}

fn day_bounds_local(date: NaiveDate) -> (i64, i64, i64, i64) {
    let naive_start = date.and_hms_opt(0, 0, 0).expect("00:00:00 is always valid");
    let naive_next = (date + Duration::days(1))
        .and_hms_opt(0, 0, 0)
        .expect("00:00:00 is always valid");
    let start_ms = Local
        .from_local_datetime(&naive_start)
        .earliest()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|| Utc.from_utc_datetime(&naive_start).timestamp_millis());
    let next_ms = Local
        .from_local_datetime(&naive_next)
        .earliest()
        .map(|dt| dt.timestamp_millis())
        .unwrap_or_else(|| Utc.from_utc_datetime(&naive_next).timestamp_millis());
    let end_ms = next_ms - 1;
    (
        start_ms.div_euclid(1000),
        end_ms.div_euclid(1000),
        start_ms,
        end_ms,
    )
}

fn find_matching_placeholder_end(after_open: &str) -> Option<usize> {
    let bytes = after_open.as_bytes();
    let mut depth = 1usize;
    let mut i = 0usize;
    while i + 1 < bytes.len() {
        if bytes[i] == b'{' && bytes[i + 1] == b'{' {
            depth += 1;
            i += 2;
        } else if bytes[i] == b'}' && bytes[i + 1] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    #[test]
    fn renders_time_pagination_fallback_and_custom_placeholders() {
        let mut ctx = TemplateContext {
            now_utc: Utc.with_ymd_and_hms(2026, 12, 7, 15, 0, 0).unwrap(),
            today_local: NaiveDate::from_ymd_opt(2026, 12, 7).unwrap(),
            profile: "shop-a".to_string(),
            vars: HashMap::new(),
            page: Some(3),
            page_size: Some(20),
            cursor: Some("cur_99".to_string()),
        };
        ctx.parse_var_entries(&["poi_id=1001".into()]).unwrap();

        let rendered = ctx
            .render(
                "https://ecom.meituan.com/api?poi={{poi_id}}&start={{days_ago:7}}&end={{today}}&y={{yesterday}}&m={{month_start}}&p={{page}}&off={{offset}}&cur={{cursor}}&prof={{profile}}&opt={{missing|def}}&ts={{now_ts}}",
            )
            .unwrap();

        assert!(rendered.contains("poi=1001"));
        assert!(rendered.contains("start=2026-11-30"));
        assert!(rendered.contains("end=2026-12-07"));
        assert!(rendered.contains("y=2026-12-06"));
        assert!(rendered.contains("m=2026-12-01"));
        assert!(rendered.contains("p=3"));
        assert!(rendered.contains("off=40"));
        assert!(rendered.contains("cur=cur_99"));
        assert!(rendered.contains("prof=shop-a"));
        assert!(rendered.contains("opt=def"));
        assert!(rendered.contains("ts="));
    }

    #[test]
    fn errors_on_unresolved_required_placeholder() {
        let ctx = TemplateContext::new("default");
        assert!(ctx.render("https://example.com/{{unknown_var}}").is_err());
    }

    #[test]
    fn renders_nested_placeholders_and_stops_recursion() {
        let mut ctx = TemplateContext::new("shop-b");
        ctx.today_local = NaiveDate::from_ymd_opt(2026, 12, 8).unwrap();
        ctx.set_var(
            "store_url",
            "https://ecom.meituan.com/api/stores?date={{today}}&profile={{profile}}",
        );
        let rendered = ctx.render("{{store_url}}").unwrap();
        assert_eq!(
            rendered,
            "https://ecom.meituan.com/api/stores?date=2026-12-08&profile=shop-b"
        );

        ctx.set_var("a", "{{b}}");
        ctx.set_var("b", "{{a}}");
        assert!(ctx.render("{{a}}").is_err());

        ctx.set_var("yoda_ready", "h5");
        let builtin_url = ctx
            .render("{{unset_url|https://ecom.meituan.com/emis/gw/TPcPoiService/getPcPoiList?_tm={{now_ms}}&yodaReady={{yoda_ready}}}}")
            .unwrap();
        assert!(
            builtin_url
                .starts_with("https://ecom.meituan.com/emis/gw/TPcPoiService/getPcPoiList?_tm=")
        );
        assert!(builtin_url.ends_with("&yodaReady=h5"));
        assert!(!builtin_url.contains("{{"));
    }
}
