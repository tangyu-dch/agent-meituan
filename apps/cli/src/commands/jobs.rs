//! Background acquisition pipeline shared by CLI clients, Skills and REST.
//! Regular acquisition has one lane; export timers and per-account analysis
//! execute independently and do not hold that lane.
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use meituan_session::{now_epoch_secs, validate_profile_name};
use meituan_storage::load_builtin_manifest_value;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::{Semaphore, watch};
use tokio::task::JoinSet;

use super::analyze::preset_report_value;
use super::export_task::{self, ExportContext, Progress};
use super::serve::{ServerState, SyncApiReq, execute_sync_request};
use crate::cli::{AnalyzeReportKind, JobsArgs, JobsCommand};

fn default_true() -> bool {
    true
}
fn default_interval() -> u64 {
    10_000
}
fn default_timeout() -> u64 {
    1_800
}

#[derive(Clone, Deserialize, Serialize)]
struct StoreScopeEntry {
    profile: String,
    poi_id: String,
    store_name: String,
    #[serde(default)]
    brand_name: Option<String>,
    #[serde(default = "default_true")]
    include_report: bool,
}

#[derive(Clone, Deserialize, Serialize)]
pub(crate) struct JobRequest {
    profiles: Vec<String>,
    sync: SyncApiReq,
    #[serde(default = "default_true")]
    analyze: bool,
    #[serde(default)]
    date: Option<String>,
    #[serde(default = "default_interval")]
    poll_interval_ms: u64,
    #[serde(default = "default_timeout")]
    export_timeout_secs: u64,
    #[serde(default)]
    store_scope: Vec<StoreScopeEntry>,
}

#[derive(Clone, Serialize, Deserialize)]
struct TargetState {
    name: String,
    export: bool,
    status: String,
    #[serde(default)]
    polls: u32,
    next_poll_at: Option<f64>,
    error: Option<String>,
    result: Option<Value>,
}

#[derive(Clone, Serialize, Deserialize)]
struct AccountState {
    profile: String,
    status: String,
    targets: Vec<TargetState>,
    report_file: Option<String>,
    report_markdown: Option<String>,
    error: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct JobSnapshot {
    id: String,
    status: String,
    created_at: f64,
    updated_at: f64,
    accounts: Vec<AccountState>,
}

#[derive(Deserialize)]
struct PruneRequest {
    #[serde(default = "default_retention_days")]
    older_than_days: u64,
    #[serde(default)]
    confirm: bool,
}

fn default_retention_days() -> u64 {
    30
}

struct ActiveJob {
    cancel: watch::Sender<bool>,
    profiles: Vec<String>,
}

pub(crate) struct JobManager {
    root: PathBuf,
    active: Mutex<HashMap<String, ActiveJob>>,
    acquisition: Arc<Semaphore>,
    network: Arc<Semaphore>,
    analysis: Arc<Semaphore>,
}

/// Replace rather than partially overwrite state, so interrupted writes do not
/// turn a previously valid checkpoint into truncated JSON.
pub(crate) fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    fs::create_dir_all(path.parent().context("state path has no parent")?)?;
    let temp = path.with_extension("tmp");
    fs::write(&temp, serde_json::to_vec_pretty(value)?)?;
    fs::rename(&temp, path)?;
    Ok(())
}

impl JobManager {
    pub fn new(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            active: Mutex::new(HashMap::new()),
            acquisition: Arc::new(Semaphore::new(1)),
            network: Arc::new(Semaphore::new(4)),
            analysis: Arc::new(Semaphore::new(2)),
        })
    }

    fn dir(&self, id: &str) -> Result<PathBuf> {
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
            bail!("invalid job id");
        }
        Ok(self.root.join(id))
    }

    fn snapshot(&self, id: &str) -> Result<JobSnapshot> {
        let path = self.dir(id)?.join("state.json");
        let mut snapshot: JobSnapshot =
            serde_json::from_slice(&fs::read(&path).context("job not found")?)?;
        let active = self.active.lock().unwrap();
        if matches!(snapshot.status.as_str(), "queued" | "running") && !active.contains_key(id) {
            snapshot.status = "interrupted".into();
            snapshot.updated_at = now_epoch_secs();
            write_json(&path, &snapshot)?;
        }
        Ok(snapshot)
    }

    fn prune(&self, request: PruneRequest) -> Result<Value> {
        if request.older_than_days == 0 || request.older_than_days > 3650 {
            bail!("older_than_days must be in 1..=3650");
        }
        let cutoff = now_epoch_secs() - (request.older_than_days as f64 * 86_400.0);
        let active = self.active.lock().unwrap();
        let mut candidates = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if active.contains_key(&id) {
                continue;
            }
            let Ok(snapshot) = (|| -> Result<JobSnapshot> {
                Ok(serde_json::from_slice(&fs::read(
                    self.dir(&id)?.join("state.json"),
                )?)?)
            })() else {
                continue;
            };
            if matches!(snapshot.status.as_str(), "completed" | "cancelled")
                && snapshot.updated_at < cutoff
            {
                candidates.push((id, snapshot.updated_at));
            }
        }
        let mut removed = Vec::new();
        if request.confirm {
            for (id, _) in &candidates {
                let root = self.root.canonicalize()?;
                let target = self.dir(id)?.canonicalize()?;
                if target != root.join(id) {
                    bail!("refusing to prune a job outside its expected directory");
                }
                fs::remove_dir_all(&target)?;
                removed.push(id.clone());
            }
        }
        Ok(json!({
            "ok": true,
            "dry_run": !request.confirm,
            "older_than_days": request.older_than_days,
            "candidates": candidates.iter().map(|(id, updated_at)| json!({"id": id, "updated_at": updated_at})).collect::<Vec<_>>(),
            "removed": removed,
        }))
    }

    pub async fn handle(
        self: &Arc<Self>,
        method: &str,
        path: &str,
        body: &[u8],
        state: &ServerState,
    ) -> Result<(u16, Value)> {
        let rest = path
            .trim_start_matches("/api/v1/jobs")
            .trim_start_matches('/');
        match (method, rest) {
            ("POST", "prune") => {
                let request: PruneRequest = if body.is_empty() {
                    PruneRequest {
                        older_than_days: default_retention_days(),
                        confirm: false,
                    }
                } else {
                    serde_json::from_slice(body).context("invalid prune request")?
                };
                Ok((200, self.prune(request)?))
            }
            ("POST", "") => {
                let mut request: JobRequest =
                    serde_json::from_slice(body).context("invalid job plan")?;
                let targets = prepare_targets(&mut request, state)?;
                let id = format!(
                    "{}-{}",
                    (now_epoch_secs() * 1000.0) as u64,
                    random_suffix()?
                );
                let snapshot = JobSnapshot {
                    id: id.clone(),
                    status: "queued".into(),
                    created_at: now_epoch_secs(),
                    updated_at: now_epoch_secs(),
                    accounts: request
                        .profiles
                        .iter()
                        .map(|profile| AccountState {
                            profile: profile.clone(),
                            status: "queued".into(),
                            targets: targets
                                .iter()
                                .map(|t| TargetState {
                                    name: target_name(t),
                                    export: is_export(t),
                                    status: "queued".into(),
                                    polls: 0,
                                    next_poll_at: None,
                                    error: None,
                                    result: None,
                                })
                                .collect(),
                            report_file: None,
                            report_markdown: None,
                            error: None,
                        })
                        .collect(),
                };
                // Reserve profiles before writing files or launching upstream work.
                let mut active = self.active.lock().unwrap();
                check_profiles_available(&active, &request.profiles)?;
                let (cancel, rx) = watch::channel(false);
                let dir = self.dir(&id)?;
                write_json(&dir.join("request.json"), &request)?;
                write_json(&dir.join("state.json"), &snapshot)?;
                active.insert(
                    id.clone(),
                    ActiveJob {
                        cancel,
                        profiles: request.profiles.clone(),
                    },
                );
                drop(active);
                self.launch(request, snapshot.clone(), targets, state.clone(), rx);
                Ok((202, json!({"ok": true, "job": snapshot})))
            }
            ("GET", "") => {
                let mut snapshots = Vec::new();
                for entry in fs::read_dir(&self.root)? {
                    let entry = entry?;
                    if entry.file_type()?.is_dir()
                        && let Some(id) = entry.file_name().to_str()
                        && let Ok(snapshot) = self.snapshot(id)
                    {
                        snapshots.push(snapshot);
                    }
                }
                snapshots.sort_by(|a, b| b.created_at.total_cmp(&a.created_at));
                Ok((200, json!({"ok": true, "jobs": snapshots})))
            }
            ("GET", id) if !id.contains('/') => {
                Ok((200, json!({"ok": true, "job": self.snapshot(id)?})))
            }
            ("POST", rest) if rest.ends_with("/cancel") => {
                let id = rest.trim_end_matches("/cancel");
                if let Some(active) = self.active.lock().unwrap().get(id) {
                    active.cancel.send_replace(true);
                } else {
                    bail!("job is not running");
                }
                Ok((202, json!({"ok": true, "id": id, "cancel_requested": true})))
            }
            ("POST", rest) if rest.ends_with("/resume") => {
                let id = rest.trim_end_matches("/resume");
                let mut active = self.active.lock().unwrap();
                if active.contains_key(id) {
                    bail!("job is already running");
                }
                let state_path = self.dir(id)?.join("state.json");
                let mut snapshot: JobSnapshot =
                    serde_json::from_slice(&fs::read(&state_path).context("job not found")?)?;
                if matches!(snapshot.status.as_str(), "completed" | "queued" | "running") {
                    bail!("job is completed or already running");
                }
                let mut request: JobRequest =
                    serde_json::from_slice(&fs::read(self.dir(id)?.join("request.json"))?)?;
                let targets = prepare_targets(&mut request, state)?;
                check_profiles_available(&active, &request.profiles)?;
                let (cancel, rx) = watch::channel(false);
                snapshot.status = "queued".into();
                snapshot.updated_at = now_epoch_secs();
                write_json(&state_path, &snapshot)?;
                active.insert(
                    id.to_string(),
                    ActiveJob {
                        cancel,
                        profiles: request.profiles.clone(),
                    },
                );
                drop(active);
                self.launch(request, snapshot.clone(), targets, state.clone(), rx);
                Ok((202, json!({"ok": true, "job": snapshot})))
            }
            _ => bail!("unknown job route"),
        }
    }

    fn launch(
        self: &Arc<Self>,
        request: JobRequest,
        snapshot: JobSnapshot,
        targets: Vec<Value>,
        state: ServerState,
        mut cancel: watch::Receiver<bool>,
    ) {
        let manager = Arc::clone(self);
        tokio::spawn(async move {
            let id = snapshot.id.clone();
            let progress = Arc::new(JobProgress {
                path: manager.dir(&id).unwrap().join("state.json"),
                snapshot: Mutex::new(snapshot),
            });
            let result = tokio::select! {
                result = manager.execute(&request, &targets, &state, &progress) => Some(result),
                _ = cancel.changed() => None,
            };
            // Removing the execution future drops its JoinSets and aborts local
            // polling/analysis. Already submitted upstream exports can still run.
            progress.update(|s| {
                s.status = match result {
                    None => "cancelled".into(),
                    Some(Err(ref err)) => {
                        for account in &mut s.accounts {
                            if account.status != "completed" {
                                account.error = Some(format!("{err:#}"));
                            }
                        }
                        "failed".into()
                    }
                    Some(Ok(())) if s.accounts.iter().any(|a| a.status == "failed") => {
                        "failed".into()
                    }
                    Some(Ok(())) => "completed".into(),
                };
                if result.is_none() {
                    for account in &mut s.accounts {
                        if account.status != "completed" {
                            account.status = "cancelled".into();
                            for target in &mut account.targets {
                                if target.status != "completed" {
                                    target.status = "cancelled".into();
                                    target.next_poll_at = None;
                                }
                            }
                        }
                    }
                }
            });
            manager.active.lock().unwrap().remove(&id);
        });
    }

    async fn execute(
        &self,
        request: &JobRequest,
        targets: &[Value],
        state: &ServerState,
        progress: &Arc<JobProgress>,
    ) -> Result<()> {
        progress.update(|s| s.status = "running".into());
        let mut analysis = JoinSet::new();
        let analysis_limit = Arc::clone(&self.analysis);
        for (a, profile) in request.profiles.iter().enumerate() {
            if progress.snapshot.lock().unwrap().accounts[a].status == "completed" {
                continue;
            }
            // Account order is deterministic; export waits never own this lane.
            let lane = self.acquisition.acquire().await?;
            progress.update(|s| {
                s.accounts[a].status = "collecting".into();
                s.accounts[a].error = None;
            });
            let mut exports = JoinSet::new();
            let job_dir = self.dir(&progress.id())?;
            for (t, target) in targets.iter().enumerate().filter(|(_, t)| is_export(t)) {
                if progress.is_done(a, t) {
                    continue;
                }
                let task = TargetWork {
                    account: a,
                    index: t,
                    profile: profile.clone(),
                    target: target.clone(),
                    request: request.clone(),
                    state: state.clone(),
                    progress: Arc::clone(progress),
                    job_dir: job_dir.clone(),
                    network: Arc::clone(&self.network),
                };
                exports.spawn(task.run());
            }
            for (t, target) in targets.iter().enumerate().filter(|(_, t)| !is_export(t)) {
                if progress.is_done(a, t) {
                    continue;
                }
                TargetWork {
                    account: a,
                    index: t,
                    profile: profile.clone(),
                    target: target.clone(),
                    request: request.clone(),
                    state: state.clone(),
                    progress: Arc::clone(progress),
                    job_dir: job_dir.clone(),
                    network: Arc::clone(&self.network),
                }
                .run()
                .await;
            }
            drop(lane);
            let progress = Arc::clone(progress);
            let analyze = request.analyze;
            let date = request.date.clone();
            let store_scope = request.store_scope.clone();
            let analysis_limit = Arc::clone(&analysis_limit);
            analysis.spawn(async move {
                progress.update(|s| s.accounts[a].status = "waiting_export".into());
                while let Some(result) = exports.join_next().await {
                    result.context("export worker failed")?;
                }
                let _permit = analysis_limit.acquire().await?;
                progress.update(|s| s.accounts[a].status = "analyzing".into());
                finish_account(
                    a,
                    analyze,
                    date.as_deref(),
                    &store_scope,
                    &job_dir,
                    &progress,
                )
                .await
            });
        }
        while let Some(result) = analysis.join_next().await {
            result.context("analysis worker failed")??;
        }
        Ok(())
    }
}

struct JobProgress {
    path: PathBuf,
    snapshot: Mutex<JobSnapshot>,
}

impl JobProgress {
    fn id(&self) -> String {
        self.snapshot.lock().unwrap().id.clone()
    }
    fn is_done(&self, a: usize, t: usize) -> bool {
        self.snapshot.lock().unwrap().accounts[a].targets[t].status == "completed"
    }
    fn update(&self, change: impl FnOnce(&mut JobSnapshot)) {
        let mut snapshot = self.snapshot.lock().unwrap();
        change(&mut snapshot);
        snapshot.updated_at = now_epoch_secs();
        if let Err(err) = write_json(&self.path, &*snapshot) {
            eprintln!("failed to persist job state: {err:#}");
        }
    }
}

struct TargetWork {
    account: usize,
    index: usize,
    profile: String,
    target: Value,
    request: JobRequest,
    state: ServerState,
    progress: Arc<JobProgress>,
    job_dir: PathBuf,
    network: Arc<Semaphore>,
}

impl TargetWork {
    async fn run(mut self) {
        let (a, t) = (self.account, self.index);
        self.progress.update(|s| {
            let target = &mut s.accounts[a].targets[t];
            target.status = "collecting".into();
            target.error = None;
            target.next_poll_at = None;
        });
        let result = self.execute().await;
        self.progress.update(|s| {
            let target = &mut s.accounts[a].targets[t];
            target.next_poll_at = None;
            match result {
                Ok(value) => {
                    target.status = "completed".into();
                    target.result = Some(value);
                }
                Err(err) => {
                    target.status = "failed".into();
                    target.error = Some(format!("{err:#}"));
                }
            }
        });
    }

    async fn execute(&mut self) -> Result<Value> {
        let dir = self
            .job_dir
            .join("accounts")
            .join(&self.profile)
            .join(format!("target-{}", self.index));
        fs::create_dir_all(&dir)?;
        let dir = dir.canonicalize()?;
        // Each run/account/target owns its output. Neither daily snapshots nor
        // another account can overwrite or silently enter this report.
        let mut state = self.state.clone();
        state.download_dir = dir.clone();
        let mut req = self.request.sync.clone();
        req.profile = Some(self.profile.clone());
        req.dataset = None;
        req.datasets.clear();
        req.channel = None;
        req.save_file = None;
        req.output = Some("csv".into());
        let mut manifest = req
            .manifest
            .clone()
            .context("missing resolved job manifest")?;
        let mut target = self.target.clone();
        if is_export(&target)
            || target["fetch_mode"] == "download"
            || target.get("save_to").is_some()
        {
            target["save_to"] = json!(dir.join("raw").to_string_lossy().replace('\\', "/") + "/");
        }
        manifest["targets"] = json!([target]);
        req.manifest = Some(manifest);
        let (sender, mut receiver) = watch::channel(Progress::default());
        let ctx = Arc::new(ExportContext {
            checkpoint_path: dir.join("export-checkpoint.json"),
            poll_interval_ms: self.request.poll_interval_ms,
            max_polls: ((self.request.export_timeout_secs * 1000) / self.request.poll_interval_ms)
                .max(1) as u32,
            progress: sender,
            network: Arc::clone(&self.network),
        });
        let future = export_task::CONTEXT.scope(ctx, execute_sync_request(req, &state));
        let timeout = if is_export(&self.target) {
            self.request.export_timeout_secs
        } else {
            86_400
        };
        let future = tokio::time::timeout(Duration::from_secs(timeout), future);
        tokio::pin!(future);
        loop {
            tokio::select! {
                result = &mut future => {
                    let (code, value) = result.context("采集等待超时；已保存的导出任务可恢复，不重复预生成")??;
                    if code != 0 { bail!("采集失败，exit_code={code}；登录态失效时请人工重新登录"); }
                    return Ok(value);
                }
                changed = receiver.changed() => {
                    if changed.is_ok() {
                        let update = receiver.borrow_and_update().clone();
                        self.progress.update(|s| {
                            let target = &mut s.accounts[self.account].targets[self.index];
                            target.status = update.phase;
                            target.polls = update.polls;
                            target.next_poll_at = update.next_poll_at;
                        });
                    }
                }
            }
        }
    }
}

async fn finish_account(
    a: usize,
    analyze: bool,
    date: Option<&str>,
    store_scope: &[StoreScopeEntry],
    job_dir: &Path,
    progress: &JobProgress,
) -> Result<()> {
    let account = progress.snapshot.lock().unwrap().accounts[a].clone();
    if account.targets.iter().any(|t| t.status != "completed") {
        progress.update(|s| {
            s.accounts[a].status = "failed".into();
            s.accounts[a].error = Some("部分采集未完成；修复后恢复本任务，不输出完整报表".into());
        });
        return Ok(());
    }
    let mut inputs: Vec<String> = account
        .targets
        .iter()
        .filter_map(|t| t.result.as_ref())
        .filter_map(|r| r["results"].as_array())
        .flatten()
        .filter_map(|r| r["file"].as_str())
        .map(str::to_string)
        .collect();
    if !store_scope.is_empty() {
        let rows: Vec<&StoreScopeEntry> = store_scope
            .iter()
            .filter(|entry| entry.profile == account.profile)
            .filter(|entry| entry.include_report)
            .collect();
        if rows.is_empty() {
            progress.update(|s| {
                s.accounts[a].status = "failed".into();
                s.accounts[a].error =
                    Some("未提供该账号的经营门店白名单；拒绝生成未筛选报表".into());
            });
            return Ok(());
        }
        let scope_path = job_dir
            .join("accounts")
            .join(&account.profile)
            .join("store_scope.json");
        write_json(&scope_path, &rows)?;
        inputs.push(format!("store_scope={}", scope_path.display()));
    }
    if analyze && !inputs.is_empty() {
        progress.update(|s| s.accounts[a].status = "analyzing".into());
        let dir = job_dir.join("accounts").join(&account.profile);
        match preset_report_value(&dir, &inputs, AnalyzeReportKind::Auto, false, date, 20).await {
            Ok(report) => {
                let report_file = dir.join("report.json");
                let markdown_file = dir.join("report.md");
                write_json(&report_file, &report)?;
                fs::write(
                    &markdown_file,
                    report["markdown"].as_str().unwrap_or_default(),
                )?;
                progress.update(|s| {
                    s.accounts[a].report_file = Some(report_file.display().to_string());
                    s.accounts[a].report_markdown = Some(markdown_file.display().to_string());
                });
            }
            Err(err) => {
                progress.update(|s| {
                    s.accounts[a].status = "failed".into();
                    s.accounts[a].error = Some(format!("分析失败：{err:#}"));
                });
                return Ok(());
            }
        }
    }
    progress.update(|s| {
        s.accounts[a].status = "completed".into();
        if analyze && inputs.is_empty() {
            s.accounts[a].error =
                Some("已下载原始文件；仅 XLSX 等二进制文件，需由 Skill 读取分析".into());
        }
    });
    Ok(())
}

fn target_name(target: &Value) -> String {
    target["schema"]
        .as_str()
        .or(target["dataset"].as_str())
        .unwrap_or("download")
        .to_string()
}

fn is_export(target: &Value) -> bool {
    target["fetch_mode"] == "export" || target.get("export").is_some_and(|v| !v.is_null())
}

fn check_profiles_available(
    active: &HashMap<String, ActiveJob>,
    profiles: &[String],
) -> Result<()> {
    for job in active.values() {
        if profiles.iter().any(|p| job.profiles.contains(p)) {
            bail!("账号已有运行中的任务，请查询或恢复该任务，避免重复提交预生成");
        }
    }
    Ok(())
}

fn prepare_targets(request: &mut JobRequest, state: &ServerState) -> Result<Vec<Value>> {
    if request.profiles.is_empty() || request.profiles.len() > 32 {
        bail!("profiles must contain 1..32 accounts");
    }
    let mut seen = HashSet::new();
    for profile in &request.profiles {
        validate_profile_name(profile)?;
        if !seen.insert(profile) {
            bail!("duplicate account '{profile}'");
        }
    }
    if !(1_000..=300_000).contains(&request.poll_interval_ms)
        || !(1..=86_400).contains(&request.export_timeout_secs)
    {
        bail!("poll_interval_ms must be 1000..300000; export_timeout_secs must be 1..86400");
    }
    let mut scope_keys = HashSet::new();
    for entry in &request.store_scope {
        if !request
            .profiles
            .iter()
            .any(|profile| profile == &entry.profile)
            || entry.poi_id.trim().is_empty()
            || entry.store_name.trim().is_empty()
        {
            bail!("store_scope rows require a selected profile, poi_id and full store_name");
        }
        if !scope_keys.insert((entry.profile.as_str(), entry.poi_id.as_str())) {
            bail!("store_scope contains duplicate profile/poi_id rows");
        }
    }
    if request.sync.output.as_deref().is_some_and(|o| o != "csv") || request.sync.confirm {
        bail!("background analysis jobs require CSV output and read-only targets");
    }
    let manifest = if let Some(manifest) = &request.sync.manifest {
        manifest.clone()
    } else if let Some(path) = &state.default_manifest {
        serde_json::from_slice(&fs::read(path)?)?
    } else {
        load_builtin_manifest_value()?
    };
    let mut manifest = if manifest.is_array() {
        json!({"targets": manifest})
    } else {
        manifest
    };
    let selected: HashSet<&str> = request
        .sync
        .dataset
        .iter()
        .chain(request.sync.datasets.iter())
        .map(String::as_str)
        .collect();
    // Built-in manifests contain write and parameterized targets: never fetch
    // everything accidentally when the caller forgot to select datasets.
    if selected.is_empty() && request.sync.manifest.is_none() && state.default_manifest.is_none() {
        bail!("select dataset/datasets for background jobs");
    }
    let mut targets: Vec<Value> = manifest["targets"]
        .as_array()
        .context("manifest requires targets")?
        .iter()
        .filter(|t| {
            (selected.is_empty()
                || [t["dataset"].as_str(), t["schema"].as_str()]
                    .into_iter()
                    .flatten()
                    .any(|n| selected.contains(n)))
                && request
                    .sync
                    .channel
                    .as_deref()
                    .is_none_or(|c| t["channel"].as_str().is_none_or(|v| v == c))
        })
        .cloned()
        .collect();
    if targets.is_empty() || targets.len() > 64 {
        bail!("select 1..64 matching targets");
    }
    for name in &selected {
        if !targets
            .iter()
            .any(|t| t["dataset"] == *name || t["schema"] == *name)
        {
            bail!("unknown or unmatched dataset '{name}'");
        }
    }
    for target in &targets {
        if target["write"] == true || target.get("deprecated").is_some_and(|v| !v.is_null()) {
            bail!(
                "background jobs reject write/deprecated target '{}'",
                target_name(target)
            );
        }
        if target.get("input").is_some() {
            bail!("background jobs require network targets; use analyze for local input");
        }
    }
    // Freeze business dates so resume cannot reinterpret yesterday after
    // midnight. Profile, cookies, pagination and request timestamps stay live.
    // Explicit request vars have the same precedence as --var in sync:
    // manifest vars < target vars < request vars.
    for target in &mut targets {
        let mut vars = target["vars"].as_object().cloned().unwrap_or_default();
        for (key, value) in &request.sync.vars {
            vars.insert(key.clone(), json!(value));
        }
        target["vars"] = json!(vars);
    }
    let context = meituan_storage::TemplateContext::new(&request.profiles[0]);
    manifest["targets"] = json!(targets);
    freeze_business_dates(&mut manifest, &context);
    request.sync.vars.clear();
    let targets = manifest["targets"].as_array().unwrap().clone();
    request.sync.manifest = Some(manifest);
    Ok(targets)
}

fn freeze_business_dates(value: &mut Value, context: &meituan_storage::TemplateContext) {
    match value {
        Value::String(text) => {
            let starts: Vec<usize> = text.match_indices("{{").map(|(i, _)| i).collect();
            for start in starts.into_iter().rev() {
                let Some(end) = text[start + 2..].find("}}").map(|i| start + 2 + i) else {
                    continue;
                };
                let key = text[start + 2..end].trim();
                if (key.starts_with("days_ago")
                    || key.starts_with("today")
                    || key.starts_with("yesterday")
                    || key == "month_start")
                    && !key.contains(['{', '|'])
                    && let Ok(rendered) = context.render(&text[start..end + 2])
                {
                    text.replace_range(start..end + 2, &rendered);
                }
            }
        }
        Value::Array(values) => values
            .iter_mut()
            .for_each(|v| freeze_business_dates(v, context)),
        Value::Object(values) => values
            .values_mut()
            .for_each(|v| freeze_business_dates(v, context)),
        _ => {}
    }
}

fn random_suffix() -> Result<String> {
    // Unique per process even for multiple submissions in the same millisecond.
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    Ok(format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ))
}

pub async fn run_cli(args: &JobsArgs) -> Result<()> {
    let (method, path, body) = match &args.command {
        JobsCommand::Submit { plan } => (
            reqwest::Method::POST,
            "/api/v1/jobs".into(),
            Some(serde_json::from_slice::<Value>(&fs::read(plan)?)?),
        ),
        JobsCommand::List => (reqwest::Method::GET, "/api/v1/jobs".into(), None),
        JobsCommand::Prune {
            older_than_days,
            confirm,
        } => (
            reqwest::Method::POST,
            "/api/v1/jobs/prune".into(),
            Some(json!({
                "older_than_days": older_than_days,
                "confirm": confirm,
            })),
        ),
        JobsCommand::Status { id } | JobsCommand::Cancel { id } | JobsCommand::Resume { id } => {
            if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                bail!("invalid job id");
            }
            let suffix = match args.command {
                JobsCommand::Cancel { .. } => "/cancel",
                JobsCommand::Resume { .. } => "/resume",
                _ => "",
            };
            (
                if suffix.is_empty() {
                    reqwest::Method::GET
                } else {
                    reqwest::Method::POST
                },
                format!("/api/v1/jobs/{id}{suffix}"),
                None,
            )
        }
    };
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(30))
        .build()?;
    let mut request = client.request(
        method,
        format!("{}{path}", args.server.trim_end_matches('/')),
    );
    if let Some(token) = &args.token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request
        .send()
        .await
        .context("无法连接后台服务，请先启动 agent-meituan serve")?;
    let status = response.status();
    let value: Value = response.json().await?;
    if !status.is_success() {
        bail!(
            "{}",
            value["error"].as_str().unwrap_or("job request failed")
        );
    }
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
