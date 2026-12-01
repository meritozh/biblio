//! Background worker that drains the file-delete queue one file at a time.
//! Reports per-file progress from the same removal used for single deletes.

use crate::{Services, commands::file::removal};
use serde::Serialize;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};

#[derive(Debug, Clone)]
pub struct DeleteJob {
    pub file_id: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct RemoteDeleteProgressEvent {
    pub file_id: i64,
    pub file_name: String,
    pub status: String,
    pub error: Option<String>,
}

pub fn spawn(app: Services) -> UnboundedSender<DeleteJob> {
    let (tx, rx) = unbounded_channel::<DeleteJob>();
    tokio::spawn(run(app, rx));
    tx
}

async fn run(app: Services, mut rx: UnboundedReceiver<DeleteJob>) {
    while let Some(job) = rx.recv().await {
        process_one(&app, job).await;
    }
}

async fn process_one(app: &Services, job: DeleteJob) {
    let DeleteJob { file_id } = job;
    let display_name: Option<String> =
        match sqlx::query_scalar("SELECT display_name FROM files WHERE id = ?")
            .bind(file_id)
            .fetch_optional(&app.pool)
            .await
        {
            Ok(name) => name,
            Err(e) => {
                emit(app, file_id, "", "error", Some(format!("record: {e}")));
                return;
            }
        };

    if let Some(name) = &display_name {
        emit(app, file_id, name, "deleting", None);
    }
    let name = display_name.as_deref().unwrap_or_default();
    match removal::remove(app, file_id).await {
        Ok(_) => emit(app, file_id, name, "success", None),
        Err(error) => emit(app, file_id, name, "error", Some(error)),
    }
}

fn emit(app: &Services, file_id: i64, file_name: &str, status: &str, error: Option<String>) {
    let _ = app.emit(
        "remote-delete-progress",
        &RemoteDeleteProgressEvent {
            file_id,
            file_name: file_name.to_string(),
            status: status.to_string(),
            error,
        },
    );
}
