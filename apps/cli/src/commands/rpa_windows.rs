use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use uiautomation::core::{UIAutomation, UIElement, UITreeWalker};
use uiautomation::inputs::{Keyboard, Mouse};
use uiautomation::patterns::{
    UIInvokePattern, UIScrollPattern, UITextPattern, UIValuePattern, UIWindowPattern,
};
use uiautomation::screenshots::Screenshot;
use uiautomation::types::{Point, Rect, ScrollAmount, WindowVisualState};

const MAX_TREE_DEPTH: usize = 32;
const MAX_TREE_NODES: usize = 2_000;
const MAX_SELECTOR_SCAN: usize = 10_000;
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
        _ => bail!("unsupported Windows RPA action '{action}'"),
    }
}

fn new_automation() -> Result<UIAutomation> {
    UIAutomation::new().map_err(|err| anyhow::anyhow!("Windows UI Automation init failed: {err}"))
}

fn children(walker: &UITreeWalker, element: &UIElement) -> Vec<UIElement> {
    walker.get_children(element).unwrap_or_default()
}

fn top_level_windows(automation: &UIAutomation) -> Result<Vec<UIElement>> {
    let root = automation
        .get_root_element()
        .map_err(|err| anyhow::anyhow!("failed to access Windows desktop: {err}"))?;
    let walker = automation
        .get_control_view_walker()
        .map_err(|err| anyhow::anyhow!("failed to create UIA control walker: {err}"))?;
    Ok(children(&walker, &root)
        .into_iter()
        .filter(|element| {
            element
                .get_control_type()
                .is_ok_and(|kind| format!("{kind:?}") == "Window")
        })
        .collect())
}

fn window_json(element: &UIElement) -> Value {
    json!({
        "process_id": element.get_process_id().ok(),
        "title": element.get_name().unwrap_or_default(),
        "class_name": element.get_classname().unwrap_or_default(),
        "is_offscreen": element.is_offscreen().unwrap_or(true),
        "runtime_id": element.get_runtime_id().unwrap_or_default(),
    })
}

fn list_windows() -> Result<Value> {
    let automation = new_automation()?;
    let windows = top_level_windows(&automation)?
        .into_iter()
        .filter(|element| !element.is_offscreen().unwrap_or(true))
        .filter_map(|element| {
            let title = element.get_name().unwrap_or_default();
            (!title.trim().is_empty()).then(|| window_json(&element))
        })
        .collect::<Vec<_>>();
    Ok(json!({ "ok": true, "windows": windows }))
}

fn launch(args: &Value) -> Result<Value> {
    let application = required_string(args, "application")?;
    let app_name = application
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(application)
        .to_ascii_lowercase();
    if matches!(
        app_name.as_str(),
        "cmd"
            | "cmd.exe"
            | "powershell"
            | "powershell.exe"
            | "pwsh"
            | "pwsh.exe"
            | "wscript"
            | "wscript.exe"
            | "cscript"
            | "cscript.exe"
            | "mshta"
            | "mshta.exe"
            | "rundll32"
            | "rundll32.exe"
            | "regsvr32"
            | "regsvr32.exe"
    ) {
        bail!(
            "launching command shells and script-host executables is disabled; launch a target application directly"
        );
    }
    let extra_args = args
        .get("args")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or_else(|| anyhow::anyhow!("every item in 'args' must be a string"))
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?
        .unwrap_or_default();

    let child = Command::new(application)
        .args(extra_args)
        .spawn()
        .with_context(|| format!("failed to launch application '{application}'"))?;
    let process_id = child.id();

    let automation = new_automation()?;
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut found = Vec::new();
    while Instant::now() < deadline {
        found = top_level_windows(&automation)?
            .into_iter()
            .filter(|element| element.get_process_id().ok() == Some(process_id))
            .filter(|element| !element.is_offscreen().unwrap_or(true))
            .collect();
        if !found.is_empty() {
            break;
        }
        thread::sleep(Duration::from_millis(250));
    }

    if found.is_empty() {
        return Ok(json!({
            "ok": true,
            "process_id": process_id,
            "application": application,
            "message": "Application started, but no visible UI Automation window was detected within 15 seconds. It may use another process or expose no accessible window."
        }));
    }
    if found.len() > 1 {
        return Ok(json!({
            "ok": true,
            "process_id": process_id,
            "application": application,
            "windows": found.iter().map(window_json).collect::<Vec<_>>(),
            "message": "Application started. Pass window_title to select one window."
        }));
    }
    let window = &found[0];
    let tree = inspect_window(window, 4, 150);
    Ok(json!({
        "ok": true,
        "process_id": process_id,
        "application": application,
        "window": window_json(window),
        "ui": tree,
    }))
}

fn inspect(args: &Value) -> Result<Value> {
    let process_id = required_u32(args, "process_id")?;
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
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        process_id,
        args.get("window_title").and_then(Value::as_str),
    )?;
    Ok(json!({
        "ok": true,
        "window": window_json(&window),
        "ui": inspect_window(&window, max_depth, max_nodes),
    }))
}

fn click(args: &Value) -> Result<Value> {
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let selector = required_object(args, "selector")?;
    let element = find_element(&automation, &window, selector)?;
    if !element.is_enabled().unwrap_or(false) {
        bail!("the selected UI element is disabled");
    }
    if element.is_offscreen().unwrap_or(true) {
        bail!(
            "the selected UI element is off-screen; inspect the current window and navigate first"
        );
    }
    if requires_confirmation(&element)
        && !args
            .get("user_confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        bail!(
            "this control appears to trigger a consequential action; show the exact target and effect to the user, obtain explicit confirmation, then retry with user_confirmed=true"
        );
    }

    if let Ok(pattern) = element.get_pattern::<UIInvokePattern>() {
        pattern
            .invoke()
            .map_err(|err| anyhow::anyhow!("UI Automation invoke failed: {err}"))?;
    } else {
        element
            .click()
            .map_err(|err| anyhow::anyhow!("UI Automation click failed: {err}"))?;
    }
    thread::sleep(Duration::from_millis(250));
    Ok(action_result(&window, &element, "click"))
}

fn click_at(args: &Value) -> Result<Value> {
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let x = required_u32(args, "x")?;
    let y = required_u32(args, "y")?;
    let rect = window
        .get_bounding_rectangle()
        .map_err(|err| anyhow::anyhow!("failed to read window bounds: {err}"))?;
    let width = rect.get_right() - rect.get_left();
    let height = rect.get_bottom() - rect.get_top();
    if x >= width as u32 || y >= height as u32 {
        bail!(
            "screenshot coordinates are outside the selected window (width={width}, height={height})"
        );
    }
    let screen_x = rect
        .get_left()
        .checked_add(x as i32)
        .context("screenshot x coordinate is out of range")?;
    let screen_y = rect
        .get_top()
        .checked_add(y as i32)
        .context("screenshot y coordinate is out of range")?;
    let point = Point::new(screen_x, screen_y);
    window
        .set_focus()
        .map_err(|err| anyhow::anyhow!("failed to focus the selected application window: {err}"))?;
    let target = automation.element_from_point(point).map_err(|err| {
        anyhow::anyhow!("failed to inspect the UI Automation target at that point: {err}")
    })?;
    if target.get_process_id().ok() != window.get_process_id().ok() {
        bail!(
            "the screenshot coordinate does not resolve to a control in the selected application; refusing to click another window"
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

    Mouse::new()
        .click(&point)
        .map_err(|err| anyhow::anyhow!("screenshot-coordinate mouse click failed: {err}"))?;
    thread::sleep(Duration::from_millis(250));
    Ok(json!({
        "ok": true,
        "action": "click_at",
        "coordinates": { "x": x, "y": y, "coordinate_space": "selected window screenshot pixels" },
        "target": element_json(&target),
        "window": window_json(&window),
        "ui": inspect_window(&window, 6, 350),
    }))
}

fn requires_confirmation(element: &UIElement) -> bool {
    let label = format!(
        "{} {}",
        element.get_name().unwrap_or_default(),
        element.get_automation_id().unwrap_or_default()
    )
    .to_lowercase();
    RISK_TERMS.iter().any(|term| label.contains(term))
}

fn type_text(args: &Value) -> Result<Value> {
    let text = required_string(args, "text")?;
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let selector = required_object(args, "selector")?;
    let element = find_element(&automation, &window, selector)?;
    if element.is_password().unwrap_or(false) {
        bail!(
            "typing into password controls is disabled; have the user enter credentials directly"
        );
    }
    if !element.is_enabled().unwrap_or(false) {
        bail!("the selected UI element is disabled");
    }
    if let Ok(pattern) = element.get_pattern::<UIValuePattern>() {
        if !pattern.is_readonly().unwrap_or(true) {
            pattern
                .set_value(text)
                .map_err(|err| anyhow::anyhow!("UI Automation value assignment failed: {err}"))?;
        } else {
            bail!("the selected UI element is read-only");
        }
    } else {
        element
            .send_text(text, 1)
            .map_err(|err| anyhow::anyhow!("UI Automation text input failed: {err}"))?;
    }
    thread::sleep(Duration::from_millis(150));
    Ok(action_result(&window, &element, "type_text"))
}

fn press_key(args: &Value) -> Result<Value> {
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let key = required_string(args, "key")?;
    let key_token = windows_key_token(key)?;
    let modifiers = args
        .get("modifiers")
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
                        "ctrl" | "control" => Ok("{ctrl}"),
                        "alt" => Ok("{alt}"),
                        "shift" => Ok("{shift}"),
                        "meta" | "win" => Ok("{win}"),
                        _ => bail!("modifiers may contain only Ctrl, Alt, Shift, or Meta"),
                    }
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?
        .unwrap_or_default();
    if requires_key_confirmation(key, &modifiers)
        && !args
            .get("user_confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        bail!(
            "this key may submit, delete, or close content; obtain explicit user confirmation before retrying with user_confirmed=true"
        );
    }
    window
        .set_focus()
        .map_err(|err| anyhow::anyhow!("failed to focus the selected application window: {err}"))?;
    let chord = format!("{}{key_token}", modifiers.join(""));
    Keyboard::new()
        .send_keys(&chord)
        .map_err(|err| anyhow::anyhow!("Windows key input failed: {err}"))?;
    thread::sleep(Duration::from_millis(150));
    Ok(action_result(&window, &window, "press_key"))
}

fn windows_key_token(key: &str) -> Result<String> {
    let token = match key.to_ascii_lowercase().as_str() {
        "enter" => "{enter}".to_string(),
        "escape" => "{esc}".to_string(),
        "backspace" => "{backspace}".to_string(),
        "tab" => "{tab}".to_string(),
        "space" => " ".to_string(),
        "delete" => "{delete}".to_string(),
        "insert" => "{insert}".to_string(),
        "up" => "{up}".to_string(),
        "down" => "{down}".to_string(),
        "left" => "{left}".to_string(),
        "right" => "{right}".to_string(),
        "home" => "{home}".to_string(),
        "end" => "{end}".to_string(),
        "page_up" => "{pgup}".to_string(),
        "page_down" => "{pgdn}".to_string(),
        value if value.len() == 1 && value.as_bytes()[0].is_ascii_alphanumeric() => {
            value.to_string()
        }
        value
            if value
                .strip_prefix('f')
                .and_then(|digits| digits.parse::<u8>().ok())
                .is_some_and(|n| (1..=12).contains(&n)) =>
        {
            format!("{{{value}}}")
        }
        _ => bail!(
            "unsupported key; use letters, digits, F1-F12, Enter, Escape, Tab, Space, Backspace, Delete, arrows, Home, End, PageUp, or PageDown"
        ),
    };
    Ok(token)
}

fn requires_key_confirmation(key: &str, modifiers: &[&str]) -> bool {
    key.eq_ignore_ascii_case("enter")
        || key.eq_ignore_ascii_case("delete")
        || key.eq_ignore_ascii_case("backspace")
        || (modifiers
            .iter()
            .any(|modifier| matches!(*modifier, "{ctrl}" | "{alt}" | "{win}"))
            && (matches!(key.to_ascii_lowercase().as_str(), "q" | "w")
                || key.eq_ignore_ascii_case("f4")))
}

fn window_point(window: &UIElement, x: u32, y: u32) -> Result<Point> {
    let rect = window
        .get_bounding_rectangle()
        .map_err(|err| anyhow::anyhow!("failed to read window bounds: {err}"))?;
    let width = rect.get_right() - rect.get_left();
    let height = rect.get_bottom() - rect.get_top();
    if x >= width as u32 || y >= height as u32 {
        bail!(
            "window coordinates are outside the selected window (width={width}, height={height})"
        );
    }
    Ok(Point::new(
        rect.get_left()
            .checked_add(x as i32)
            .context("x coordinate is out of range")?,
        rect.get_top()
            .checked_add(y as i32)
            .context("y coordinate is out of range")?,
    ))
}

fn move_mouse(args: &Value) -> Result<Value> {
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let point = window_point(&window, required_u32(args, "x")?, required_u32(args, "y")?)?;
    window.set_focus()?;
    Mouse::set_cursor_pos(&point)
        .map_err(|err| anyhow::anyhow!("Windows mouse movement failed: {err}"))?;
    Ok(json!({
        "ok": true,
        "action": "move_mouse",
        "coordinates": { "x": args["x"], "y": args["y"], "coordinate_space": "selected window pixels" },
        "window": window_json(&window),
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
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let from = window_point(
        &window,
        required_u32(args, "from_x")?,
        required_u32(args, "from_y")?,
    )?;
    let to = window_point(
        &window,
        required_u32(args, "to_x")?,
        required_u32(args, "to_y")?,
    )?;
    window.set_focus()?;
    let mouse = Mouse::new();
    mouse.move_to(&from)?;
    mouse
        .drag_to(uiautomation::inputs::MouseButton::LEFT, &to)
        .map_err(|err| anyhow::anyhow!("Windows mouse drag failed: {err}"))?;
    thread::sleep(Duration::from_millis(250));
    Ok(json!({
        "ok": true,
        "action": "drag",
        "from": { "x": args["from_x"], "y": args["from_y"] },
        "to": { "x": args["to_x"], "y": args["to_y"] },
        "window": window_json(&window),
        "ui": inspect_window(&window, 6, 350),
    }))
}

fn scroll(args: &Value) -> Result<Value> {
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let selector = required_object(args, "selector")?;
    let target = find_element(&automation, &window, selector)?;
    let direction = required_string(args, "direction")?;
    let amount = match direction.to_ascii_lowercase().as_str() {
        "up" => ScrollAmount::LargeDecrement,
        "down" => ScrollAmount::LargeIncrement,
        "left" => ScrollAmount::LargeDecrement,
        "right" => ScrollAmount::LargeIncrement,
        _ => bail!("direction must be up, down, left, or right"),
    };
    let pattern = target.get_pattern::<UIScrollPattern>().map_err(|err| {
        anyhow::anyhow!("selected control does not expose a scroll pattern: {err}")
    })?;
    let (horizontal, vertical) = match direction.to_ascii_lowercase().as_str() {
        "left" => (amount, ScrollAmount::NoAmount),
        "right" => (amount, ScrollAmount::NoAmount),
        _ => (ScrollAmount::NoAmount, amount),
    };
    pattern
        .scroll(horizontal, vertical)
        .map_err(|err| anyhow::anyhow!("Windows accessibility scroll failed: {err}"))?;
    thread::sleep(Duration::from_millis(250));
    Ok(action_result(&window, &target, "scroll"))
}

fn clipboard(args: &Value) -> Result<Value> {
    let operation = required_string(args, "operation")?;
    if matches!(operation.to_ascii_lowercase().as_str(), "cut" | "paste")
        && !args
            .get("user_confirmed")
            .and_then(Value::as_bool)
            .unwrap_or(false)
    {
        bail!(
            "cut and paste can alter application content; obtain explicit user confirmation before retrying with user_confirmed=true"
        );
    }
    let (key, modifiers) = match operation.to_ascii_lowercase().as_str() {
        "copy" => ("c", "{ctrl}"),
        "cut" => ("x", "{ctrl}"),
        "paste" => ("v", "{ctrl}"),
        _ => bail!("operation must be copy, cut, or paste"),
    };
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    window.set_focus()?;
    Keyboard::new()
        .send_keys(&format!("{modifiers}{key}"))
        .map_err(|err| anyhow::anyhow!("Windows clipboard shortcut failed: {err}"))?;
    thread::sleep(Duration::from_millis(150));
    Ok(action_result(&window, &window, "clipboard"))
}

fn window_action(args: &Value) -> Result<Value> {
    let operation = required_string(args, "operation")?;
    if !args
        .get("user_confirmed")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        && matches!(
            operation.to_ascii_lowercase().as_str(),
            "close" | "minimize"
        )
    {
        bail!("closing or minimizing an application requires explicit user confirmation");
    }
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let pattern = window.get_pattern::<UIWindowPattern>().map_err(|err| {
        anyhow::anyhow!("selected window does not expose a window pattern: {err}")
    })?;
    match operation.to_ascii_lowercase().as_str() {
        "close" => pattern.close()?,
        "minimize" => pattern.set_window_visual_state(WindowVisualState::Minimized)?,
        "maximize" => pattern.set_window_visual_state(WindowVisualState::Maximized)?,
        "restore" => pattern.set_window_visual_state(WindowVisualState::Normal)?,
        _ => bail!("operation must be close, minimize, maximize, or restore"),
    }
    thread::sleep(Duration::from_millis(250));
    Ok(json!({ "ok": true, "action": "window_action", "operation": operation }))
}

fn wait_for(args: &Value) -> Result<Value> {
    let timeout_ms = args
        .get("timeout_ms")
        .and_then(Value::as_u64)
        .unwrap_or(10_000)
        .clamp(100, 60_000);
    let selector = required_object(args, "selector")?.clone();
    let automation = new_automation()?;
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        let window = find_window(
            &automation,
            required_u32(args, "process_id")?,
            args.get("window_title").and_then(Value::as_str),
        )?;
        match find_element(&automation, &window, &selector) {
            Ok(element)
                if element.is_enabled().unwrap_or(false)
                    && !element.is_offscreen().unwrap_or(true) =>
            {
                return Ok(json!({
                    "ok": true,
                    "action": "wait_for",
                    "elapsed_ms": timeout_ms.saturating_sub(deadline.saturating_duration_since(Instant::now()).as_millis() as u64),
                    "target": element_json(&element),
                    "window": window_json(&window),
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
    let automation = new_automation()?;
    let window = find_window(
        &automation,
        required_u32(args, "process_id")?,
        args.get("window_title").and_then(Value::as_str),
    )?;
    let rect = window
        .get_bounding_rectangle()
        .map_err(|err| anyhow::anyhow!("failed to read window bounds: {err}"))?;
    let image = Screenshot::capture_rect(Rect::new(
        rect.get_left(),
        rect.get_top(),
        rect.get_right(),
        rect.get_bottom(),
    ))
    .map_err(|err| anyhow::anyhow!("failed to capture window screenshot: {err}"))?;
    let rgba = image.to_rgba();
    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(
            std::io::Cursor::new(&mut png_bytes),
            rgba.width(),
            rgba.height(),
        );
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .context("failed to create screenshot PNG")?;
        writer
            .write_image_data(rgba.pixels())
            .context("failed to encode screenshot PNG")?;
        writer
            .finish()
            .context("failed to finalize screenshot PNG")?;
    }

    Ok(json!({
        "ok": true,
        "window": window_json(&window),
        "_mcp_image": {
            "mime_type": "image/png",
            "data": base64::Engine::encode(&base64::engine::general_purpose::STANDARD, png_bytes)
        }
    }))
}

fn action_result(window: &UIElement, element: &UIElement, action: &str) -> Value {
    json!({
        "ok": true,
        "action": action,
        "target": element_json(element),
        "window": window_json(window),
        "ui": inspect_window(window, 6, 350),
    })
}

fn find_window(
    automation: &UIAutomation,
    process_id: u32,
    title: Option<&str>,
) -> Result<UIElement> {
    let mut matches = top_level_windows(automation)?
        .into_iter()
        .filter(|element| element.get_process_id().ok() == Some(process_id))
        .filter(|element| !element.is_offscreen().unwrap_or(true))
        .filter(|element| {
            title.is_none_or(|expected| element.get_name().is_ok_and(|name| name == expected))
        })
        .collect::<Vec<_>>();
    match matches.len() {
        0 => bail!(
            "no visible window found for process_id={process_id}; call rpa_windows and inspect the current process"
        ),
        1 => Ok(matches.remove(0)),
        _ => bail!(
            "process_id={process_id} has multiple visible windows; pass the exact window_title returned by rpa_windows"
        ),
    }
}

fn find_element(
    automation: &UIAutomation,
    window: &UIElement,
    selector: &Value,
) -> Result<UIElement> {
    let runtime_id = selector
        .get("runtime_id")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|v| {
                    v.as_i64()
                        .and_then(|n| i32::try_from(n).ok())
                        .ok_or_else(|| {
                            anyhow::anyhow!("selector.runtime_id must contain 32-bit integers")
                        })
                })
                .collect::<Result<Vec<_>>>()
        })
        .transpose()?;
    let automation_id = selector.get("automation_id").and_then(Value::as_str);
    let name = selector.get("name").and_then(Value::as_str);
    let control_type = selector.get("control_type").and_then(Value::as_str);
    if runtime_id.is_none() && automation_id.is_none() && name.is_none() {
        bail!("selector must include runtime_id, automation_id, or name");
    }

    let walker = automation
        .get_control_view_walker()
        .map_err(|err| anyhow::anyhow!("failed to create UIA control walker: {err}"))?;
    let mut matches = Vec::new();
    let mut visited = 0usize;
    collect_matching(
        &walker,
        window,
        0,
        &mut visited,
        &mut matches,
        runtime_id.as_deref(),
        automation_id,
        name,
        control_type,
    );
    match matches.len() {
        0 => bail!(
            "selector did not match an element in the current window; inspect the UI again because the tree may have changed"
        ),
        1 => Ok(matches.remove(0)),
        count => bail!(
            "selector matched {count} elements; use the runtime_id from the latest rpa_inspect result"
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn collect_matching(
    walker: &UITreeWalker,
    parent: &UIElement,
    depth: usize,
    visited: &mut usize,
    matches: &mut Vec<UIElement>,
    runtime_id: Option<&[i32]>,
    automation_id: Option<&str>,
    name: Option<&str>,
    control_type: Option<&str>,
) {
    if depth > MAX_TREE_DEPTH || *visited >= MAX_SELECTOR_SCAN {
        return;
    }
    for child in children(walker, parent) {
        if *visited >= MAX_SELECTOR_SCAN {
            return;
        }
        *visited += 1;
        let selector_matches = if let Some(expected) = runtime_id {
            child
                .get_runtime_id()
                .is_ok_and(|actual| actual.as_slice() == expected)
        } else {
            (automation_id.is_some() || name.is_some())
                && automation_id.is_none_or(|expected| {
                    child
                        .get_automation_id()
                        .is_ok_and(|actual| actual == expected)
                })
                && name
                    .is_none_or(|expected| child.get_name().is_ok_and(|actual| actual == expected))
        };
        let matched = selector_matches
            && control_type.is_none_or(|expected| {
                child
                    .get_control_type()
                    .is_ok_and(|actual| format!("{actual:?}").eq_ignore_ascii_case(expected))
            });
        if matched {
            matches.push(child.clone());
        }
        collect_matching(
            walker,
            &child,
            depth + 1,
            visited,
            matches,
            runtime_id,
            automation_id,
            name,
            control_type,
        );
    }
}

fn inspect_window(window: &UIElement, max_depth: usize, max_nodes: usize) -> Value {
    let automation = match new_automation() {
        Ok(automation) => automation,
        Err(err) => return json!({ "error": err.to_string() }),
    };
    let walker = match automation.get_control_view_walker() {
        Ok(walker) => walker,
        Err(err) => return json!({ "error": err.to_string() }),
    };
    let mut count = 0usize;
    let mut truncated = false;
    let children = inspect_children(
        &walker,
        window,
        0,
        max_depth,
        max_nodes,
        &mut count,
        &mut truncated,
    );
    json!({
        "root": element_json(window),
        "children": children,
        "node_count": count,
        "truncated": truncated,
        "limits": { "max_depth": max_depth, "max_nodes": max_nodes },
    })
}

fn inspect_children(
    walker: &UITreeWalker,
    parent: &UIElement,
    depth: usize,
    max_depth: usize,
    max_nodes: usize,
    count: &mut usize,
    truncated: &mut bool,
) -> Vec<Value> {
    let mut result = Vec::new();
    for child in children(walker, parent) {
        if *count >= max_nodes {
            *truncated = true;
            break;
        }
        *count += 1;
        let mut node = element_json(&child);
        if depth < max_depth {
            let descendants = inspect_children(
                walker,
                &child,
                depth + 1,
                max_depth,
                max_nodes,
                count,
                truncated,
            );
            if !descendants.is_empty() {
                node["children"] = json!(descendants);
            }
        } else if !children(walker, &child).is_empty() {
            *truncated = true;
        }
        result.push(node);
    }
    result
}

fn element_json(element: &UIElement) -> Value {
    let bounds = element.get_bounding_rectangle().ok();
    let runtime_id = element.get_runtime_id().unwrap_or_default();
    let password = element.is_password().unwrap_or(false);
    let text_value = if password {
        None
    } else {
        element
            .get_pattern::<UIValuePattern>()
            .and_then(|pattern| pattern.get_value())
            .ok()
            .or_else(|| {
                element
                    .get_pattern::<UITextPattern>()
                    .and_then(|pattern| pattern.get_document_range())
                    .and_then(|range| range.get_text(2_000))
                    .ok()
            })
            .filter(|value| !value.is_empty())
            .map(|value| value.chars().take(2_000).collect::<String>())
    };
    json!({
        "runtime_id": runtime_id,
        "name": element.get_name().unwrap_or_default(),
        "text": text_value,
        "automation_id": element.get_automation_id().unwrap_or_default(),
        "control_type": element.get_control_type().map(|kind| format!("{kind:?}")).unwrap_or_default(),
        "localized_control_type": element.get_localized_control_type().unwrap_or_default(),
        "class_name": element.get_classname().unwrap_or_default(),
        "process_id": element.get_process_id().ok(),
        "enabled": element.is_enabled().unwrap_or(false),
        "offscreen": element.is_offscreen().unwrap_or(true),
        "password": password,
        "bounds": bounds.map(|rect| json!({
            "left": rect.get_left(),
            "top": rect.get_top(),
            "right": rect.get_right(),
            "bottom": rect.get_bottom(),
        })),
    })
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

fn required_object<'a>(args: &'a Value, key: &str) -> Result<&'a Value> {
    args.get(key)
        .filter(|value| value.is_object())
        .ok_or_else(|| anyhow::anyhow!("missing required object '{key}'"))
}
