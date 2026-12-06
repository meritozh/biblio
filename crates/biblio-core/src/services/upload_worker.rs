//! Background worker that drains the remote-upload queue one file at a time.
//!
//! Producer-consumer model with in-flight deduplication, cooperative
//! cancellation, single-pass encrypt+hash, tier-adaptive slice sizing,
//! pre-flight quota checking, and SQLite-backed resume checkpoints.

use crate::Services;
use crate::commands::remote::{
    delete_many_on_remote, delete_on_remote, ensure_access_token_for_service, load_config,
    upload_prehashed_to_remote, write_setting,
};
use crate::providers::baidu_netdisk::{
    CancelSender, CancelToken, UploadPhase, UploadResult, UploadTierLimits, get_account_info,
    get_quota,
};
use crate::services::container;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

const WRAP_TEMP_PREFIX: &str = "biblio-wrap-";

const STALE_TEMP_PATTERNS: &[(&str, &str)] = &[
    (WRAP_TEMP_PREFIX, ".bbx"), // upload: encrypted container (upload_worker)
    ("biblio-reenc-", ".raw"),  // reencrypt: downloaded raw original (reencrypt_worker)
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct UploadedPart {
    pub index: i64,
    pub object_name: String,
    pub fs_id: String,
    pub md5: String,
    pub ciphertext_size: i64,
    pub plaintext_size: i64,
}

pub(crate) enum WrapUploadOutcome {
    Single {
        relative_path: String,
        upload: UploadResult,
    },
    Split {
        placeholder_path: String,
        total_plaintext: i64,
        parts: Vec<UploadedPart>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    Encrypting,
    Hashing,
    Uploading,
}

#[derive(Debug)]
pub(crate) enum UploadError {
    Cancelled,
    Failed(String),
}

impl From<String> for UploadError {
    fn from(s: String) -> Self {
        Self::Failed(s)
    }
}

struct UploadFlight {
    id: u64,
    cancel: CancelSender,
    started: bool,
}

type InFlightUploads = Arc<Mutex<HashMap<i64, UploadFlight>>>;

fn remove_flight_if_matches(flights: &mut HashMap<i64, UploadFlight>, file_id: i64, id: u64) {
    if flights.get(&file_id).is_some_and(|f| f.id == id) {
        flights.remove(&file_id);
    }
}

#[derive(Clone)]
pub(crate) struct UploadQueue {
    jobs: UnboundedSender<UploadJob>,
    flights: InFlightUploads,
    next_id: Arc<AtomicU64>,
}

impl UploadQueue {
    pub(crate) fn enqueue(&self, file_id: i64) -> Result<(), String> {
        let mut flights = self.flights.lock().unwrap();
        if flights.contains_key(&file_id) {
            return Ok(());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (cancel, cancel_token) = CancelSender::new();
        flights.insert(
            file_id,
            UploadFlight {
                id,
                cancel,
                started: false,
            },
        );
        let job = UploadJob {
            file_id,
            id,
            cancel: cancel_token,
            flights: self.flights.clone(),
        };
        drop(flights);
        if self.jobs.send(job).is_err() {
            remove_flight_if_matches(&mut self.flights.lock().unwrap(), file_id, id);
            return Err("Upload queue is closed".to_string());
        }
        Ok(())
    }

    pub(crate) async fn cancel(&self, services: &Services, file_id: i64) -> bool {
        let queued_cancelled = {
            let mut flights = self.flights.lock().unwrap();
            let Some(flight) = flights.get(&file_id) else {
                return false;
            };
            flight.cancel.cancel();
            if !flight.started {
                flights.remove(&file_id);
                true
            } else {
                false
            }
        };
        if queued_cancelled {
            let name = sqlx::query_scalar::<_, String>("SELECT display_name FROM files WHERE id = ?")
                .bind(file_id)
                .fetch_optional(&services.pool)
                .await
                .ok()
                .flatten()
                .unwrap_or_default();
            emit(services, file_id, &name, "cancelled", None);
        }
        true
    }
}

pub struct UploadJob {
    pub file_id: i64,
    id: u64,
    cancel: CancelToken,
    flights: InFlightUploads,
}

struct FlightCleanupGuard {
    file_id: i64,
    id: u64,
    flights: InFlightUploads,
}

impl Drop for FlightCleanupGuard {
    fn drop(&mut self) {
        remove_flight_if_matches(&mut self.flights.lock().unwrap(), self.file_id, self.id);
    }
}

/// Delete leftover multi-GB temps in `dir`, preserving `.bbx` containers still
/// referenced by active rows in `remote_upload_checkpoints` so interrupted
/// uploads resume without re-encrypting.
pub(crate) async fn sweep_stale_upload_temps(dir: &std::path::Path, pool: &sqlx::SqlitePool) {
    let keep: HashSet<String> = sqlx::query_scalar::<_, String>(
        "SELECT current_temp_file FROM remote_upload_checkpoints WHERE current_temp_file != ''",
    )
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    .into_iter()
    .collect();
    let removed = sweep_dir_preserving(dir, &keep);
    if removed > 0 {
        eprintln!(
            "[upload_worker] swept {removed} stale upload temp(s) from {}",
            dir.display()
        );
    }
}

fn sweep_dir_preserving(dir: &std::path::Path, keep_names: &HashSet<String>) -> u32 {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut removed = 0u32;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if keep_names.contains(name.as_ref()) {
            continue;
        }
        let ours = STALE_TEMP_PATTERNS
            .iter()
            .any(|(prefix, ext)| name.starts_with(prefix) && name.ends_with(ext));
        if ours && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[derive(PartialEq, Debug, Clone, Serialize)]
pub struct RemoteUploadProgressEvent {
    pub file_id: i64,
    pub file_name: String,
    pub status: String,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uploaded_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

pub(crate) fn spawn(app: Services) -> UploadQueue {
    let (tx, rx) = unbounded_channel::<UploadJob>();
    let flights: InFlightUploads = Arc::new(Mutex::new(HashMap::new()));
    let next_id = Arc::new(AtomicU64::new(1));
    tokio::spawn(run(app, rx));
    UploadQueue {
        jobs: tx,
        flights,
        next_id,
    }
}

async fn run(app: Services, mut rx: UnboundedReceiver<UploadJob>) {
    while let Some(job) = rx.recv().await {
        let should_run = {
            let mut flights = job.flights.lock().unwrap();
            if job.cancel.is_cancelled() {
                remove_flight_if_matches(&mut flights, job.file_id, job.id);
                false
            } else if let Some(entry) = flights.get_mut(&job.file_id)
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
        let _guard = FlightCleanupGuard {
            file_id: job.file_id,
            id: job.id,
            flights: job.flights.clone(),
        };
        process_one(&app, job.file_id, job.cancel.clone()).await;
    }
}

async fn process_one(app: &Services, file_id: i64, cancel: CancelToken) {
    if cancel.is_cancelled() {
        emit(app, file_id, "", "cancelled", None);
        return;
    }

    let pool = app.pool.clone();
    let remote_cfg = load_config(&pool).await;
    if !remote_cfg.enabled {
        emit(
            app,
            file_id,
            "",
            "error",
            Some("REMOTE_STORAGE_NOT_CONFIGURED".to_string()),
        );
        return;
    }

    let row: Option<(String, String, Option<String>, String)> = match sqlx::query_as(
        "SELECT path, display_name, progress, COALESCE(storage_kind, 'local') FROM files WHERE id = ?",
    )
    .bind(file_id)
    .fetch_optional(&pool)
    .await
    {
        Ok(r) => r,
        Err(e) => {
            emit(app, file_id, "", "error", Some(e.to_string()));
            return;
        }
    };

    let Some((local_path, display_name, _progress, storage_kind)) = row else {
        emit(app, file_id, "", "error", Some("File not found".into()));
        return;
    };

    if storage_kind != "local" {
        emit(
            app,
            file_id,
            &display_name,
            "error",
            Some("File is not local storage".into()),
        );
        return;
    }

    let roots = match crate::commands::settings::load_path_roots(&pool).await {
        Ok(r) => r,
        Err(e) => {
            emit(app, file_id, &display_name, "error", Some(e));
            return;
        }
    };
    let source_path = crate::path_resolve::to_absolute(
        &storage_kind,
        &local_path,
        &roots.storage_path,
        &roots.app_root,
    );
    if !source_path.exists() {
        emit(
            app,
            file_id,
            &display_name,
            "error",
            Some("Local file not found".into()),
        );
        return;
    }

    emit(app, file_id, &display_name, "uploading", None);

    let progress_app = app.clone();
    let progress_name = display_name.clone();
    let mut last_emit = std::time::Instant::now() - std::time::Duration::from_secs(1);
    let mut last_phase: Option<Phase> = None;
    let on_progress = move |phase: Phase, done: i64, total: i64| {
        let now = std::time::Instant::now();
        let phase_changed = last_phase != Some(phase);
        if phase_changed || now.duration_since(last_emit) >= std::time::Duration::from_millis(250) {
            last_emit = now;
            last_phase = Some(phase);
            emit_progress(&progress_app, file_id, &progress_name, phase, done, total);
        }
    };

    let outcome = match wrap_and_upload_inner(
        app,
        &remote_cfg.app_root,
        &source_path,
        file_id,
        cancel,
        true,
        on_progress,
    )
    .await
    {
        Ok(v) => v,
        Err(UploadError::Cancelled) => {
            emit(app, file_id, &display_name, "cancelled", None);
            return;
        }
        Err(UploadError::Failed(e)) => {
            emit(app, file_id, &display_name, "error", Some(e));
            return;
        }
    };

    if let Err(e) = commit_upload_outcome(&pool, file_id, &local_path, &outcome).await {
        delete_outcome_objects(&pool, remote_cfg.app_root.trim_end_matches('/'), &outcome).await;
        delete_checkpoint(&pool, file_id).await;
        eprintln!("Remote upload orphaned (status update failed) for file {file_id}");

        emit(
            app,
            file_id,
            &display_name,
            "error",
            Some(format!("DB update failed: {e}")),
        );
        return;
    }

    delete_checkpoint(&pool, file_id).await;

    if let Err(e) = std::fs::remove_file(&source_path) {
        eprintln!(
            "Remote upload succeeded but local delete failed ({}): {e}",
            source_path.display()
        );
    }

    emit(app, file_id, &display_name, "success", None);
}

async fn commit_upload_outcome(
    pool: &sqlx::SqlitePool,
    file_id: i64,
    original_local_path: &str,
    outcome: &WrapUploadOutcome,
) -> Result<(), String> {
    match outcome {
        WrapUploadOutcome::Single {
            relative_path,
            upload,
        } => {
            sqlx::query(
                "UPDATE files SET \
                 path = ?, storage_kind = 'remote', remote_provider = 'baidu_netdisk', \
                 remote_fs_id = ?, remote_md5 = ?, remote_size = ?, remote_container = 'bbx1', \
                 in_storage = 0, original_path = ?, file_status = 'available' \
                 WHERE id = ?",
            )
            .bind(relative_path)
            .bind(&upload.fs_id)
            .bind(&upload.md5)
            .bind(upload.size)
            .bind(original_local_path)
            .bind(file_id)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
        }
        WrapUploadOutcome::Split {
            placeholder_path,
            total_plaintext,
            parts,
        } => {
            sqlx::query(
                "UPDATE files SET \
                 path = ?, storage_kind = 'remote', remote_provider = 'baidu_netdisk', \
                 remote_fs_id = NULL, remote_md5 = NULL, remote_size = ?, \
                 remote_container = 'bbx1-split', in_storage = 0, original_path = ?, \
                 file_status = 'available' \
                 WHERE id = ?",
            )
            .bind(placeholder_path)
            .bind(total_plaintext)
            .bind(original_local_path)
            .bind(file_id)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
            persist_remote_parts(pool, file_id, parts).await?;
        }
    }
    Ok(())
}

async fn delete_outcome_objects(
    pool: &sqlx::SqlitePool,
    app_root: &str,
    outcome: &WrapUploadOutcome,
) {
    match outcome {
        WrapUploadOutcome::Single { relative_path, .. } => {
            let remote_path = format!("{app_root}/{relative_path}");
            let _ = delete_on_remote(pool, &remote_path).await;
        }
        WrapUploadOutcome::Split { parts, .. } => {
            cleanup_part_objects(pool, app_root, parts).await;
        }
    }
}

/// Entrypoint used by `reencrypt_worker` (without checkpointing or cancel).
pub(crate) async fn wrap_and_upload(
    services: &Services,
    app_root: &str,
    source_path: &std::path::Path,
    exclude_file_id: i64,
    on_progress: impl FnMut(Phase, i64, i64),
) -> Result<WrapUploadOutcome, String> {
    match wrap_and_upload_inner(
        services,
        app_root,
        source_path,
        exclude_file_id,
        CancelToken::never(),
        false,
        on_progress,
    )
    .await
    {
        Ok(v) => Ok(v),
        Err(UploadError::Cancelled) => Err("Transfer cancelled".to_string()),
        Err(UploadError::Failed(e)) => Err(e),
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct UploadCheckpoint {
    file_id: i64,
    source_size: i64,
    source_mtime: i64,
    is_split: bool,
    placeholder_path: Option<String>,
    slice_size: i64,
    part_size: i64,
    current_part_index: i64,
    current_object_name: String,
    current_temp_file: String,
    current_ciphertext_size: i64,
    current_block_list_json: String,
    current_upload_id: Option<String>,
    completed_parts_json: String,
}

async fn load_checkpoint(pool: &sqlx::SqlitePool, file_id: i64) -> Option<UploadCheckpoint> {
    sqlx::query_as::<_, UploadCheckpoint>(
        "SELECT file_id, source_size, source_mtime, is_split, placeholder_path, \
         slice_size, part_size, current_part_index, current_object_name, \
         current_temp_file, current_ciphertext_size, current_block_list_json, \
         current_upload_id, completed_parts_json \
         FROM remote_upload_checkpoints WHERE file_id = ?",
    )
    .bind(file_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
}

async fn save_checkpoint(pool: &sqlx::SqlitePool, cp: &UploadCheckpoint) -> Result<(), String> {
    sqlx::query(
        "INSERT OR REPLACE INTO remote_upload_checkpoints ( \
         file_id, source_size, source_mtime, is_split, placeholder_path, \
         slice_size, part_size, current_part_index, current_object_name, \
         current_temp_file, current_ciphertext_size, current_block_list_json, \
         current_upload_id, completed_parts_json, updated_at \
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, datetime('now'))",
    )
    .bind(cp.file_id)
    .bind(cp.source_size)
    .bind(cp.source_mtime)
    .bind(cp.is_split)
    .bind(&cp.placeholder_path)
    .bind(cp.slice_size)
    .bind(cp.part_size)
    .bind(cp.current_part_index)
    .bind(&cp.current_object_name)
    .bind(&cp.current_temp_file)
    .bind(cp.current_ciphertext_size)
    .bind(&cp.current_block_list_json)
    .bind(&cp.current_upload_id)
    .bind(&cp.completed_parts_json)
    .execute(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

async fn delete_checkpoint(pool: &sqlx::SqlitePool, file_id: i64) {
    let _ = sqlx::query("DELETE FROM remote_upload_checkpoints WHERE file_id = ?")
        .bind(file_id)
        .execute(pool)
        .await;
}

fn mtime_secs(meta: &std::fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

async fn resolve_upload_limits(services: &Services) -> UploadTierLimits {
    let gen_before = services.auth_generation.load(Ordering::SeqCst);
    let cfg = load_config(&services.pool).await;
    if let Some(vip) = cfg.vip_type {
        return UploadTierLimits::for_vip_type(Some(vip));
    }
    if let Ok(token) = ensure_access_token_for_service(services).await
        && let Ok(info) = get_account_info(&token).await
    {
        let _cfg_guard = services.auth_config_lock.lock().await;
        if services.auth_generation.load(Ordering::SeqCst) == gen_before {
            let latest = load_config(&services.pool).await;
            if latest.enabled {
                let _ = write_setting(&services.pool, "remote_vip_type", &info.vip_type.to_string())
                    .await;
                let _ =
                    write_setting(&services.pool, "remote_account_name", info.display_name()).await;
            }
        }
        return UploadTierLimits::for_vip_type(Some(info.vip_type));
    }
    UploadTierLimits::for_vip_type(None)
}

fn format_size_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut val = bytes as f64 / 1024.0;
    let mut idx = 0;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    format!("{val:.1} {}", UNITS[idx])
}

async fn preflight_quota_check(services: &Services, needed_bytes: u64) -> Result<(), UploadError> {
    let gen_before = services.auth_generation.load(Ordering::SeqCst);
    let token = ensure_access_token_for_service(services)
        .await
        .map_err(UploadError::Failed)?;
    match get_quota(&token).await {
        Ok(q) => {
            {
                let _cfg_guard = services.auth_config_lock.lock().await;
                if services.auth_generation.load(Ordering::SeqCst) == gen_before {
                    let latest = load_config(&services.pool).await;
                    if latest.enabled {
                        let _ = write_setting(
                            &services.pool,
                            "remote_quota_total",
                            &q.total.to_string(),
                        )
                        .await;
                        let _ =
                            write_setting(&services.pool, "remote_quota_used", &q.used.to_string())
                                .await;
                    }
                }
            }
            if (q.free as i128) < (needed_bytes as i128) {
                return Err(UploadError::Failed(format!(
                    "BAIDU_QUOTA_EXCEEDED: need {}, {} free on Baidu Pan",
                    format_size_bytes(needed_bytes),
                    format_size_bytes(q.free.max(0) as u64),
                )));
            }
            Ok(())
        }
        Err(e) if e.is_auth_expired() => Err(UploadError::Failed("ACCESS_TOKEN_EXPIRED".into())),
        Err(e) => {
            eprintln!("Baidu quota preflight skipped due to transient error: {e}");
            Ok(())
        }
    }
}

async fn discard_stale_checkpoint(
    services: &Services,
    app_root: &str,
    cp: &UploadCheckpoint,
) {
    if !cp.current_temp_file.is_empty() {
        let _ = std::fs::remove_file(services.transfer_dir.join(&cp.current_temp_file));
    }
    if let Ok(parts) = serde_json::from_str::<Vec<UploadedPart>>(&cp.completed_parts_json)
        && !parts.is_empty()
    {
        cleanup_part_objects(&services.pool, app_root, &parts).await;
    }
    delete_checkpoint(&services.pool, cp.file_id).await;
}

#[allow(clippy::too_many_arguments)]
async fn wrap_and_upload_inner(
    services: &Services,
    app_root: &str,
    source_path: &std::path::Path,
    exclude_file_id: i64,
    cancel: CancelToken,
    use_checkpoint: bool,
    mut on_progress: impl FnMut(Phase, i64, i64),
) -> Result<WrapUploadOutcome, UploadError> {
    if cancel.is_cancelled() {
        return Err(UploadError::Cancelled);
    }

    let pool = &services.pool;
    let transfer_dir = &services.transfer_dir;
    let key = container::get_or_create_key(pool)
        .await
        .map_err(UploadError::Failed)?;
    let app_root = app_root.trim_end_matches('/');

    let meta = std::fs::metadata(source_path)
        .map_err(|e| UploadError::Failed(format!("I/O error reading upload size: {e}")))?;
    let total = meta.len();
    let source_mtime = mtime_secs(&meta);

    let mut resumed_cp: Option<UploadCheckpoint> = None;
    if use_checkpoint && let Some(cp) = load_checkpoint(pool, exclude_file_id).await {
        if cp.source_size == total as i64 && cp.source_mtime == source_mtime && cp.slice_size > 0 && cp.part_size > 0 {
            resumed_cp = Some(cp);
        } else {
            discard_stale_checkpoint(services, app_root, &cp).await;
        }
    }

    let limits = if let Some(cp) = &resumed_cp {
        UploadTierLimits {
            slice_size: cp.slice_size as usize,
            part_size: cp.part_size as u64,
        }
    } else {
        resolve_upload_limits(services).await
    };

    let is_split = resumed_cp
        .as_ref()
        .map(|cp| cp.is_split)
        .unwrap_or(total > limits.part_size);

    if is_split {
        return wrap_and_upload_split(
            services,
            app_root,
            source_path,
            exclude_file_id,
            total,
            source_mtime,
            &key,
            limits,
            resumed_cp,
            cancel,
            use_checkpoint,
            on_progress,
        )
        .await;
    }

    // ── Single-object path ──────────────────────────────────────────
    let mut cached_single: Option<(String, String, i64, Vec<String>)> = None;
    if let Some(cp) = resumed_cp {
        let tmp_path = transfer_dir.join(&cp.current_temp_file);
        let len_ok = std::fs::metadata(&tmp_path).ok().map(|m| m.len())
            == Some(cp.current_ciphertext_size.max(0) as u64);
        if !cp.current_temp_file.is_empty()
            && len_ok
            && let Ok(block_list) = serde_json::from_str::<Vec<String>>(&cp.current_block_list_json)
        {
            cached_single = Some((
                cp.current_object_name,
                cp.current_temp_file,
                cp.current_ciphertext_size,
                block_list,
            ));
        } else {
            discard_stale_checkpoint(services, app_root, &cp).await;
        }
    }

    let expected_cipher_bytes = cached_single
        .as_ref()
        .map(|(_, _, sz, _)| (*sz).max(0) as u64)
        .unwrap_or_else(|| container::encrypted_size(total));
    preflight_quota_check(services, expected_cipher_bytes).await?;

    let (relative_path, temp_name, ciphertext_size, block_list) = if let Some(hit) = cached_single {
        hit
    } else {
        let relative_path = unique_token(pool, exclude_file_id)
            .await
            .map_err(UploadError::Failed)?;
        let temp_name = format!("{WRAP_TEMP_PREFIX}{}.bbx", container::random_token());
        let tmp = transfer_dir.join(&temp_name);

        let wrapped = run_single_pass_wrap(
            source_path,
            &tmp,
            key,
            limits.slice_size,
            None,
            cancel.clone(),
            |done, total| on_progress(Phase::Encrypting, done, total),
        )
        .await?;

        let block_list_json = serde_json::to_string(&wrapped.block_list)
            .map_err(|e| UploadError::Failed(format!("Failed to serialize block_list: {e}")))?;

        if use_checkpoint {
            let cp = UploadCheckpoint {
                file_id: exclude_file_id,
                source_size: total as i64,
                source_mtime,
                is_split: false,
                placeholder_path: None,
                slice_size: limits.slice_size as i64,
                part_size: limits.part_size as i64,
                current_part_index: 0,
                current_object_name: relative_path.clone(),
                current_temp_file: temp_name.clone(),
                current_ciphertext_size: wrapped.ciphertext_size as i64,
                current_block_list_json: block_list_json,
                current_upload_id: None,
                completed_parts_json: "[]".to_string(),
            };
            save_checkpoint(pool, &cp).await.map_err(UploadError::Failed)?;
        }

        (
            relative_path,
            temp_name,
            wrapped.ciphertext_size as i64,
            wrapped.block_list,
        )
    };

    let tmp = transfer_dir.join(&temp_name);
    let remote_path = format!("{app_root}/{relative_path}");
    let pool_uid = pool.clone();
    let result = upload_prehashed_to_remote(
        services,
        &tmp,
        &remote_path,
        limits.slice_size,
        block_list,
        ciphertext_size,
        cancel.clone(),
        move |uid| {
            if use_checkpoint {
                let p = pool_uid.clone();
                let u = uid.to_string();
                tokio::spawn(async move {
                    let _ = sqlx::query(
                        "UPDATE remote_upload_checkpoints SET current_upload_id = ?, updated_at = datetime('now') WHERE file_id = ?",
                    )
                    .bind(u)
                    .bind(exclude_file_id)
                    .execute(&p)
                    .await;
                });
            }
        },
        |phase, done, total| {
            let p = match phase {
                UploadPhase::Hashing => Phase::Hashing,
                UploadPhase::Uploading => Phase::Uploading,
            };
            on_progress(p, done, total);
        },
    )
    .await;

    match result {
        Ok(upload) => {
            let _ = std::fs::remove_file(&tmp);
            Ok(WrapUploadOutcome::Single {
                relative_path,
                upload,
            })
        }
        Err(e) => {
            if !use_checkpoint {
                let _ = std::fs::remove_file(&tmp);
            }
            if e.is_cancelled() {
                Err(UploadError::Cancelled)
            } else {
                Err(UploadError::Failed(e.to_command_error()))
            }
        }
    }
}

async fn run_single_pass_wrap(
    source_path: &std::path::Path,
    dst: &std::path::Path,
    key: [u8; 32],
    slice_size: usize,
    range: Option<(u64, u64)>,
    mut cancel: CancelToken,
    mut on_tick: impl FnMut(i64, i64),
) -> Result<container::WrapOutput, UploadError> {
    if cancel.is_cancelled() {
        return Err(UploadError::Cancelled);
    }
    let cancel_flag = Arc::new(AtomicBool::new(false));
    let flag_bridge = cancel_flag.clone();
    let bridge = tokio::spawn(async move {
        cancel.cancelled().await;
        flag_bridge.store(true, Ordering::Relaxed);
    });

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(i64, i64)>();
    let src = source_path.to_path_buf();
    let dst_buf = dst.to_path_buf();
    let wrap_task = tokio::task::spawn_blocking(move || match range {
        None => container::wrap_and_hash_with_progress(
            &src,
            &dst_buf,
            &key,
            slice_size,
            &cancel_flag,
            |done, total| {
                let _ = tx.send((done as i64, total as i64));
            },
        ),
        Some((offset, len)) => container::wrap_range_and_hash_with_progress(
            &src,
            &dst_buf,
            &key,
            offset,
            len,
            slice_size,
            &cancel_flag,
            |done, total| {
                let _ = tx.send((done as i64, total as i64));
            },
        ),
    });

    while let Some((done, total)) = rx.recv().await {
        on_tick(done, total);
    }
    bridge.abort();

    match wrap_task.await {
        Ok(Ok(out)) => Ok(out),
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::Interrupted => {
            let _ = std::fs::remove_file(dst);
            Err(UploadError::Cancelled)
        }
        Ok(Err(e)) => {
            let _ = std::fs::remove_file(dst);
            Err(UploadError::Failed(format!("container wrap failed: {e}")))
        }
        Err(e) => {
            let _ = std::fs::remove_file(dst);
            Err(UploadError::Failed(format!("container wrap task failed: {e}")))
        }
    }
}

async fn unique_token(pool: &sqlx::SqlitePool, exclude_file_id: i64) -> Result<String, String> {
    loop {
        let token = container::random_token();
        let existing: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM files WHERE path = ? AND id != ?")
                .bind(&token)
                .bind(exclude_file_id)
                .fetch_optional(pool)
                .await
                .map_err(|e| e.to_string())?;
        if existing.is_none() {
            return Ok(token);
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn wrap_and_upload_split(
    services: &Services,
    app_root: &str,
    source_path: &std::path::Path,
    exclude_file_id: i64,
    total: u64,
    source_mtime: i64,
    key: &[u8; 32],
    limits: UploadTierLimits,
    resumed_cp: Option<UploadCheckpoint>,
    cancel: CancelToken,
    use_checkpoint: bool,
    mut on_progress: impl FnMut(Phase, i64, i64),
) -> Result<WrapUploadOutcome, UploadError> {
    let pool = &services.pool;
    let transfer_dir = &services.transfer_dir;
    let n_parts = total.div_ceil(limits.part_size);
    let total_i = total as i64;

    let mut placeholder_path: Option<String> = None;
    let mut parts: Vec<UploadedPart> = Vec::with_capacity(n_parts as usize);
    let mut start_part: u64 = 0;
    let mut active_part_cache: Option<(String, String, i64, Vec<String>)> = None;

    if let Some(cp) = resumed_cp {
        let parsed_parts = serde_json::from_str::<Vec<UploadedPart>>(&cp.completed_parts_json);
        let idx_ok = cp.current_part_index >= 0 && (cp.current_part_index as u64) < n_parts;
        if idx_ok
            && let Ok(done_parts) = parsed_parts
            && done_parts.len() == cp.current_part_index as usize
        {
            placeholder_path = cp.placeholder_path.clone();
            parts = done_parts;
            start_part = cp.current_part_index as u64;
            if !cp.current_temp_file.is_empty() {
                let tmp_path = transfer_dir.join(&cp.current_temp_file);
                let len_ok = std::fs::metadata(&tmp_path).ok().map(|m| m.len())
                    == Some(cp.current_ciphertext_size.max(0) as u64);
                if len_ok
                    && let Ok(bl) = serde_json::from_str::<Vec<String>>(&cp.current_block_list_json)
                {
                    active_part_cache = Some((
                        cp.current_object_name,
                        cp.current_temp_file,
                        cp.current_ciphertext_size,
                        bl,
                    ));
                } else {
                    let _ = std::fs::remove_file(&tmp_path);
                }
            }
        } else {
            discard_stale_checkpoint(services, app_root, &cp).await;
        }
    }

    let placeholder_path = match placeholder_path {
        Some(p) if !p.is_empty() => p,
        _ => unique_token(pool, exclude_file_id)
            .await
            .map_err(UploadError::Failed)?,
    };

    let mut remaining_cipher_bytes: u64 = 0;
    for i in start_part..n_parts {
        if i == start_part
            && let Some((_, _, sz, _)) = &active_part_cache
        {
            remaining_cipher_bytes += (*sz).max(0) as u64;
        } else {
            let offset = i * limits.part_size;
            let len = limits.part_size.min(total - offset);
            remaining_cipher_bytes += container::encrypted_size(len);
        }
    }
    preflight_quota_check(services, remaining_cipher_bytes).await?;

    let mut completed_plaintext: i64 = parts.iter().map(|p| p.plaintext_size).sum();

    for i in start_part..n_parts {
        if cancel.is_cancelled() {
            return Err(UploadError::Cancelled);
        }
        let offset = i * limits.part_size;
        let len = limits.part_size.min(total - offset);

        let (object_name, temp_name, ciphertext_size, block_list) =
            if i == start_part && active_part_cache.is_some() {
                active_part_cache.take().unwrap()
            } else {
                let object_name = container::random_token();
                let temp_name = format!("{WRAP_TEMP_PREFIX}{}.bbx", container::random_token());
                let tmp = transfer_dir.join(&temp_name);

                let base = completed_plaintext;
                let wrapped = run_single_pass_wrap(
                    source_path,
                    &tmp,
                    *key,
                    limits.slice_size,
                    Some((offset, len)),
                    cancel.clone(),
                    |_, _| {
                        on_progress(Phase::Encrypting, base, total_i);
                    },
                )
                .await;

                let wrapped = match wrapped {
                    Ok(w) => w,
                    Err(e) => {
                        if !use_checkpoint {
                            cleanup_part_objects(pool, app_root, &parts).await;
                        }
                        return Err(e);
                    }
                };

                if use_checkpoint {
                    let block_list_json = serde_json::to_string(&wrapped.block_list).map_err(|e| {
                        UploadError::Failed(format!("Failed to serialize block_list: {e}"))
                    })?;
                    let completed_json = serde_json::to_string(&parts).map_err(|e| {
                        UploadError::Failed(format!("Failed to serialize completed parts: {e}"))
                    })?;
                    let cp = UploadCheckpoint {
                        file_id: exclude_file_id,
                        source_size: total as i64,
                        source_mtime,
                        is_split: true,
                        placeholder_path: Some(placeholder_path.clone()),
                        slice_size: limits.slice_size as i64,
                        part_size: limits.part_size as i64,
                        current_part_index: i as i64,
                        current_object_name: object_name.clone(),
                        current_temp_file: temp_name.clone(),
                        current_ciphertext_size: wrapped.ciphertext_size as i64,
                        current_block_list_json: block_list_json,
                        current_upload_id: None,
                        completed_parts_json: completed_json,
                    };
                    save_checkpoint(pool, &cp).await.map_err(UploadError::Failed)?;
                }

                (
                    object_name,
                    temp_name,
                    wrapped.ciphertext_size as i64,
                    wrapped.block_list,
                )
            };

        let tmp = transfer_dir.join(&temp_name);
        let remote_path = format!("{app_root}/{object_name}");
        let part_len = len as i64;
        let base = completed_plaintext;
        let pool_uid = pool.clone();

        let result = upload_prehashed_to_remote(
            services,
            &tmp,
            &remote_path,
            limits.slice_size,
            block_list,
            ciphertext_size,
            cancel.clone(),
            move |uid| {
                if use_checkpoint {
                    let p = pool_uid.clone();
                    let u = uid.to_string();
                    tokio::spawn(async move {
                        let _ = sqlx::query(
                            "UPDATE remote_upload_checkpoints SET current_upload_id = ?, updated_at = datetime('now') WHERE file_id = ?",
                        )
                        .bind(u)
                        .bind(exclude_file_id)
                        .execute(&p)
                        .await;
                    });
                }
            },
            |phase, done, ph_total| {
                let p = match phase {
                    UploadPhase::Hashing => Phase::Hashing,
                    UploadPhase::Uploading => Phase::Uploading,
                };
                let overall = if matches!(phase, UploadPhase::Uploading) && ph_total > 0 {
                    base + (done as i128 * part_len as i128 / ph_total as i128) as i64
                } else {
                    base
                };
                on_progress(p, overall, total_i);
            },
        )
        .await;

        let upload = match result {
            Ok(u) => {
                let _ = std::fs::remove_file(&tmp);
                u
            }
            Err(e) => {
                if !use_checkpoint {
                    let _ = std::fs::remove_file(&tmp);
                    cleanup_part_objects(pool, app_root, &parts).await;
                }
                if e.is_cancelled() {
                    return Err(UploadError::Cancelled);
                }
                return Err(UploadError::Failed(format!(
                    "upload (part {i}) failed: {}",
                    e.to_command_error()
                )));
            }
        };

        parts.push(UploadedPart {
            index: i as i64,
            object_name,
            fs_id: upload.fs_id,
            md5: upload.md5,
            ciphertext_size: upload.size,
            plaintext_size: part_len,
        });
        completed_plaintext += part_len;

        if use_checkpoint && i + 1 < n_parts {
            let completed_json = serde_json::to_string(&parts).map_err(|e| {
                UploadError::Failed(format!("Failed to serialize completed parts: {e}"))
            })?;
            let cp = UploadCheckpoint {
                file_id: exclude_file_id,
                source_size: total as i64,
                source_mtime,
                is_split: true,
                placeholder_path: Some(placeholder_path.clone()),
                slice_size: limits.slice_size as i64,
                part_size: limits.part_size as i64,
                current_part_index: (i + 1) as i64,
                current_object_name: String::new(),
                current_temp_file: String::new(),
                current_ciphertext_size: 0,
                current_block_list_json: "[]".to_string(),
                current_upload_id: None,
                completed_parts_json: completed_json,
            };
            save_checkpoint(pool, &cp).await.map_err(UploadError::Failed)?;
        }
    }

    Ok(WrapUploadOutcome::Split {
        placeholder_path,
        total_plaintext: total_i,
        parts,
    })
}

async fn cleanup_part_objects(pool: &sqlx::SqlitePool, app_root: &str, parts: &[UploadedPart]) {
    let paths: Vec<String> = parts
        .iter()
        .map(|part| format!("{app_root}/{}", part.object_name))
        .collect();
    if let Err(e) = delete_many_on_remote(pool, &paths).await {
        eprintln!("Split upload cleanup: failed to batch-delete orphan parts: {e}");
    }
}

pub(crate) async fn persist_remote_parts(
    pool: &sqlx::SqlitePool,
    file_id: i64,
    parts: &[UploadedPart],
) -> Result<(), String> {
    sqlx::query("DELETE FROM remote_parts WHERE file_id = ?")
        .bind(file_id)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    for part in parts {
        sqlx::query(
            "INSERT INTO remote_parts \
             (file_id, part_index, object_name, fs_id, md5, ciphertext_size, plaintext_size) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(file_id)
        .bind(part.index)
        .bind(&part.object_name)
        .bind(&part.fs_id)
        .bind(&part.md5)
        .bind(part.ciphertext_size)
        .bind(part.plaintext_size)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn emit(app: &Services, file_id: i64, file_name: &str, status: &str, error: Option<String>) {
    let _ = app.emit(
        "remote-upload-progress",
        &RemoteUploadProgressEvent {
            file_id,
            file_name: file_name.to_string(),
            status: status.to_string(),
            error,
            uploaded_bytes: None,
            total_bytes: None,
            phase: None,
        },
    );
}

fn emit_progress(
    app: &Services,
    file_id: i64,
    file_name: &str,
    phase: Phase,
    done: i64,
    total: i64,
) {
    let phase_str = match phase {
        Phase::Encrypting => "encrypting",
        Phase::Hashing => "hashing",
        Phase::Uploading => "uploading",
    };
    let _ = app.emit(
        "remote-upload-progress",
        &RemoteUploadProgressEvent {
            file_id,
            file_name: file_name.to_string(),
            status: "uploading".to_string(),
            error: None,
            uploaded_bytes: Some(done),
            total_bytes: Some(total),
            phase: Some(phase_str.to_string()),
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Library;
    use std::fs;
    use tokio::sync::mpsc::unbounded_channel;

    #[test]
    fn sweep_removes_only_non_checkpointed_wrap_temps() {
        let dir = std::env::temp_dir().join(format!("biblio-sweep-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("biblio-wrap-aaa.bbx"), b"x").unwrap();
        fs::write(dir.join("biblio-wrap-keep.bbx"), b"y").unwrap();
        fs::write(dir.join("biblio-reenc-ddd.raw"), b"r").unwrap();
        fs::write(dir.join("someone-elses.bbx"), b"z").unwrap();
        fs::write(dir.join("someone-elses.raw"), b"q").unwrap();
        fs::write(dir.join("biblio-wrap-ccc.tmp"), b"w").unwrap();

        let keep = HashSet::from(["biblio-wrap-keep.bbx".to_string()]);
        let removed = sweep_dir_preserving(&dir, &keep);

        assert_eq!(removed, 2, "only uncheckpointed wrap + reenc temps removed");
        assert!(!dir.join("biblio-wrap-aaa.bbx").exists());
        assert!(
            dir.join("biblio-wrap-keep.bbx").exists(),
            "checkpointed .bbx must survive startup sweep"
        );
        assert!(!dir.join("biblio-reenc-ddd.raw").exists());
        assert!(dir.join("someone-elses.bbx").exists());
        assert!(dir.join("someone-elses.raw").exists());
        assert!(dir.join("biblio-wrap-ccc.tmp").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn sweep_queries_db_and_preserves_checkpoint_file() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        sqlx::query("INSERT INTO files(id, path, display_name) VALUES (1, 'a.zip', 'A')")
            .execute(&lib.pool)
            .await
            .unwrap();
        sqlx::query(
            "INSERT INTO remote_upload_checkpoints(
                 file_id, source_size, source_mtime, is_split, slice_size, part_size,
                 current_part_index, current_object_name, current_temp_file,
                 current_ciphertext_size, current_block_list_json
             ) VALUES (1, 10, 10, 0, 4194304, 3221225472, 0, 'obj', 'biblio-wrap-saved.bbx', 45, '[\"h\"]')",
        )
        .execute(&lib.pool)
        .await
        .unwrap();

        fs::write(lib.transfer_dir.join("biblio-wrap-saved.bbx"), b"keep").unwrap();
        fs::write(lib.transfer_dir.join("biblio-wrap-orphan.bbx"), b"drop").unwrap();

        sweep_stale_upload_temps(&lib.transfer_dir, &lib.pool).await;
        assert!(lib.transfer_dir.join("biblio-wrap-saved.bbx").exists());
        assert!(!lib.transfer_dir.join("biblio-wrap-orphan.bbx").exists());
    }

    #[tokio::test]
    async fn upload_queue_dedups_and_cancels_queued_job_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        let lib = Library::open(dir.path().to_owned(), move |name, payload| {
            if name == "remote-upload-progress" {
                let _ = ev_tx.send(payload);
            }
        })
        .await
        .unwrap();
        sqlx::query("INSERT INTO files(id, path, display_name) VALUES (10, 'x.zip', 'Book X')")
            .execute(&lib.pool)
            .await
            .unwrap();

        // Build an UploadQueue without a consumer loop so job stays Queued.
        let (tx, _rx) = unbounded_channel();
        let queue = UploadQueue {
            jobs: tx,
            flights: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
        };
        queue.enqueue(10).unwrap();
        queue.enqueue(10).unwrap();
        assert_eq!(queue.flights.lock().unwrap().len(), 1);

        assert!(queue.cancel(&lib, 10).await);
        assert!(!queue.cancel(&lib, 10).await);
        let ev = ev_rx.recv().await.unwrap();
        assert_eq!(ev["file_id"], 10);
        assert_eq!(ev["file_name"], "Book X");
        assert_eq!(ev["status"], "cancelled");
    }

    #[tokio::test]
    async fn upload_queue_preserves_replacement_job_after_cancelling_queued_job() {
        let dir = tempfile::tempdir().unwrap();
        let (ev_tx, mut ev_rx) = unbounded_channel();
        let lib = Library::open(dir.path().to_owned(), move |name, payload| {
            if name == "remote-upload-progress" {
                let _ = ev_tx.send(payload);
            }
        })
        .await
        .unwrap();
        sqlx::query("INSERT INTO files(id, path, display_name) VALUES (10, 'x.zip', 'Book X')")
            .execute(&lib.pool)
            .await
            .unwrap();

        let (tx, rx) = unbounded_channel();
        let queue = UploadQueue {
            jobs: tx,
            flights: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
        };

        // Enqueue, cancel while queued, and immediately re-enqueue a replacement before worker pops #1.
        queue.enqueue(10).unwrap();
        assert!(queue.cancel(&lib, 10).await);
        let cancelled = ev_rx.recv().await.unwrap();
        assert_eq!(cancelled["status"], "cancelled");

        queue.enqueue(10).unwrap();
        assert_eq!(queue.flights.lock().unwrap().len(), 1);

        // Start consumer: it skips cancelled job #1 WITHOUT removing replacement #2's flight, then runs #2.
        tokio::spawn(run((*lib).clone(), rx));
        let ev = ev_rx.recv().await.unwrap();
        assert_eq!(ev["file_id"], 10);
        assert_eq!(ev["status"], "error");
        assert_eq!(ev["error"], "REMOTE_STORAGE_NOT_CONFIGURED");
    }
}
