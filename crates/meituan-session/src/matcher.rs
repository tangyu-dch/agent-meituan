use url::Url;

use crate::model::StoredCookie;

const RELEVANT_DOMAIN_SUFFIXES: &[&str] = &["meituan.com", "sankuai.com", "dianping.com"];

pub fn is_relevant_domain(domain: &str) -> bool {
    let normalized = domain.trim_start_matches('.').to_ascii_lowercase();
    RELEVANT_DOMAIN_SUFFIXES
        .iter()
        .any(|suffix| normalized == *suffix || normalized.ends_with(&format!(".{suffix}")))
}

pub fn domain_matches(host: &str, cookie_domain: &str) -> bool {
    let host = host.to_ascii_lowercase();
    let domain = cookie_domain.trim_start_matches('.').to_ascii_lowercase();
    if domain.is_empty() {
        return false;
    }
    host == domain || host.ends_with(&format!(".{domain}"))
}

pub fn path_matches(request_path: &str, cookie_path: &str) -> bool {
    if cookie_path.is_empty() || cookie_path == "/" {
        return true;
    }
    if request_path == cookie_path {
        return true;
    }
    if request_path.starts_with(cookie_path) {
        return cookie_path.ends_with('/')
            || request_path.as_bytes().get(cookie_path.len()) == Some(&b'/');
    }
    false
}

pub fn cookie_header_for_url(
    cookies: &[StoredCookie],
    url: &Url,
    now_epoch_secs: f64,
) -> Option<String> {
    let host = url.host_str()?;
    let path = if url.path().is_empty() {
        "/"
    } else {
        url.path()
    };
    let is_https = url.scheme().eq_ignore_ascii_case("https");

    let mut matched: Vec<&StoredCookie> = cookies
        .iter()
        .filter(|c| {
            if c.secure && !is_https {
                return false;
            }
            if let Some(exp) = c.expires {
                // CDP uses -1 or 0 for session cookies; positive timestamps denote fixed expiry.
                if exp > 0.0 && exp <= now_epoch_secs {
                    return false;
                }
            }
            domain_matches(host, &c.domain) && path_matches(path, &c.path)
        })
        .collect();

    if matched.is_empty() {
        return None;
    }

    // Send more specific paths first per RFC 6265.
    matched.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then(a.name.cmp(&b.name)));

    let pairs: Vec<String> = matched
        .into_iter()
        .map(|c| format!("{}={}", c.name, c.value))
        .collect();
    Some(pairs.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SessionData;

    fn sample_cookie(
        name: &str,
        domain: &str,
        path: &str,
        expires: Option<f64>,
        secure: bool,
    ) -> StoredCookie {
        StoredCookie {
            name: name.to_string(),
            value: format!("{name}_val"),
            domain: domain.to_string(),
            path: path.to_string(),
            expires,
            http_only: true,
            secure,
            same_site: Some("Lax".to_string()),
        }
    }

    #[test]
    fn matches_domains_and_subdomains() {
        assert!(domain_matches("ecom.meituan.com", ".meituan.com"));
        assert!(domain_matches("ecom.meituan.com", "ecom.meituan.com"));
        assert!(domain_matches("meituan.com", ".meituan.com"));
        assert!(!domain_matches("evilmeituan.com", ".meituan.com"));
        assert!(!domain_matches("meituan.com", "ecom.meituan.com"));
    }

    #[test]
    fn matches_paths_per_rfc6265() {
        assert!(path_matches("/meishi/home", "/"));
        assert!(path_matches("/meishi/home", "/meishi"));
        assert!(path_matches("/meishi", "/meishi"));
        assert!(!path_matches("/meishi-other", "/meishi"));
    }

    #[test]
    fn filters_expired_and_scheme_incompatible_cookies() {
        let secure_only = sample_cookie("s", ".meituan.com", "/", Some(2000.0), true);
        let expired = sample_cookie("old", ".meituan.com", "/", Some(500.0), false);
        let session_cookie = sample_cookie("sess", ".meituan.com", "/", Some(-1.0), false);
        let sub_path = sample_cookie("sub", "ecom.meituan.com", "/meishi", None, false);

        let data = SessionData::new(
            "https://ecom.meituan.com/bizaccount/login.html".into(),
            "https://ecom.meituan.com/meishi/".into(),
            "Mozilla/5.0".into(),
            vec![secure_only, expired, session_cookie, sub_path],
        );

        let https_url = Url::parse("https://ecom.meituan.com/meishi/orders").unwrap();
        let header = data.cookie_header_for_url(&https_url, 1000.0).unwrap();
        assert!(header.contains("sub=sub_val"));
        assert!(header.contains("s=s_val"));
        assert!(header.contains("sess=sess_val"));
        assert!(!header.contains("old=old_val"));
        assert!(header.starts_with("sub=sub_val"));

        let http_url = Url::parse("http://ecom.meituan.com/meishi/orders").unwrap();
        let http_header = data.cookie_header_for_url(&http_url, 1000.0).unwrap();
        assert!(!http_header.contains("s=s_val"));
        assert!(http_header.contains("sess=sess_val"));
    }

    #[test]
    fn filters_relevant_domains() {
        let kept = sample_cookie("a", ".meituan.com", "/", None, true);
        let kept2 = sample_cookie("b", "sso.sankuai.com", "/", None, true);
        let dropped = sample_cookie("c", ".example.com", "/", None, true);

        let filtered = SessionData::filter_relevant_cookies(vec![kept, kept2, dropped]);
        assert_eq!(filtered.len(), 2);
    }
}
