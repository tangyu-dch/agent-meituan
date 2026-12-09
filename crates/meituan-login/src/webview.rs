//! Windows WebView2 login window. The page remains responsible for every login step;
//! this module only observes navigation and reads cookies after login succeeds.

use std::fs;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use meituan_session::{SessionData, StoredCookie, default_data_dir, default_profile_dir_for};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoop};
use tao::platform::run_return::EventLoopExtRunReturn;
use tao::window::WindowBuilder;
use wry::{NewWindowResponse, WebContext, WebViewBuilder};

use crate::browser::is_login_completed_url;
use crate::cdp::{has_completed_session_cookies, is_login_flow_url};
use crate::{LoginConfig, detect_account_name};

struct Capture {
    final_url: String,
    user_agent: String,
    cookies: Vec<StoredCookie>,
}

pub async fn run_embedded_login(cfg: &LoginConfig) -> Result<SessionData> {
    let profile_dir = match cfg.profile.as_deref() {
        Some(name) => default_profile_dir_for(name)?.join("webview2"),
        None => default_data_dir()?
            .join("staging-webview2")
            .join(cfg.platform.cli_name()),
    };
    fs::create_dir_all(&profile_dir).with_context(|| {
        format!(
            "failed to create WebView2 profile directory '{}'",
            profile_dir.display()
        )
    })?;

    let capture = capture_in_webview(cfg, profile_dir)?;
    let detected_account = match cfg.profile.as_deref() {
        Some(explicit) => explicit.to_string(),
        None => {
            detect_account_name(cfg.platform, None, &capture.cookies, &capture.user_agent).await
        }
    };
    Ok(SessionData::new(
        cfg.url.clone(),
        capture.final_url,
        capture.user_agent,
        capture.cookies,
    )
    .with_platform_metadata(cfg.platform, Some(detected_account)))
}

fn capture_in_webview(cfg: &LoginConfig, profile_dir: PathBuf) -> Result<Capture> {
    let mut event_loop = EventLoop::new();
    let window = WindowBuilder::new()
        .with_title(format!("美团{} · 登录", cfg.platform.label()))
        .with_inner_size(LogicalSize::new(1180.0, 820.0))
        .with_min_inner_size(LogicalSize::new(820.0, 620.0))
        .build(&event_loop)
        .context("failed to create WebView2 login window")?;
    let mut context = WebContext::new(Some(profile_dir));
    let (navigation_tx, navigation_rx) = mpsc::channel::<String>();
    let webview = WebViewBuilder::new_with_web_context(&mut context)
        .with_url(&cfg.url)
        .with_new_window_req_handler(move |url, _| {
            let _ = navigation_tx.send(url);
            NewWindowResponse::Deny
        })
        .build(&window)
        .context(
            "failed to initialize WebView2; install or update Microsoft Edge WebView2 Runtime",
        )?;

    let (ua_tx, ua_rx) = mpsc::channel::<String>();
    webview
        .evaluate_script_with_callback("navigator.userAgent", move |raw| {
            let _ = ua_tx.send(raw);
        })
        .context("failed to read WebView2 user agent")?;

    if !cfg.quiet {
        eprintln!("WebView2 login window opened for {}.", cfg.platform.label());
        eprintln!("Complete login, SMS, and slider verification manually in that window.");
    }

    let started = Instant::now();
    let deadline = started + Duration::from_secs(cfg.timeout_secs);
    let mut last_check = Instant::now() - Duration::from_secs(1);
    let mut saw_login_flow = false;
    let mut capture: Option<Capture> = None;
    let mut closed = false;
    let mut user_agent = String::new();
    let mut error: Option<anyhow::Error> = None;

    event_loop.run_return(|event, _, control_flow| {
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(250));
        match event {
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                closed = true;
                *control_flow = ControlFlow::Exit;
            }
            Event::MainEventsCleared => {
                for url in navigation_rx.try_iter() {
                    if let Err(err) = webview.load_url(&url) {
                        error = Some(err.into());
                        *control_flow = ControlFlow::Exit;
                        return;
                    }
                }
                if let Ok(raw) = ua_rx.try_recv() {
                    user_agent = serde_json::from_str::<String>(&raw).unwrap_or(raw);
                }
                if Instant::now() >= deadline {
                    error = Some(anyhow::anyhow!(
                        "timed out after {}s waiting for manual WebView2 login",
                        cfg.timeout_secs
                    ));
                    *control_flow = ControlFlow::Exit;
                    return;
                }
                if last_check.elapsed() < Duration::from_millis(500) {
                    return;
                }
                last_check = Instant::now();
                let Ok(url) = webview.url() else {
                    return;
                };
                if is_login_flow_url(&url) {
                    saw_login_flow = true;
                }
                if !(saw_login_flow || started.elapsed() >= Duration::from_secs(3))
                    || !is_login_completed_url(&url, &cfg.success_prefix)
                {
                    return;
                }
                if let Ok(raw) = webview.cookies() {
                    let all = raw
                        .iter()
                        .map(|cookie| stored_cookie(cookie, &url))
                        .collect::<Vec<_>>();
                    let cookies = if cfg.all_domains {
                        all
                    } else {
                        SessionData::filter_relevant_cookies(all)
                    };
                    if has_completed_session_cookies(&cookies, saw_login_flow) {
                        capture = Some(Capture {
                            final_url: url,
                            user_agent: if user_agent.is_empty() {
                                "Mozilla/5.0".to_string()
                            } else {
                                user_agent.clone()
                            },
                            cookies,
                        });
                        *control_flow = ControlFlow::Exit;
                    }
                }
            }
            _ => {}
        }
    });

    if let Some(err) = error {
        return Err(err);
    }
    if closed {
        bail!("WebView2 window was closed before login completed");
    }
    capture.context("WebView2 login ended without a valid session")
}

fn stored_cookie(cookie: &wry::cookie::Cookie<'_>, current_url: &str) -> StoredCookie {
    let fallback_domain = current_url
        .split_once("://")
        .and_then(|(_, rest)| rest.split('/').next())
        .unwrap_or_default();
    StoredCookie {
        name: cookie.name().to_string(),
        value: cookie.value().to_string(),
        domain: cookie.domain().unwrap_or(fallback_domain).to_string(),
        path: cookie.path().unwrap_or("/").to_string(),
        expires: cookie
            .expires_datetime()
            .map(|value| value.unix_timestamp() as f64),
        http_only: cookie.http_only().unwrap_or(false),
        secure: cookie.secure().unwrap_or(false),
        same_site: cookie.same_site().map(|value| format!("{value:?}")),
    }
}
