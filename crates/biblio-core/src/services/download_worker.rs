//! Background worker that drains the remote-download queue one file at a time.
//!
//! Pulls a remote file's bytes to `<storage_path>/.cache/` via streaming /
//! concurrent `Range` requests with stall detection, `dlink` refresh on 403,
//! live progress events, and cooperative cancellation.

use crate::{
    Services,
    commands::{remote::ensure_access_token_for_service, settings::load_path_roots},
    providers::baidu_netdisk::{CancelSender, CancelToken, download_file_to},
    services::container,
};
use serde::Serialize;
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, watch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CopyState {
    Queued,
    Downloading,
    Ready(PathBuf),
    Failed(String),
}

struct DownloadFlight {
    id: u64,
    state: watch::Sender<CopyState>,
    cancel: CancelSender,
    started: bool,
}

type InFlightDownloads = Arc<Mutex<HashMap<i64, DownloadFlight>>>;

fn remove_flight_if_matches(flights: &mut HashMap<i64, DownloadFlight>, file_id: i64, id: u64) {
    if flights.get(&file_id).is_some_and(|f| f.id == id) {
        flights.remove(&file_id);
    }
}

pub(crate) struct DownloadQueue {
    jobs: mpsc::UnboundedSender<DownloadJob>,
    flights: InFlightDownloads,
    next_id: Arc<AtomicU64>,
}

impl DownloadQueue {
    pub(crate) fn enqueue(&self, file_id: i64) -> Result<watch::Receiver<CopyState>, String> {
        let mut flights = self.flights.lock().unwrap();
        if let Some(flight) = flights.get(&file_id) {
            return Ok(flight.state.subscribe());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (state, receiver) = watch::channel(CopyState::Queued);
        let (cancel, cancel_token) = CancelSender::new();
        flights.insert(
            file_id,
            DownloadFlight {
                id,
                state: state.clone(),
                cancel,
                started: false,
            },
        );
        let job = DownloadJob {
            file_id,
            id,
            state,
            cancel: cancel_token,
            flights: self.flights.clone(),
        };
        drop(flights);
        if self.jobs.send(job).is_err() {
            remove_flight_if_matches(&mut self.flights.lock().unwrap(), file_id, id);
            return Err("Download queue is closed".to_string());
        }
        Ok(receiver)
    }

    pub(crate) async fn cancel(&self, services: &Services, file_id: i64) -> bool {
        let queued_state = {
            let mut flights = self.flights.lock().unwrap();
            let Some(flight) = flights.get(&file_id) else {
                return false;
            };
            flight.cancel.cancel();
            if !flight.started {
                flights.remove(&file_id).map(|f| f.state)
            } else {
                None
            }
        };
        if let Some(state) = queued_state {
            state.send_replace(CopyState::Failed("Download cancelled".into()));
            let name = sqlx::query_scalar::<_, String>("SELECT display_name FROM files WHERE id = ?")
                .bind(file_id)
                .fetch_optional(&services.pool)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            emit(services, file_id, &name, "cancelled", None, None);
        }
        true
    }
}

struct DownloadJob {
    file_id: i64,
    id: u64,
    state: watch::Sender<CopyState>,
    cancel: CancelToken,
    flights: InFlightDownloads,
}

impl DownloadJob {
    fn settle(&self, state: CopyState) {
        remove_flight_if_matches(&mut self.flights.lock().unwrap(), self.file_id, self.id);
        self.state.send_replace(state);
    }
}

impl Drop for DownloadJob {
    fn drop(&mut self) {
        if matches!(
            *self.state.borrow(),
            CopyState::Queued | CopyState::Downloading
        ) {
            self.settle(CopyState::Failed("Download queue is closed".into()));
        }
    }
}

enum FetchError {
    Cancelled,
    Failed(String),
}

impl From<String> for FetchError {
    fn from(s: String) -> Self {
        Self::Failed(s)
    }
}

type ProgressSink = Arc<dyn Fn(u64, u64) + Send + Sync>;

#[async_trait::async_trait]
trait DownloadObject: Send + Sync {
    async fn fetch(
        &self,
        fs_id: &str,
        dest: &Path,
        expected_size: Option<u64>,
        cancel: CancelToken,
        on_progress: ProgressSink,
    ) -> Result<(), FetchError>;
}

struct BaiduDownload(Services);

#[async_trait::async_trait]
impl DownloadObject for BaiduDownload {
    async fn fetch(
        &self,
        fs_id: &str,
        dest: &Path,
        expected_size: Option<u64>,
        cancel: CancelToken,
        on_progress: ProgressSink,
    ) -> Result<(), FetchError> {
        let mut tok_cancel = cancel.clone();
        let token = tokio::select! {
            _ = tok_cancel.cancelled() => return Err(FetchError::Cancelled),
            res = ensure_access_token_for_service(&self.0) => res.map_err(FetchError::Failed)?,
        };
        match download_file_to(
            &token,
            fs_id,
            dest,
            expected_size,
            cancel,
            move |done, total| on_progress(done, total),
        )
        .await
        {
            Ok(_) => Ok(()),
            Err(e) if e.is_cancelled() => Err(FetchError::Cancelled),
            Err(e) => Err(FetchError::Failed(e.to_command_error())),
        }
    }
}

#[derive(PartialEq, Debug, Clone, Serialize)]
pub struct RemoteDownloadProgressEvent {
    pub file_id: i64,
    pub file_name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_cache_path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub downloaded_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

pub(crate) fn spawn(app: Services, workers: &tokio_util::task::TaskTracker) -> DownloadQueue {
    let objects = BaiduDownload(app.clone());
    spawn_with(app, objects, workers)
}

fn spawn_with(
    app: Services,
    objects: impl DownloadObject + 'static,
    workers: &tokio_util::task::TaskTracker,
) -> DownloadQueue {
    let (jobs, mut inbox) = mpsc::unbounded_channel::<DownloadJob>();
    let flights: InFlightDownloads = Arc::new(Mutex::new(HashMap::new()));
    let next_id = Arc::new(AtomicU64::new(1));
    let worker_flights = flights.clone();
    workers.spawn(async move {
        while let Some(job) = inbox.recv().await {
            if inbox.is_closed() {
                break;
            }
            let should_run = {
                let mut f = worker_flights.lock().unwrap();
                if job.cancel.is_cancelled() {
                    remove_flight_if_matches(&mut f, job.file_id, job.id);
                    false
                } else if let Some(entry) = f.get_mut(&job.file_id)
                    && entry.id == job.id
                {
                    entry.started = true;
                    true
                } else {
                    false
                }
            };
            if !should_run {
                continue;
            }

            let row = sqlx::query_as::<_, DownloadFile>(
                "SELECT path, display_name, original_path, remote_fs_id,
                        COALESCE(storage_kind, 'local') AS storage_kind, remote_container,
                        remote_size FROM files WHERE id = ?",
            )
            .bind(job.file_id)
            .fetch_optional(&app.pool)
            .await;
            let (name, result) = match row {
                Ok(Some(file)) => {
                    let result = download(&app, &job, &file, &objects).await;
                    (file.display_name, result)
                }
                Ok(None) => (String::new(), Err(FetchError::Failed("File not found".into()))),
                Err(e) => (String::new(), Err(FetchError::Failed(e.to_string()))),
            };
            match result {
                Ok(path) => {
                    let absolute = path.to_string_lossy().into_owned();
                    job.settle(CopyState::Ready(path));
                    emit(&app, job.file_id, &name, "success", None, Some(absolute));
                }
                Err(FetchError::Cancelled) => {
                    job.settle(CopyState::Failed("Download cancelled".into()));
                    emit(&app, job.file_id, &name, "cancelled", None, None);
                }
                Err(FetchError::Failed(e)) => {
                    job.settle(CopyState::Failed(e.clone()));
                    emit(&app, job.file_id, &name, "error", Some(e), None);
                }
            }
        }
    });
    DownloadQueue {
        jobs,
        flights,
        next_id,
    }
}

#[derive(sqlx::FromRow)]
struct DownloadFile {
    path: String,
    display_name: String,
    original_path: Option<String>,
    remote_fs_id: Option<String>,
    storage_kind: String,
    remote_container: Option<String>,
    remote_size: Option<i64>,
}

enum Source<'a> {
    Single {
        id: &'a str,
        wrapped: bool,
        expected_wire_size: Option<u64>,
    },
    Split(Vec<(i64, String, Option<String>, Option<i64>)>),
}

async fn download(
    app: &Services,
    job: &DownloadJob,
    file: &DownloadFile,
    objects: &dyn DownloadObject,
) -> Result<PathBuf, FetchError> {
    if job.cancel.is_cancelled() {
        return Err(FetchError::Cancelled);
    }
    if file.storage_kind != "remote" {
        return Err(FetchError::Failed("File is not in remote storage".into()));
    }
    let roots = load_path_roots(&app.pool)
        .await
        .map_err(FetchError::Failed)?;
    let source = if is_multipart(file.remote_container.as_deref()) {
        let parts = sqlx::query_as(
            "SELECT part_index, object_name, fs_id, ciphertext_size FROM remote_parts
             WHERE file_id = ? ORDER BY part_index",
        )
        .bind(job.file_id)
        .fetch_all(&app.pool)
        .await
        .map_err(|e| FetchError::Failed(e.to_string()))?;
        if parts.is_empty() {
            return Err(FetchError::Failed("Split file has no parts recorded".into()));
        }
        Source::Split(parts)
    } else {
        let id = file
            .remote_fs_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                FetchError::Failed("Row missing remote_fs_id; cannot resolve dlink".into())
            })?;
        Source::Single {
            id,
            wrapped: file.remote_container.as_deref() == Some("bbx1"),
            expected_wire_size: file.remote_size.and_then(|s| u64::try_from(s).ok()),
        }
    };
    if roots.storage_path.is_empty() {
        return Err(FetchError::Failed("Storage path is not configured".into()));
    }
    let cache_dir = Path::new(&roots.storage_path).join(".cache");
    fs::create_dir_all(&cache_dir)
        .map_err(|e| FetchError::Failed(format!("Failed to create cache dir: {e}")))?;
    let basename = derive_basename(
        &file.path,
        file.original_path.as_deref(),
        &file.display_name,
    );
    let stored = Path::new(".cache").join(format!("{}_{}", job.file_id, basename));

    let work = tempfile::tempdir_in(&cache_dir)
        .map_err(|e| FetchError::Failed(e.to_string()))?;
    let object = work.path().join("object");
    let staged = tempfile::NamedTempFile::new_in(&cache_dir)
        .map_err(|e| FetchError::Failed(e.to_string()))?
        .into_temp_path();

    job.state.send_replace(CopyState::Downloading);
    emit(
        app,
        job.file_id,
        &file.display_name,
        "downloading",
        None,
        None,
    );

    let progress_throttle = Arc::new(Mutex::new(Instant::now() - Duration::from_secs(1)));

    match source {
        Source::Single {
            id,
            wrapped,
            expected_wire_size,
        } => {
            let app_cb = app.clone();
            let file_id = job.file_id;
            let name_cb = file.display_name.clone();
            let throttle = progress_throttle.clone();
            let on_progress: ProgressSink = Arc::new(move |done, total| {
                if total == 0 {
                    return;
                }
                let mut last = throttle.lock().unwrap();
                let now = Instant::now();
                if done >= total || now.duration_since(*last) >= Duration::from_millis(250) {
                    *last = now;
                    emit_progress(&app_cb, file_id, &name_cb, done as i64, total as i64);
                }
            });

            objects
                .fetch(
                    id,
                    &object,
                    expected_wire_size,
                    job.cancel.clone(),
                    on_progress,
                )
                .await?;
            check_size(&object, file.remote_size).map_err(FetchError::Failed)?;
            if wrapped {
                let key = container::get_or_create_key(&app.pool)
                    .await
                    .map_err(FetchError::Failed)?;
                container::unwrap(&object, &staged, &key)
                    .map_err(|e| FetchError::Failed(format!("container unwrap failed: {e}")))?;
                fs::remove_file(&object).map_err(|e| FetchError::Failed(e.to_string()))?;
            } else {
                fs::rename(&object, &staged).map_err(|e| FetchError::Failed(e.to_string()))?;
            }
        }
        Source::Split(parts) => {
            let key = container::get_or_create_key(&app.pool)
                .await
                .map_err(FetchError::Failed)?;
            download_split(
                app,
                job.file_id,
                &file.display_name,
                objects,
                parts,
                &object,
                &staged,
                &key,
                &job.cancel,
                &progress_throttle,
            )
            .await?;
            check_size(&staged, file.remote_size).map_err(FetchError::Failed)?;
        }
    }

    publish(
        app,
        job.file_id,
        &roots.storage_path,
        &stored,
        staged,
        work.path(),
    )
    .await
    .map_err(FetchError::Failed)
}

fn is_multipart(remote_container: Option<&str>) -> bool {
    remote_container == Some("bbx1-split")
}

fn check_size(path: &Path, expected: Option<i64>) -> Result<(), String> {
    if let Some(expected) = expected {
        let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
        if Some(size) != u64::try_from(expected).ok() {
            return Err(format!("Download size {size} != expected {expected}"));
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn download_split(
    app: &Services,
    file_id: i64,
    display_name: &str,
    objects: &dyn DownloadObject,
    parts: Vec<(i64, String, Option<String>, Option<i64>)>,
    object: &Path,
    staged: &Path,
    key: &[u8; 32],
    cancel: &CancelToken,
    throttle: &Arc<Mutex<Instant>>,
) -> Result<(), FetchError> {
    let mut output = fs::File::create(staged).map_err(|e| FetchError::Failed(e.to_string()))?;
    let total_wire: u64 = parts
        .iter()
        .filter_map(|(_, _, _, sz)| sz.and_then(|v| u64::try_from(v).ok()))
        .sum();
    let mut completed_wire: u64 = 0;

    for (index, name, id, part_wire_size) in parts {
        if cancel.is_cancelled() {
            return Err(FetchError::Cancelled);
        }
        let id = id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| FetchError::Failed(format!("Part {index} ({name}) missing fs_id")))?;
        let part_expected = part_wire_size.and_then(|v| u64::try_from(v).ok());
        let app_cb = app.clone();
        let name_cb = display_name.to_string();
        let throttle_cb = throttle.clone();
        let base_wire = completed_wire;
        let known_total = total_wire;

        let on_progress: ProgressSink = Arc::new(move |done, part_total| {
            let denom = if known_total > 0 { known_total } else { part_total };
            if denom == 0 {
                return;
            }
            let overall = if known_total > 0 {
                (base_wire + done).min(known_total)
            } else {
                done
            };
            let mut last = throttle_cb.lock().unwrap();
            let now = Instant::now();
            if overall >= denom || now.duration_since(*last) >= Duration::from_millis(250) {
                *last = now;
                emit_progress(&app_cb, file_id, &name_cb, overall as i64, denom as i64);
            }
        });

        objects
            .fetch(&id, object, part_expected, cancel.clone(), on_progress)
            .await?;
        if let Some(sz) = part_expected {
            completed_wire += sz;
        } else if let Ok(meta) = fs::metadata(object) {
            completed_wire += meta.len();
        }
        container::unwrap_append(object, &mut output, key)
            .map_err(|e| FetchError::Failed(format!("Part {index} unwrap failed: {e}")))?;
        fs::remove_file(object).map_err(|e| FetchError::Failed(e.to_string()))?;
    }
    Ok(())
}

async fn publish(
    app: &Services,
    file_id: i64,
    storage_root: &str,
    stored: &Path,
    staged: tempfile::TempPath,
    work: &Path,
) -> Result<PathBuf, String> {
    let path =
        std::path::absolute(Path::new(storage_root).join(stored)).map_err(|e| e.to_string())?;
    let _write = app.cache_access.write().await;
    let previous = if path.try_exists().map_err(|e| e.to_string())? {
        let backup = work.join("previous");
        if fs::hard_link(&path, &backup).is_err() {
            tokio::fs::copy(&path, &backup)
                .await
                .map_err(|e| format!("Cannot preserve {}: {e}", path.display()))?;
        }
        Some(backup)
    } else {
        None
    };
    staged
        .persist(&path)
        .map_err(|e| format!("Cannot publish {}: {e}", path.display()))?;
    let mut rollback = PublishedCopy {
        path: &path,
        previous,
        committed: false,
    };
    let updated = sqlx::query(
        "UPDATE files SET local_cache_path = ? WHERE id = ? AND storage_kind = 'remote'
         AND (SELECT value FROM app_settings WHERE key = 'storage_path') = ?",
    )
    .bind(stored.to_string_lossy().as_ref())
    .bind(file_id)
    .bind(storage_root)
    .execute(&app.pool)
    .await
    .map_err(|e| format!("DB update failed: {e}"))?;
    if updated.rows_affected() != 1 {
        return Err("File or storage path changed during download".into());
    }
    rollback.committed = true;
    drop(rollback);
    Ok(path)
}

struct PublishedCopy<'a> {
    path: &'a Path,
    previous: Option<PathBuf>,
    committed: bool,
}

impl Drop for PublishedCopy<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let result = match &self.previous {
                Some(backup) => fs::rename(backup, self.path),
                None => fs::remove_file(self.path),
            };
            if let Err(e) = result {
                eprintln!(
                    "Could not roll back cache publication at {}: {e}",
                    self.path.display()
                );
            }
        }
    }
}

fn derive_basename(remote_path: &str, original_path: Option<&str>, display_name: &str) -> String {
    if let Some(orig) = original_path {
        if let Some(name) = std::path::Path::new(orig)
            .file_name()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
        {
            return name.to_string();
        }
    }

    let ext = std::path::Path::new(remote_path)
        .extension()
        .and_then(|s| s.to_str());
    let cleaned = display_name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | ':' | '\0') {
                '_'
            } else {
                c
            }
        })
        .collect::<String>();
    let cleaned = if cleaned.trim().is_empty() {
        format!("file_{}", chrono::Utc::now().timestamp())
    } else {
        cleaned
    };
    match ext {
        Some(e) if !e.is_empty() => format!("{cleaned}.{e}"),
        _ => cleaned,
    }
}

fn emit(
    app: &Services,
    file_id: i64,
    file_name: &str,
    status: &str,
    error: Option<String>,
    local_cache_path: Option<String>,
) {
    let _ = app.emit(
        "remote-download-progress",
        &RemoteDownloadProgressEvent {
            file_id,
            file_name: file_name.to_string(),
            status: status.to_string(),
            error,
            local_cache_path,
            downloaded_bytes: None,
            total_bytes: None,
            phase: None,
        },
    );
}

fn emit_progress(app: &Services, file_id: i64, file_name: &str, done: i64, total: i64) {
    let _ = app.emit(
        "remote-download-progress",
        &RemoteDownloadProgressEvent {
            file_id,
            file_name: file_name.to_string(),
            status: "downloading".to_string(),
            error: None,
            local_cache_path: None,
            downloaded_bytes: Some(done),
            total_bytes: Some(total),
            phase: Some("downloading".to_string()),
        },
    );
}

#[cfg(test)]
mod tests;
