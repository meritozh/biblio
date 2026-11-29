mod remote_fixture;

use crate::{commands::remote::disposal::RemoteDisposal, library::ServiceState};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

pub type Checkpoint = Arc<dyn Fn(&str, &Path) + Send + Sync>;

#[derive(Clone)]
pub struct NativeImportAcceptance {
    checkpoint: Checkpoint,
    pub(crate) remote: Arc<dyn RemoteDisposal>,
}

impl NativeImportAcceptance {
    pub fn new(checkpoint: Checkpoint, remote_dir: PathBuf) -> Result<Self, String> {
        let remote = remote_fixture::Provider::open(remote_dir, checkpoint.clone())?;
        Ok(Self {
            checkpoint,
            remote: Arc::new(remote),
        })
    }
}

pub(crate) async fn wait(app: &ServiceState, stage: &'static str, path: &Path) {
    if let Some(acceptance) = &app.import_acceptance {
        let checkpoint = acceptance.checkpoint.clone();
        let path = path.to_owned();
        tokio::task::spawn_blocking(move || checkpoint(stage, &path))
            .await
            .expect("native import acceptance checkpoint");
    }
}
