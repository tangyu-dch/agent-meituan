use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use meituan_client::{
    NotifyChannel, NotifyEventKind, NotifyMessage, NotifyTarget, check_session, send_notification,
};
use meituan_session::{
    list_profiles, load_session, now_epoch_secs, resolve_session_path, save_session,
    validate_profile_name, validate_session_json,
};
use meituan_storage::{
    DatasetKind, DynamicSchemaDef, InputFormat, StorageBackendKind, StorageEngine, TemplateContext,
    dynamic_schema_statement_for_backend, extract_items_with_path, load_builtin_manifest_json,
    load_builtin_manifest_value, now_iso_utc, parse_dynamic_records, schema_statements_for_backend,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use crate::cli::{
    HttpMethod, InputFormatArg, MtgsigPlacementArg, ServeArgs, StorageBackendArg, SyncArgs,
    SyncOutputArg,
};
use crate::commands::db::{build_storage_config, build_table_mapping, execute_readonly_query};
use crate::commands::mcp;
use crate::commands::sync::run_manifest_for_api;

const MAX_API_BODY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone)]
pub(crate) struct ServerState {
    pub(crate) default_profile: String,
    token: Option<String>,
    allow_no_auth: bool,
    pub(crate) default_manifest: Option<PathBuf>,
    pub(crate) download_dir: PathBuf,
    pub(crate) serve_args: ServeArgs,
    pub(crate) jobs: Arc<super::jobs::JobManager>,
}

struct ParsedHttpRequest {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn effective_profile(state: &ServerState) -> Result<String> {
    Ok(state.default_profile.clone())
}

pub async fn run(profile: &str, args: &ServeArgs) -> Result<()> {
    let (listener, state) = prepare_server(profile, args).await?;
    let bound = listener.local_addr()?;
    eprintln!(
        "agent-meituan REST API & MCP HTTP listening on http://{bound} (auth={})",
        if args.token.is_some() {
            "bearer"
        } else {
            "disabled"
        }
    );
    serve_loop(listener, state).await
}

async fn prepare_server(
    profile: &str,
    args: &ServeArgs,
) -> Result<(TcpListener, Arc<ServerState>)> {
    let listen: SocketAddr = args
        .listen
        .parse()
        .with_context(|| format!("invalid listen address '{}'", args.listen))?;

    if args.token.is_none() && !args.no_auth {
        bail!(
            "refusing to start API server without authentication; pass --token <SECRET> \
             (or --no-auth if running on a strictly trusted local network)"
        );
    }
    if args.token.is_none() && !listen.ip().is_loopback() {
        eprintln!(
            "WARNING: 'agent-meituan serve' listening on non-loopback {} with --no-auth!",
            listen
        );
    }

    fs::create_dir_all(&args.download_dir).with_context(|| {
        format!(
            "failed to create download directory '{}'",
            args.download_dir.display()
        )
    })?;

    let listener = TcpListener::bind(listen)
        .await
        .with_context(|| format!("failed to bind API server on {listen}"))?;
    let state = Arc::new(ServerState {
        default_profile: profile.to_string(),
        token: args.token.clone(),
        allow_no_auth: args.no_auth,
        default_manifest: args.manifest.clone(),
        download_dir: args.download_dir.clone(),
        jobs: Arc::new(super::jobs::JobManager::new(
            args.download_dir.join(".jobs"),
        )?),
        serve_args: ServeArgs {
            listen: args.listen.clone(),
            token: None,
            no_auth: args.no_auth,
            manifest: args.manifest.clone(),
            download_dir: args.download_dir.clone(),
            h5guard_js: args.h5guard_js.clone(),
            signer_url: args.signer_url.clone(),
            target: clone_db_target(&args.target),
        },
    });
    Ok((listener, state))
}

async fn serve_loop(listener: TcpListener, state: Arc<ServerState>) -> Result<()> {
    loop {
        let (stream, _) = listener.accept().await?;
        let st = Arc::clone(&state);
        tokio::spawn(async move {
            let _ = handle_connection(stream, st).await;
        });
    }
}

async fn handle_connection(mut stream: TcpStream, state: Arc<ServerState>) -> Result<()> {
    let req = match read_http_request(&mut stream).await {
        Ok(r) => r,
        Err(msg) => {
            write_json_response(
                &mut stream,
                400,
                "Bad Request",
                &json!({"ok": false, "error": msg}),
            )
            .await?;
            return Ok(());
        }
    };

    if req.method == "OPTIONS" {
        let resp = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Authorization, Content-Type\r\nAccess-Control-Allow-Methods: GET, POST, PUT, OPTIONS\r\nConnection: close\r\n\r\n";
        stream.write_all(resp.as_bytes()).await?;
        return Ok(());
    }

    if req.method == "GET" && req.path == "/" {
        return write_json_response(
            &mut stream,
            200,
            "OK",
            &json!({
                "service": "agent-meituan",
                "rest": "/api/v1/health",
                "mcp": "/mcp",
                "desktop": "agent-meituan-desktop"
            }),
        )
        .await;
    }

    if req.method == "GET" && req.path == "/api/v1/health" {
        let profile = effective_profile(&state)?;
        let cfg = build_storage_config(&profile, &state.serve_args.target, None, false)?;
        return write_json_response(
            &mut stream,
            200,
            "OK",
            &json!({
                "ok": true,
                "service": "agent-meituan",
                "version": env!("CARGO_PKG_VERSION"),
                "profile": profile,
                "backend": cfg.backend,
                "db_mode": cfg.db_mode,
                "download_dir": state.download_dir.display().to_string(),
                "auth_required": state.token.is_some(),
                "signer_configured": state.serve_args.signer_url.is_some() || state.serve_args.h5guard_js.is_some(),
            }),
        )
        .await;
    }

    if let Some(expected) = &state.token
        && !state.allow_no_auth
    {
        let authorized = req
            .headers
            .get("authorization")
            .and_then(|h| {
                h.strip_prefix("Bearer ")
                    .or_else(|| h.strip_prefix("bearer "))
            })
            .is_some_and(|provided| {
                constant_time_eq(provided.trim().as_bytes(), expected.as_bytes())
            });
        if !authorized {
            return write_json_response(
                &mut stream,
                401,
                "Unauthorized",
                &json!({"ok": false, "error": "missing or invalid Bearer token"}),
            )
            .await;
        }
    }

    if req.path == "/mcp" {
        if req.method != "POST" {
            return write_json_response(
                &mut stream,
                405,
                "Method Not Allowed",
                &json!({"error": "MCP requires POST"}),
            )
            .await;
        }
        return match mcp::handle_http(&state.default_profile, &state.serve_args, &req.body).await? {
            Some(response) => write_json_response(&mut stream, 200, "OK", &response).await,
            None => {
                stream
                    .write_all(
                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await?;
                Ok(())
            }
        };
    }

    match dispatch_api(&req, &state).await {
        Ok(ApiReply::Json(status, reason, val)) => {
            write_json_response(&mut stream, status, reason, &val).await?;
        }
        Ok(ApiReply::BinaryFile(filename, mut file, len)) => {
            let hdr = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                filename.replace('"', ""),
                len
            );
            stream.write_all(hdr.as_bytes()).await?;
            tokio::io::copy(&mut file, &mut stream).await?;
        }
        Err(err) => {
            write_json_response(
                &mut stream,
                400,
                "Bad Request",
                &json!({"ok": false, "error": format!("{err:#}")}),
            )
            .await?;
        }
    }
    Ok(())
}

enum ApiReply {
    Json(u16, &'static str, Value),
    BinaryFile(String, tokio::fs::File, u64),
}

async fn dispatch_api(req: &ParsedHttpRequest, state: &ServerState) -> Result<ApiReply> {
    if req.path == "/api/v1/jobs" || req.path.starts_with("/api/v1/jobs/") {
        let (status, value) = state
            .jobs
            .handle(&req.method, &req.path, &req.body, state)
            .await?;
        return Ok(ApiReply::Json(
            status,
            if status == 202 { "Accepted" } else { "OK" },
            value,
        ));
    }
    match (req.method.as_str(), req.path.as_str()) {
        ("GET", "/api/v1/profiles") => api_list_profiles(),
        ("POST", p) if p.starts_with("/api/v1/profiles/") && p.ends_with("/check") => {
            let name = p
                .trim_start_matches("/api/v1/profiles/")
                .trim_end_matches("/check");
            api_check_profile(name, &req.body).await
        }
        ("POST", p) if p.starts_with("/api/v1/profiles/") && p.ends_with("/import") => {
            let name = p
                .trim_start_matches("/api/v1/profiles/")
                .trim_end_matches("/import");
            api_import_profile(name, &req.body)
        }
        ("GET", "/api/v1/manifest/builtin") => {
            let val = load_builtin_manifest_value()?;
            Ok(ApiReply::Json(200, "OK", val))
        }
        ("GET", "/api/v1/manifest/file") => {
            let Some(path) = &state.default_manifest else {
                bail!("no --manifest file configured on serve startup");
            };
            let raw = fs::read_to_string(path)
                .with_context(|| format!("failed to read '{}'", path.display()))?;
            let val: Value = serde_json::from_str(&raw)?;
            Ok(ApiReply::Json(200, "OK", val))
        }
        ("PUT", "/api/v1/manifest/file") => {
            let Some(path) = &state.default_manifest else {
                bail!("no --manifest file configured on serve startup");
            };
            let val: Value = serde_json::from_slice(&req.body).context("invalid JSON body")?;
            fs::write(path, serde_json::to_string_pretty(&val)?)?;
            Ok(ApiReply::Json(
                200,
                "OK",
                json!({"ok": true, "path": path.display().to_string()}),
            ))
        }
        ("POST", "/api/v1/manifest/preview-parse") => api_preview_parse(&req.body, state),
        ("POST", "/api/v1/sync") => api_sync(&req.body, state).await,
        ("GET", "/api/v1/db/status") => api_db_status(None, state).await,
        ("POST", "/api/v1/db/status") => api_db_status(Some(&req.body), state).await,
        ("POST", "/api/v1/db/schema") => api_db_schema(&req.body, state),
        ("POST", "/api/v1/db/query") => api_db_query(&req.body, state).await,
        ("GET", "/api/v1/downloads") => api_list_downloads(&state.download_dir),
        ("GET", p) if p.starts_with("/api/v1/downloads/") => {
            let raw_name = p.trim_start_matches("/api/v1/downloads/");
            api_get_download(&state.download_dir, raw_name)
        }
        ("POST", "/api/v1/notify/test") => api_notify_test(&req.body, state).await,
        _ => Ok(ApiReply::Json(
            404,
            "Not Found",
            json!({"ok": false, "error": format!("unknown route {} {}", req.method, req.path)}),
        )),
    }
}

fn api_list_profiles() -> Result<ApiReply> {
    let entries = list_profiles()?;
    let now = now_epoch_secs();
    let mut rows = Vec::with_capacity(entries.len());
    for entry in entries {
        let mut local_valid = false;
        let mut reason = "missing".to_string();
        let mut expires_in_secs = None;
        let mut platform = None;
        if let Ok(sess) = load_session(Path::new(&entry.session_file)) {
            let v = sess.check_local_validity(now);
            local_valid = v.valid;
            reason = v.reason;
            expires_in_secs = v.expires_in_secs;
            platform = sess.inferred_platform();
        }
        rows.push(json!({
            "profile": entry.name,
            "active": entry.active,
            "cookie_count": entry.cookie_count,
            "local_valid": local_valid,
            "reason": reason,
            "expires_in_secs": expires_in_secs,
            "platform": platform,
        }));
    }
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({"ok": true, "profiles": rows}),
    ))
}

#[derive(Default, Deserialize)]
struct CheckProfileReq {
    verify_url: Option<String>,
    #[serde(default)]
    offline: bool,
    warn_before_hours: Option<u64>,
}

async fn api_check_profile(raw_name: &str, body: &[u8]) -> Result<ApiReply> {
    let profile = validate_profile_name(raw_name)?;
    let req: CheckProfileReq = if body.is_empty() {
        CheckProfileReq::default()
    } else {
        serde_json::from_slice(body).context("invalid JSON body")?
    };
    let path = resolve_session_path(None, Some(profile))?;
    if !path.exists() {
        return Ok(ApiReply::Json(
            200,
            "OK",
            json!({
                "ok": true,
                "profile": profile,
                "exists": false,
                "valid": false,
                "expiring_soon": false,
            }),
        ));
    }
    let session = load_session(&path)?;
    let verify = if req.offline {
        None
    } else {
        Some(
            req.verify_url
                .as_deref()
                .unwrap_or(meituan_session::DEFAULT_LOGIN_URL),
        )
    };
    let report = check_session(&session, verify).await?;
    let warn_secs = req.warn_before_hours.map(|h| (h as i64) * 3600);
    let expiring_soon = report.valid
        && warn_secs.is_some_and(|thresh| {
            report
                .local
                .expires_in_secs
                .is_some_and(|rem| rem <= thresh)
        });
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({
            "ok": true,
            "profile": profile,
            "exists": true,
            "valid": report.valid,
            "expiring_soon": expiring_soon,
            "expires_in_secs": report.local.expires_in_secs,
            "report": report,
        }),
    ))
}

fn api_import_profile(raw_name: &str, body: &[u8]) -> Result<ApiReply> {
    let profile = validate_profile_name(raw_name)?;
    let json_text = std::str::from_utf8(body).context("session JSON must be UTF-8")?;
    let session = validate_session_json(json_text)?;
    let path = resolve_session_path(None, Some(profile))?;
    save_session(&path, &session)?;
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({
            "ok": true,
            "profile": profile,
            "cookie_count": session.cookies.len(),
        }),
    ))
}

#[derive(Deserialize)]
struct PreviewParseReq {
    schema_name: String,
    schema: DynamicSchemaDef,
    raw_payload: String,
    #[serde(default)]
    list_path: Option<String>,
    #[serde(default)]
    format: Option<String>,
    #[serde(default)]
    vars: HashMap<String, String>,
    #[serde(default)]
    profile: Option<String>,
    #[serde(default)]
    backend: Option<String>,
}

fn api_preview_parse(body: &[u8], state: &ServerState) -> Result<ApiReply> {
    let req: PreviewParseReq = serde_json::from_slice(body).context("invalid JSON body")?;
    let profile = match req.profile {
        Some(ref requested) => validate_profile_name(requested)?.to_string(),
        None => effective_profile(state)?,
    };
    let mut ctx = TemplateContext::new(&profile);
    for (k, v) in req.vars {
        ctx.set_var(k, v);
    }
    let format = match req.format.as_deref().unwrap_or("auto") {
        "json" => InputFormat::Json,
        "csv" => InputFormat::Csv,
        _ => InputFormat::Auto,
    };
    let (_, items) = extract_items_with_path(&req.raw_payload, format, req.list_path.as_deref())?;
    let batch = parse_dynamic_records(&req.schema_name, &req.schema, &profile, &items, &ctx)?;
    let backend = match req.backend.as_deref() {
        Some(b) => parse_backend_name(b)?,
        None => StorageBackendKind::from(state.serve_args.target.resolved_backend()),
    };
    let ddl = dynamic_schema_statement_for_backend(backend, &req.schema_name, &req.schema)?;
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({
            "ok": true,
            "count": batch.rows.len(),
            "rows": batch.to_json_rows(),
            "ddl": ddl,
        }),
    ))
}

#[derive(Clone, Default, Deserialize, Serialize)]
pub(crate) struct SyncApiReq {
    pub(crate) profile: Option<String>,
    pub(crate) dataset: Option<String>,
    #[serde(default)]
    pub(crate) datasets: Vec<String>,
    pub(crate) channel: Option<String>,
    pub(crate) manifest: Option<Value>,
    url: Option<String>,
    mtgsig: Option<String>,
    mtgsig_placement: Option<String>,
    h5guard_js: Option<String>,
    signer_url: Option<String>,
    #[serde(default)]
    pub(crate) vars: HashMap<String, String>,
    table: Option<String>,
    list_path: Option<String>,
    pub(crate) save_file: Option<String>,
    #[serde(default)]
    download_only: bool,
    pub(crate) output: Option<String>,
    backend: Option<String>,
    dsn: Option<String>,
    #[serde(default)]
    first_page: bool,
    max_pages: Option<u32>,
    page_size: Option<u32>,
    /// Allow write targets (e.g. feedback_reply) to actually submit.
    #[serde(default)]
    pub(crate) confirm: bool,
    write_interval_ms: Option<u64>,
    #[serde(default)]
    allow_expired: bool,
    retries: Option<u32>,
}

async fn api_sync(body: &[u8], state: &ServerState) -> Result<ApiReply> {
    let req: SyncApiReq = serde_json::from_slice(body).context("invalid JSON body")?;
    let (code, val) = execute_sync_request(req, state).await?;
    let status = if code == 0 { 200 } else { 401 };
    let reason = if code == 0 { "OK" } else { "Unauthorized" };
    Ok(ApiReply::Json(status, reason, val))
}

pub(crate) async fn execute_sync_request(
    req: SyncApiReq,
    state: &ServerState,
) -> Result<(u8, Value)> {
    let profile = match &req.profile {
        Some(p) => validate_profile_name(p)?.to_string(),
        None => effective_profile(state)?,
    };
    let session_path = resolve_session_path(None, Some(&profile))?;

    let mut var_entries: Vec<String> = req.vars.iter().map(|(k, v)| format!("{k}={v}")).collect();

    let mut datasets = req.datasets;
    let single_filter: Option<DatasetKind> = match req.dataset.as_deref() {
        Some(ds) => match ds.parse::<DatasetKind>() {
            Ok(kind) => {
                if let Some(u) = &req.url {
                    var_entries.push(format!("{}_url={}", kind.cli_name(), u));
                }
                Some(kind)
            }
            Err(_) => {
                datasets.push(ds.to_string());
                None
            }
        },
        None => None,
    };

    let (raw_manifest, manifest_dir, source_label) = if let Some(m) = &req.manifest {
        (
            serde_json::to_string(m)?,
            state.download_dir.clone(),
            "inline api manifest".to_string(),
        )
    } else if let Some(default_path) = &state.default_manifest {
        let raw = fs::read_to_string(default_path)
            .with_context(|| format!("failed to read '{}'", default_path.display()))?;
        let dir = default_path
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| state.download_dir.clone());
        (raw, dir, default_path.display().to_string())
    } else {
        (
            load_builtin_manifest_json()?,
            state.download_dir.clone(),
            "builtin manifest".to_string(),
        )
    };

    let placement = match req.mtgsig_placement.as_deref() {
        Some("query") => MtgsigPlacementArg::Query,
        _ => MtgsigPlacementArg::Header,
    };

    let save_file = req.save_file.map(PathBuf::from).map(|p| {
        if p.is_relative() {
            state.download_dir.join(p)
        } else {
            p
        }
    });

    let mut target = clone_db_target(&state.serve_args.target);
    if let Some(b) = req.backend.as_deref() {
        target.backend = Some(parse_backend_arg(b)?);
    }
    if let Some(d) = req.dsn {
        target.dsn = Some(d);
    }
    let output = match req.output.as_deref() {
        Some(raw) => Some(match raw.trim().to_ascii_lowercase().as_str() {
            "csv" => SyncOutputArg::Csv,
            "db" => SyncOutputArg::Db,
            other => bail!("unsupported sync output '{other}', expected 'csv' or 'db'"),
        }),
        None => None,
    };

    let (resolved_h5guard_js, resolved_signer_url) = resolve_signer_options(
        req.h5guard_js.as_deref(),
        req.signer_url.as_deref(),
        state.serve_args.h5guard_js.as_ref(),
        state.serve_args.signer_url.as_deref(),
    )?;

    let sync_args = SyncArgs {
        dataset: None,
        datasets,
        channel: req.channel,
        manifest: None,
        vars: var_entries,
        list_path: req.list_path,
        url: None,
        input: None,
        format: InputFormatArg::Auto,
        method: HttpMethod::Get,
        headers: Vec::new(),
        mtgsig: req.mtgsig,
        h5guard_js: resolved_h5guard_js,
        signer_url: resolved_signer_url,
        mtgsig_placement: placement,
        data: None,
        data_file: None,
        retries: req.retries.unwrap_or(1),
        allow_expired: req.allow_expired,
        no_auto_create: false,
        table: req.table,
        save_file,
        download_only: req.download_only,
        output,
        csv_dir: state.download_dir.clone(),
        first_page: req.first_page,
        max_pages: req.max_pages,
        page_size: req.page_size,
        confirm: req.confirm,
        write_interval_ms: req.write_interval_ms.unwrap_or(2500),
        target,
    };

    run_manifest_for_api(
        &profile,
        &session_path,
        &sync_args,
        &raw_manifest,
        &manifest_dir,
        &source_label,
        single_filter,
    )
    .await
}

#[derive(Default, Deserialize)]
struct DbStatusReq {
    profile: Option<String>,
}

async fn api_db_status(body: Option<&[u8]>, state: &ServerState) -> Result<ApiReply> {
    let req: DbStatusReq = match body {
        Some(bytes) => serde_json::from_slice(bytes).context("invalid database status JSON")?,
        None => DbStatusReq::default(),
    };
    let profile = match req.profile {
        Some(requested) => validate_profile_name(&requested)?.to_string(),
        None => effective_profile(state)?,
    };
    let cfg = build_storage_config(&profile, &state.serve_args.target, None, true)?;
    let engine = StorageEngine::connect(&cfg).await?;
    let counts = engine.table_counts(&cfg.tables, &profile).await?;
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({
            "ok": true,
            "backend": cfg.backend,
            "db_mode": cfg.db_mode,
            "profile": profile,
            "tables": counts,
        }),
    ))
}

#[derive(Default, Deserialize)]
struct DbSchemaReq {
    backend: Option<String>,
    manifest: Option<Value>,
}

fn api_db_schema(body: &[u8], state: &ServerState) -> Result<ApiReply> {
    let req: DbSchemaReq = if body.is_empty() {
        DbSchemaReq::default()
    } else {
        serde_json::from_slice(body).context("invalid JSON body")?
    };
    let backend = match req.backend.as_deref() {
        Some(b) => parse_backend_name(b)?,
        None => StorageBackendKind::from(state.serve_args.target.resolved_backend()),
    };
    let tables = build_table_mapping(&state.serve_args.target, None)?;
    let mut stmts = schema_statements_for_backend(backend, &tables)?;
    if let Some(m) = &req.manifest
        && let Some(schemas_val) = m.get("schemas")
    {
        let schemas: BTreeMap<String, DynamicSchemaDef> =
            serde_json::from_value(schemas_val.clone())?;
        for (key, schema) in &schemas {
            stmts.push(dynamic_schema_statement_for_backend(backend, key, schema)?);
        }
    }
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({"ok": true, "backend": backend, "statements": stmts}),
    ))
}

#[derive(Default, Deserialize)]
struct DbQueryReq {
    profile: Option<String>,
    sql: Option<String>,
    dataset: Option<String>,
    limit: Option<u32>,
}

async fn api_db_query(body: &[u8], state: &ServerState) -> Result<ApiReply> {
    let req: DbQueryReq = serde_json::from_slice(body).context("invalid JSON body")?;
    let profile = match &req.profile {
        Some(p) => validate_profile_name(p)?.to_string(),
        None => effective_profile(state)?,
    };
    let cfg = build_storage_config(&profile, &state.serve_args.target, None, true)?;
    let engine = StorageEngine::connect(&cfg).await?;
    let rows = execute_readonly_query(
        &engine,
        &cfg,
        req.dataset.as_deref().unwrap_or("store"),
        req.sql.as_deref(),
        req.limit.unwrap_or(50),
    )
    .await?;
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({"ok": true, "backend": cfg.backend, "count": rows.len(), "rows": rows}),
    ))
}

fn api_list_downloads(dir: &Path) -> Result<ApiReply> {
    let mut files = Vec::new();
    if dir.exists() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let meta = entry.metadata()?;
            if meta.is_file() {
                files.push(json!({
                    "name": entry.file_name().to_string_lossy(),
                    "bytes": meta.len(),
                }));
            }
        }
    }
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({"ok": true, "files": files}),
    ))
}

fn api_get_download(dir: &Path, raw_name: &str) -> Result<ApiReply> {
    if raw_name.is_empty()
        || raw_name.contains(['/', '\\', '\0'])
        || raw_name == "."
        || raw_name == ".."
    {
        bail!("invalid download filename '{raw_name}'");
    }
    let path = dir.join(raw_name);
    let metadata = match fs::symlink_metadata(&path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_some_and(|metadata| metadata.file_type().is_file()) {
        return Ok(ApiReply::Json(
            404,
            "Not Found",
            json!({"ok": false, "error": format!("file '{raw_name}' not found")}),
        ));
    }
    let file = fs::File::open(&path)?;
    let len = file.metadata()?.len();
    Ok(ApiReply::BinaryFile(
        raw_name.to_string(),
        tokio::fs::File::from_std(file),
        len,
    ))
}

#[derive(Deserialize)]
struct NotifyTestReq {
    #[serde(default = "default_auto")]
    channel: NotifyChannel,
    webhook_url: String,
    secret: Option<String>,
    #[serde(default)]
    mentioned_mobiles: Vec<String>,
    summary: Option<String>,
}

fn default_auto() -> NotifyChannel {
    NotifyChannel::Auto
}

async fn api_notify_test(body: &[u8], state: &ServerState) -> Result<ApiReply> {
    let req: NotifyTestReq = serde_json::from_slice(body).context("invalid JSON body")?;
    let target = NotifyTarget {
        channel: req.channel,
        webhook_url: req.webhook_url,
        secret: req.secret,
        headers: Vec::new(),
        mentioned_mobiles: req.mentioned_mobiles,
        title_prefix: None,
    };
    let msg = NotifyMessage {
        event: NotifyEventKind::Success,
        profile: effective_profile(state)?,
        command: "serve/notify-test".into(),
        exit_code: 0,
        title: "[agent-meituan] 通知通道测试".into(),
        summary: req
            .summary
            .unwrap_or_else(|| "REST API 告警通道连通性测试成功".into()),
        details: BTreeMap::new(),
        timestamp: now_iso_utc(),
    };
    let report = send_notification(&target, &msg).await?;
    Ok(ApiReply::Json(
        200,
        "OK",
        json!({"ok": true, "report": report}),
    ))
}

pub(crate) fn parse_backend_arg(raw: &str) -> Result<StorageBackendArg> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sqlite" | "sqlite3" => Ok(StorageBackendArg::Sqlite),
        "postgres" | "postgresql" => Ok(StorageBackendArg::Postgres),
        "mysql" | "mariadb" => Ok(StorageBackendArg::Mysql),
        "clickhouse" => Ok(StorageBackendArg::Clickhouse),
        "mongodb" | "mongo" => Ok(StorageBackendArg::Mongodb),
        other => bail!("unsupported backend '{other}'"),
    }
}

fn parse_backend_name(raw: &str) -> Result<StorageBackendKind> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "sqlite" => Ok(StorageBackendKind::Sqlite),
        "postgres" | "postgresql" => Ok(StorageBackendKind::Postgres),
        "mysql" | "mariadb" => Ok(StorageBackendKind::Mysql),
        "clickhouse" => Ok(StorageBackendKind::Clickhouse),
        "mongodb" | "mongo" => Ok(StorageBackendKind::Mongodb),
        other => bail!("unsupported backend '{other}'"),
    }
}

pub(crate) fn resolve_signer_options(
    req_h5guard_js: Option<&str>,
    req_signer_url: Option<&str>,
    default_h5guard_js: Option<&Option<PathBuf>>,
    default_signer_url: Option<&str>,
) -> Result<(Option<Option<PathBuf>>, Option<String>)> {
    let req_h5 = req_h5guard_js.map(str::trim).filter(|s| !s.is_empty());
    let req_signer = req_signer_url.map(str::trim).filter(|s| !s.is_empty());
    if req_h5.is_some() && req_signer.is_some() {
        bail!("'h5guard_js' and 'signer_url' cannot both be specified on the same sync request");
    }
    if let Some(raw) = req_h5 {
        let path = if raw.eq_ignore_ascii_case("auto") {
            None
        } else {
            Some(PathBuf::from(raw))
        };
        return Ok((Some(path), None));
    }
    if let Some(url) = req_signer {
        return Ok((None, Some(url.to_string())));
    }
    if let Some(url) = default_signer_url {
        return Ok((None, Some(url.to_string())));
    }
    if let Some(path) = default_h5guard_js {
        return Ok((Some(path.clone()), None));
    }
    Ok((None, None))
}

pub(crate) fn clone_db_target(src: &crate::cli::DbTargetArgs) -> crate::cli::DbTargetArgs {
    crate::cli::DbTargetArgs {
        backend: src.backend,
        db_mode: src.db_mode,
        dsn: src.dsn.clone(),
        database: src.database.clone(),
        table_prefix: src.table_prefix.clone(),
        table_map: src.table_map.clone(),
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn read_http_request(
    stream: &mut TcpStream,
) -> std::result::Result<ParsedHttpRequest, String> {
    let mut buf = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut header_end: Option<usize> = None;
    let mut content_len: usize = 0;

    loop {
        let n = stream
            .read(&mut chunk)
            .await
            .map_err(|e| format!("read error: {e}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if buf.len() > MAX_API_BODY_BYTES + 32 * 1024 {
            return Err("request exceeds maximum size".to_string());
        }
        if header_end.is_none()
            && let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n")
        {
            header_end = Some(pos);
            let hdrs = String::from_utf8_lossy(&buf[..pos]);
            for line in hdrs.lines().skip(1) {
                if let Some((k, v)) = line.split_once(':')
                    && k.trim().eq_ignore_ascii_case("content-length")
                {
                    content_len = v
                        .trim()
                        .parse::<usize>()
                        .map_err(|_| "invalid content-length".to_string())?;
                }
            }
            if content_len > MAX_API_BODY_BYTES {
                return Err("request body too large".to_string());
            }
        }
        if let Some(pos) = header_end
            && buf.len() >= pos + 4 + content_len
        {
            break;
        }
    }

    let pos = header_end.ok_or_else(|| "malformed HTTP headers".to_string())?;
    let hdr_text = String::from_utf8_lossy(&buf[..pos]);
    let mut lines = hdr_text.lines();
    let request_line = lines
        .next()
        .ok_or_else(|| "missing request line".to_string())?;
    let mut parts = request_line.split_whitespace();
    let method = parts
        .next()
        .ok_or_else(|| "missing HTTP method".to_string())?
        .to_ascii_uppercase();
    let raw_target = parts
        .next()
        .ok_or_else(|| "missing request path".to_string())?;
    let path = raw_target
        .split('?')
        .next()
        .unwrap_or(raw_target)
        .to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let body_start = pos + 4;
    let body_end = (body_start + content_len).min(buf.len());
    Ok(ParsedHttpRequest {
        method,
        path,
        headers,
        body: buf[body_start..body_end].to_vec(),
    })
}

async fn write_json_response(
    stream: &mut TcpStream,
    status: u16,
    reason: &str,
    val: &Value,
) -> Result<()> {
    let body = serde_json::to_vec_pretty(val)?;
    let hdr = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(hdr.as_bytes()).await?;
    stream.write_all(&body).await?;
    Ok(())
}
