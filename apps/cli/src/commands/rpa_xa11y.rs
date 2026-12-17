#[cfg(any(target_os = "macos", target_os = "linux"))]
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use xa11y::{App, AppExt, Element, Point, screenshot_element};

const MAX_TREE_DEPTH: usize = 32;
const MAX_TREE_NODES: usize = 2_000;
const RISK_TERMS: &[&str] = &[
    "提交", "发送", "发布", "删除", "支付", "购买", "退款", "改价", "上架", "下架", "收款", "确认",
    "submit", "send", "publish", "delete", "pay", "purchase", "refund", "checkout", "confirm",
];

pub fn call(action: &str, args: Value) -> Result<Value> {
    match action {
        "windows" => list_windows(),
        "launch" => launch(&args),
        "inspect" => inspect(&args),
        "click" => click(&args),
        "click_at" => click_at(&args),
        "type_text" => type_text(&args),
        "press_key" => press_key(&args),
        "move_mouse" => move_mouse(&args),
        "drag" => drag(&args),
        "scroll" => scroll(&args),
        "clipboard" => clipboard(&args),
        "window_action" => window_action(&args),
        "wait_for" => wait_for(&args),
        "screenshot" => screenshot(&args),
        _ => bail!("unsupported native RPA action '{action}'"),
    }
}

fn list_windows() -> Result<Value> {
    let mut windows = Vec::new();
    for app in
        App::list().context("failed to enumerate applications through native accessibility")?
    {
        for window in app.windows().with_context(|| {
            format!("failed to enumerate windows for application '{}'", app.name)
        })? {
            if window.states.visible {
                windows.push(window_json(&app, &window));
            }
        }
    }
    Ok(json!({ "ok": true, "windows": windows }))
}

fn launch(args: &Value) -> Result<Value> {
    let application = required_string(args, "application")?;
    let executable_name = application
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(application)
        .to_ascii_lowercase();
    if matches!(
        executable_name.as_str(),
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "cmd"
            | "cmd.exe"
            | "powershell"
            | "powershell.exe"
            | "pwsh"
            | "pwsh.exe"
            | "wscript"
            | "cscript"
            | "osascript"
            | "python"
            | "python3"
            | "node"
            | "ruby"
            | "perl"
    ) {
        bail!(
            "launching command shells and script-host executables is disabled; launch a target application directly"
        );
    }
    let extra_args = string_args(args)?;

    #[cfg(target_os = "macos")]
    let child = {
        let mut command = Command::new("open");
        command.args(["-a", application, "--args"]).args(extra_args);
        command
            .spawn()
            .with_context(|| format!("failed to open macOS application '{application}'"))?
    };
    #[cfg(target_os = "linux")]
    let child = Command::new(application)
        .args(extra_args)
        .spawn()
        .with_context(|| format!("failed to launch application '{application}'"))?;

    #[cfg(target_os = "linux")]
    let app = {
        let launched_pid = child.id();
        let app_name = application
            .rsplit('/')
            .next()
            .unwrap_or(application)
            .strip_suffix(".desktop")
            .unwrap_or_else(|| application.rsplit('/').next().unwrap_or(application));
        App::by_pid(launched_pid, Duration::ZERO)
            .or_else(|_| App::by_name(app_name, Duration::from_secs(15)))
            .with_context(|| {
                format!(
                    "application '{application}' started, but it did not register with AT-SPI within 15 seconds"
                )
            })?
    };

    #[cfg(target_os = "macos")]
    let app = {
        let _launcher_pid = child.id();
        let app_name = macos_app_name(application);
        App::by_name(&app_name, Duration::from_secs(15)).with_context(|| {
            format!(
                "application '{application}' opened, but it did not register with macOS Accessibility within 15 seconds"
            )
        })?
    };

    let windows = app
        .windows()
        .context("application opened but its windows could not be read")?;
    let visible = windows
        .iter()
        .filter(|window| window.states.visible)
        .collect::<Vec<_>>();
    if visible.len() != 1 {
        return Ok(json!({
            "ok": true,
            "process_id": app.pid,
            "application": app.name,
            "windows": visible.iter().map(|window| window_json(&app, window)).collect::<Vec<_>>(),
            "message": if visible.is_empty() {
                "Application started, but no visible accessibility window was detected."
            } else {
                "Application started. Pass window_title to select one window."
            }
        }));
    }
    let window = visible[0];
    Ok(json!({
        "ok": true,
        "process_id": app.pid,
        "application": app.name,
        "window": window_json(&app, window),
        "ui": inspect_window(window, 4, 150),
    }))
}

#[cfg(target_os = "macos")]
fn macos_app_name(application: &str) -> String {
    let name = application.rsplit('/').next().unwrap_or(application);
    name.strip_suffix(".app").unwrap_or(name).to_string()
}

fn string_args(args: &Value) -> Result<Vec<String>> {
    args.get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| anyhow::anyhow!("every item in 'args' must be a string"))
                })
                .collect()
        })
        .transpose()
        .map(|args| args.unwrap_or_default())
}

fn inspect(args: &Value) -> Result<Value> {
    let (app, window) = selected_window(args)?;
    let max_depth = args
        .get("max_depth")
        .and_then(Value::as_u64)
        .unwrap_or(8)
        .clamp(1, MAX_TREE_DEPTH as u64) as usize;
    let max_nodes = args
        .get("max_nodes")
        .and_then(Value::as_u64)
        .unwrap_or(500)
        .clamp(1, MAX_TREE_NODES as u64) as usize;
    Ok(json!({
        "ok": true,
        "window": window_json(&app, &window),
        "ui": inspect_window(&window, max_depth, max_nodes),
    }))
}

fn click(args: &Value) -> Result<Value> {
    let (app, window) = selected_window(args)?;
    let selector = args
        .get("selector")
        .filter(|value| value.is_object())
        .context("missing required object 'selector'")?;
    let target = find_element(&window, selector)?;
    if !target.states.enabled {
        bail!("the selected UI element is disabled");
    }
    if !target.states.visible {
        bail!(
            "the selected UI element is not visible; inspect the current window and navigate first"
        );
    }
    if requires_confirmation(&target)
        && !args
            .get("user_confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        bail!(
            "this control appears to trigger a consequential action; show the exact target and effect to the user, obtain explicit confirmation, then retry with user_confirmed=true"
        );
    }
    target
        .press()
        .map_err(|err| anyhow::anyhow!("native accessibility press failed: {err}"))?;
    thread::sleep(Duration::from_millis(250));
    Ok(action_result(&app, &window, "click"))
}

fn type_text(args: &Value) -> Result<Value> {
    let text = required_string(args, "text")?;
    let (app, window) = selected_window(args)?;
    let selector = args
        .get("selector")
        .filter(|value| value.is_object())
        .context("missing required object 'selector'")?;
    let target = find_element(&window, selector)?;
    if target.states.password {
        bail!(
            "typing into password controls is disabled; have the user enter credentials directly"
        );
    }
    if !target.states.enabled {
        bail!("the selected UI element is disabled");
    }
    if !target.states.editable {
        bail!("the selected UI element is not reported as editable");
    }
    target
        .set_value(text)
        .map_err(|err| anyhow::anyhow!("native accessibility text input failed: {err}"))?;
    thread::sleep(Duration::from_millis(150));
    Ok(action_result(&app, &window, "type_text"))
}

fn press_key(args: &Value) -> Result<Value> {
    let (app, window) = selected_window(args)?;
    let key_name = required_string(args, "key")?;
    let key = parse_key(key_name)?;
    let modifiers = parse_modifiers(args)?;
    if requires_key_confirmation(key_name, &modifiers)
        && !args
            .get("user_confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        bail!(
            "this key may submit, delete, or close content; obtain explicit user confirmation before retrying with user_confirmed=true"
        );
    }
    window.activate().map_err(|err| {
        anyhow::anyhow!("failed to activate the selected application window: {err}")
    })?;
    let foreground =
        App::foreground(Duration::ZERO).context("failed to verify the foreground application")?;
    if foreground.pid != app.pid {
        bail!("the selected application is not in the foreground; refusing to send a key");
    }
    let active = app.windows()?.into_iter().any(|candidate| {
        candidate.states.active
            && candidate.name == window.name
            && (window.stable_id.is_none() || candidate.stable_id == window.stable_id)
    });
    if !active {
        bail!("the selected window is not active; refusing to send a key");
    }
    let input = xa11y::input_sim()?;
    let keyboard = input.keyboard();
    if modifiers.is_empty() {
        keyboard.press(key)?;
    } else {
        keyboard.chord(key, &modifiers)?;
    }
    thread::sleep(Duration::from_millis(150));
    Ok(action_result(&app, &window, "press_key"))
}

fn parse_key(name: &str) -> Result<xa11y::Key> {
    use xa11y::Key;
    Ok(match name.to_ascii_lowercase().as_str() {
        "enter" => Key::Enter,
        "escape" => Key::Escape,
        "backspace" => Key::Backspace,
        "tab" => Key::Tab,
        "space" => Key::Space,
        "delete" => Key::Delete,
        "insert" => Key::Insert,
        "up" => Key::ArrowUp,
        "down" => Key::ArrowDown,
        "left" => Key::ArrowLeft,
        "right" => Key::ArrowRight,
        "home" => Key::Home,
        "end" => Key::End,
        "page_up" => Key::PageUp,
        "page_down" => Key::PageDown,
        value
            if value.len() == 1
                && (value.as_bytes()[0].is_ascii_lowercase()
                    || value.as_bytes()[0].is_ascii_digit()) =>
        {
            Key::Char(value.chars().next().unwrap())
        }
        value
            if value
                .strip_prefix('f')
                .and_then(|digits| digits.parse::<u8>().ok())
                .is_some_and(|n| (1..=12).contains(&n)) =>
        {
            Key::F(value.strip_prefix('f').unwrap().parse()?)
        }
        _ => bail!(
            "unsupported key; use a-z, F1-F12, Enter, Escape, Tab, Space, Backspace, Delete, arrows, Home, End, PageUp, or PageDown"
        ),
    })
}

fn parse_modifiers(args: &Value) -> Result<Vec<xa11y::Key>> {
    args.get("modifiers")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    match item
                        .as_str()
                        .unwrap_or_default()
                        .to_ascii_lowercase()
                        .as_str()
                    {
                        "ctrl" | "control" => Ok(xa11y::Key::Ctrl),
                        "alt" | "option" => Ok(xa11y::Key::Alt),
                        "shift" => Ok(xa11y::Key::Shift),
                        "meta" | "command" | "win" => Ok(xa11y::Key::Meta),
                        _ => bail!("modifiers may contain only Ctrl, Alt, Shift, or Meta"),
                    }
                })
                .collect()
        })
        .transpose()
        .map(|modifiers: Option<Vec<_>>| modifiers.unwrap_or_default())
}

fn requires_key_confirmation(key: &str, modifiers: &[xa11y::Key]) -> bool {
    key.eq_ignore_ascii_case("enter")
        || key.eq_ignore_ascii_case("delete")
        || key.eq_ignore_ascii_case("backspace")
        || (modifiers
            .iter()
            .any(|key| matches!(key, xa11y::Key::Ctrl | xa11y::Key::Alt | xa11y::Key::Meta))
            && (matches!(key.to_ascii_lowercase().as_str(), "q" | "w")
                || key.eq_ignore_ascii_case("f4")))
}

fn desktop_point(window: &Element, x: u32, y: u32) -> Result<Point> {
    let bounds = window
        .bounds
        .context("the selected window does not expose bounds")?;
    if x >= bounds.width || y >= bounds.height {
        bail!(
            "window coordinates are outside the selected window (width={}, height={})",
            bounds.width,
            bounds.height
        );
    }
    Ok(Point::new(
        bounds
            .x
            .checked_add(x as i32)
            .context("x coordinate is out of range")?,
        bounds
            .y
            .checked_add(y as i32)
            .context("y coordinate is out of range")?,
    ))
}

fn activate_and_verify(app: &App, window: &Element) -> Result<Element> {
    window.activate().map_err(|err| {
        anyhow::anyhow!("failed to activate the selected application window: {err}")
    })?;
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        let foreground = App::foreground(Duration::ZERO)
            .context("failed to verify the foreground application")?;
        if foreground.pid == app.pid {
            if let Some(active) = app.windows()?.into_iter().find(|candidate| {
                candidate.states.active
                    && candidate.name == window.name
                    && (window.stable_id.is_none() || candidate.stable_id == window.stable_id)
            }) {
                return Ok(active);
            }
        }
        if Instant::now() >= deadline {
            bail!("the selected window did not become active; refusing mouse input");
        }
        thread::sleep(Duration::from_millis(50));
    }
}

fn move_mouse(args: &Value) -> Result<Value> {
    let (app, window) = selected_window(args)?;
    let window = activate_and_verify(&app, &window)?;
    let point = desktop_point(&window, required_u32(args, "x")?, required_u32(args, "y")?)?;
    xa11y::input_sim()?
        .mouse()
        .move_to(point)
        .map_err(|err| anyhow::anyhow!("native mouse movement failed: {err}"))?;
    Ok(json!({
        "ok": true,
        "action": "move_mouse",
        "coordinates": { "x": args["x"], "y": args["y"], "coordinate_space": "selected window pixels" },
        "window": window_json(&app, &window),
    }))
}

fn drag(args: &Value) -> Result<Value> {
    if !args
        .get("user_confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        bail!(
            "dragging may move or reorder content; obtain explicit user confirmation before retrying with user_confirmed=true"
        );
    }
    let (app, window) = selected_window(args)?;
    let window = activate_and_verify(&app, &window)?;
    let from = desktop_point(
        &window,
        required_u32(args, "from_x")?,
        required_u32(args, "from_y")?,
    )?;
    let to = desktop_point(
        &window,
        required_u32(args, "to_x")?,
        required_u32(args, "to_y")?,
    )?;
    xa11y::input_sim()?
        .mouse()
        .drag(from, to)
        .map_err(|err| anyhow::anyhow!("native mouse drag failed: {err}"))?;
    thread::sleep(Duration::from_millis(250));
    Ok(json!({
        "ok": true,
        "action": "drag",
        "from": { "x": args["from_x"], "y": args["from_y"] },
        "to": { "x": args["to_x"], "y": args["to_y"] },
        "window": window_json(&app, &window),
        "ui": inspect_window(&window, 6, 350),
    }))
}

fn scroll(args: &Value) -> Result<Value> {
    let (app, window) = selected_window(args)?;
    let window = activate_and_verify(&app, &window)?;
    let direction = required_string(args, "direction")?.to_ascii_lowercase();
    let amount = args
        .get("amount")
        .and_then(Value::as_i64)
        .unwrap_or(600)
        .clamp(1, 10_000) as i32;
    let delta = match direction.as_str() {
        "up" => xa11y::ScrollDelta::vertical(-amount),
        "down" => xa11y::ScrollDelta::vertical(amount),
        "left" => xa11y::ScrollDelta::horizontal(-amount),
        "right" => xa11y::ScrollDelta::horizontal(amount),
        _ => bail!("direction must be up, down, left, or right"),
    };
    let bounds = window
        .bounds
        .context("the selected window does not expose bounds")?;
    let point = Point::new(
        bounds.x.saturating_add((bounds.width / 2) as i32),
        bounds.y.saturating_add((bounds.height / 2) as i32),
    );
    xa11y::input_sim()?
        .mouse()
        .scroll(point, delta)
        .map_err(|err| anyhow::anyhow!("native mouse scroll failed: {err}"))?;
    thread::sleep(Duration::from_millis(250));
    Ok(action_result(&app, &window, "scroll"))
}

fn clipboard(args: &Value) -> Result<Value> {
    let operation = required_string(args, "operation")?.to_ascii_lowercase();
    if matches!(operation.as_str(), "cut" | "paste")
        && !args
            .get("user_confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        bail!(
            "cut and paste can alter application content; obtain explicit user confirmation before retrying with user_confirmed=true"
        );
    }
    let key = match operation.as_str() {
        "copy" => xa11y::Key::Char('c'),
        "cut" => xa11y::Key::Char('x'),
        "paste" => xa11y::Key::Char('v'),
        _ => bail!("operation must be copy, cut, or paste"),
    };
    let (app, window) = selected_window(args)?;
    let window = activate_and_verify(&app, &window)?;
    let modifier = if cfg!(target_os = "macos") {
        xa11y::Key::Meta
    } else {
        xa11y::Key::Ctrl
    };
    xa11y::input_sim()?
        .keyboard()
        .chord(key, &[modifier])
        .map_err(|err| anyhow::anyhow!("native clipboard shortcut failed: {err}"))?;
    thread::sleep(Duration::from_millis(150));
    Ok(action_result(&app, &window, "clipboard"))
}

fn window_action(args: &Value) -> Result<Value> {
    let operation = required_string(args, "operation")?.to_ascii_lowercase();
    if !args
        .get("user_confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && matches!(operation.as_str(), "close" | "minimize")
    {
        bail!("closing or minimizing an application requires explicit user confirmation");
    }
    let (app, window) = selected_window(args)?;
    match operation.as_str() {
        "close" => window.close()?,
        "minimize" => window.minimize()?,
        "maximize" => window.maximize()?,
        "restore" => window.restore()?,
        _ => bail!("operation must be close, minimize, maximize, or restore"),
    }
    thread::sleep(Duration::from_millis(250));
    Ok(json!({
        "ok": true,
        "action": "window_action",
        "operation": operation,
        "window": window_json(&app, &window),
    }))
}

fn wait_for(args: &Value) -> Result<Value> {
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(10_000)
        .clamp(100, 60_000);
    let selector = args
        .get("selector")
        .filter(|value| value.is_object())
        .context("missing required object 'selector'")?
        .clone();
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let (app, window) = selected_window(args)?;
        match find_element(&window, &selector) {
            Ok(element) if element.states.enabled && element.states.visible => {
                return Ok(json!({
                    "ok": true,
                    "action": "wait_for",
                    "target": element_json(&element),
                    "window": window_json(&app, &window),
                }));
            }
            Ok(_) | Err(_) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(100))
            }
            Ok(_) | Err(_) => bail!("timed out waiting for the selected control"),
        }
    }
}

fn screenshot(args: &Value) -> Result<Value> {
    let (app, window) = selected_window(args)?;
    let image = screenshot_element(&window)
        .map_err(|err| anyhow::anyhow!("failed to capture selected application window: {err}"))?;
    let data = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, image.to_png()?);
    Ok(json!({
        "ok": true,
        "window": window_json(&app, &window),
        "_mcp_image": { "mime_type": "image/png", "data": data }
    }))
}

fn click_at(args: &Value) -> Result<Value> {
    if !args
        .get("user_confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        bail!(
            "coordinate clicks on macOS/Linux require immediate explicit user confirmation because the target cannot always be classified from accessibility data"
        );
    }
    let (app, window) = selected_window(args)?;
    let x = required_u32(args, "x")?;
    let y = required_u32(args, "y")?;
    window.activate().map_err(|err| {
        anyhow::anyhow!("failed to activate the selected application window: {err}")
    })?;
    let deadline = Instant::now() + Duration::from_secs(2);
    let active_window = loop {
        let foreground = App::foreground(Duration::ZERO)
            .map_err(|err| anyhow::anyhow!("failed to verify the foreground application: {err}"))?;
        if foreground.pid == app.pid {
            let active = app
                .windows()
                .context("failed to verify the active application window")?
                .into_iter()
                .find(|candidate| {
                    candidate.states.active
                        && candidate.name == window.name
                        && (window.stable_id.is_none() || candidate.stable_id == window.stable_id)
                });
            if let Some(active) = active {
                break active;
            }
        }
        if Instant::now() >= deadline {
            bail!("the selected window did not become active; refusing a coordinate click");
        }
        thread::sleep(Duration::from_millis(50));
    };
    let bounds = active_window.bounds.context(
        "the selected window does not expose bounds; screenshot-coordinate clicks are unavailable",
    )?;
    let image = screenshot_element(&active_window)
        .map_err(|err| anyhow::anyhow!("failed to capture selected application window: {err}"))?;
    if x >= image.width || y >= image.height {
        bail!(
            "screenshot coordinates are outside the selected window (width={}, height={})",
            image.width,
            image.height
        );
    }

    let point = image
        .image_to_desktop(Point::new(x as i32, y as i32))
        .map_err(|err| {
            anyhow::anyhow!("could not map screenshot coordinates to desktop coordinates: {err}")
        })?;
    if point.x < bounds.x
        || point.y < bounds.y
        || point.x >= bounds.x.saturating_add(bounds.width as i32)
        || point.y >= bounds.y.saturating_add(bounds.height as i32)
    {
        bail!("the screenshot coordinate resolves outside the selected window; refusing to click");
    }
    xa11y::input_sim()?
        .mouse()
        .click(point)
        .map_err(|err| anyhow::anyhow!("screenshot-coordinate mouse click failed: {err}"))?;
    thread::sleep(Duration::from_millis(250));
    Ok(json!({
        "ok": true,
        "action": "click_at",
        "coordinates": { "x": x, "y": y, "coordinate_space": "selected window screenshot pixels" },
        "window": window_json(&app, &active_window),
        "ui": inspect_window(&active_window, 6, 350),
    }))
}

fn action_result(app: &App, window: &Element, action: &str) -> Value {
    json!({
        "ok": true,
        "action": action,
        "window": window_json(app, window),
        "ui": inspect_window(window, 6, 350),
    })
}

fn selected_window(args: &Value) -> Result<(App, Element)> {
    let process_id = required_u32(args, "process_id")?;
    let app = App::by_pid(process_id, Duration::ZERO)
        .with_context(|| format!("no accessible application found for process_id={process_id}"))?;
    let windows = app
        .windows()
        .with_context(|| format!("failed to list windows for process_id={process_id}"))?
        .into_iter()
        .filter(|window| window.states.visible)
        .collect::<Vec<_>>();
    let title = args.get("window_title").and_then(Value::as_str);
    let mut matches = windows
        .into_iter()
        .filter(|window| title.is_none_or(|expected| window.name.as_deref() == Some(expected)))
        .collect::<Vec<_>>();
    match matches.len() {
        0 => bail!(
            "no visible window found for process_id={process_id}; call rpa_windows and inspect the current process"
        ),
        1 => Ok((app, matches.remove(0))),
        _ => bail!(
            "process_id={process_id} has multiple visible windows; pass the exact window_title returned by rpa_windows"
        ),
    }
}

fn window_json(app: &App, window: &Element) -> Value {
    json!({
        "process_id": app.pid,
        "title": window.name.as_deref().unwrap_or_default(),
        "application": app.name,
        "stable_id": window.stable_id,
        "bounds": window.bounds.map(|rect| json!({
            "left": rect.x,
            "top": rect.y,
            "right": rect.x.saturating_add(rect.width as i32),
            "bottom": rect.y.saturating_add(rect.height as i32),
        })),
        "is_visible": window.states.visible,
        "is_active": window.states.active,
    })
}

fn inspect_window(window: &Element, max_depth: usize, max_nodes: usize) -> Value {
    let mut count = 0usize;
    let mut truncated = false;
    match inspect_children(window, 0, max_depth, max_nodes, &mut count, &mut truncated) {
        Ok(children) => json!({
            "root": element_json(window),
            "children": children,
            "node_count": count,
            "truncated": truncated,
            "limits": { "max_depth": max_depth, "max_nodes": max_nodes },
        }),
        Err(err) => json!({ "error": err.to_string() }),
    }
}

fn inspect_children(
    parent: &Element,
    depth: usize,
    max_depth: usize,
    max_nodes: usize,
    count: &mut usize,
    truncated: &mut bool,
) -> Result<Vec<Value>> {
    let mut result = Vec::new();
    for child in parent.children()? {
        if *count >= max_nodes {
            *truncated = true;
            break;
        }
        *count += 1;
        let mut node = element_json(&child);
        if depth < max_depth {
            let descendants =
                inspect_children(&child, depth + 1, max_depth, max_nodes, count, truncated)?;
            if !descendants.is_empty() {
                node["children"] = json!(descendants);
            }
        } else if !child.children()?.is_empty() {
            *truncated = true;
        }
        result.push(node);
    }
    Ok(result)
}

fn element_json(element: &Element) -> Value {
    let password = element.states.password;
    let value = if password {
        None
    } else {
        element
            .value
            .as_deref()
            .or(element.name.as_deref())
            .filter(|text| !text.is_empty())
            .map(|text| text.chars().take(2_000).collect::<String>())
    };
    json!({
        "stable_id": element.stable_id,
        "name": element.name,
        "text": value,
        "control_type": element.role.to_snake_case(),
        "process_id": element.pid,
        "enabled": element.states.enabled,
        "offscreen": !element.states.visible,
        "password": password,
        "bounds": element.bounds.map(|rect| json!({
            "left": rect.x,
            "top": rect.y,
            "right": rect.x.saturating_add(rect.width as i32),
            "bottom": rect.y.saturating_add(rect.height as i32),
        })),
    })
}

fn find_element(window: &Element, selector: &Value) -> Result<Element> {
    let stable_id = selector.get("stable_id").and_then(Value::as_str);
    let name = selector.get("name").and_then(Value::as_str);
    let control_type = selector.get("control_type").and_then(Value::as_str);
    if stable_id.is_none() && name.is_none() {
        bail!(
            "selector must include stable_id or name on macOS/Linux (runtime_id is Windows-only)"
        );
    }
    let mut matches = Vec::new();
    let mut visited = 0;
    collect_matching(
        window,
        0,
        &mut visited,
        &mut matches,
        stable_id,
        name,
        control_type,
    )?;
    match matches.len() {
        0 => bail!(
            "selector did not match an element in the current window; inspect the UI again because the tree may have changed"
        ),
        1 => Ok(matches.remove(0)),
        count => bail!(
            "selector matched {count} elements; use stable_id from the latest rpa_inspect result"
        ),
    }
}

fn collect_matching(
    parent: &Element,
    depth: usize,
    visited: &mut usize,
    matches: &mut Vec<Element>,
    stable_id: Option<&str>,
    name: Option<&str>,
    control_type: Option<&str>,
) -> Result<()> {
    if depth > MAX_TREE_DEPTH || *visited >= MAX_TREE_NODES * 5 {
        return Ok(());
    }
    for child in parent.children()? {
        if *visited >= MAX_TREE_NODES * 5 {
            break;
        }
        *visited += 1;
        let matched = stable_id
            .is_some_and(|expected| child.stable_id.as_deref() == Some(expected))
            || (stable_id.is_none()
                && name.is_some_and(|expected| child.name.as_deref() == Some(expected)));
        let matched = matched
            && control_type
                .is_none_or(|expected| child.role.to_snake_case().eq_ignore_ascii_case(expected));
        if matched {
            matches.push(child.clone());
        }
        collect_matching(
            &child,
            depth + 1,
            visited,
            matches,
            stable_id,
            name,
            control_type,
        )?;
    }
    Ok(())
}

fn requires_confirmation(element: &Element) -> bool {
    let label = format!(
        "{} {}",
        element.name.as_deref().unwrap_or_default(),
        element.stable_id.as_deref().unwrap_or_default()
    )
    .to_lowercase();
    RISK_TERMS.iter().any(|term| label.contains(term))
}

fn required_string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| anyhow::anyhow!("missing required string '{key}'"))
}

fn required_u32(args: &Value, key: &str) -> Result<u32> {
    args.get(key)
        .and_then(Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
        .ok_or_else(|| anyhow::anyhow!("missing required integer '{key}'"))
}
