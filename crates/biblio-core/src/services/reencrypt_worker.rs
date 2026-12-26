//! Two-stage pipeline that re-encrypts files already sitting on Baidu in
//! raw, hash-matchable form (rows with `remote_container IS NULL`, uploaded
//! before the container feature existed).

use crate::Services;
use std::path::PathBuf;

use serde::Serialize;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

use crate::commands::remote::{delete_on_remote, ensure_access_token_for_service, load_config};
use crate::providers::baidu_netdisk::{CancelToken, download_file_to};
use crate::services::container;
use crate::services::upload_worker::{WrapUploadOutcome, persist_remote_parts, wrap_and_upload};

/// Max raw plaintext temps buffered between the download and upload legs.
const PIPELINE_DEPTH: usize = 5;

#[derive(Debug, Clone)]
pub struct ReencryptJob {
    pub file_id: i64,
}

#[derive(PartialEq, Debug, Clone, Serialize)]
pub struct RemoteReencryptProgressEvent {
    pub file_id: i64,
    pub file_name: String,
    pub status: String,
    pub error: Option<String>,
}

struct Downloaded {
    file_id: i64,
    display_name: String,
    raw_temp: PathBuf,
    old_remote_path: String,
    app_root: String,
}

pub fn spawn(app: Services, workers: &tokio_util::task::TaskTracker) -> UnboundedSender<ReencryptJob> {
    let (entry_tx, entry_rx) = unbounded_channel::<ReencryptJob>();
    let (mid_tx, mid_rx) = tokio::sync::mpsc::channel::<Downloaded>(PIPELINE_DEPTH);
    workers.spawn(download_leg(app.clone(), entry_rx, mid_tx));
    workers.spawn(upload_leg(app, mid_rx));
    entry_tx
}

async fn download_leg(
    app: Services,
    mut entry_rx: UnboundedReceiver<ReencryptJob>,
    mid_tx: tokio::sync::mpsc::Sender<Downloaded>,
) {
    while let Some(job) = entry_rx.recv().await {
        if entry_rx.is_closed() {
            break;
        }
        match download_one(&app, job.file_id).await {
            Ok(Some(item)) => {
                if mid_tx.send(item).await.is_err() {
                    break;
                }
            }
            Ok(None) => emit(&app, job.file_id, "", "skipped", None),
            Err((name, err)) => emit(&app, job.file_id, &name, "error", Some(err)),
        }
    }
}

async fn download_one(
    app: &Services,
    file_id: i64,
) -> Result<Option<Downloaded>, (String, String)> {
    let pool = app.pool.clone();

    let row: Option<(String, String, Option<String>, String, Option<String>, Option<i64>)> =
        sqlx::query_as(
            "SELECT path, display_name, remote_fs_id, COALESCE(storage_kind, 'local'), \
                    remote_container, remote_size \
             FROM files WHERE id = ?",
        )
        .bind(file_id)
        .fetch_optional(&pool)
        .await
        .map_err(|e| (String::new(), e.to_string()))?;

    let Some((path, display_name, remote_fs_id, storage_kind, remote_container, remote_size)) =
        row
    else {
        return Err((String::new(), "File not found".into()));
    };

    if storage_kind != "remote" || remote_container.is_some() {
        return Ok(None);
    }
    let Some(fs_id) = remote_fs_id.filter(|s| !s.is_empty()) else {
        return Err((display_name, "Row missing remote_fs_id".into()));
    };

    let cfg = load_config(&pool).await;
    let old_remote_path = crate::path_resolve::to_absolute("remote", &path, "", &cfg.app_root)
        .to_string_lossy()
        .to_string();

    emit(app, file_id, &display_name, "downloading", None);

    let access_token = ensure_access_token_for_service(app)
        .await
        .map_err(|e| (display_name.clone(), e))?;

    let raw_temp = app
        .transfer_dir
        .join(format!("biblio-reenc-{}.raw", container::random_token()));
    let expected = remote_size.and_then(|s| u64::try_from(s).ok());
    download_file_to(
        &access_token,
        &fs_id,
        &raw_temp,
        expected,
        CancelToken::never(),
        |_, _| {},
    )
    .await
    .map_err(|e| (display_name.clone(), e.to_command_error()))?;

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

async fn reencrypt_one(app: &Services, item: Downloaded) {
    let Downloaded {
        file_id,
        display_name,
        raw_temp,
        old_remote_path,
        app_root,
    } = item;

    let pool = app.pool.clone();

    emit(app, file_id, &display_name, "uploading", None);

    let outcome = match wrap_and_upload(app, &app_root, &raw_temp, file_id, |_, _, _| {}).await {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_file(&raw_temp);
            emit(app, file_id, &display_name, "error", Some(e));
            return;
        }
    };
    let _ = std::fs::remove_file(&raw_temp);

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
            Some(format!(
                "DB update failed (raw original kept; will retry): {e}"
            )),
        );
        return;
    }

    if let Err(e) = delete_on_remote(&pool, &old_remote_path).await {
        eprintln!(
            "Re-encrypt: row {file_id} flipped to encrypted, but deleting the raw \
             original at {old_remote_path} failed (orphan left on remote): {e}"
        );
    }

    emit(app, file_id, &display_name, "success", None);
}

fn emit(app: &Services, file_id: i64, file_name: &str, status: &str, error: Option<String>) {
    let _ = app.emit(
        "remote-reencrypt-progress",
        &RemoteReencryptProgressEvent {
            file_id,
            file_name: file_name.to_string(),
            status: status.to_string(),
            error,
        },
    );
}
