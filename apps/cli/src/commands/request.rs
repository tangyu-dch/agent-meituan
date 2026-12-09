use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use meituan_client::{
    H5guardSource, RequestOptions, execute_authenticated_bytes_request,
    execute_authenticated_request,
};
use meituan_session::{load_session, now_epoch_secs};
use meituan_storage::TemplateContext;

use crate::cli::RequestArgs;

pub async fn run(
    profile: &str,
    session_path: &Path,
    args: &RequestArgs,
    as_json: bool,
) -> Result<u8> {
    let session = load_session(session_path)?;
    let mut ctx = TemplateContext::new(profile);
    let now = now_epoch_secs();
    for c in &session.cookies {
        if c.expires.is_none_or(|exp| exp > now) && !c.value.is_empty() {
            ctx.set_var(format!("cookie:{}", c.name), &c.value);
        }
    }
    ctx.parse_var_entries(&args.vars)?;
    let url = ctx.render(&args.url)?;
    let headers = args
        .headers
        .iter()
        .map(|h| ctx.render(h))
        .collect::<Result<Vec<_>>>()?;
    let data = args.data.as_deref().map(|d| ctx.render(d)).transpose()?;

    let opts = RequestOptions {
        url,
        method: args.method.into(),
        headers,
        mtgsig: None,
        h5guard_script: args.h5guard_js.as_ref().map(|path| match path {
            Some(path) => H5guardSource::File(path.clone()),
            None => H5guardSource::Auto,
        }),
        signer_url: args.signer_url.clone(),
        mtgsig_placement: args.mtgsig_placement.into(),
        data,
        data_file: args.data_file.clone(),
        no_redirect: args.no_redirect,
        retries: args.retries,
        allow_expired: args.allow_expired,
    };

    if let Some(out_path) = &args.output {
        let report = execute_authenticated_bytes_request(&session, &opts, true).await?;
        if let Some(parent) = out_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).with_context(|| {
                format!("failed to create output directory '{}'", parent.display())
            })?;
        }
        fs::write(out_path, &report.body).with_context(|| {
            format!("failed to write response body to '{}'", out_path.display())
        })?;
        let filename = report.suggested_filename();

        if as_json {
            let summary = serde_json::json!({
                "url": report.url,
                "status": report.status,
                "final_url": report.final_url,
                "session_expired": report.session_expired,
                "headers": if args.include { Some(&report.headers) } else { None },
                "output_file": out_path.display().to_string(),
                "filename": filename,
                "bytes": report.body.len(),
            });
            println!("{}", serde_json::to_string_pretty(&summary)?);
        } else {
            eprintln!("HTTP {} ({})", report.status, report.final_url);
            if report.session_expired {
                eprintln!(
                    "Warning: response indicates the session has expired or redirected to login."
                );
            }
            if args.include {
                for (k, v) in &report.headers {
                    eprintln!("{k}: {v}");
                }
            }
            eprintln!(
                "Saved {} bytes to {}",
                report.body.len(),
                out_path.display()
            );
        }

        if args.fail && (report.session_expired || report.status >= 400) {
            return Ok(
                if report.session_expired || report.status == 401 || report.status == 403 {
                    2
                } else {
                    1
                },
            );
        }
        return Ok(0);
    }

    let report = execute_authenticated_request(&session, &opts).await?;

    if as_json {
        if args.include {
            println!("{}", serde_json::to_string_pretty(&report)?);
        } else {
            let minimal = serde_json::json!({
                "url": report.url,
                "status": report.status,
                "final_url": report.final_url,
                "session_expired": report.session_expired,
                "body": report.body,
            });
            println!("{}", serde_json::to_string_pretty(&minimal)?);
        }
    } else {
        eprintln!("HTTP {} ({})", report.status, report.final_url);
        if report.session_expired {
            eprintln!(
                "Warning: response indicates the session has expired or redirected to login."
            );
        }
        if args.include {
            for (k, v) in &report.headers {
                eprintln!("{k}: {v}");
            }
        }
        println!("{}", report.body);
    }

    if args.fail && (report.session_expired || report.status >= 400) {
        return Ok(
            if report.session_expired || report.status == 401 || report.status == 403 {
                2
            } else {
                1
            },
        );
    }

    Ok(0)
}
