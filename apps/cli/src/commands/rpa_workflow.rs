use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const WORKFLOW_VERSION: u32 = 1;
const MAX_STEPS: usize = 500;
const ALLOWED_ACTIONS: &[&str] = &[
    "rpa_windows",
    "rpa_launch",
    "rpa_inspect",
    "rpa_click",
    "rpa_click_at",
    "rpa_type_text",
    "rpa_press_key",
    "rpa_move_mouse",
    "rpa_drag",
    "rpa_scroll",
    "rpa_clipboard",
    "rpa_window_action",
    "rpa_wait_for",
    "rpa_screenshot",
];

static RECORDING_PATH: OnceLock<Mutex<Option<std::path::PathBuf>>> = OnceLock::new();

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Workflow {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default = "default_name")]
    pub name: String,
    #[serde(default)]
    pub steps: Vec<WorkflowStep>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowStep {
    #[serde(default)]
    pub id: Option<String>,
    pub action: String,
    #[serde(default = "empty_object")]
    pub args: Value,
    #[serde(default)]
    pub retries: u32,
    #[serde(default)]
    pub on_failure: Vec<WorkflowStep>,
    #[serde(default)]
    pub continue_on_error: bool,
}

fn default_version() -> u32 {
    WORKFLOW_VERSION
}

fn default_name() -> String {
    "未命名 RPA 流程".to_string()
}

fn empty_object() -> Value {
    json!({})
}

pub fn default_workflow(name: Option<&str>) -> Workflow {
    Workflow {
        version: WORKFLOW_VERSION,
        name: name.unwrap_or("未命名 RPA 流程").trim().to_string(),
        steps: Vec::new(),
    }
}

pub fn parse(value: Value) -> Result<Workflow> {
    let workflow: Workflow =
        serde_json::from_value(value).context("workflow must be a JSON object")?;
    validate(&workflow)?;
    Ok(workflow)
}

pub fn load(path: &Path) -> Result<Workflow> {
    let text = fs::read_to_string(path)
        .with_context(|| format!("failed to read workflow '{}'", path.display()))?;
    let value: Value = serde_json::from_str(&text)
        .with_context(|| format!("invalid workflow JSON '{}'", path.display()))?;
    parse(value)
}

pub fn save(path: &Path, workflow: &Workflow) -> Result<()> {
    validate(workflow)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| {
            format!("failed to create workflow directory '{}'", parent.display())
        })?;
    }
    let text = serde_json::to_string_pretty(workflow).context("failed to encode workflow JSON")?;
    fs::write(path, format!("{text}\n"))
        .with_context(|| format!("failed to write workflow '{}'", path.display()))
}

pub fn append(path: &Path, action: &str, args: Value) -> Result<Workflow> {
    let mut workflow = if path.exists() {
        load(path)?
    } else {
        default_workflow(None)
    };
    workflow.steps.push(WorkflowStep {
        id: Some(format!("step-{}", workflow.steps.len() + 1)),
        action: action.to_string(),
        args,
        retries: 0,
        on_failure: Vec::new(),
        continue_on_error: false,
    });
    save(path, &workflow)?;
    Ok(workflow)
}

pub fn start_recording(path: &Path) -> Result<Workflow> {
    let workflow = default_workflow(Some(
        path.file_stem()
            .and_then(|name| name.to_str())
            .unwrap_or("RPA 流程"),
    ));
    save(path, &workflow)?;
    let recording = RECORDING_PATH.get_or_init(|| Mutex::new(None));
    let mut active = recording.lock().unwrap_or_else(|error| error.into_inner());
    *active = Some(path.to_path_buf());
    Ok(workflow)
}

pub fn stop_recording() -> Option<std::path::PathBuf> {
    let recording = RECORDING_PATH.get_or_init(|| Mutex::new(None));
    let mut active = recording.lock().unwrap_or_else(|error| error.into_inner());
    active.take()
}

pub fn record_action(action: &str, mut args: Value) -> Result<Option<Workflow>> {
    let recording = RECORDING_PATH.get_or_init(|| Mutex::new(None));
    let active = recording.lock().unwrap_or_else(|error| error.into_inner());
    match active.as_deref() {
        Some(path) => {
            if let Some(object) = args.as_object_mut() {
                // Consent applies to the live interaction only and must never
                // silently authorize a later workflow replay.
                object.remove("user_confirmed");
                // Text fields can contain personal or confidential data.
                // Keep the recorded flow editable without persisting the text.
                if object.contains_key("text") {
                    object.insert("text".to_string(), Value::String(String::new()));
                }
            }
            append(path, action, args).map(Some)
        }
        None => Ok(None),
    }
}

pub fn validate(workflow: &Workflow) -> Result<()> {
    if workflow.version != WORKFLOW_VERSION {
        bail!(
            "unsupported workflow version {}; supported version is {}",
            workflow.version,
            WORKFLOW_VERSION
        );
    }
    if workflow.name.trim().is_empty() {
        bail!("workflow.name must not be empty");
    }
    if workflow.steps.len() > MAX_STEPS {
        bail!("workflow contains too many steps; maximum is {MAX_STEPS}");
    }
    for step in &workflow.steps {
        validate_step(step, 0)?;
    }
    Ok(())
}

fn validate_step(step: &WorkflowStep, depth: usize) -> Result<()> {
    if depth > 8 {
        bail!("workflow recovery nesting is too deep");
    }
    if !ALLOWED_ACTIONS.contains(&step.action.as_str()) {
        bail!(
            "unsupported workflow action '{}'; use an rpa_* action",
            step.action
        );
    }
    if !step.args.is_object() {
        bail!("workflow step '{}' args must be an object", step.action);
    }
    if step.retries > 5 {
        bail!("workflow retries cannot exceed 5");
    }
    if step.retries > 0
        && !matches!(
            step.action.as_str(),
            "rpa_windows" | "rpa_inspect" | "rpa_wait_for" | "rpa_screenshot"
        )
    {
        bail!(
            "automatic retries are limited to read-only observation actions; use on_failure recovery for '{}'",
            step.action
        );
    }
    for recovery in &step.on_failure {
        validate_step(recovery, depth + 1)?;
    }
    Ok(())
}

pub fn summary(workflow: &Workflow) -> Value {
    json!({
        "version": workflow.version,
        "name": workflow.name,
        "step_count": workflow.steps.len(),
        "steps": workflow.steps.iter().enumerate().map(|(index, step)| json!({
            "index": index,
            "id": step.id,
            "action": step.action,
            "retries": step.retries,
            "recovery_step_count": step.on_failure.len(),
            "continue_on_error": step.continue_on_error,
        })).collect::<Vec<_>>(),
    })
}

pub fn editor_html(workflow: &Workflow) -> Result<String> {
    validate(workflow)?;
    let encoded = serde_json::to_string(workflow)
        .context("failed to encode workflow for the editor")?
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026");
    Ok(format!(
        r#"<!doctype html>
<html lang="zh-CN">
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>RPA 流程编辑器</title>
<style>
body{{font:14px system-ui,sans-serif;max-width:1100px;margin:24px auto;padding:0 16px;color:#202124}}
textarea{{width:100%;min-height:420px;font:13px ui-monospace,monospace}}
button{{margin:8px 8px 8px 0;padding:7px 12px;cursor:pointer}}
.hint{{color:#5f6368}} .error{{color:#b00020;white-space:pre-wrap}}
</style>
<h1>RPA 流程编辑器</h1>
<p class="hint">编辑 JSON 后可保存下载，再通过 MCP 的 rpa_workflow_run 执行。高影响动作仍需要运行时确认。</p>
<textarea id="workflow"></textarea><br>
<button onclick="formatJson()">格式化</button>
<button onclick="downloadJson()">下载 JSON</button>
<div id="error" class="error"></div>
<script>
const initial = {encoded};
const area = document.getElementById('workflow');
area.value = JSON.stringify(initial, null, 2);
function formatJson() {{
  try {{ area.value = JSON.stringify(JSON.parse(area.value), null, 2); document.getElementById('error').textContent=''; }}
  catch (e) {{ document.getElementById('error').textContent=e; }}
}}
function downloadJson() {{
  try {{
    const data = JSON.stringify(JSON.parse(area.value), null, 2);
    const blob = new Blob([data + '\n'], {{type:'application/json'}});
    const a = document.createElement('a');
    a.href = URL.createObjectURL(blob); a.download = 'rpa-workflow.json'; a.click();
    URL.revokeObjectURL(a.href); document.getElementById('error').textContent='';
  }} catch (e) {{ document.getElementById('error').textContent=e; }}
}}
</script>
</html>
"#
    ))
}
