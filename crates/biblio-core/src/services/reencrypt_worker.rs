//! Two-stage pipeline that re-encrypts files already sitting on Baidu in
//! raw, hash-matchable form (rows with `remote_container IS NULL`, uploaded
//! before the container feature existed).
//!
//! Per file: download the raw object → wrap it in the encrypted container →
//! upload the opaque copy → point the catalog at the encrypted copy →
//! delete the old raw object. Baidu can't transform bytes server-side, so this is a full
//! round-trip.
//!
//! Pipeline: a bounded `mpsc(PIPELINE_DEPTH)` decouples the download leg
//! from the encrypt+upload leg so the two run concurrently — on an
//! asymmetric home link the downloads hide under the uploads. The bound
//! also caps how many raw plaintext temps sit on disk at once: the
//! downloader's `.send().await` blocks once the buffer is full
//! (backpressure).
//!
//! The raw object stays available until the encrypted copy is uploaded and
//! recorded. If removing the raw object then fails, the worker reports a
//! warning and the catalog continues to point at the encrypted copy.

use crate::Services;
use std::path::PathBuf;

use serde::Serialize;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::commands::remote::{delete_on_remote, ensure_access_token, load_config};
use crate::providers::baidu_netdisk::{download_to, get_download_dlink};
use crate::services::container;
use crate::services::upload_worker::{WrapUploadOutcome, persist_remote_parts, wrap_and_upload};

/// Max raw plaintext temps buffered between the download and upload legs.
const PIPELINE_DEPTH: usize = 5;

#[derive(Debug, Clone)]
pub struct ReencryptJob {
    pub file_id: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteReencryptProgressEvent {
    pub file_id: i64,
    pub file_name: String,
    pub status: String,
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Item handed from the download leg to the encrypt+upload leg. Owning the
/// `raw_temp` path transfers cleanup responsibility to the consumer.
struct Downloaded {
    file_id: i64,
    display_name: String,
    raw_temp: PathBuf,
    /// Absolute Baidu path of the raw object to delete after re-upload.
    old_remote_path: String,
    app_root: String,
}

/// Spawn both pipeline legs joined by a bounded channel and return the entry
/// sender (unbounded, so enqueueing a large backfill never blocks a command).
pub fn spawn(app: Services) -> UnboundedSender<ReencryptJob> {
    let (entry_tx, entry_rx) = unbounded_channel::<ReencryptJob>();
    let (mid_tx, mid_rx) = tokio::sync::mpsc::channel::<Downloaded>(PIPELINE_DEPTH);
    tokio::spawn(download_leg(app.clone(), entry_rx, mid_tx));
    tokio::spawn(upload_leg(app, mid_rx));
    entry_tx
}

async fn download_leg(
    app: Services,
    mut entry_rx: UnboundedReceiver<ReencryptJob>,
    mid_tx: tokio::sync::mpsc::Sender<Downloaded>,
) {
    while let Some(job) = entry_rx.recv().await {
        match download_one(&app, job.file_id).await {
            // `.send().await` blocks here while PIPELINE_DEPTH items are
            // already buffered — this is the disk/throughput backpressure.
            Ok(Some(item)) => {
                if mid_tx.send(item).await.is_err() {
                    break; // upload leg gone; nothing left to do
                }
            }
            // Ineligible (already encrypted / no longer remote). Emit a
            // terminal `skipped` event so the frontend progress counter —
            // which tallies terminal events against the queued total — can
            // still reach completion instead of spinning forever.
            Ok(None) => emit(&app, job.file_id, "", "skipped", None, None),
            Err((name, err)) => emit(&app, job.file_id, &name, "error", Some(err), None),
        }
    }
}

/// Download leg: validate eligibility and pull the raw bytes to a temp.
/// Returns `Ok(None)` for rows that aren't legacy-remote (keeps a bulk
/// "encrypt all" enqueue idempotent). Errors carry the display name so the
/// caller can emit a useful event.
async fn download_one(
    app: &Services,
    file_id: i64,
) -> Result<Option<Downloaded>, (String, String)> {
    let pool = app.pool.clone();

    let row: Option<(String, String, Option<String>, String, Option<String>)> = sqlx::query_as(
        "SELECT path, display_name, remote_fs_id, COALESCE(storage_kind, 'local'), \
                remote_container \
         FROM files WHERE id = ?",
    )
    .bind(file_id)
    .fetch_optional(&pool)
    .await
    .map_err(|e| (String::new(), e.to_string()))?;

    let Some((path, display_name, remote_fs_id, storage_kind, remote_container)) = row else {
        return Err((String::new(), "File not found".into()));
    };

    // Only legacy remote rows are eligible; everything else is skipped.
    if storage_kind != "remote" || remote_container.is_some() {
        return Ok(None);
    }
    let Some(fs_id) = remote_fs_id.filter(|s| !s.is_empty()) else {
        return Err((display_name, "Row missing remote_fs_id".into()));
    };

    let cfg = load_config(&pool).await;
    // Build the raw object's absolute Baidu path through the same resolver
    // the delete worker uses, so delete-old targets exactly the right path
    // (handles leading slashes and absolute-passthrough rows). A hand-built
    // `{app_root}/{path}` would mis-target a row stored with an absolute
    // path, making that file impossible to re-encrypt. storage_path is
    // unused for the remote branch.
    let old_remote_path = crate::path_resolve::to_absolute("remote", &path, "", &cfg.app_root)
        .to_string_lossy()
        .to_string();

    emit(app, file_id, &display_name, "downloading", None, None);

    let access_token = ensure_access_token(&pool)
        .await
        .map_err(|e| (display_name.clone(), e))?;
    let dlink = get_download_dlink(&access_token, &fs_id)
        .await
        .map_err(|e| (display_name.clone(), e.0))?;

    let raw_temp =
        app.transfer_dir.join(format!("biblio-reenc-{}.raw", container::random_token()));
    download_to(&access_token, &dlink, &raw_temp)
        .await
        .map_err(|e| (display_name.clone(), e.0))?;

    Ok(Some(Downloaded {
        file_id,
        display_name,
        raw_temp,
        old_remote_path,
        app_root: cfg.app_root,
    }))
}

async fn upload_leg(app: Services, mut mid_rx: tokio::sync::mpsc::Receiver<Downloaded>) {
    while let Some(item) = mid_rx.recv().await {
        reencrypt_one(&app, item).await;
    }
}

/// Encrypt+upload leg: wrap the raw temp, upload it, update the catalog, then
/// delete the old raw object. Owns and always cleans up `raw_temp`.
async fn reencrypt_one(app: &Services, item: Downloaded) {
    let Downloaded {
        file_id,
        display_name,
        raw_temp,
        old_remote_path,
        app_root,
    } = item;

    let pool = app.pool.clone();

    emit(app, file_id, &display_name, "uploading", None, None);

    // 1. Upload the encrypted replacement FIRST. If this fails the raw copy
    //    on Baidu is untouched and the row stays legacy (re-runnable).
    // Re-encryption is a background backfill — no per-slice progress UI, so a
    // no-op progress sink.
    let outcome =
        match wrap_and_upload(&app.transfer_dir, &pool, &app_root, &raw_temp, file_id, |_, _, _| {}).await {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_file(&raw_temp);
                emit(app, file_id, &display_name, "error", Some(e), None);
                return;
            }
        };
    let _ = std::fs::remove_file(&raw_temp);

    // 2. Flip the row onto the NEW encrypted object(s) BEFORE deleting the old
    //    raw one. If this UPDATE fails, the row still points at the intact raw
    //    object (downloadable, remote_container still NULL → re-runnable) and
    //    the new encrypted copy is a harmless orphan — never a row pointing at
    //    a deleted object. This ordering keeps a live reference at every step.
    //    original_path / display_name are untouched, so the real filename is
    //    still recovered on download. A legacy raw file larger than the part
    //    threshold re-encrypts into a 'bbx1-split' set, same as a fresh upload.
    let commit = match &outcome {
        WrapUploadOutcome::Single {
            relative_path,
            upload,
        } => sqlx::query(
            "UPDATE files SET \
             path = ?, remote_fs_id = ?, remote_md5 = ?, remote_size = ?, remote_container = 'bbx1' \
             WHERE id = ?",
        )
        .bind(relative_path)
        .bind(&upload.fs_id)
        .bind(&upload.md5)
        .bind(upload.size)
        .bind(file_id)
        .execute(&pool)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string()),
        WrapUploadOutcome::Split {
            placeholder_path,
            total_plaintext,
            parts,
        } => match sqlx::query(
            "UPDATE files SET \
             path = ?, remote_fs_id = NULL, remote_md5 = NULL, remote_size = ?, \
             remote_container = 'bbx1-split' \
             WHERE id = ?",
        )
        .bind(placeholder_path)
        .bind(total_plaintext)
        .bind(file_id)
        .execute(&pool)
        .await
        {
            Ok(_) => persist_remote_parts(&pool, file_id, parts).await,
            Err(e) => Err(e.to_string()),
        },
    };
    if let Err(e) = commit {
        emit(
            app,
            file_id,
            &display_name,
            "error",
            Some(format!("DB update failed (raw original kept; will retry): {e}")),
            None,
        );
        return;
    }

    // 3. Delete the old raw object. The row already points at the encrypted
    //    copy, so report a cleanup failure without changing the row.
    if let Err(e) = delete_on_remote(&pool, &old_remote_path).await {
        eprintln!(
            "Re-encrypt: row {file_id} flipped to encrypted, but deleting the raw \
             original at {old_remote_path} failed (orphan left on remote): {e}"
        );
        emit(
            app,
            file_id,
            &display_name,
            "warning",
            None,
            Some(format!(
                "Encrypted copy uploaded; the old unencrypted copy is still on Baidu Netdisk: {e}"
            )),
        );
        return;
    }

    emit(app, file_id, &display_name, "success", None, None);
}

fn emit(
    app: &Services,
    file_id: i64,
    file_name: &str,
    status: &str,
    error: Option<String>,
    warning: Option<String>,
) {
    let _ = app.emit(
        "remote-reencrypt-progress",
        &RemoteReencryptProgressEvent {
            file_id,
            file_name: file_name.to_string(),
            status: status.to_string(),
            error,
            warning,
        },
    );
}
