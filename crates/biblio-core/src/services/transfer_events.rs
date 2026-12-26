use super::upload_worker::Phase;
use crate::Services;
use serde::Serialize;

pub(super) enum Transfer {
    Upload,
    Download,
    Delete,
    Reencrypt,
}

impl Transfer {
    pub(super) fn for_file(
        self,
        app: &Services,
        file_id: i64,
        file_name: String,
    ) -> TransferEvents {
        TransferEvents {
            app: app.clone(),
            kind: self,
            file_id,
            file_name,
        }
    }
}

pub(super) struct TransferEvents {
    app: Services,
    kind: Transfer,
    file_id: i64,
    pub(super) file_name: String,
}

#[derive(Default, Serialize)]
struct Progress<'a> {
    file_id: i64,
    file_name: &'a str,
    status: &'a str,
    // Downloads omit an absent error. The other three events send JSON null.
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<Option<&'a str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    local_cache_path: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    uploaded_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    downloaded_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    total_bytes: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    phase: Option<&'a str>,
}

impl TransferEvents {
    fn emit(&self, mut progress: Progress<'_>) {
        let name = match self.kind {
            Transfer::Upload => "remote-upload-progress",
            Transfer::Download => "remote-download-progress",
            Transfer::Delete => "remote-delete-progress",
            Transfer::Reencrypt => "remote-reencrypt-progress",
        };
        if !matches!(self.kind, Transfer::Download) {
            progress.error.get_or_insert(None);
        }
        let _ = self.app.emit(
            name,
            Progress {
                file_id: self.file_id,
                file_name: &self.file_name,
                ..progress
            },
        );
    }

    pub(super) fn status(&self, status: &str) {
        self.emit(Progress {
            status,
            ..Default::default()
        });
    }

    pub(super) fn error(&self, error: &str) {
        self.emit(Progress {
            status: "error",
            error: Some(Some(error)),
            ..Default::default()
        });
    }

    pub(super) fn downloaded(&self, path: &str) {
        self.emit(Progress {
            status: "success",
            local_cache_path: Some(path),
            ..Default::default()
        });
    }

    pub(super) fn download_progress(&self, done: i64, total: i64) {
        self.emit(Progress {
            status: "downloading",
            downloaded_bytes: Some(done),
            total_bytes: Some(total),
            phase: Some("downloading"),
            ..Default::default()
        });
    }

    pub(super) fn upload_progress(&self, phase: Phase, done: i64, total: i64) {
        self.emit(Progress {
            status: "uploading",
            uploaded_bytes: Some(done),
            total_bytes: Some(total),
            phase: Some(match phase {
                Phase::Encrypting => "encrypting",
                Phase::Hashing => "hashing",
                Phase::Uploading => "uploading",
            }),
            ..Default::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn worker_event_names_and_payloads_match_the_ui_contract() {
        let profile = tempfile::tempdir().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let app = crate::Library::open(profile.path().to_owned(), move |name, payload| {
            tx.send((name, payload)).unwrap();
        })
        .await
        .unwrap();
        let events = |kind: Transfer| kind.for_file(&app, 7, "Book".into());
        let expect = |name, payload| assert_eq!(rx.try_recv().unwrap(), (name, payload));

        let upload = events(Transfer::Upload);
        upload.status("uploading");
        expect(
            "remote-upload-progress",
            json!({"file_id":7, "file_name":"Book", "status":"uploading", "error":null}),
        );
        for (phase, wire) in [
            (Phase::Encrypting, "encrypting"),
            (Phase::Hashing, "hashing"),
            (Phase::Uploading, "uploading"),
        ] {
            upload.upload_progress(phase, 3, 9);
            expect(
                "remote-upload-progress",
                json!({"file_id":7, "file_name":"Book", "status":"uploading", "error":null,
                       "uploaded_bytes":3, "total_bytes":9, "phase":wire}),
            );
        }
        let download = events(Transfer::Download);
        download.download_progress(3, 9);
        expect(
            "remote-download-progress",
            json!({"file_id":7, "file_name":"Book", "status":"downloading",
                   "downloaded_bytes":3, "total_bytes":9, "phase":"downloading"}),
        );
        download.downloaded("/cache/7");
        expect(
            "remote-download-progress",
            json!({"file_id":7, "file_name":"Book", "status":"success", "local_cache_path":"/cache/7"}),
        );
        download.error("offline");
        expect(
            "remote-download-progress",
            json!({"file_id":7, "file_name":"Book", "status":"error", "error":"offline"}),
        );
        events(Transfer::Delete).status("deleting");
        expect(
            "remote-delete-progress",
            json!({"file_id":7, "file_name":"Book", "status":"deleting", "error":null}),
        );
        events(Transfer::Reencrypt).status("skipped");
        expect(
            "remote-reencrypt-progress",
            json!({"file_id":7, "file_name":"Book", "status":"skipped", "error":null}),
        );
    }
}
