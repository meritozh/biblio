//! Background worker that drains the import-analysis queue one path at a time.
//!
//! Each `ImportJob` carries a single path plus the folder-derived author
//! candidates already resolved by the enqueue command. The worker hands the
//! job to `commands::processing::process_import_path`, which builds the env,
//! runs the per-kind pipeline, and emits `processing-progress` /
//! `file-prepared` events along the way.
//!
//! `cancel_processing` flips the shared `ProcessingCancelled` flag; the
//! worker checks it before each job and skips remaining work, draining the
//! channel without touching the DB.

use crate::Services;
use std::path::PathBuf;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::commands::processing::process_import_path;

/// One queued import. Authored by the enqueue command, which derives the
/// folder-root author candidates up-front so the worker doesn't need to
/// reconstruct cross-path batch context.
#[derive(Debug, Clone)]
pub struct ImportJob {
    pub path: PathBuf,
    pub parent_authors: Vec<String>,
    /// Target category chosen in the import UI (category-first import). Drives
    /// which schema's pipeline runs and validates the input against that
    /// schema. `None` for legacy callers that didn't pick a category up front,
    /// in which case `process_import_path` falls back to extension routing.
    pub category_id: Option<i64>,
    /// Cancellation generation claimed by the `enqueue_import` that created
    /// this job. The worker skips the job iff this generation was cancelled,
    /// so a cancel of an earlier batch can't drop a later batch's jobs.
    pub generation: u64,
}

pub fn spawn(app: Services) -> UnboundedSender<ImportJob> {
    let (tx, rx) = unbounded_channel::<ImportJob>();
    tokio::spawn(run(app, rx));
    tx
}

async fn run(app: Services, mut rx: UnboundedReceiver<ImportJob>) {
    while let Some(job) = rx.recv().await {
        // Honor cancel by draining without processing — but only for the
        // generation that was actually cancelled. A batch enqueued after a
        // cancel claims a higher generation and runs normally.
        let cancelled = app.cancel.is_cancelled(job.generation);
        if cancelled {
            continue;
        }

        if let Err(e) = process_import_path(
            &app,
            job.path.clone(),
            job.parent_authors,
            job.category_id,
            job.generation,
        )
        .await
        {
            let _ = app.emit(
                "import-analysis-failed",
                serde_json::json!({"current_file":job.path,"status":e}),
            );
            eprintln!("import worker: process_import_path failed: {e}");
        }
    }
}

/// Scoped analyses have their own bounded worker lane. An unrelated
/// category can analyze while an earlier model request is still running.
pub(crate) fn spawn_batches(
    app: Services,
) -> UnboundedSender<crate::imports::batches::AnalysisJob> {
    const CONCURRENT_ANALYSES: usize = 4;
    let (tx, mut rx) = unbounded_channel::<crate::imports::batches::AnalysisJob>();
    tokio::spawn(async move {
        let mut running = tokio::task::JoinSet::new();
        loop {
            tokio::select! {
                _ = running.join_next(), if !running.is_empty() => {}
                job = rx.recv(), if running.len() < CONCURRENT_ANALYSES => {
                    let Some(job) = job else {
                        break;
                    };
                    let app = app.clone();
                    running.spawn(async move {
                        #[cfg(feature = "native-import-acceptance")]
                        crate::imports::acceptance::wait(&app, "analysis", job.source.path()).await;
                        crate::commands::processing::process_batch_attempt(&app, job).await;
                    });
                }
            }
        }
        while running.join_next().await.is_some() {}
    });
    tx
}
