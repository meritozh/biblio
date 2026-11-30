use crate::{ProcessingCancel, commands::processing::PreparedCoverCache, database, services::*};
use crate::commands::file::manual_import::{self, BookLocks, RecoveryScope, Writer};
use serde::Serialize;
use std::{ops::Deref, path::PathBuf, sync::Arc};
use tokio::sync::mpsc::UnboundedSender;

type EventSink = dyn Fn(&'static str, serde_json::Value) + Send + Sync;

#[cfg(test)]
type TestPlatformDisposal = dyn Fn(&std::path::Path) -> Result<(), String> + Send + Sync;

pub struct ServiceState {
    pub(crate) imports: crate::imports::batches::BatchSession,
    pub(crate) config_dir: PathBuf,
    pub(crate) transfer_dir: PathBuf,
    _profile_lock: std::fs::File,
    pub(crate) pool: sqlx::SqlitePool,
    pub(crate) positions: tokio::sync::Mutex<()>,
    pub(crate) import_writer: Writer,
    pub(crate) book_locks: BookLocks,
    #[cfg(feature = "native-import-acceptance")]
    pub(crate) import_acceptance: Option<crate::imports::acceptance::NativeImportAcceptance>,
    #[cfg(test)]
    pub(crate) test_platform_disposal: std::sync::Mutex<Option<Arc<TestPlatformDisposal>>>,
    #[cfg(test)]
    pub(crate) test_batch_write: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedSender<crate::imports::batches::TestBatchWrite>>>,
    #[cfg(test)]
    pub(crate) test_remote_disposal: std::sync::Mutex<Option<Arc<dyn crate::commands::remote::disposal::RemoteDisposal>>>,
    #[cfg(test)]
    pub(crate) test_transfer_scan: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    pub(crate) cache_access: tokio::sync::RwLock<()>,
    pub(crate) covers: PreparedCoverCache,
    pub(crate) cancel: Arc<ProcessingCancel>,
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
    pub upload: UnboundedSender<upload_worker::UploadJob>,
    pub download: download_worker::DownloadQueue,
    pub delete: UnboundedSender<delete_worker::DeleteJob>,
    pub reencrypt: UnboundedSender<reencrypt_worker::ReencryptJob>,
    pub import: UnboundedSender<import_worker::ImportJob>,
    pub batch_import: UnboundedSender<crate::imports::batches::AnalysisJob>,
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
    pub fn imports(&self) -> crate::imports::batches::ImportBatches {
        crate::imports::batches::ImportBatches::new(self.clone())
    }

    pub async fn open(
        config_dir: PathBuf,
        events: impl Fn(&'static str, serde_json::Value) + Send + Sync + 'static,
    ) -> Result<Self, String> {
        Self::open_library(
            config_dir,
            events,
            #[cfg(feature = "native-import-acceptance")]
            None,
        )
        .await
    }

    #[cfg(feature = "native-import-acceptance")]
    #[doc(hidden)]
    pub async fn open_with_import_acceptance(
        config_dir: PathBuf,
        events: impl Fn(&'static str, serde_json::Value) + Send + Sync + 'static,
        acceptance: Option<crate::imports::acceptance::NativeImportAcceptance>,
    ) -> Result<Self, String> {
        Self::open_library(config_dir, events, acceptance).await
    }

    async fn open_library(
        config_dir: PathBuf,
        events: impl Fn(&'static str, serde_json::Value) + Send + Sync + 'static,
        #[cfg(feature = "native-import-acceptance")]
        import_acceptance: Option<crate::imports::acceptance::NativeImportAcceptance>,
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
        let config_dir = config_dir.canonicalize().map_err(|e| e.to_string())?;
        let pool = database::open(&config_dir).await?;
        upload_worker::sweep_stale_upload_temps(&transfer_dir);
        let services = Arc::new(ServiceState {
            pool,
            imports: Default::default(),
            cache_access: Default::default(),
            positions: Default::default(),
            import_writer: Writer::default(),
            book_locks: BookLocks::default(),
            #[cfg(feature = "native-import-acceptance")]
            import_acceptance,
            #[cfg(test)]
            test_platform_disposal: Default::default(),
            #[cfg(test)]
            test_batch_write: Default::default(),
            #[cfg(test)]
            test_remote_disposal: Default::default(),
            #[cfg(test)]
            test_transfer_scan: Default::default(),
            config_dir,
            transfer_dir,
            _profile_lock: profile_lock,
            events: Box::new(events),
            covers: PreparedCoverCache::new(),
            cancel: Arc::new(ProcessingCancel::new()),
        });
        manual_import::locations::recover_renames(&services).await?;
        manual_import::recover_started(&services, RecoveryScope::Pending).await?;
        manual_import::normalize_after_open(&services).await?;
        let queues = Arc::new(Queues {
            import: import_worker::spawn(services.clone()),
            batch_import: import_worker::spawn_batches(services.clone()),
            upload: upload_worker::spawn(services.clone()),
            download: download_worker::spawn(services.clone()),
            delete: delete_worker::spawn(services.clone()),
            reencrypt: reencrypt_worker::spawn(services.clone()),
        });
        Ok(Self { services, queues })
    }
}
