use crate::{
    ProcessingCancel, commands::processing::PreparedCoverCache, database,
    providers::baidu_netdisk::CancelSender, services::*,
};
use serde::Serialize;
use std::{ops::Deref, path::PathBuf, sync::Arc};
use tokio::sync::{Mutex as AsyncMutex, mpsc::UnboundedSender};

type EventSink = dyn Fn(&'static str, serde_json::Value) + Send + Sync;

pub(crate) struct PendingOAuth {
    pub id: u64,
    pub cancel: CancelSender,
    pub released: tokio::sync::oneshot::Receiver<bool>,
}

pub struct ServiceState {
    pub(crate) config_dir: PathBuf,
    pub(crate) transfer_dir: PathBuf,
    _profile_lock: std::fs::File,
    pub(crate) pool: sqlx::SqlitePool,
    pub(crate) cache_access: tokio::sync::RwLock<()>,
    pub(crate) covers: PreparedCoverCache,
    pub(crate) cancel: Arc<ProcessingCancel>,
    pub(crate) oauth_cancel: AsyncMutex<Option<PendingOAuth>>,
    pub(crate) oauth_seq: std::sync::atomic::AtomicU64,
    pub(crate) token_refresh_lock: AsyncMutex<()>,
    pub(crate) auth_config_lock: AsyncMutex<()>,
    pub(crate) auth_generation: std::sync::atomic::AtomicU64,
    events: Box<EventSink>,
}

pub type Services = Arc<ServiceState>;

impl ServiceState {
    pub(crate) fn emit(
        &self,
        name: &'static str,
        payload: impl Serialize,
    ) -> serde_json::Result<()> {
        (self.events)(name, serde_json::to_value(payload)?);
        Ok(())
    }
}

pub(crate) struct Queues {
    pub(crate) workers: tokio_util::task::TaskTracker,
    pub upload: upload_worker::UploadQueue,
    pub download: download_worker::DownloadQueue,
    pub delete: UnboundedSender<delete_worker::DeleteJob>,
    pub reencrypt: UnboundedSender<reencrypt_worker::ReencryptJob>,
    pub import: UnboundedSender<import_worker::ImportJob>,
}

// Stop accepting work on last drop. Workers finish the current job before
// exiting, including draining already downloaded re-encryption temps.
impl Drop for Queues {
    fn drop(&mut self) {
        self.workers.close();
    }
}

/// Both desktop shells call these services. Workers retain only ServiceState so
/// dropping the last Library closes their queues.
#[derive(Clone)]
pub struct Library {
    services: Services,
    pub(crate) queues: Arc<Queues>,
}

impl Deref for Library {
    type Target = Services;
    fn deref(&self) -> &Services {
        &self.services
    }
}

impl Library {
    pub async fn open(
        config_dir: PathBuf,
        events: impl Fn(&'static str, serde_json::Value) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        let transfer_dir = config_dir.join("transfer-work");
        std::fs::create_dir_all(&transfer_dir).map_err(|e| e.to_string())?;
        let profile_lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(transfer_dir.join("library.lock"))
            .map_err(|e| e.to_string())?;
        profile_lock.try_lock().map_err(|e| {
            format!(
                "Cannot acquire the library lock at {}: {e}",
                config_dir.display()
            )
        })?;
        let pool = database::open(&config_dir).await?;
        upload_worker::sweep_stale_upload_temps(&transfer_dir, &pool).await;
        let services = Arc::new(ServiceState {
            pool,
            cache_access: Default::default(),
            config_dir,
            transfer_dir,
            _profile_lock: profile_lock,
            events: Box::new(events),
            covers: PreparedCoverCache::new(),
            cancel: Arc::new(ProcessingCancel::new()),
            oauth_cancel: AsyncMutex::new(None),
            oauth_seq: std::sync::atomic::AtomicU64::new(1),
            token_refresh_lock: AsyncMutex::new(()),
            auth_config_lock: AsyncMutex::new(()),
            auth_generation: std::sync::atomic::AtomicU64::new(0),
        });
        let workers = tokio_util::task::TaskTracker::new();
        let queues = Arc::new(Queues {
            import: import_worker::spawn(services.clone(), &workers),
            upload: upload_worker::spawn(services.clone(), &workers),
            download: download_worker::spawn(services.clone(), &workers),
            delete: delete_worker::spawn(services.clone(), &workers),
            reencrypt: reencrypt_worker::spawn(services.clone(), &workers),
            workers,
        });
        Ok(Self { services, queues })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn last_library_drop_stops_all_workers() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        let workers = lib.queues.workers.clone();
        assert_eq!(workers.len(), 6);
        // On this single-thread runtime no worker can drain until we yield.
        let enqueue = async {
            use crate::commands::{
                processing::enqueue_import,
                remote::{file_delete_via_worker, file_reencrypt_remote},
            };
            let paths = (0..300).map(|i| format!("book-{i}.txt")).collect();
            enqueue_import(lib.clone(), paths, None, None).await.unwrap();
            file_delete_via_worker(lib.clone(), (1..=300).collect())
                .await
                .unwrap();
            file_reencrypt_remote(lib.clone(), (1..=300).collect())
                .await
                .unwrap();
        };
        tokio::select! {
            biased;
            () = enqueue => {}
            () = std::future::ready(()) => panic!("batch enqueue waited for a worker"),
        }
        let other = lib.clone();
        drop(lib);
        assert!(!workers.is_closed());
        drop(other);
        tokio::time::timeout(std::time::Duration::from_secs(5), workers.wait())
            .await
            .unwrap();
        Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
    }
}
