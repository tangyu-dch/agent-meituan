//! Context for scheduled exports. Only task identifiers are checkpointed;
//! cookies are loaded from the account's session for every resumed execution.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{Semaphore, watch};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Checkpoint {
    pub submitted: bool,
    pub trigger_started_ms: i64,
    pub vars: HashMap<String, String>,
    pub direct_url: Option<String>,
    pub pinned_file_id: Option<String>,
    pub polls: u32,
}

#[derive(Clone, Default, Serialize)]
pub struct Progress {
    pub phase: String,
    pub polls: u32,
    pub next_poll_at: Option<f64>,
}

pub struct ExportContext {
    pub checkpoint_path: PathBuf,
    pub poll_interval_ms: u64,
    pub max_polls: u32,
    pub progress: watch::Sender<Progress>,
    pub network: Arc<Semaphore>,
}

impl ExportContext {
    pub fn load(&self) -> Result<Option<Checkpoint>> {
        match std::fs::read(&self.checkpoint_path) {
            Ok(bytes) => Ok(Some(
                serde_json::from_slice(&bytes).context("invalid export checkpoint")?,
            )),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    pub fn save(&self, checkpoint: &Checkpoint) -> Result<()> {
        super::jobs::write_json(&self.checkpoint_path, checkpoint)
    }

    pub fn update(&self, phase: &str, polls: u32, next_poll_at: Option<f64>) {
        self.progress.send_replace(Progress {
            phase: phase.to_string(),
            polls,
            next_poll_at,
        });
    }
}

tokio::task_local! {
    pub static CONTEXT: Arc<ExportContext>;
}

pub fn current() -> Option<Arc<ExportContext>> {
    CONTEXT.try_with(Arc::clone).ok()
}
