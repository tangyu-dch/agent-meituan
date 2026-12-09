use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use meituan_client::{
    H5guardSource, HttpBytesReport, MtgsigPlacement, NotifyEventKind, RequestOptions,
    execute_authenticated_bytes_request,
};
use meituan_session::{SessionData, load_session, now_epoch_secs};
use meituan_storage::{
    DatasetBatch, DatasetKind, DynamicBatch, DynamicSchemaDef, InputFormat, StorageEngine,
    SyncWriteReport, TemplateContext, dedupe_by_record_key, extract_dot_path,
    extract_items_with_path,
    load_builtin_manifest_json, load_builtin_schemas, parse_dataset_payload, parse_dataset_records,
    parse_dynamic_records, parse_timestamp_ms,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::cli::{SyncArgs, SyncOutputArg};
use crate::commands::db::{build_storage_config, build_table_mapping};
use crate::notify_hook::{
    ManifestNotifyConfig, build_manifest_notify_rules, dispatch_notifications, event_for_exit_code,
};

#[derive(Debug, Deserialize)]
#[serde(untagged)]
enum ManifestDocument {
    List(Vec<ManifestTarget>),
    Config {
        #[serde(default)]
        vars: HashMap<String, String>,
        #[serde(default)]
        schemas: BTreeMap<String, DynamicSchemaDef>,
        #[serde(default)]
        notifications: Vec<ManifestNotifyConfig>,
        targets: Vec<ManifestTarget>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum FetchMode {
    Api,
    Download,
    Export,
}

#[derive(Debug, Deserialize)]
struct ManifestTarget {
    #[serde(default)]
    dataset: Option<String>,
    #[serde(default)]
    schema: Option<String>,
    #[serde(default)]
    channel: Option<String>,
    #[serde(default)]
    channel_label: Option<String>,
    #[serde(default)]
    fetch_mode: Option<FetchMode>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    input: Option<PathBuf>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    headers: Vec<String>,
    #[serde(default)]
    mtgsig: Option<String>,
    #[serde(default)]
    mtgsig_placement: Option<String>,
    #[serde(default)]
    data: Option<String>,
    #[serde(default)]
    table: Option<String>,
    #[serde(default)]
    list_path: Option<String>,
    #[serde(default)]
    save_to: Option<String>,
    #[serde(default)]
    download_only: bool,
    /// Target changes remote state (e.g. replying to a review). Requires `--confirm`;
    /// otherwise the CLI only prints what it would send.
    #[serde(default)]
    write: bool,
    /// Set when the upstream endpoint is no longer usable; the value is the reason shown to users.
    #[serde(default)]
    deprecated: Option<String>,
    #[serde(default)]
    export: Option<ExportConfig>,
    #[serde(default)]
    vars: HashMap<String, String>,
    #[serde(default)]
    pagination: Option<PaginationConfig>,
}

fn default_poll_interval_ms() -> u64 {
    500
}

fn default_max_polls() -> u32 {
    30
}

fn default_time_skew_secs() -> i64 {
    60
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
enum MatchPickMode {
    #[default]
    First,
    Latest,
}

#[derive(Debug, Clone, Deserialize)]
struct ExportConfig {
    #[serde(default)]
    trigger_url: Option<String>,
    #[serde(default)]
    trigger_method: Option<String>,
    #[serde(default)]
    trigger_headers: Vec<String>,
    #[serde(default)]
    trigger_data: Option<String>,
    #[serde(default)]
    task_id_path: Option<String>,
    #[serde(default)]
    trigger_filename_path: Option<String>,
    #[serde(default)]
    poll_url: Option<String>,
    #[serde(default)]
    poll_method: Option<String>,
    #[serde(default)]
    poll_headers: Vec<String>,
    #[serde(default)]
    poll_data: Option<String>,
    #[serde(default)]
    poll_list_path: Option<String>,
    #[serde(default)]
    file_id_path: Option<String>,
    #[serde(default)]
    filename_path: Option<String>,
    #[serde(default)]
    match_field: Option<String>,
    #[serde(default)]
    match_value: Option<String>,
    #[serde(default)]
    match_filename_exact: Option<String>,
    #[serde(default)]
    match_filename_prefix: Option<String>,
    #[serde(default)]
    match_filename_contains: Option<String>,
    #[serde(default)]
    match_filename_glob: Option<String>,
    #[serde(default)]
    time_path: Option<String>,
    #[serde(default)]
    match_after_trigger: bool,
    #[serde(default)]
    min_time: Option<String>,
    #[serde(default = "default_time_skew_secs")]
    time_skew_secs: i64,
    #[serde(default)]
    match_pick: MatchPickMode,
    #[serde(default = "default_poll_interval_ms")]
    poll_interval_ms: u64,
    #[serde(default = "default_max_polls")]
    max_polls: u32,
    #[serde(default)]
    status_path: Option<String>,
    #[serde(default)]
    ready_values: Vec<String>,
    #[serde(default)]
    failed_values: Vec<String>,
    #[serde(default)]
    download_url_path: Option<String>,
    #[serde(default)]
    download_headers: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum PaginationMode {
    Page,
    Cursor,
}

fn default_pagination_mode() -> PaginationMode {
    PaginationMode::Page
}

fn default_start_page() -> u32 {
    1
}

fn default_page_size() -> u32 {
    50
}

fn default_max_pages() -> u32 {
    20
}

#[derive(Debug, Clone, Deserialize)]
struct PaginationConfig {
    #[serde(default = "default_pagination_mode")]
    mode: PaginationMode,
    #[serde(default = "default_start_page")]
    start_page: u32,
    #[serde(default = "default_page_size")]
    page_size: u32,
    #[serde(default = "default_max_pages")]
    max_pages: u32,
    #[serde(default)]
    initial_cursor: Option<String>,
    #[serde(default)]
    total_path: Option<String>,
    #[serde(default)]
    next_cursor_path: Option<String>,
    #[serde(default)]
    has_more_path: Option<String>,
    #[serde(default)]
    stop_when_true_path: Option<String>,
}

enum TargetKind {
    Builtin(DatasetKind),
    Dynamic(String),
    DownloadOnly(String),
}

impl TargetKind {
    fn display_name(&self) -> &str {
        match self {
            TargetKind::Builtin(ds) => ds.cli_name(),
            TargetKind::Dynamic(name) | TargetKind::DownloadOnly(name) => name.as_str(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct DownloadArtifact {
    target: String,
    saved_file: String,
    bytes: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    filename: Option<String>,
    imported: bool,
}

enum PreparedTask {
    Builtin {
        dataset: DatasetKind,
        table_override: Option<String>,
        batch: DatasetBatch,
    },
    Dynamic {
        schema_key: String,
        schema: DynamicSchemaDef,
        batch: DynamicBatch,
    },
}

struct FetchedPayload {
    text: String,
    suggested_filename: Option<String>,
    saved_file: Option<String>,
}

pub async fn run(profile: &str, session_path: &Path, args: &SyncArgs, as_json: bool) -> Result<u8> {
    let explicit_single_source =
        args.dataset.is_some() && (args.url.is_some() || args.input.is_some());
    if let Some(manifest_path) = &args.manifest
        && !explicit_single_source
    {
        return run_manifest(profile, session_path, args, manifest_path, as_json).await;
    }

    if !args.datasets.is_empty() {
        if args.dataset.is_some() {
            bail!("do not pass a positional dataset alongside --datasets");
        }
        if args.input.is_none() && args.url.is_none() {
            let builtin_raw = load_builtin_manifest_json()?;
            return run_manifest_str(
                profile,
                session_path,
                args,
                &builtin_raw,
                Path::new(""),
                "builtin manifest",
                None,
                as_json,
            )
            .await
            .map_err(|err| wrap_missing_builtin_url_error(err, None));
        }
        let mut selected = HashSet::with_capacity(args.datasets.len());
        for raw in &args.datasets {
            selected.insert(raw.parse::<DatasetKind>()?);
        }
        return run_bundle_datasets(profile, args, &selected, as_json).await;
    }

    if let Some(ds_name) = args.dataset.as_deref()
        && args.url.is_none()
        && args.input.is_none()
        && !args.download_only
    {
        let single_kind = ds_name.parse::<DatasetKind>().ok();
        let builtin_raw = load_builtin_manifest_json()?;
        return run_manifest_str(
            profile,
            session_path,
            args,
            &builtin_raw,
            Path::new(""),
            "builtin manifest",
            single_kind,
            as_json,
        )
        .await
        .map_err(|err| wrap_missing_builtin_url_error(err, single_kind));
    }

    if args.channel.is_some()
        && args.dataset.is_none()
        && args.datasets.is_empty()
        && args.url.is_none()
        && args.input.is_none()
        && !args.download_only
    {
        let builtin_raw = load_builtin_manifest_json()?;
        return run_manifest_str(
            profile,
            session_path,
            args,
            &builtin_raw,
            Path::new(""),
            "builtin manifest",
            None,
            as_json,
        )
        .await;
    }

    run_single(profile, session_path, args, as_json).await
}

fn wrap_missing_builtin_url_error(err: anyhow::Error, kind: Option<DatasetKind>) -> anyhow::Error {
    let msg = format!("{err:#}");
    if msg.contains("_url}}") {
        let hint = match kind {
            Some(ds) => format!(
                "no request URL or input configured for dataset '{}': configure 'url' in a manifest JSON (--manifest / AGENT_MEITUAN_MANIFEST), or pass --url <URL>, --input <FILE>, or --var {}_url=<URL> (run 'db schema --builtin-json > manifest.json' to export the built-in config template)",
                ds.cli_name(),
                ds.cli_name()
            ),
            None => "no request URL configured for built-in dataset(s): pass --manifest <FILE>, --input <BUNDLE_JSON>, or --var <dataset>_url=<URL> (run 'db schema --builtin-json > manifest.json' to export the built-in config template)".to_string(),
        };
        anyhow::anyhow!(hint)
    } else {
        err
    }
}

fn selected_h5guard(args: &SyncArgs) -> Option<H5guardSource> {
    args.h5guard_js.as_ref().map(|path| match path {
        Some(path) => H5guardSource::File(path.clone()),
        None => H5guardSource::Auto,
    })
}

/// Resolve the mtgsig source for one manifest target.
///
/// Meituan's gateway rejects unsigned (or wrongly-signed) traffic with `403`,
/// so every request is signed by default — the same rule hummingbird applies
/// (`signature-provider-missing` short-circuits the call instead of sending it
/// raw). Explicit flags still win: `--signer-url` uses the signing service, a
/// pinned `mtgsig` value in a manifest is reused as-is.
fn target_h5guard(args: &SyncArgs, item: &ManifestTarget) -> Result<Option<H5guardSource>> {
    if args.signer_url.is_some() {
        return Ok(None);
    }
    if args.h5guard_js.is_some() {
        return Ok(selected_h5guard(args));
    }
    if item.mtgsig.is_some() {
        return Ok(None);
    }
    // 本地加签模块属于商业授权组件，未随本次构建提供时必须直接报错，
    // 绝不静默降级为免签请求（以免"看着有数据、其实被风控拦截"）。
    if !meituan_signature::is_available() {
        bail!("{}", SIGNER_MODULE_MISSING);
    }
    Ok(Some(H5guardSource::Auto))
}

/// 缺少本地加签模块时的统一提示。
const SIGNER_MODULE_MISSING: &str = "\
缺少 mtgsig 加签模块，已终止本次请求（不会以未签名方式发送）。

美团网关会拒绝未签名流量，静默降级只会让结果看起来成功、实际数据不全，因此这里直接报错。

可选处理方式：
  1) 购买并启用加签授权模块（该模块为商业授权组件，不随源码分发），然后按官方发布包重新安装；
  2) 已有签名服务时，加 --signer-url http://<host>:<port> 指向它；
  3) 仅调试无需签名的接口时，显式传 --signer-url 或 --var 指定后端；
  4) 直接使用官方发布包（install.cmd 一键安装，内置加签能力）。";

async fn run_single(
    profile: &str,
    session_path: &Path,
    args: &SyncArgs,
    as_json: bool,
) -> Result<u8> {
    if args.url.is_none()
        && args.input.is_some()
        && (args.h5guard_js.is_some() || args.mtgsig.is_some())
    {
        bail!("mtgsig signing requires an upstream URL or --manifest");
    }

    let mut ctx = TemplateContext::new(profile);
    if let Ok(session) = load_session(session_path) {
        populate_session_cookie_vars(&mut ctx, &session);
    }
    ctx.parse_var_entries(&args.vars)?;

    if args.download_only {
        let save_target = args
            .save_file
            .as_deref()
            .context("--download-only requires --save-file <PATH>")?;
        let url = args
            .url
            .as_deref()
            .context("--download-only requires --url <URL>")?;
        let rendered_url = ctx.render(url)?;
        let rendered_headers = render_all(&ctx, &args.headers)?;
        let rendered_data = args.data.as_deref().map(|d| ctx.render(d)).transpose()?;

        let (bytes_report, early_exit) = fetch_url_bytes(
            session_path,
            &rendered_url,
            args.method.into(),
            rendered_headers,
            args.mtgsig.clone(),
            args.mtgsig_placement.into(),
            args.signer_url.clone(),
            selected_h5guard(args),
            rendered_data,
            args.data_file.clone(),
            args.retries,
            args.allow_expired,
            true,
        )
        .await?;
        if let Some(code) = early_exit {
            return Ok(code);
        }
        let report = bytes_report.context("missing HTTP response report")?;
        let suggested = report.suggested_filename();
        let target_label = args
            .dataset
            .as_deref()
            .map(|d| {
                d.parse::<DatasetKind>()
                    .map(|k| k.cli_name().to_string())
                    .unwrap_or_else(|_| d.to_string())
            })
            .unwrap_or_else(|| "download".to_string());
        let saved_path = save_downloaded_bytes(
            &mut ctx,
            save_target,
            &report.body,
            suggested.as_deref(),
            args.format.into(),
        )?;
        let artifact = DownloadArtifact {
            target: target_label,
            saved_file: saved_path.display().to_string(),
            bytes: report.body.len(),
            filename: suggested,
            imported: false,
        };
        if as_json {
            let out = serde_json::json!({
                "profile": profile,
                "downloads": [artifact],
                "results": [],
            });
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            println!(
                "Downloaded {} bytes to {}",
                artifact.bytes, artifact.saved_file
            );
        }
        return Ok(0);
    }

    let ds_raw = args
        .dataset
        .as_deref()
        .context("provide a dataset (e.g. 'sync store'), --datasets, or --manifest")?;
    let dataset: DatasetKind = ds_raw.parse()?;

    let rendered_url = args.url.as_deref().map(|u| ctx.render(u)).transpose()?;
    let rendered_headers = render_all(&ctx, &args.headers)?;
    let rendered_data = args.data.as_deref().map(|d| ctx.render(d)).transpose()?;
    let rendered_input = args
        .input
        .as_deref()
        .map(|p| render_path_template(&ctx, p))
        .transpose()?;
    let rendered_table = args.table.as_deref().map(|t| ctx.render(t)).transpose()?;

    let (fetched_opt, early_exit) = if let Some(url) = rendered_url.as_deref() {
        let (bytes_opt, code) = fetch_url_bytes(
            session_path,
            url,
            args.method.into(),
            rendered_headers,
            args.mtgsig.clone(),
            args.mtgsig_placement.into(),
            args.signer_url.clone(),
            selected_h5guard(args),
            rendered_data,
            args.data_file.clone(),
            args.retries,
            args.allow_expired,
            true,
        )
        .await?;
        if code.is_some() {
            (None, code)
        } else {
            let report = bytes_opt.context("missing HTTP response report")?;
            let suggested = report.suggested_filename();
            let saved_file = match args.save_file.as_deref() {
                Some(save_target) => {
                    let saved = save_downloaded_bytes(
                        &mut ctx,
                        save_target,
                        &report.body,
                        suggested.as_deref(),
                        args.format.into(),
                    )?;
                    Some(saved.display().to_string())
                }
                None => None,
            };
            let text = decode_utf8_payload(&report.body)?;
            (
                Some(FetchedPayload {
                    text,
                    suggested_filename: suggested,
                    saved_file,
                }),
                None,
            )
        }
    } else if let Some(input_path) = rendered_input.as_deref() {
        (
            Some(FetchedPayload {
                text: read_input_text(input_path)?,
                suggested_filename: None,
                saved_file: None,
            }),
            None,
        )
    } else {
        bail!("one of --url <URL> or --input <FILE> is required")
    };

    if let Some(code) = early_exit {
        return Ok(code);
    }
    let fetched = fetched_opt.context("missing fetched payload")?;

    let format = resolve_input_format(
        args.format.into(),
        rendered_input.as_deref(),
        fetched.suggested_filename.as_deref(),
    );
    validate_upstream_json_envelope(&fetched.text, format)?;
    let mut batch = if let Some(list_path) = args.list_path.as_deref() {
        let (_, items) = extract_items_with_path(&fetched.text, format, Some(list_path))?;
        let json_arr = serde_json::to_string(&Value::Array(items))?;
        parse_dataset_records(dataset, profile, &json_arr)?
    } else {
        parse_dataset_payload(dataset, profile, &fetched.text, format)?
    };
    if !sync_uses_database(args) {
        let removed = dedupe_by_record_key(&mut batch.dynamic.rows);
        if removed > 0 {
            eprintln!("note: 去重 {removed} 行（同一主键在多页重复出现）");
        }
    }

    let override_pair = rendered_table.as_deref().map(|t| (dataset, t));
    if !sync_uses_database(args) {
        let tables = build_table_mapping(&args.target, override_pair)?;
        let table_name = tables.table_for(dataset);
        let csv_report = write_batch_csv_file(&args.csv_dir, profile, &table_name, &mut batch.dynamic)?;
        if as_json {
            let mut val = serde_json::to_value(&csv_report)?;
            val["output"] = Value::String("csv".to_string());
            if let Some(saved_file) = fetched.saved_file {
                val["saved_file"] = Value::String(saved_file);
            }
            println!("{}", serde_json::to_string_pretty(&val)?);
        } else {
            if let Some(saved_file) = &fetched.saved_file {
                println!("Saved file to {saved_file}");
            }
            println!(
                "Saved {} records to {} (csv, profile={})",
                csv_report.rows, csv_report.file, profile
            );
        }
        return Ok(0);
    }

    let cfg = build_storage_config(profile, &args.target, override_pair, !args.no_auto_create)?;
    let engine = StorageEngine::connect(&cfg).await?;
    let report = engine.upsert_batch(&cfg, profile, &batch).await?;

    if as_json {
        if let Some(saved_file) = fetched.saved_file {
            let mut val = serde_json::to_value(&report)?;
            val["saved_file"] = Value::String(saved_file);
            println!("{}", serde_json::to_string_pretty(&val)?);
        } else {
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
    } else {
        if let Some(saved_file) = &fetched.saved_file {
            println!("Saved file to {saved_file}");
        }
        println!(
            "Synced {} records into {} ({}, mode={}, profile={})",
            report.upserted, report.table_name, report.backend, report.db_mode, profile
        );
    }

    Ok(0)
}

async fn run_bundle_datasets(
    profile: &str,
    args: &SyncArgs,
    selected: &HashSet<DatasetKind>,
    as_json: bool,
) -> Result<u8> {
    if args.url.is_some() {
        bail!("--datasets without --manifest requires --input <BUNDLE_JSON>");
    }
    let input_path = args
        .input
        .as_deref()
        .context("--datasets without --manifest requires --input <BUNDLE_JSON>")?;
    let raw = read_input_text(input_path)?;
    let root: Value = serde_json::from_str(&raw).context("bundle input must be valid JSON")?;
    let obj = root
        .as_object()
        .context("bundle input JSON must be an object keyed by dataset name")?;

    let mut tasks = Vec::new();
    for kind in DatasetKind::ALL {
        if !selected.contains(&kind) {
            continue;
        }
        let section = obj
            .get(kind.cli_name())
            .or_else(|| obj.get(kind.default_table_name()))
            .with_context(|| {
                format!(
                    "bundle input '{}' does not contain key '{}' or '{}'",
                    input_path.display(),
                    kind.cli_name(),
                    kind.default_table_name()
                )
            })?;
        let payload = serde_json::to_string(section)?;
        let batch = parse_dataset_records(kind, profile, &payload)?;
        tasks.push(PreparedTask::Builtin {
            dataset: kind,
            table_override: None,
            batch,
        });
    }

    execute_prepared_tasks(profile, args, tasks, Vec::new(), as_json).await
}

async fn run_manifest(
    profile: &str,
    session_path: &Path,
    args: &SyncArgs,
    manifest_path: &Path,
    as_json: bool,
) -> Result<u8> {
    let raw = fs::read_to_string(manifest_path)
        .with_context(|| format!("failed to read manifest '{}'", manifest_path.display()))?;
    let manifest_dir = manifest_path.parent().unwrap_or_else(|| Path::new(""));
    let label = manifest_path.display().to_string();
    run_manifest_str(
        profile,
        session_path,
        args,
        &raw,
        manifest_dir,
        &label,
        None,
        as_json,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn run_manifest_for_api(
    profile: &str,
    session_path: &Path,
    args: &SyncArgs,
    raw: &str,
    manifest_dir: &Path,
    source_label: &str,
    single_builtin_filter: Option<DatasetKind>,
) -> Result<(u8, Value)> {
    run_manifest_str_inner(
        profile,
        session_path,
        args,
        raw,
        manifest_dir,
        source_label,
        single_builtin_filter,
        false,
        false,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn run_manifest_str(
    profile: &str,
    session_path: &Path,
    args: &SyncArgs,
    raw: &str,
    manifest_dir: &Path,
    source_label: &str,
    single_builtin_filter: Option<DatasetKind>,
    as_json: bool,
) -> Result<u8> {
    let (code, _) = run_manifest_str_inner(
        profile,
        session_path,
        args,
        raw,
        manifest_dir,
        source_label,
        single_builtin_filter,
        as_json,
        true,
    )
    .await?;
    Ok(code)
}

#[allow(clippy::too_many_arguments)]
async fn run_manifest_str_inner(
    profile: &str,
    session_path: &Path,
    args: &SyncArgs,
    raw: &str,
    manifest_dir: &Path,
    source_label: &str,
    single_builtin_filter: Option<DatasetKind>,
    as_json: bool,
    emit_output: bool,
) -> Result<(u8, Value)> {
    let doc: ManifestDocument = serde_json::from_str(raw)
        .with_context(|| format!("failed to parse manifest JSON '{source_label}'"))?;

    let (manifest_vars, user_schemas, manifest_notifications, targets) = match doc {
        ManifestDocument::List(list) => (HashMap::new(), BTreeMap::new(), Vec::new(), list),
        ManifestDocument::Config {
            vars,
            schemas,
            notifications,
            targets,
        } => (vars, schemas, notifications, targets),
    };

    let notify_rules = if manifest_notifications.is_empty() {
        Vec::new()
    } else {
        let mut n_ctx = TemplateContext::new(profile);
        if let Ok(session) = load_session(session_path) {
            populate_session_cookie_vars(&mut n_ctx, &session);
        }
        for (k, v) in &manifest_vars {
            n_ctx.set_var(k, v);
        }
        n_ctx.parse_var_entries(&args.vars)?;
        build_manifest_notify_rules(&manifest_notifications, &n_ctx)?
    };

    let mut all_schemas = load_builtin_schemas()?;
    for (k, v) in &user_schemas {
        all_schemas.insert(k.clone(), v.clone());
    }

    let selected_names: Option<HashSet<String>> = if let Some(ds) = single_builtin_filter {
        Some(HashSet::from([ds.cli_name().to_string()]))
    } else if !args.datasets.is_empty() {
        Some(
            args.datasets
                .iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .collect(),
        )
    } else {
        args.dataset
            .as_deref()
            .map(|ds_name| HashSet::from([ds_name.trim().to_ascii_lowercase()]))
    };

    let outcome = execute_manifest_targets(
        profile,
        session_path,
        args,
        manifest_dir,
        source_label,
        &manifest_vars,
        &user_schemas,
        &all_schemas,
        selected_names.as_ref(),
        targets,
        as_json,
        emit_output,
    )
    .await;

    if !notify_rules.is_empty() {
        let details = BTreeMap::from([("manifest".to_string(), source_label.to_string())]);
        match &outcome {
            Ok((code, _)) => {
                if let Some((event, summary)) = event_for_exit_code(*code) {
                    dispatch_notifications(
                        &notify_rules,
                        event,
                        profile,
                        "sync",
                        i32::from(*code),
                        summary,
                        details,
                    )
                    .await;
                }
            }
            Err(err) => {
                dispatch_notifications(
                    &notify_rules,
                    NotifyEventKind::Failure,
                    profile,
                    "sync",
                    1,
                    &format!("{err:#}"),
                    details,
                )
                .await;
            }
        }
    }

    outcome
}

#[allow(clippy::too_many_arguments)]
async fn execute_manifest_targets(
    profile: &str,
    session_path: &Path,
    args: &SyncArgs,
    manifest_dir: &Path,
    source_label: &str,
    manifest_vars: &HashMap<String, String>,
    user_schemas: &BTreeMap<String, DynamicSchemaDef>,
    all_schemas: &BTreeMap<String, DynamicSchemaDef>,
    selected_names: Option<&HashSet<String>>,
    targets: Vec<ManifestTarget>,
    as_json: bool,
    emit_output: bool,
) -> Result<(u8, Value)> {
    let mut prepared = Vec::new();
    let mut downloads = Vec::new();

    let channel_filter = args.channel.as_deref().map(normalize_channel_name);

    for item in targets {
        if let Some(expected_channel) = channel_filter.as_deref()
            && !target_matches_channel(&item, expected_channel)
        {
            continue;
        }
        let download_only = item.download_only || args.download_only;
        let kind = resolve_target_kind(&item, user_schemas, all_schemas, download_only)?;
        if let Some(filter) = &selected_names
            && !target_matches_filter(&kind, filter)
        {
            continue;
        }

        let mut ctx = TemplateContext::new(profile);
        if let Ok(session) = load_session(session_path) {
            populate_session_cookie_vars(&mut ctx, &session);
        }
        for (k, v) in manifest_vars {
            ctx.set_var(k, v);
        }
        for (k, v) in &item.vars {
            ctx.set_var(k, v);
        }
        ctx.parse_var_entries(&args.vars)?;

        let mode = item.fetch_mode.unwrap_or_else(|| {
            if item.export.is_some() {
                FetchMode::Export
            } else if item.save_to.is_some() || download_only {
                FetchMode::Download
            } else {
                FetchMode::Api
            }
        });
        if mode == FetchMode::Download || mode == FetchMode::Export {
            let (downloaded, early_exit) = execute_download_or_export_target(
                session_path,
                args,
                manifest_dir,
                &item,
                mode,
                download_only,
                &mut ctx,
            )
            .await?;
            if let Some(code) = early_exit {
                return Ok((
                    code,
                    serde_json::json!({"ok": false, "session_expired": code == 2, "exit_code": code}),
                ));
            }
            let dl = downloaded.context("missing downloaded payload")?;
            if let Some(artifact) = dl.artifact {
                downloads.push(artifact);
            }
            if download_only {
                continue;
            }
            let effective_list_path = args.list_path.as_deref().or(item.list_path.as_deref());
            let format = resolve_input_format(
                item_explicit_format(&item, args)?,
                None,
                dl.suggested_filename.as_deref(),
            );
            let task = build_task_from_payload(
                profile,
                &kind,
                all_schemas,
                &item,
                &ctx,
                &dl.text.context("downloaded file has no text payload")?,
                format,
                effective_list_path,
            )?;
            prepared.push(task);
            continue;
        }

        if download_only {
            bail!(
                "target '{}' sets download_only=true but fetch_mode is 'api'",
                kind.display_name()
            );
        }

        let table_override = args
            .table
            .as_deref()
            .or(item.table.as_deref())
            .map(|t| ctx.render(t))
            .transpose()?;

        match kind {
            TargetKind::Builtin(dataset) => {
                let (items_opt, raw_single, early_exit) =
                    fetch_target_items(session_path, args, manifest_dir, &item, &mut ctx).await?;
                if let Some(code) = early_exit {
                    return Ok((
                        code,
                        serde_json::json!({"ok": false, "session_expired": code == 2, "exit_code": code}),
                    ));
                }

                let batch = if let Some(items) = items_opt {
                    let json_arr = serde_json::to_string(&Value::Array(items))?;
                    parse_dataset_records(dataset, profile, &json_arr)?
                } else {
                    let (raw_payload, format) =
                        raw_single.context("internal error: missing payload")?;
                    parse_dataset_payload(dataset, profile, &raw_payload, format)?
                };

                prepared.push(PreparedTask::Builtin {
                    dataset,
                    table_override,
                    batch,
                });
            }
            TargetKind::Dynamic(schema_key) => {
                let mut schema = all_schemas
                    .get(&schema_key)
                    .with_context(|| {
                        format!("schema '{schema_key}' not found in manifest 'schemas'")
                    })?
                    .clone();
                if let Some(tbl) = table_override {
                    schema.table = Some(tbl);
                }

                let (batch_opt, early_exit) = fetch_dynamic_target_batch(
                    profile,
                    session_path,
                    args,
                    manifest_dir,
                    &item,
                    &schema_key,
                    &schema,
                    &mut ctx,
                )
                .await?;
                if let Some(code) = early_exit {
                    return Ok((
                        code,
                        serde_json::json!({"ok": false, "session_expired": code == 2, "exit_code": code}),
                    ));
                }

                prepared.push(PreparedTask::Dynamic {
                    schema_key,
                    schema,
                    batch: batch_opt.context("internal error: missing dynamic batch")?,
                });
            }
            TargetKind::DownloadOnly(_) => unreachable!(),
        }
    }

    if prepared.is_empty() && downloads.is_empty() {
        bail!(
            "no matching targets found in manifest '{source_label}' (run 'agent-meituan schema list' to view available dataset names)"
        );
    }

    let out_val =
        execute_prepared_tasks_inner(profile, args, prepared, downloads, as_json, emit_output)
            .await?;
    Ok((0, out_val))
}

fn resolve_target_kind(
    item: &ManifestTarget,
    user_schemas: &BTreeMap<String, DynamicSchemaDef>,
    all_schemas: &BTreeMap<String, DynamicSchemaDef>,
    download_only: bool,
) -> Result<TargetKind> {
    if download_only {
        let name = item
            .schema
            .as_deref()
            .or(item.dataset.as_deref())
            .unwrap_or("download")
            .to_string();
        return Ok(TargetKind::DownloadOnly(name));
    }
    if let Some(schema_name) = &item.schema {
        if !all_schemas.contains_key(schema_name) {
            bail!("manifest target references undefined schema '{schema_name}'");
        }
        return Ok(TargetKind::Dynamic(schema_name.clone()));
    }
    let Some(ds_name) = &item.dataset else {
        bail!("manifest target must specify 'dataset' or 'schema'");
    };
    if let Ok(kind) = ds_name.parse::<DatasetKind>() {
        // If user explicitly overrode the built-in schema inside manifest "schemas", use dynamic path.
        if user_schemas.contains_key(kind.cli_name()) {
            return Ok(TargetKind::Dynamic(kind.cli_name().to_string()));
        }
        return Ok(TargetKind::Builtin(kind));
    }
    if all_schemas.contains_key(ds_name) {
        return Ok(TargetKind::Dynamic(ds_name.clone()));
    }
    bail!(
        "unknown dataset or schema '{ds_name}' in manifest (expected built-in dataset or key in 'schemas')"
    )
}

fn normalize_channel_name(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "kaidianbao" | "kdb" | "merchant" | "meishi" | "经营宝" => "kaidianbao".to_string(),
        "waimai" | "wm" | "operator" | "外卖" => "waimai".to_string(),
        other => other.to_string(),
    }
}

fn target_matches_channel(item: &ManifestTarget, expected_channel: &str) -> bool {
    if let Some(ch) = item.channel.as_deref()
        && normalize_channel_name(ch) == expected_channel
    {
        return true;
    }
    if let Some(label) = item.channel_label.as_deref()
        && normalize_channel_name(label) == expected_channel
    {
        return true;
    }
    false
}

fn target_matches_filter(kind: &TargetKind, filter: &HashSet<String>) -> bool {
    match kind {
        TargetKind::Builtin(ds) => {
            filter.contains(ds.cli_name()) || filter.contains(ds.default_table_name())
        }
        TargetKind::Dynamic(name) | TargetKind::DownloadOnly(name) => {
            filter.contains(&name.to_ascii_lowercase())
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build_task_from_payload(
    profile: &str,
    kind: &TargetKind,
    all_schemas: &BTreeMap<String, DynamicSchemaDef>,
    item: &ManifestTarget,
    ctx: &TemplateContext,
    raw_text: &str,
    format: InputFormat,
    list_path: Option<&str>,
) -> Result<PreparedTask> {
    let table_override = item.table.as_deref().map(|t| ctx.render(t)).transpose()?;
    match kind {
        TargetKind::Builtin(dataset) => {
            let batch = if let Some(lp) = list_path {
                let (_, items) = extract_items_with_path(raw_text, format, Some(lp))?;
                let json_arr = serde_json::to_string(&Value::Array(items))?;
                parse_dataset_records(*dataset, profile, &json_arr)?
            } else {
                parse_dataset_payload(*dataset, profile, raw_text, format)?
            };
            Ok(PreparedTask::Builtin {
                dataset: *dataset,
                table_override,
                batch,
            })
        }
        TargetKind::Dynamic(schema_key) => {
            let mut schema = all_schemas
                .get(schema_key)
                .with_context(|| format!("schema '{schema_key}' not found"))?
                .clone();
            if let Some(tbl) = table_override {
                schema.table = Some(tbl);
            }
            let (_, items) = extract_items_with_path(raw_text, format, list_path)?;
            let batch = parse_dynamic_records(schema_key, &schema, profile, &items, ctx)?;
            Ok(PreparedTask::Dynamic {
                schema_key: schema_key.clone(),
                schema,
                batch,
            })
        }
        TargetKind::DownloadOnly(_) => unreachable!(),
    }
}

struct DownloadOutcome {
    text: Option<String>,
    suggested_filename: Option<String>,
    artifact: Option<DownloadArtifact>,
}

#[allow(clippy::too_many_arguments)]
async fn execute_download_or_export_target(
    session_path: &Path,
    args: &SyncArgs,
    manifest_dir: &Path,
    item: &ManifestTarget,
    mode: FetchMode,
    download_only: bool,
    ctx: &mut TemplateContext,
) -> Result<(Option<DownloadOutcome>, Option<u8>)> {
    let session = load_session(session_path)?;

    let (bytes_report, early_exit, require_cookies) = match mode {
        FetchMode::Download => {
            let url = item
                .url
                .as_deref()
                .context("download target requires 'url'")?;
            let rendered_url = ctx.render(url)?;
            let method = match item.method.as_deref() {
                Some(m) => parse_http_method(m)?,
                None => args.method.into(),
            };
            let mut headers = render_all(ctx, &args.headers)?;
            headers.extend(render_all(ctx, &item.headers)?);
            let data = item
                .data
                .as_deref()
                .or(args.data.as_deref())
                .map(|d| ctx.render(d))
                .transpose()?;
            let placement = match item.mtgsig_placement.as_deref() {
                Some(p) => parse_mtgsig_placement(p)?,
                None => args.mtgsig_placement.into(),
            };
            let h5guard = target_h5guard(args, item)?;
            let mtgsig = if h5guard.is_some() || args.signer_url.is_some() {
                None
            } else {
                item.mtgsig.clone().or_else(|| args.mtgsig.clone())
            };
            let (rep, code) = fetch_url_bytes_with_session(
                &session,
                &rendered_url,
                method,
                headers,
                mtgsig,
                placement,
                args.signer_url.clone(),
                h5guard,
                data,
                args.data_file.clone(),
                args.retries,
                args.allow_expired,
                true,
            )
            .await?;
            (rep, code, true)
        }
        FetchMode::Export => {
            let export = item
                .export
                .as_ref()
                .context("export mode requires 'export' configuration")?;
            let (dl_url_opt, code) =
                run_export_trigger_and_poll(&session, args, item, export, ctx).await?;
            if let Some(c) = code {
                return Ok((None, Some(c)));
            }
            let dl_url = dl_url_opt.context("export did not yield a download URL")?;
            let mut headers = render_all(ctx, &args.headers)?;
            headers.extend(render_all(ctx, &export.download_headers)?);
            let (rep, code) = fetch_url_bytes_with_session(
                &session,
                &dl_url,
                reqwest::Method::GET,
                headers,
                None,
                MtgsigPlacement::Header,
                args.signer_url.clone(),
                target_h5guard(args, item)?,
                None,
                None,
                args.retries,
                args.allow_expired,
                false,
            )
            .await?;
            (rep, code, false)
        }
        FetchMode::Api => unreachable!(),
    };

    let _ = require_cookies;
    if let Some(code) = early_exit {
        return Ok((None, Some(code)));
    }
    let report = bytes_report.context("missing downloaded HTTP response")?;
    let suggested = report.suggested_filename();
    let explicit_fmt = item_explicit_format(item, args)?;

    let save_spec = item
        .save_to
        .as_deref()
        .map(PathBuf::from)
        .or_else(|| args.save_file.clone());

    let target_name = item
        .schema
        .as_deref()
        .or(item.dataset.as_deref())
        .unwrap_or("download")
        .to_string();

    let artifact = if let Some(spec) = save_spec {
        let resolved_spec = if spec.is_relative() && !manifest_dir.as_os_str().is_empty() {
            manifest_dir.join(&spec)
        } else {
            spec
        };
        let saved_path = save_downloaded_bytes(
            ctx,
            &resolved_spec,
            &report.body,
            suggested.as_deref(),
            explicit_fmt,
        )?;
        Some(DownloadArtifact {
            target: target_name,
            saved_file: saved_path.display().to_string(),
            bytes: report.body.len(),
            filename: suggested.clone(),
            imported: !download_only,
        })
    } else if download_only {
        bail!(
            "target '{}' has download_only=true; set 'save_to' or pass --save-file <PATH>",
            target_name
        );
    } else {
        None
    };

    let text = if download_only {
        None
    } else {
        Some(decode_utf8_payload(&report.body)?)
    };

    Ok((
        Some(DownloadOutcome {
            text,
            suggested_filename: suggested,
            artifact,
        }),
        None,
    ))
}

async fn run_export_trigger_and_poll(
    session: &SessionData,
    args: &SyncArgs,
    item: &ManifestTarget,
    export: &ExportConfig,
    ctx: &mut TemplateContext,
) -> Result<(Option<String>, Option<u8>)> {
    let trigger_raw = export
        .trigger_url
        .as_deref()
        .or(item.url.as_deref())
        .context("export config requires 'trigger_url' or target 'url'")?;
    if let Some(reason) = &item.deprecated {
        bail!("dataset 已下线（deprecated）：{reason}");
    }
    let trigger_url = ctx.render(trigger_raw)?;
    let trigger_method = match export.trigger_method.as_deref() {
        Some(m) => parse_http_method(m)?,
        None => reqwest::Method::POST,
    };
    let mut trigger_headers = render_all(ctx, &args.headers)?;
    trigger_headers.extend(render_all(ctx, &item.headers)?);
    trigger_headers.extend(render_all(ctx, &export.trigger_headers)?);
    let trigger_data = export
        .trigger_data
        .as_deref()
        .or(item.data.as_deref())
        .or(args.data.as_deref())
        .map(|d| ctx.render(d))
        .transpose()?;
    let placement = match item.mtgsig_placement.as_deref() {
        Some(p) => parse_mtgsig_placement(p)?,
        None => args.mtgsig_placement.into(),
    };
    let h5guard = target_h5guard(args, item)?;
    let mtgsig = if h5guard.is_some() || args.signer_url.is_some() {
        None
    } else {
        item.mtgsig.clone().or_else(|| args.mtgsig.clone())
    };

    let trigger_started_ms = (now_epoch_secs() * 1000.0) as i64;
    let (trigger_bytes, early_exit) = fetch_url_bytes_with_session(
        session,
        &trigger_url,
        trigger_method,
        trigger_headers,
        mtgsig,
        placement,
        args.signer_url.clone(),
        h5guard.clone(),
        trigger_data,
        args.data_file.clone(),
        args.retries,
        args.allow_expired,
        true,
    )
    .await?;
    if let Some(code) = early_exit {
        return Ok((None, Some(code)));
    }
    let trigger_rep = trigger_bytes.context("missing export trigger response")?;
    let trigger_text = decode_utf8_payload(&trigger_rep.body)?;
    let trigger_json: Value = serde_json::from_str(&trigger_text)
        .context("export trigger response must be valid JSON")?;

    if let Some(task_id_path) = &export.task_id_path
        && let Some(val) = extract_dot_path(&trigger_json, task_id_path)
        && let Some(task_id) = value_to_scalar_string(val)
    {
        ctx.set_var("task_id", task_id);
    }

    // 兜底：触发端被限流（如 income 的 60 分钟一次）时，上游不会返回 taskId，
    // 此时直接到下载记录列表里取最近的已完成任务，避免整条链路判失败。
    let task_unresolved = ctx
        .vars
        .get("task_id")
        .map(|v| v.trim().is_empty())
        .unwrap_or(true);
    if task_unresolved {
        let upstream_msg = trigger_json
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .or_else(|| trigger_json.get("message").and_then(Value::as_str))
            .unwrap_or("");
        if let Some(poll_raw) = export.poll_url.as_deref()
            && let Some(list_path) = export.poll_list_path.as_deref()
        {
            eprintln!(
                "note: 导出任务提交被上游拒绝（{}），改为复用下载记录里最近一次已完成的文件",
                if upstream_msg.is_empty() {
                    "未返回 taskId"
                } else {
                    upstream_msg
                }
            );
            let poll_url = ctx.render(poll_raw)?;
            let mut poll_headers = render_all(ctx, &args.headers)?;
            poll_headers.extend(render_all(ctx, &export.poll_headers)?);
            let poll_method = match export.poll_method.as_deref() {
                Some(m) => parse_http_method(m)?,
                None => reqwest::Method::GET,
            };
            let poll_data = export
                .poll_data
                .as_deref()
                .map(|d| ctx.render(d))
                .transpose()?;
            let (poll_bytes, _code) = fetch_url_bytes_with_session(
                session,
                &poll_url,
                poll_method,
                poll_headers,
                None,
                placement,
                args.signer_url.clone(),
                h5guard.clone(),
                poll_data,
                None,
                args.retries,
                args.allow_expired,
                true,
            )
            .await?;
            if let Some(poll_rep) = poll_bytes {
                let poll_text = decode_utf8_payload(&poll_rep.body)?;
                let poll_json: Value =
                    serde_json::from_str(&poll_text).context("export poll response must be valid JSON")?;
                if let Some(arr) = extract_dot_path(&poll_json, list_path).and_then(Value::as_array) {
                    let ready_hit = arr.iter().find(|item| {
                        let st = export
                            .status_path
                            .as_deref()
                            .and_then(|p| extract_dot_path(item, p))
                            .and_then(value_to_scalar_string);
                        let url = export
                            .download_url_path
                            .as_deref()
                            .and_then(|p| extract_dot_path(item, p))
                            .and_then(value_to_scalar_string);
                        let ready = match st {
                            Some(st) => export
                                .ready_values
                                .iter()
                                .any(|r| r.eq_ignore_ascii_case(&st))
                                || export.ready_values.is_empty(),
                            None => false,
                        };
                        ready && url.map(|u| !u.is_empty()).unwrap_or(false)
                    });
                    if let Some(hit) = ready_hit {
                        if let Some(tid) = export
                            .match_field
                            .as_deref()
                            .and_then(|p| extract_dot_path(hit, p))
                            .and_then(value_to_scalar_string)
                        {
                            ctx.set_var("task_id", tid);
                        }
                        if let Some(fname) = extract_candidate_filename(hit, export) {
                            ctx.set_var("matched_filename", fname);
                        }
                        if let Some(url) = export
                            .download_url_path
                            .as_deref()
                            .and_then(|p| extract_dot_path(hit, p))
                            .and_then(value_to_scalar_string)
                            && !url.is_empty()
                        {
                            return Ok((Some(url), None));
                        }
                    }
                }
            }
            bail!(
                "导出任务被上游拒绝，且下载记录中没有可用的已完成文件，请稍后重试或到【财务管理-下载管理】查看"
            );
        }
        bail!("导出任务提交未返回 taskId，且未配置 poll_url，无法继续");
    }

    if let Some(trig_fname_path) = &export.trigger_filename_path
        && let Some(val) = extract_dot_path(&trigger_json, trig_fname_path)
        && let Some(fname) = value_to_scalar_string(val)
        && !fname.is_empty()
    {
        ctx.set_var("expected_filename", fname);
    }

    if let Some(dl_path) = &export.download_url_path
        && let Some(url) = extract_dot_path(&trigger_json, dl_path).and_then(value_to_scalar_string)
        && !url.is_empty()
    {
        return Ok((Some(url), None));
    }

    let poll_raw = export.poll_url.as_deref().context(
        "export trigger did not return download_url_path and no 'poll_url' was configured",
    )?;
    let poll_method = match export.poll_method.as_deref() {
        Some(m) => parse_http_method(m)?,
        None => reqwest::Method::GET,
    };

    let mut pinned_file_id: Option<String> = None;
    for attempt in 0..export.max_polls {
        if attempt > 0 && export.poll_interval_ms > 0 {
            tokio::time::sleep(Duration::from_millis(export.poll_interval_ms)).await;
        }
        let poll_url = ctx.render(poll_raw)?;
        let mut poll_headers = render_all(ctx, &args.headers)?;
        poll_headers.extend(render_all(ctx, &export.poll_headers)?);
        let poll_data = export
            .poll_data
            .as_deref()
            .map(|d| ctx.render(d))
            .transpose()?;
        let (poll_bytes, code) = fetch_url_bytes_with_session(
            session,
            &poll_url,
            poll_method.clone(),
            poll_headers,
            None,
            placement,
            args.signer_url.clone(),
            h5guard.clone(),
            poll_data,
            None,
            args.retries,
            args.allow_expired,
            true,
        )
        .await?;
        if let Some(c) = code {
            return Ok((None, Some(c)));
        }
        let poll_rep = poll_bytes.context("missing export poll response")?;
        let poll_text = decode_utf8_payload(&poll_rep.body)?;
        let poll_json: Value =
            serde_json::from_str(&poll_text).context("export poll response must be valid JSON")?;

        let status_source: &Value = if let Some(list_path) = &export.poll_list_path {
            let Some(arr) = extract_dot_path(&poll_json, list_path).and_then(Value::as_array)
            else {
                continue;
            };
            let Some(matched) = find_matching_export_record(
                arr,
                export,
                ctx,
                pinned_file_id.as_deref(),
                trigger_started_ms,
            )?
            else {
                continue;
            };
            if let Some(id_path) = &export.file_id_path
                && let Some(fid) =
                    extract_dot_path(matched, id_path).and_then(value_to_scalar_string)
            {
                pinned_file_id = Some(fid.clone());
                ctx.set_var("file_id", fid);
            }
            if let Some(fname) = extract_candidate_filename(matched, export) {
                ctx.set_var("matched_filename", fname);
            }
            matched
        } else {
            &poll_json
        };

        let status_str = export
            .status_path
            .as_deref()
            .and_then(|p| extract_dot_path(status_source, p))
            .and_then(value_to_scalar_string);

        if let Some(st) = &status_str
            && export
                .failed_values
                .iter()
                .any(|f| f.eq_ignore_ascii_case(st))
        {
            bail!("export task failed with status '{st}'");
        }

        let dl_url = export
            .download_url_path
            .as_deref()
            .and_then(|p| extract_dot_path(status_source, p))
            .and_then(value_to_scalar_string)
            .filter(|u| !u.is_empty());

        let is_ready = if !export.ready_values.is_empty() {
            status_str.as_deref().is_some_and(|st| {
                export
                    .ready_values
                    .iter()
                    .any(|r| r.eq_ignore_ascii_case(st))
            })
        } else {
            dl_url.is_some()
        };

        if is_ready && let Some(url) = dl_url {
            return Ok((Some(url), None));
        }
    }

    bail!(
        "export task timed out after {} polls without a ready download URL",
        export.max_polls
    )
}

fn find_matching_export_record<'a>(
    items: &'a [Value],
    export: &ExportConfig,
    ctx: &TemplateContext,
    pinned_file_id: Option<&str>,
    trigger_started_ms: i64,
) -> Result<Option<&'a Value>> {
    if let Some(pid) = pinned_file_id
        && let Some(id_path) = &export.file_id_path
    {
        for item in items {
            if extract_dot_path(item, id_path)
                .and_then(value_to_scalar_string)
                .as_deref()
                == Some(pid)
            {
                return Ok(Some(item));
            }
        }
    }

    let expected_field_val = export
        .match_value
        .as_deref()
        .map(|v| ctx.render(v))
        .transpose()?;
    let expected_exact = if let Some(exact_tmpl) = export.match_filename_exact.as_deref() {
        Some(ctx.render(exact_tmpl)?)
    } else if export.trigger_filename_path.is_some()
        && export.match_filename_prefix.is_none()
        && export.match_filename_contains.is_none()
        && export.match_filename_glob.is_none()
    {
        ctx.vars.get("expected_filename").cloned()
    } else {
        None
    };
    let expected_prefix = export
        .match_filename_prefix
        .as_deref()
        .map(|v| ctx.render(v))
        .transpose()?;
    let expected_contains = export
        .match_filename_contains
        .as_deref()
        .map(|v| ctx.render(v))
        .transpose()?;
    let expected_glob = export
        .match_filename_glob
        .as_deref()
        .map(|v| ctx.render(v))
        .transpose()?;

    let min_time_ms: Option<i64> = if let Some(min_tmpl) = &export.min_time {
        let rendered = ctx.render(min_tmpl)?;
        Some(
            parse_timestamp_ms(&Value::String(rendered.clone()))
                .with_context(|| format!("invalid min_time '{rendered}' in export config"))?,
        )
    } else if export.match_after_trigger {
        Some(trigger_started_ms.saturating_sub(export.time_skew_secs.saturating_mul(1000)))
    } else {
        None
    };

    let mut matched_candidates: Vec<(Option<i64>, &Value)> = Vec::new();
    for item in items {
        if let (Some(field_path), Some(expected)) =
            (&export.match_field, expected_field_val.as_deref())
        {
            let actual = extract_dot_path(item, field_path).and_then(value_to_scalar_string);
            if actual.as_deref() != Some(expected) {
                continue;
            }
        }

        let item_time_ms = export
            .time_path
            .as_deref()
            .and_then(|tp| extract_dot_path(item, tp))
            .and_then(parse_timestamp_ms);

        if let Some(min_ms) = min_time_ms {
            let Some(ts) = item_time_ms else {
                continue;
            };
            if ts < min_ms {
                continue;
            }
        }

        let needs_filename = expected_exact.is_some()
            || expected_prefix.is_some()
            || expected_contains.is_some()
            || expected_glob.is_some();
        if needs_filename {
            let Some(fname) = extract_candidate_filename(item, export) else {
                continue;
            };
            if let Some(exact) = expected_exact.as_deref()
                && fname != exact
            {
                continue;
            }
            if let Some(prefix) = expected_prefix.as_deref()
                && !fname.starts_with(prefix)
            {
                continue;
            }
            if let Some(substr) = expected_contains.as_deref()
                && !fname.contains(substr)
            {
                continue;
            }
            if let Some(glob) = expected_glob.as_deref()
                && !glob_matches(glob, &fname)
            {
                continue;
            }
        }

        if export.match_pick == MatchPickMode::First {
            return Ok(Some(item));
        }
        matched_candidates.push((item_time_ms, item));
    }

    if matched_candidates.is_empty() {
        return Ok(None);
    }
    let best = matched_candidates
        .into_iter()
        .max_by_key(|(ts, _)| ts.unwrap_or(i64::MIN))
        .map(|(_, item)| item);
    Ok(best)
}

fn extract_candidate_filename(item: &Value, export: &ExportConfig) -> Option<String> {
    if let Some(path) = &export.filename_path {
        return extract_dot_path(item, path).and_then(value_to_scalar_string);
    }
    for key in ["name", "fileName", "filename", "taskUrl"] {
        if let Some(s) = extract_dot_path(item, key).and_then(value_to_scalar_string)
            && !s.is_empty()
        {
            return Some(s);
        }
    }
    None
}

fn glob_matches(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star_idx, mut match_idx) = (None, 0usize);

    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = ti;
            pi += 1;
        } else if let Some(s_idx) = star_idx {
            pi = s_idx + 1;
            match_idx += 1;
            ti = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn populate_session_cookie_vars(ctx: &mut TemplateContext, session: &SessionData) {
    let now = now_epoch_secs();
    for c in &session.cookies {
        if c.expires.is_none_or(|exp| exp > now) && !c.value.is_empty() {
            ctx.set_var(format!("cookie:{}", c.name), &c.value);
        }
    }
}

fn value_to_scalar_string(val: &Value) -> Option<String> {
    match val {
        Value::String(s) => Some(s.trim().to_string()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

#[cfg(windows)]
fn try_decode_gb18030(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.starts_with(b"PK") {
        return None;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            dw_flags: u32,
            lp_multi_byte_str: *const u8,
            cb_multi_byte: i32,
            lp_wide_char_str: *mut u16,
            cch_wide_char: i32,
        ) -> i32;
    }
    const CP_GB18030: u32 = 54936;
    const MB_ERR_INVALID_CHARS: u32 = 0x0000_0008;
    let len = i32::try_from(bytes.len()).ok()?;
    let needed = unsafe {
        MultiByteToWideChar(
            CP_GB18030,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            len,
            std::ptr::null_mut(),
            0,
        )
    };
    if needed <= 0 {
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    let written = unsafe {
        MultiByteToWideChar(
            CP_GB18030,
            MB_ERR_INVALID_CHARS,
            bytes.as_ptr(),
            len,
            wide.as_mut_ptr(),
            needed,
        )
    };
    if written <= 0 {
        return None;
    }
    String::from_utf16(&wide[..written as usize]).ok()
}

#[cfg(unix)]
fn try_decode_gb18030(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || bytes.starts_with(b"PK") {
        return None;
    }
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("iconv")
        .args(["-f", "GB18030", "-t", "UTF-8"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(bytes);
    }
    let out = child.wait_with_output().ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

#[cfg(not(any(windows, unix)))]
fn try_decode_gb18030(_bytes: &[u8]) -> Option<String> {
    None
}

pub(crate) fn decode_utf8_payload(bytes: &[u8]) -> Result<String> {
    let s = match std::str::from_utf8(bytes) {
        Ok(utf8) => utf8.to_string(),
        Err(utf8_err) => try_decode_gb18030(bytes).with_context(|| {
            format!(
                "downloaded payload is not valid UTF-8 or GB18030 text (use --download-only or download_only: true for binary files): {utf8_err}"
            )
        })?,
    };
    let prefix = s
        .trim_start_matches('\u{feff}')
        .trim_start()
        .chars()
        .take(32)
        .collect::<String>()
        .to_ascii_lowercase();
    if prefix.starts_with("<!doctype html")
        || prefix.starts_with("<html")
        || prefix.starts_with("<head")
        || prefix.starts_with("<body")
    {
        bail!(
            "upstream returned an HTML page instead of JSON/CSV data (check session login or risk status)"
        );
    }
    Ok(s)
}

/// 上游 fileName 有时是 percent-encoded（下载链接文件名），落盘前解码，避免中文变 %E6%96%B0…
fn decode_percent_filename(raw: &str) -> String {
    if !raw.contains('%') {
        return raw.to_string();
    }
    let bytes = raw.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn save_downloaded_bytes(
    ctx: &mut TemplateContext,
    raw_dest: &Path,
    bytes: &[u8],
    suggested_filename: Option<&str>,
    format: InputFormat,
) -> Result<PathBuf> {
    let default_ext = match format {
        InputFormat::Json => "json",
        InputFormat::Csv => "csv",
        InputFormat::Auto => {
            let trimmed = String::from_utf8_lossy(&bytes[..bytes.len().min(64)]);
            let t = trimmed.trim_start_matches('\u{feff}').trim_start();
            if t.starts_with('{') || t.starts_with('[') {
                "json"
            } else if bytes.contains(&0) {
                "bin"
            } else {
                "csv"
            }
        }
    };
    let fallback_name = suggested_filename
        .map(decode_percent_filename)
        .unwrap_or_else(|| format!("download.{default_ext}"));
    ctx.set_var("filename", &fallback_name);

    let dest_str = raw_dest.to_string_lossy();
    let ends_with_sep = dest_str.ends_with('/') || dest_str.ends_with('\\');
    let rendered = PathBuf::from(ctx.render(&dest_str)?);

    let final_path = if ends_with_sep || rendered.is_dir() {
        rendered.join(&fallback_name)
    } else {
        rendered
    };

    if let Some(parent) = final_path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).with_context(|| {
            format!("failed to create download directory '{}'", parent.display())
        })?;
    }
    fs::write(&final_path, bytes)
        .with_context(|| format!("failed to write downloaded file '{}'", final_path.display()))?;
    Ok(final_path)
}

#[allow(clippy::too_many_arguments)]
async fn fetch_single_page_for_target(
    session_path: &Path,
    args: &SyncArgs,
    manifest_dir: &Path,
    item: &ManifestTarget,
    ctx: &TemplateContext,
) -> Result<(String, InputFormat, Option<u8>)> {
    let rendered_url = item.url.as_deref().map(|u| ctx.render(u)).transpose()?;

    if let Some(reason) = &item.deprecated {
        bail!("dataset 已下线（deprecated）：{reason}");
    }
    let resolved_input = match &item.input {
        Some(p) => {
            let rendered = render_path_template(ctx, p)?;
            Some(
                if rendered.as_os_str() != "-"
                    && rendered.is_relative()
                    && !manifest_dir.as_os_str().is_empty()
                {
                    manifest_dir.join(rendered)
                } else {
                    rendered
                },
            )
        }
        None => None,
    };

    let method = match item.method.as_deref() {
        Some(m) => parse_http_method(m)?,
        None => args.method.into(),
    };

    let mut headers = render_all(ctx, &args.headers)?;
    headers.extend(render_all(ctx, &item.headers)?);

    let item_h5guard = target_h5guard(args, item)?;
    let item_mtgsig = if item_h5guard.is_some() || args.signer_url.is_some() {
        None
    } else {
        item.mtgsig.clone().or_else(|| args.mtgsig.clone())
    };
    let item_placement = match item.mtgsig_placement.as_deref() {
        Some(p) => parse_mtgsig_placement(p)?,
        None => args.mtgsig_placement.into(),
    };
    let item_format = resolve_input_format(
        item_explicit_format(item, args)?,
        resolved_input.as_deref(),
        None,
    );

    let raw_data = item.data.clone().or_else(|| args.data.clone());
    let rendered_data = raw_data.as_deref().map(|d| ctx.render(d)).transpose()?;

    // Write guard: state-changing targets (e.g. replying to a review) are dry-run by
    // default — a wrong reply is visible to customers and cannot be recalled.
    if item.write {
        let label = item.dataset.as_deref().unwrap_or("write");
        if !args.confirm {
            println!("[dry-run] {label}: 未发送任何请求（缺少 --confirm）");
            println!(
                "  请求 : {method:?} {}",
                rendered_url.as_deref().unwrap_or("-")
            );
            println!("  正文 : {}", rendered_data.as_deref().unwrap_or("-"));
            println!("  确认无误后重跑并追加 --confirm 才会真正提交");
            let preview = serde_json::json!({
                "dry_run": true,
                "dataset": label,
                "method": format!("{method:?}"),
                "url": rendered_url,
                "body": rendered_data,
            });
            return Ok((preview.to_string(), InputFormat::Json, None));
        }
        let delay = args.write_interval_ms.min(60_000);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
    }

    let (payload, early_exit) = fetch_or_read_payload(
        session_path,
        rendered_url.as_deref(),
        resolved_input.as_deref(),
        method,
        headers,
        item_mtgsig,
        item_placement,
        args.signer_url.clone(),
        item_h5guard,
        rendered_data,
        args.data_file.clone(),
        args.retries,
        args.allow_expired,
    )
    .await?;

    if early_exit.is_none() {
        validate_upstream_json_envelope(&payload, item_format)?;
    }

    Ok((payload, item_format, early_exit))
}

fn json_code_is_ok(code: &Value) -> bool {
    match code {
        Value::Number(n) => n.as_i64().is_some_and(|v| v == 0 || v == 200),
        Value::String(s) => matches!(s.trim(), "0" | "200"),
        _ => false,
    }
}

fn validate_upstream_json_envelope(raw: &str, format: InputFormat) -> Result<()> {
    if matches!(format, InputFormat::Csv) {
        return Ok(());
    }
    let trimmed = raw.trim_start_matches('\u{feff}').trim();
    if !trimmed.starts_with('{') {
        return Ok(());
    }
    let Ok(root) = serde_json::from_str::<Value>(trimmed) else {
        return Ok(());
    };

    if let Some(err_obj) = root.get("error").and_then(Value::as_object)
        && (err_obj.contains_key("code") || err_obj.contains_key("message"))
    {
        let code = err_obj
            .get("code")
            .map(std::string::ToString::to_string)
            .unwrap_or_else(|| "unknown".to_string());
        let msg = err_obj
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("upstream error");
        bail!("upstream API business error (code={code}): {msg}");
    }

    if root.get("success") == Some(&Value::Bool(false))
        && root.get("data").is_none_or(Value::is_null)
    {
        let code = root
            .get("code")
            .map(std::string::ToString::to_string)
            .unwrap_or_else(|| "unknown".to_string());
        let msg = root
            .get("msg")
            .or_else(|| root.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("upstream returned success=false");
        bail!("upstream API business error (code={code}): {msg}");
    }

    // Write endpoints answer with `{"resp":{"code":200,...},"data":<id>}`; the generic
    // blocks below only inspect `data` when it is an object, so check `resp.code` here.
    if let Some(resp) = root.get("resp").and_then(Value::as_object)
        && let Some(code) = resp.get("code")
        && !json_code_is_ok(code)
    {
        let msg = resp
            .get("msg")
            .or_else(|| resp.get("message"))
            .and_then(Value::as_str)
            .unwrap_or("upstream rejected the request");
        bail!("upstream API business error (code={code}): {msg}");
    }

    if let Some(inner) = root.get("data").and_then(Value::as_object)
        && inner.get("data").is_none_or(Value::is_null)
    {
        if let Some(resp) = inner.get("resp").and_then(Value::as_object)
            && let Some(code) = resp.get("code")
            && !json_code_is_ok(code)
        {
            let msg = resp
                .get("msg")
                .or_else(|| resp.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("upstream rejected request parameters");
            bail!("upstream API business error (code={code}): {msg}");
        }
        if let Some(code) = inner.get("code")
            && !json_code_is_ok(code)
        {
            let msg = inner
                .get("msg")
                .or_else(|| inner.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("upstream rejected request parameters");
            bail!("upstream API business error (code={code}): {msg}");
        }
    }

    Ok(())
}

fn item_explicit_format(item: &ManifestTarget, args: &SyncArgs) -> Result<InputFormat> {
    match item.format.as_deref() {
        Some(f) => parse_input_format(f),
        None => Ok(args.format.into()),
    }
}

fn render_all(ctx: &TemplateContext, items: &[String]) -> Result<Vec<String>> {
    items.iter().map(|s| ctx.render(s)).collect()
}

async fn fetch_target_items(
    session_path: &Path,
    args: &SyncArgs,
    manifest_dir: &Path,
    item: &ManifestTarget,
    ctx: &mut TemplateContext,
) -> Result<(
    Option<Vec<Value>>,
    Option<(String, InputFormat)>,
    Option<u8>,
)> {
    let effective_list_path = args.list_path.as_deref().or(item.list_path.as_deref());

    let Some(raw_pag) = &item.pagination else {
        let (payload, format, early_exit) =
            fetch_single_page_for_target(session_path, args, manifest_dir, item, ctx).await?;
        if let Some(code) = early_exit {
            return Ok((None, None, Some(code)));
        }
        if let Some(lp) = effective_list_path {
            let (_, items) = extract_items_with_path(&payload, format, Some(lp))?;
            return Ok((Some(items), None, None));
        }
        return Ok((None, Some((payload, format)), None));
    };
    let pag_owned = effective_pagination(raw_pag, args);
    let pag = &pag_owned;

    let mut all_items = Vec::new();
    let mut state = PaginationState::new(pag);

    while state.has_budget(pag.max_pages) {
        state.apply_to_context(ctx, pag);
        let (payload, format, early_exit) =
            fetch_single_page_for_target(session_path, args, manifest_dir, item, ctx).await?;
        if let Some(code) = early_exit {
            return Ok((None, None, Some(code)));
        }
        let (root_opt, page_items) =
            extract_items_with_path(&payload, format, effective_list_path)?;
        let count = page_items.len();
        all_items.extend(page_items);
        if !state.advance_and_should_continue(pag, root_opt.as_ref(), count, all_items.len())? {
            break;
        }
    }

    Ok((Some(all_items), None, None))
}

#[allow(clippy::too_many_arguments)]
async fn fetch_dynamic_target_batch(
    profile: &str,
    session_path: &Path,
    args: &SyncArgs,
    manifest_dir: &Path,
    item: &ManifestTarget,
    schema_key: &str,
    schema: &DynamicSchemaDef,
    ctx: &mut TemplateContext,
) -> Result<(Option<DynamicBatch>, Option<u8>)> {
    let effective_list_path = args.list_path.as_deref().or(item.list_path.as_deref());

    let Some(raw_pag) = &item.pagination else {
        let (payload, format, early_exit) =
            fetch_single_page_for_target(session_path, args, manifest_dir, item, ctx).await?;
        if let Some(code) = early_exit {
            return Ok((None, Some(code)));
        }
        let (_, items) = extract_items_with_path(&payload, format, effective_list_path)?;
        let batch = parse_dynamic_records(schema_key, schema, profile, &items, ctx)?;
        return Ok((Some(batch), None));
    };
    let pag_owned = effective_pagination(raw_pag, args);
    let pag = &pag_owned;

    let mut combined: Option<DynamicBatch> = None;
    let mut total_items = 0usize;
    let mut state = PaginationState::new(pag);

    while state.has_budget(pag.max_pages) {
        state.apply_to_context(ctx, pag);
        let (payload, format, early_exit) =
            fetch_single_page_for_target(session_path, args, manifest_dir, item, ctx).await?;
        if let Some(code) = early_exit {
            return Ok((None, Some(code)));
        }
        let (root_opt, page_items) =
            extract_items_with_path(&payload, format, effective_list_path)?;
        let count = page_items.len();
        total_items += count;

        let page_batch = parse_dynamic_records(schema_key, schema, profile, &page_items, ctx)?;
        match &mut combined {
            Some(existing) => existing.rows.extend(page_batch.rows),
            None => combined = Some(page_batch),
        }

        if !state.advance_and_should_continue(pag, root_opt.as_ref(), count, total_items)? {
            break;
        }
    }

    let batch = match combined {
        Some(b) => b,
        None => parse_dynamic_records(schema_key, schema, profile, &[], ctx)?,
    };

    // Completeness guard: if the upstream reported a total larger than what we
    // actually collected, say so loudly instead of writing a short file.
    if let Some(expected) = state.expected_total
        && total_items < expected
    {
        eprintln!(
            "warn: 数据可能不完整 — 上游 total={expected}，实际拉到 {total_items} 行（{n} 页）。\n\
             建议：重跑并加 `--max-pages 0` 全量翻页，或分日期区间缩小窗口后核对总数。",
            n = state.pages_fetched
        );
    }

    Ok((Some(batch), None))
}

fn effective_pagination(base: &PaginationConfig, args: &SyncArgs) -> PaginationConfig {
    let mut cfg = base.clone();
    if args.first_page {
        cfg.max_pages = 1;
    } else if let Some(mp) = args.max_pages {
        cfg.max_pages = if mp == 0 { AUTO_MAX_PAGES } else { mp };
    } else if cfg.max_pages == 0 {
        // `0` in a schema means "auto": keep paging until the server says
        // there is nothing left, bounded by a safety ceiling.
        cfg.max_pages = AUTO_MAX_PAGES;
    }
    if let Some(ps) = args.page_size {
        cfg.page_size = ps.max(1);
    }
    cfg
}

/// Hard ceiling for auto pagination, so a misbehaving upstream cannot loop forever.
const AUTO_MAX_PAGES: u32 = 400;

struct PaginationState {
    page: u32,
    pages_fetched: u32,
    cursor: Option<String>,
    /// Last total reported by the upstream, used to detect silent truncation.
    expected_total: Option<usize>,
}

impl PaginationState {
    fn new(pag: &PaginationConfig) -> Self {
        let cursor = match pag.mode {
            PaginationMode::Cursor => Some(pag.initial_cursor.clone().unwrap_or_default()),
            PaginationMode::Page => pag.initial_cursor.clone(),
        };
        Self {
            page: pag.start_page,
            pages_fetched: 0,
            cursor,
            expected_total: None,
        }
    }

    fn has_budget(&self, max_pages: u32) -> bool {
        self.pages_fetched < max_pages
    }

    fn apply_to_context(&self, ctx: &mut TemplateContext, pag: &PaginationConfig) {
        ctx.page = Some(self.page);
        ctx.page_size = Some(pag.page_size);
        ctx.cursor = self.cursor.clone();
    }

    fn advance_and_should_continue(
        &mut self,
        pag: &PaginationConfig,
        root: Option<&Value>,
        page_count: usize,
        total_accumulated: usize,
    ) -> Result<bool> {
        self.pages_fetched += 1;
        if page_count == 0 || self.pages_fetched >= pag.max_pages {
            return Ok(false);
        }

        if let Some(stop_path) = &pag.stop_when_true_path
            && let Some(r) = root
            && let Some(val) = extract_dot_path(r, stop_path)
            && value_is_truthy(val)
        {
            return Ok(false);
        }

        if let Some(has_more_path) = &pag.has_more_path
            && let Some(r) = root
            && let Some(val) = extract_dot_path(r, has_more_path)
            && !value_is_truthy(val)
        {
            return Ok(false);
        }

        if let Some(total_path) = &pag.total_path
            && let Some(r) = root
            && let Some(val) = extract_dot_path(r, total_path)
            && let Some(total) = value_as_usize(val)
        {
            self.expected_total = Some(total);
            if total_accumulated >= total {
                return Ok(false);
            }
        }

        if pag.mode == PaginationMode::Cursor || pag.next_cursor_path.is_some() {
            let Some(cursor_path) = &pag.next_cursor_path else {
                return Ok(false);
            };
            let next_cursor = root
                .and_then(|r| extract_dot_path(r, cursor_path))
                .and_then(value_to_nonempty_cursor);
            let Some(next) = next_cursor else {
                return Ok(false);
            };
            if self.cursor.as_deref() == Some(next.as_str()) {
                return Ok(false);
            }
            self.cursor = Some(next);
            self.page = self.page.saturating_add(1);
            return Ok(true);
        }

        if pag.has_more_path.is_none()
            && pag.total_path.is_none()
            && (page_count as u32) < pag.page_size
        {
            return Ok(false);
        }

        self.page = self.page.saturating_add(1);
        Ok(true)
    }
}

fn value_is_truthy(val: &Value) -> bool {
    match val {
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_i64().map(|v| v != 0).unwrap_or(false),
        Value::String(s) => {
            let trimmed = s.trim();
            !(trimmed.is_empty()
                || trimmed.eq_ignore_ascii_case("false")
                || trimmed == "0"
                || trimmed.eq_ignore_ascii_case("no"))
        }
        Value::Null => false,
        _ => true,
    }
}

fn value_as_usize(val: &Value) -> Option<usize> {
    match val {
        Value::Number(n) => n.as_u64().and_then(|v| usize::try_from(v).ok()),
        Value::String(s) => s.trim().parse::<usize>().ok(),
        _ => None,
    }
}

fn value_to_nonempty_cursor(val: &Value) -> Option<String> {
    match val {
        Value::Null => None,
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

async fn execute_prepared_tasks(
    profile: &str,
    args: &SyncArgs,
    tasks: Vec<PreparedTask>,
    downloads: Vec<DownloadArtifact>,
    as_json: bool,
) -> Result<u8> {
    let _ = execute_prepared_tasks_inner(profile, args, tasks, downloads, as_json, true).await?;
    Ok(0)
}

#[derive(Debug, Clone, Serialize)]
struct CsvWriteReport {
    table: String,
    rows: usize,
    file_name: String,
    file: String,
    bytes: usize,
}

fn sync_uses_database(args: &SyncArgs) -> bool {
    match args.output {
        Some(SyncOutputArg::Csv) => false,
        Some(SyncOutputArg::Db) => true,
        None => args.target.has_explicit_db_target(),
    }
}

fn write_batch_csv_file(
    csv_dir: &Path,
    profile: &str,
    table_name: &str,
    batch: &mut DynamicBatch,
) -> Result<CsvWriteReport> {
    fs::create_dir_all(csv_dir)
        .with_context(|| format!("failed to create CSV directory '{}'", csv_dir.display()))?;
    // Pagination can repeat a row when the upstream list shifts mid-scan; dedupe by key.
    let removed = dedupe_by_record_key(&mut batch.rows);
    if removed > 0 {
        eprintln!("note: 去重 {removed} 行（同一主键在多页重复出现）");
    }
    let today = TemplateContext::new(profile)
        .today_local
        .format("%Y-%m-%d")
        .to_string();
    let file_name = if profile == "default" {
        format!("{table_name}_{today}.csv")
    } else {
        format!("{profile}_{table_name}_{today}.csv")
    };
    let dest = csv_dir.join(&file_name);
    let csv_text = batch.to_csv_string();
    fs::write(&dest, csv_text.as_bytes())
        .with_context(|| format!("failed to write CSV '{}'", dest.display()))?;
    Ok(CsvWriteReport {
        table: table_name.to_string(),
        rows: batch.rows.len(),
        file_name,
        file: dest.display().to_string(),
        bytes: csv_text.len(),
    })
}

async fn execute_prepared_tasks_inner(
    profile: &str,
    args: &SyncArgs,
    tasks: Vec<PreparedTask>,
    downloads: Vec<DownloadArtifact>,
    as_json: bool,
    emit_output: bool,
) -> Result<Value> {
    if tasks.is_empty() {
        let out = serde_json::json!({
            "ok": true,
            "profile": profile,
            "downloads": downloads,
            "results": [],
        });
        if emit_output {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                for d in &downloads {
                    println!(
                        "Downloaded {} ({} bytes) -> {}",
                        d.target, d.bytes, d.saved_file
                    );
                }
            }
        }
        return Ok(out);
    }

    if !sync_uses_database(args) {
        let mut tables = build_table_mapping(&args.target, None)?;
        for t in &tasks {
            if let PreparedTask::Builtin {
                dataset,
                table_override: Some(tbl),
                ..
            } = t
            {
                tables.set(*dataset, tbl)?;
            }
        }
        let mut reports = Vec::with_capacity(tasks.len());
        for t in tasks {
            let (table_name, mut batch) = match t {
                PreparedTask::Builtin { dataset, batch, .. } => {
                    (tables.table_for(dataset), batch.dynamic)
                }
                PreparedTask::Dynamic {
                    schema_key,
                    schema,
                    batch,
                } => (schema.table.unwrap_or(schema_key), batch),
            };
            reports.push(write_batch_csv_file(
                &args.csv_dir,
                profile,
                &table_name,
                &mut batch,
            )?);
        }

        let mut out = serde_json::json!({
            "ok": true,
            "output": "csv",
            "csv_dir": args.csv_dir.display().to_string(),
            "profile": profile,
            "results": reports,
        });
        if !downloads.is_empty() {
            out["downloads"] = serde_json::to_value(&downloads)?;
        }
        if emit_output {
            if as_json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                for d in &downloads {
                    println!(
                        "Downloaded {} ({} bytes) -> {}",
                        d.target, d.bytes, d.saved_file
                    );
                }
                for r in &reports {
                    println!(
                        "Saved {} records to {} (csv, profile={})",
                        r.rows, r.file, profile
                    );
                }
            }
        }
        return Ok(out);
    }

    let mut cfg = build_storage_config(profile, &args.target, None, !args.no_auto_create)?;
    for t in &tasks {
        if let PreparedTask::Builtin {
            dataset,
            table_override: Some(tbl),
            ..
        } = t
        {
            cfg.tables.set(*dataset, tbl)?;
        }
    }

    let engine = StorageEngine::connect(&cfg).await?;
    let mut reports: Vec<SyncWriteReport> = Vec::with_capacity(tasks.len());

    for t in tasks {
        match t {
            PreparedTask::Builtin { batch, .. } => {
                reports.push(engine.upsert_batch(&cfg, profile, &batch).await?);
            }
            PreparedTask::Dynamic {
                schema_key,
                schema,
                batch,
            } => {
                if cfg.auto_create {
                    engine.ensure_dynamic_schema(&schema_key, &schema).await?;
                }
                reports.push(engine.upsert_dynamic_batch(&cfg, profile, &batch).await?);
            }
        }
    }

    let mut out = serde_json::json!({
        "ok": true,
        "backend": cfg.backend,
        "db_mode": cfg.db_mode,
        "profile": profile,
        "results": reports,
    });
    if !downloads.is_empty() {
        out["downloads"] = serde_json::to_value(&downloads)?;
    }

    if emit_output {
        if as_json {
            println!("{}", serde_json::to_string_pretty(&out)?);
        } else {
            for d in &downloads {
                println!(
                    "Downloaded {} ({} bytes) -> {}",
                    d.target, d.bytes, d.saved_file
                );
            }
            for r in &reports {
                println!(
                    "Synced {} records into {} ({}, mode={}, profile={})",
                    r.upserted, r.table_name, r.backend, r.db_mode, profile
                );
            }
        }
    }

    Ok(out)
}

fn render_path_template(ctx: &TemplateContext, path: &Path) -> Result<PathBuf> {
    if path.as_os_str() == "-" {
        return Ok(path.to_path_buf());
    }
    if let Some(s) = path.to_str()
        && s.contains("{{")
    {
        return Ok(PathBuf::from(ctx.render(s)?));
    }
    Ok(path.to_path_buf())
}

#[allow(clippy::too_many_arguments)]
async fn fetch_url_bytes(
    session_path: &Path,
    url: &str,
    method: reqwest::Method,
    headers: Vec<String>,
    mtgsig: Option<String>,
    mtgsig_placement: MtgsigPlacement,
    signer_url: Option<String>,
    h5guard_script: Option<H5guardSource>,
    data: Option<String>,
    data_file: Option<PathBuf>,
    retries: u32,
    allow_expired: bool,
    require_matching_cookies: bool,
) -> Result<(Option<HttpBytesReport>, Option<u8>)> {
    let session = load_session(session_path)?;
    fetch_url_bytes_with_session(
        &session,
        url,
        method,
        headers,
        mtgsig,
        mtgsig_placement,
        signer_url,
        h5guard_script,
        data,
        data_file,
        retries,
        allow_expired,
        require_matching_cookies,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn fetch_url_bytes_with_session(
    session: &SessionData,
    url: &str,
    method: reqwest::Method,
    headers: Vec<String>,
    mtgsig: Option<String>,
    mtgsig_placement: MtgsigPlacement,
    signer_url: Option<String>,
    h5guard_script: Option<H5guardSource>,
    data: Option<String>,
    data_file: Option<PathBuf>,
    retries: u32,
    allow_expired: bool,
    require_matching_cookies: bool,
) -> Result<(Option<HttpBytesReport>, Option<u8>)> {
    let req_opts = RequestOptions {
        url: url.to_string(),
        method,
        headers,
        mtgsig,
        signer_url,
        h5guard_script,
        mtgsig_placement,
        data,
        data_file,
        no_redirect: false,
        retries,
        allow_expired,
    };
    let resp =
        execute_authenticated_bytes_request(session, &req_opts, require_matching_cookies).await?;
    if let Ok(dir) = std::env::var("AGENT_MEITUAN_DUMP_HTTP") {
        dump_http_exchange(&dir, &resp);
    }
    if resp.session_expired {
        eprintln!(
            "Error: session expired or redirected to login ({}); re-login first",
            resp.final_url
        );
        return Ok((None, Some(2)));
    }
    if resp.status >= 400 {
        let preview = String::from_utf8_lossy(&resp.body);
        let preview = preview.trim();
        if resp.status == 403 {
            bail!(
                "upstream returned HTTP 403 (签名或风控拦截，非登录过期): {preview}\n提示：所有请求都需要 mtgsig；确认 --h5guard-js / --signer-url 可用，或设置 AGENT_MEITUAN_DUMP_HTTP=<dir> 查看原始响应"
            );
        }
        bail!("upstream returned HTTP {}: {preview}", resp.status);
    }
    Ok((Some(resp), None))
}

/// Debug helper: when `AGENT_MEITUAN_DUMP_HTTP=<dir>` is set every HTTP exchange
/// is written to that directory as `<seq>_<host><path>.txt`, which makes it easy
/// to inspect a raw upstream response when a dataset parses to zero rows.
fn dump_http_exchange(dir: &str, resp: &HttpBytesReport) {
    use std::sync::atomic::{AtomicU32, Ordering};
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let parsed = reqwest::Url::parse(&resp.final_url).ok();
    let mut name = String::new();
    if let Some(u) = parsed {
        name.push_str(u.host_str().unwrap_or("host"));
        name.push_str(u.path());
    } else {
        name.push_str("response");
    }
    let safe: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
        .collect();
    let dir = Path::new(dir);
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let file = dir.join(format!("{n:03}_{safe}.txt"));
    let body = String::from_utf8_lossy(&resp.body);
    let mut out = format!(
        "url={}\nstatus={}\nfinal_url={}\nsession_expired={}\nlen={}\n\n",
        resp.url,
        resp.status,
        resp.final_url,
        resp.session_expired,
        resp.body.len()
    );
    let cap = 200_000;
    if body.len() > cap {
        out.push_str(&body[..cap]);
        out.push_str("\n...truncated...");
    } else {
        out.push_str(&body);
    }
    let _ = std::fs::write(file, out);
}

#[allow(clippy::too_many_arguments)]
async fn fetch_or_read_payload(
    session_path: &Path,
    url: Option<&str>,
    input: Option<&Path>,
    method: reqwest::Method,
    headers: Vec<String>,
    mtgsig: Option<String>,
    mtgsig_placement: MtgsigPlacement,
    signer_url: Option<String>,
    h5guard_script: Option<H5guardSource>,
    data: Option<String>,
    data_file: Option<PathBuf>,
    retries: u32,
    allow_expired: bool,
) -> Result<(String, Option<u8>)> {
    match (url, input) {
        (Some(url), None) => {
            let (bytes_opt, early_exit) = fetch_url_bytes(
                session_path,
                url,
                method,
                headers,
                mtgsig,
                mtgsig_placement,
                signer_url,
                h5guard_script,
                data,
                data_file,
                retries,
                allow_expired,
                true,
            )
            .await?;
            if let Some(code) = early_exit {
                return Ok((String::new(), Some(code)));
            }
            let report = bytes_opt.context("missing HTTP response report")?;
            Ok((decode_utf8_payload(&report.body)?, None))
        }
        (None, Some(input_path)) => Ok((read_input_text(input_path)?, None)),
        (Some(_), Some(_)) => bail!("pass either --url or --input, not both"),
        (None, None) => bail!("one of --url <URL> or --input <FILE> is required"),
    }
}

fn read_input_text(input_path: &Path) -> Result<String> {
    if input_path.as_os_str() == "-" {
        let mut buf = String::new();
        io::stdin()
            .read_to_string(&mut buf)
            .context("failed to read input payload from stdin")?;
        Ok(buf)
    } else {
        fs::read_to_string(input_path)
            .with_context(|| format!("failed to read input file '{}'", input_path.display()))
    }
}

fn resolve_input_format(
    explicit: InputFormat,
    input_path: Option<&Path>,
    suggested_filename: Option<&str>,
) -> InputFormat {
    if explicit != InputFormat::Auto {
        return explicit;
    }
    if let Some(p) = input_path
        && let Some(ext) = p.extension().and_then(|e| e.to_str())
    {
        if ext.eq_ignore_ascii_case("csv") {
            return InputFormat::Csv;
        }
        if ext.eq_ignore_ascii_case("json") {
            return InputFormat::Json;
        }
    }
    if let Some(name) = suggested_filename
        && let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str())
    {
        if ext.eq_ignore_ascii_case("csv") {
            return InputFormat::Csv;
        }
        if ext.eq_ignore_ascii_case("json") {
            return InputFormat::Json;
        }
    }
    InputFormat::Auto
}

fn parse_input_format(raw: &str) -> Result<InputFormat> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "auto" => Ok(InputFormat::Auto),
        "json" => Ok(InputFormat::Json),
        "csv" => Ok(InputFormat::Csv),
        other => bail!("unsupported input format '{other}'; expected auto, json, or csv"),
    }
}

fn parse_mtgsig_placement(raw: &str) -> Result<MtgsigPlacement> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "header" => Ok(MtgsigPlacement::Header),
        "query" => Ok(MtgsigPlacement::Query),
        other => bail!("unsupported mtgsig_placement '{other}'; expected header or query"),
    }
}

fn parse_http_method(raw: &str) -> Result<reqwest::Method> {
    match raw.trim().to_ascii_uppercase().as_str() {
        "GET" => Ok(reqwest::Method::GET),
        "POST" => Ok(reqwest::Method::POST),
        "PUT" => Ok(reqwest::Method::PUT),
        "DELETE" => Ok(reqwest::Method::DELETE),
        "PATCH" => Ok(reqwest::Method::PATCH),
        other => bail!("unsupported HTTP method '{other}' in sync manifest"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_and_gb18030_csv_but_rejects_binary_zip() {
        assert_eq!(decode_utf8_payload(b"a,b\n1,2\n").unwrap(), "a,b\n1,2\n");
        let gb_bytes = b"\xC8\xD5\xC6\xDA,val\n2026-12-08,10\n";
        let decoded = decode_utf8_payload(gb_bytes).unwrap();
        assert!(decoded.starts_with("日期,val"));
        assert!(decode_utf8_payload(b"PK\x03\x04\xff\xfe").is_err());
    }
}
