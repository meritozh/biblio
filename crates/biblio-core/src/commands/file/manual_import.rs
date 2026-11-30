mod artifact;
pub(crate) mod authority;
mod cleanup;
mod duplicates;
pub(crate) use duplicates::{DuplicateReview, dispose as dispose_duplicate};
pub(crate) mod disk;
pub(crate) mod locations;
mod replacement;
pub(crate) use replacement::{BookLocks, replacement_version};
pub use replacement::ConfirmedReplacement;
use replacement::BookVersion;
mod recovery;
mod write;

pub use recovery::{dismiss_recovery, finish_confirmation, recover, recovery_results};
pub(crate) use recovery::{normalize_after_open, recover_started};
pub use write::commit;
pub(crate) use write::commit_reviewed;
pub(super) use write::commit_replacement;

#[cfg(test)]
mod tests;

use std::{
    collections::BTreeMap,
    fs::File,
    io,
    path::{Path, PathBuf},
};

use cap_primitives::fs as cap;
use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use crate::{
    Library,
    imports::{
        ImportRules,
        review::{CatalogConflict, ReviewDraft},
        target as entry,
    },
    library::ServiceState,
};

use super::{
    MetadataInput,
    folder_import::{self, ImportMode, SourceCandidate},
    sanitize_folder_name,
};
use disk::Object;
pub use disk::VolumeIdentity;

#[derive(Debug, Clone)]
pub struct ImportTarget {
    pub category_id: i64,
    pub category_name: String,
    pub storage_root: PathBuf,
    pub directory: PathBuf,
    pub volume: VolumeIdentity,
    pub mode: ImportMode,
    pub rules: std::sync::Arc<ImportRules>,
    storage: Object,
    directory_object: Option<Object>,
    claimed_directory: std::sync::Arc<std::sync::OnceLock<Object>>,
    library: Uuid,
}

#[derive(Clone)]
pub(crate) struct ReviewCheck {
    pub draft: std::sync::Arc<ReviewDraft>,
    pub filename_fallback: bool,
    pub conflicts: Vec<CatalogConflict>,
    pub replacement: Option<BookVersion>,
}

pub struct ReviewedItem {
    pub attempt: Uuid,
    pub confirmation: Uuid,
    pub item: Uuid,
    pub source: SourceCandidate,
    pub display_name: String,
    pub progress: Option<String>,
    pub is_favorite: bool,
    pub tag_ids: Vec<i64>,
    pub author_ids: Vec<i64>,
    pub metadata: Vec<MetadataInput>,
    pub cover: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Receipt {
    pub attempt: Uuid,
    pub file_id: i64,
    pub source_retained: Option<String>,
    pub warning: Option<String>,
}

pub enum RecoveryScope {
    Pending,
    Retry(Uuid),
    FinishReplacement(ConfirmedReplacement),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryState {
    RolledBack,
    SourceRestored,
    ReplacementEnded { old_id: i64, reason: String },
    Imported {
        file_id: i64,
        source_retained: Option<String>,
        warning: Option<String>,
    },
    WaitingForVolume(PathBuf),
    NeedsInspection {
        paths: Vec<PathBuf>,
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CatalogPhase {
    BeforeRecord,
    NoRecordExpected,
    Recorded(i64),
    RecordRemoved(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    CheckAgain,
    OpenBook(i64),
    InspectPaths,
    ConfirmOldBookRemoval(ConfirmedReplacement),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryWork {
    Artifact(PathBuf),
    CleanSource(PathBuf),
    InspectIsolatedSource(PathBuf),
    RestoreSource(PathBuf),
    VerifyPreviousBook { old: i64, new: i64 },
    RemotePart(crate::commands::remote::RemotePartReceipt),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoveryItem {
    pub attempt: Uuid,
    pub category_id: i64,
    pub category_name: String,
    pub source: PathBuf,
    pub target_volume: VolumeIdentity,
    pub target_directory: PathBuf,
    pub catalog: CatalogPhase,
    pub remaining: Vec<RecoveryWork>,
    pub actions: Vec<RecoveryAction>,
    pub state: RecoveryState,
}

#[derive(Default)]
pub(crate) struct Writer {
    gate: tokio::sync::Mutex<()>,
    results: std::sync::Mutex<BTreeMap<Uuid, RecoveryItem>>,
    directories: std::sync::Arc<std::sync::Mutex<BTreeMap<PathBuf, usize>>>,
}

impl Writer {
    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.gate.lock().await
    }
}

pub async fn target(app: &Library, category_id: i64) -> Result<ImportTarget, String> {
    let _position = app.positions.lock().await;
    target_locked(app, category_id).await
}

pub(crate) async fn target_locked(app: &Library, category_id: i64) -> Result<ImportTarget, String> {
    let (entry, mode) = entry::capture(app, category_id)
        .await
        .map_err(|e| match e.as_str() {
            "IMPORT_STORAGE_UNCONFIGURED" => "STORAGE_PATH_NOT_CONFIGURED".into(),
            "IMPORT_CATEGORY_UNAVAILABLE" => "CATEGORY_NOT_FOUND".into(),
            _ => e,
        })?;
    let (category_name, folder) =
        category(&mut *app.pool.acquire().await.map_err(error)?, category_id).await?;
    let storage_root = entry.storage().canonicalize().map_err(error)?;
    let root = disk::directory(&storage_root).map_err(error)?;
    if folder_import::FileIdentity::of_open_file(&root).map_err(error)? != entry.storage_identity()
    {
        return Err("STORAGE_ROOT_CHANGED".into());
    }
    let storage = Object::of(&root).map_err(error)?;
    let directory = storage_root.join(disk::leaf(Path::new(&folder)).map_err(error)?);
    locations::check_pending_rename(&app.pool, &directory).await?;
    let directory_object = match cap::open_dir_nofollow(&root, Path::new(&folder)) {
        Ok(dir) => Some(Object::of(&dir).map_err(error)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(error(e)),
    };
    Ok(ImportTarget {
        category_id,
        category_name,
        storage_root,
        directory,
        volume: storage.volume.clone(),
        storage,
        directory_object,
        claimed_directory: Default::default(),
        mode,
        rules: entry.rules().clone(),
        library: entry.library,
    })
}

impl ImportTarget {
    pub(crate) fn library_id(&self) -> Uuid {
        self.library
    }

    pub(crate) fn matches(&self, other: &Self) -> bool {
        self.library == other.library
            && self.category_id == other.category_id
            && self.category_name == other.category_name
            && self.storage_root == other.storage_root
            && self.directory == other.directory
            && self.storage == other.storage
            && self.directory_object == other.directory_object
            && self.mode == other.mode
            && self.rules == other.rules
    }
}

pub(crate) struct DirectoryReservation {
    directories: std::sync::Arc<std::sync::Mutex<BTreeMap<PathBuf, usize>>>,
    directory: PathBuf,
}

impl Drop for DirectoryReservation {
    fn drop(&mut self) {
        let mut directories = self.directories.lock().unwrap();
        let count = directories.get_mut(&self.directory).unwrap();
        *count -= 1;
        if *count == 0 {
            directories.remove(&self.directory);
        }
    }
}

pub(crate) fn reserve_confirmation(app: &Library, target: &ImportTarget) -> DirectoryReservation {
    let directories = app.import_writer.directories.clone();
    *directories.lock().unwrap().entry(target.directory.clone()).or_default() += 1;
    DirectoryReservation { directories, directory: target.directory.clone() }
}

pub(crate) async fn check_source(app: &Library, target: &ImportTarget, source: &SourceCandidate) -> Result<(), String> {
    if target.mode != ImportMode::Move {
        return Ok(());
    }
    if source.link_identity().is_some() {
        return Err("A file link can only be imported in Copy mode".into());
    }
    let mut tx = app.pool.begin().await.map_err(error)?;
    let locals = locations::paths(&mut tx).await?;
    let root = locations::root(&mut tx).await?;
    tx.commit().await.map_err(error)?;
    let source = source.clone();
    blocking(move || {
        let tree = source.directory().is_some();
        let file = if tree {
            source.check_directory().map_err(error)?;
            disk::directory(source.read_path()).map_err(error)?
        } else {
            source.open_file().map_err(error)?
        };
        let object = Object::of(&file).map_err(error)?;
        let path = source.read_path();
        if let Some(reason) = locations::catalog_overlap(&locals, &root, path, &object, tree.then_some(path), None)? {
            return Err(reason);
        }
        Ok(())
    }).await
}

pub(crate) async fn check_available_source(app: &Library, source: &SourceCandidate) -> Result<(), String> {
    let source_tree = source.directory().is_some();
    locations::guard_source_location(&app.pool, source.entry_path(), source_tree).await?;
    let candidate = source.clone();
    let object = blocking(move || {
        let file = if source_tree {
            candidate.check_directory().map_err(error)?;
            disk::directory(candidate.read_path()).map_err(error)?
        } else {
            candidate.open_file().map_err(error)?
        };
        Object::of(&file).map_err(error)
    }).await?;
    let mut db = app.pool.acquire().await.map_err(error)?;
    cleanup::check_pending(&mut db, source, &object).await
}

/// Compatibility callers chose the source explicitly before opening their form.
pub(super) async fn legacy_source(
    target: &ImportTarget,
    source: PathBuf,
) -> Result<SourceCandidate, String> {
    let template = target.rules.schema.pipeline_template.clone();
    let storage = target.storage_root.clone();
    let mode = target.mode;
    blocking(move || folder_import::legacy_commit_source(source, &template, &storage, mode)).await
}

pub(super) async fn finalize_legacy_folder(app: &Library, folder: PathBuf) -> Result<(), String> {
    let _writer = app.import_writer.lock().await;
    let _position = app.positions.lock().await;
    let mut db = app.pool.acquire().await.map_err(error)?;
    let storage = locations::root(&mut db).await?;
    let mode: Option<String> =
        sqlx::query_scalar("SELECT value FROM app_settings WHERE key = 'import_mode'")
            .fetch_optional(&mut *db)
            .await
            .map_err(error)?;
    if mode.as_deref() == Some("copy") || storage.is_empty() {
        return Ok(());
    }
    let path = match folder.canonicalize() {
        Ok(path) => path,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(error(e)),
    };
    if std::fs::symlink_metadata(&folder)
        .map_err(error)?
        .is_symlink()
    {
        return Ok(());
    }
    let root = Path::new(&storage).canonicalize().map_err(error)?;
    if path.starts_with(&root) || root.starts_with(&path) {
        return Err("FOLDER_ROOT_INSIDE_STORAGE".into());
    }
    let origins: Vec<String> = sqlx::query_scalar(
        "SELECT original_path FROM files WHERE manual_import_id IS NOT NULL AND original_path IS NOT NULL",
    ).fetch_all(&mut *db).await.map_err(error)?;
    let selected = std::path::absolute(&folder).map_err(error)?;
    if !origins
        .into_iter()
        .any(|origin| Path::new(&origin).starts_with(&selected))
    {
        return Ok(());
    }
    blocking(move || {
        let directory = disk::directory(&path).map_err(error)?;
        if cap::read_base_dir(&directory)
            .map_err(error)?
            .next()
            .transpose()
            .map_err(error)?
            .is_none()
        {
            match cap::remove_open_dir(directory) {
                Ok(()) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                    ) => {}
                Err(e) => return Err(error(e)),
            }
        }
        Ok(())
    })
    .await
}

async fn category(db: &mut SqliteConnection, id: i64) -> Result<(String, String), String> {
    let (name, folder): (String, Option<String>) =
        sqlx::query_as("SELECT name, folder_name FROM categories WHERE id = ?")
            .bind(id)
            .fetch_optional(db)
            .await
            .map_err(error)?
            .ok_or("CATEGORY_NOT_FOUND")?;
    let folder = folder.unwrap_or_else(|| sanitize_folder_name(&name));
    Ok((name, folder))
}

async fn check_rules(db: &mut SqliteConnection, target: &ImportTarget) -> Result<(), String> {
    let (_, folder) = category(db, target.category_id).await?;
    if target.directory.file_name() != Some(folder.as_ref())
        || entry::load_rules(db, target.category_id).await? != *target.rules
    {
        return Err("IMPORT_RULES_CHANGED".into());
    }
    Ok(())
}

#[derive(serde::Serialize, serde::Deserialize)]
struct DestinationIdentity {
    root: Object,
    directory: Object,
}

#[derive(Clone, sqlx::FromRow)]
struct Attempt {
    attempt: String,
    source_path: String,
    source_read_path: String,
    category_id: i64,
    category_name: String,
    mode: String,
    storage_root: String,
    target_directory: String,
    target_volume_identity: String,
    target_directory_identity: String,
    authorization_id: String,
    work_directory: String,
    work_directory_identity: Option<String>,
    staged_path: String,
    staged_identity: Option<String>,
    final_path: Option<String>,
    final_identity: Option<String>,
    artifact_size: Option<i64>,
    artifact_sha256: Option<String>,
    file_id: Option<i64>,
    phase: String,
    old_file_id: Option<i64>,
    old_edit_digest: Option<String>,
    old_object_snapshot: Option<String>,
    replacement_phase: Option<String>,
    warning: Option<String>,
}

impl Attempt {
    fn uuid(&self) -> Result<Uuid, String> {
        Uuid::parse_str(&self.attempt).map_err(error)
    }

    fn target(&self) -> &Path {
        Path::new(&self.target_directory)
    }

    fn open_target(&self) -> io::Result<File> {
        let root_path = Path::new(&self.storage_root);
        let expected: DestinationIdentity = serde_json::from_str(&self.target_directory_identity)?;
        let root = disk::directory(root_path)?;
        expected.root.check(&root)?;
        let leaf = disk::leaf(
            self.target()
                .strip_prefix(root_path)
                .map_err(io::Error::other)?,
        )?;
        let dir = cap::open_dir_nofollow(&root, leaf)?;
        expected.directory.check(&dir)?;
        Ok(dir)
    }

    fn work(&self) -> &Path {
        Path::new(&self.work_directory)
    }
}

async fn file_id(pool: &SqlitePool, key: &str) -> Result<Option<i64>, String> {
    sqlx::query_scalar("SELECT id FROM files WHERE manual_import_id = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .map_err(error)
}

async fn load_attempt(pool: &SqlitePool, key: &str) -> Result<Option<Attempt>, String> {
    sqlx::query_as("SELECT * FROM manual_import_attempts WHERE attempt = ?")
        .bind(key)
        .fetch_optional(pool)
        .await
        .map_err(error)
}

fn path_string(path: &Path) -> Result<&str, String> {
    path.to_str()
        .ok_or_else(|| format!("Invalid path encoding: {}", path.display()))
}

fn error(e: impl std::fmt::Display) -> String {
    e.to_string()
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tokio::task::spawn_blocking(run).await.map_err(error)?
}
