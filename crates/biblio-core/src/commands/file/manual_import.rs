mod artifact;
pub(crate) mod authority;
mod cleanup;
pub(crate) mod disk;
pub(crate) mod locations;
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
    imports::{ImportRules, target as entry},
    library::ServiceState,
};

use super::{
    MetadataInput,
    create_replace::{NewFileRecord, insert_file_record},
    folder_import::{self, ImportMode, SourceCandidate},
    sanitize_folder_name,
    storage_files::{build_novel_filename, sanitize_filename},
    validate_display_name,
};
use artifact::{Artifact, StageFile};
use authority::{Authority, Stage};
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
    library: Uuid,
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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryState {
    RolledBack,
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
    Recorded(i64),
    RecordRemoved(i64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryAction {
    CheckAgain,
    OpenBook(i64),
    InspectPaths,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecoveryWork {
    Artifact(PathBuf),
    CleanSource(PathBuf),
    InspectIsolatedSource(PathBuf),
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
}

impl Writer {
    pub(crate) async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.gate.lock().await
    }
}

pub async fn target(app: &Library, category_id: i64) -> Result<ImportTarget, String> {
    let _position = app.positions.lock().await;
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
        mode,
        rules: entry.rules().clone(),
        library: entry.library,
    })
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

pub async fn commit(
    app: &Library,
    target: &ImportTarget,
    mut item: ReviewedItem,
) -> Result<Receipt, String> {
    let _writer = app.import_writer.lock().await;
    let key = item.attempt.to_string();
    if let Some(id) = file_id(&app.pool, &key).await? {
        let item = recover_one(app, &key).await?;
        return Ok(receipt(
            item.as_ref(),
            Uuid::parse_str(&key).map_err(error)?,
            id,
        ));
    }
    if let Some(result) = recover_one(app, &key).await? {
        return Err(format!("This import already started: {:?}", result.state));
    }
    if target.library != app.imports.id {
        return Err("This import targets a different library".into());
    }
    let title = validate_display_name(&item.display_name)?;
    let cover = item.cover.take();
    let packed_cover = blocking(move || {
        cover
            .map(|data| {
                crate::commands::cover::compress_cover_bytes(&data)
                    .map_err(|e| format!("Failed to compress cover: {e}"))
            })
            .transpose()
    })
    .await?;
    let source = item.source.clone();
    let attempt = begin(app, target, &item, source.clone()).await?;
    let key = attempt.attempt.clone();
    let result = write_and_catalog(app, &attempt, target, source, item, title, packed_cover).await;
    match result {
        Ok(id) => Ok(receipt(
            recover_one(app, &key).await?.as_ref(),
            attempt.uuid()?,
            id,
        )),
        Err(problem) => {
            // A failed COMMIT response can still mean SQLite recorded the book.
            // Leave the evidence intact if the catalog cannot answer that question.
            let imported = file_id(&app.pool, &key).await?;
            let outcome = recover_one(app, &key).await?;
            if let Some(id) = imported {
                return Ok(receipt(outcome.as_ref(), attempt.uuid()?, id));
            }
            Err(problem)
        }
    }
}

fn receipt(item: Option<&RecoveryItem>, attempt: Uuid, file_id: i64) -> Receipt {
    let (source_retained, warning) = match item.map(|item| &item.state) {
        Some(RecoveryState::Imported {
            source_retained,
            warning,
            ..
        }) => (source_retained.clone(), warning.clone()),
        Some(RecoveryState::NeedsInspection { reason, .. }) => (Some(reason.clone()), None),
        Some(RecoveryState::WaitingForVolume(path)) => {
            (Some(format!("Awaiting {}", path.display())), None)
        }
        _ => (None, None),
    };
    Receipt {
        attempt,
        file_id,
        source_retained,
        warning,
    }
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

async fn begin(
    app: &ServiceState,
    target: &ImportTarget,
    item: &ReviewedItem,
    source: SourceCandidate,
) -> Result<Attempt, String> {
    let _position = app.positions.lock().await;
    locations::check_pending_rename(&app.pool, &target.directory).await?;
    if target.mode == ImportMode::Move && source.link_identity().is_some() {
        return Err("A file link can only be imported in Copy mode".into());
    }
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    check_rules(&mut tx, target).await?;
    let source_path = path_string(source.path())?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM files WHERE path = ?)")
        .bind(source_path)
        .fetch_one(&mut *tx)
        .await
        .map_err(error)?
    {
        return Err("FILE_ALREADY_EXISTS".into());
    }
    let root = disk::directory(&target.storage_root).map_err(error)?;
    target.storage.check(&root).map_err(error)?;
    let folder = target
        .directory
        .file_name()
        .map(Path::new)
        .ok_or("Invalid category directory")?;
    let dir = match cap::open_dir_nofollow(&root, folder) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound && target.directory_object.is_none() => {
            let dir = disk::create_dir(&root, folder, false).map_err(error)?;
            disk::sync(&root).map_err(error)?;
            dir
        }
        Err(e) => return Err(error(e)),
    };
    let dir_object = Object::of(&dir).map_err(error)?;
    if let Some(expected) = &target.directory_object {
        expected.check(&dir).map_err(error)?;
    }
    if dir_object.volume != target.volume {
        return Err("Category directory is on a different storage volume".into());
    }
    let dir_source = source.directory().is_some();
    let current_source = if dir_source {
        source.check_directory().map_err(error)?;
        disk::directory(source.read_path()).map_err(error)?
    } else {
        source.open_file().map_err(error)?
    };
    let source_object = Object::of(&current_source).map_err(error)?;
    if source.read_path().starts_with(&target.storage_root)
        || source.entry_path().starts_with(&target.storage_root)
        || (dir_source && target.storage_root.starts_with(source.read_path()))
    {
        return Err("SOURCE_ALREADY_IN_STORAGE".into());
    }
    cleanup::check_pending(&mut tx, &source, &source_object).await?;
    if target.mode == ImportMode::Move {
        let locals = locations::paths(&mut tx).await?;
        let root = locations::root(&mut tx).await?;
        if let Some(reason) = locations::catalog_overlap(
            &locals,
            &root,
            source.read_path(),
            &source_object,
            dir_source,
            None,
        )? {
            return Err(reason);
        }
    }
    let auth =
        Authority::issue(&app.config_dir, item.attempt, Stage::RollBackImport).map_err(error)?;
    let work = target
        .directory
        .join(format!(".biblio-import-{}", item.attempt));
    let mode = if target.mode == ImportMode::Copy {
        "copy"
    } else {
        "move"
    };
    let mut fields = target
        .rules
        .required_fields
        .iter()
        .map(|field| (&field.field_key, &field.semantic))
        .collect::<Vec<_>>();
    fields.sort();
    let mut steps = target.rules.enabled_steps.iter().collect::<Vec<_>>();
    steps.sort();
    let rules = serde_json::to_string(&(&target.rules.schema, fields, steps)).map_err(error)?;
    let key = item.attempt.to_string();
    sqlx::query(
        "INSERT INTO manual_import_attempts (
           attempt, confirmation_id, item_id, source_path, source_read_path, source_key, source_identity,
           source_volume_identity, category_id, category_name, schema_snapshot, mode, storage_root, target_directory,
           target_volume_identity, target_directory_identity, authorization_id, work_directory, staged_path, phase
         ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'writing')",
    )
    .bind(&key).bind(item.confirmation.to_string()).bind(item.item.to_string())
    .bind(source_path).bind(path_string(source.read_path())?).bind(path_string(source.entry_path())?)
    .bind(serde_json::to_string(&source_object).map_err(error)?)
    .bind(serde_json::to_string(&source_object.volume).map_err(error)?)
    .bind(target.category_id).bind(&target.category_name).bind(rules).bind(mode)
    .bind(path_string(&target.storage_root)?).bind(path_string(&target.directory)?)
    .bind(serde_json::to_string(&target.volume).map_err(error)?)
    .bind(serde_json::to_string(&DestinationIdentity {
        root: target.storage.clone(), directory: dir_object,
    }).map_err(error)?).bind(auth.id())
    .bind(path_string(&work)?).bind(path_string(&work.join("staged"))?)
    .execute(&mut *tx).await.map_err(error)?;
    tx.commit().await.map_err(error)?;
    load_attempt(&app.pool, &key)
        .await?
        .ok_or("Import receipt disappeared".into())
}

async fn write_and_catalog(
    app: &Library,
    attempt: &Attempt,
    target: &ImportTarget,
    source: SourceCandidate,
    item: ReviewedItem,
    title: String,
    cover: Option<Vec<u8>>,
) -> Result<i64, String> {
    let workspace = StageFile::create(app, attempt).await?;
    let move_source = target.mode == ImportMode::Move;
    let filename = destination_name(app, &source, &title, &item).await?;
    let include_directories = target.rules.schema.pipeline_template == crate::schema::GALGAME;
    let (artifact, members) =
        blocking(move || workspace.write(&source, move_source, include_directories)).await?;
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    cleanup::register(&mut tx, &attempt.attempt, members).await?;
    sqlx::query("UPDATE manual_import_attempts SET artifact_size = ?, artifact_sha256 = ?, phase = 'ready' WHERE attempt = ?")
        .bind(artifact.size).bind(&artifact.sha256).bind(&attempt.attempt)
        .execute(&mut *tx).await.map_err(error)?;
    tx.commit().await.map_err(error)?;

    let stored_path = publish(app, attempt, &filename, &artifact).await?;
    #[cfg(test)]
    tests::published(app, target.category_id, &stored_path).await;

    let path = stored_path.clone();
    let artifact_identity = artifact.identity.clone();
    let artifact_size = artifact.size;
    let artifact_digest = artifact.sha256;
    blocking(move || {
        let published = disk::open(&path).map_err(error)?;
        artifact::verify(
            published,
            &artifact_identity,
            artifact_size,
            &artifact_digest,
        )
    })
    .await?;
    let id = {
        let _position = app.positions.lock().await;
        let mut tx = app
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(error)?;
        check_rules(&mut tx, target).await?;
        let target_dir = attempt.open_target().map_err(error)?;
        let leaf = stored_path
            .file_name()
            .map(Path::new)
            .ok_or("Invalid publication name")?;
        artifact
            .identity
            .check(&disk::open_at(&target_dir, leaf).map_err(error)?)
            .map_err(error)?;
        if is_reserved(&mut tx, attempt, &stored_path).await? {
            return Err(format!(
                "A library record already uses {}",
                stored_path.display()
            ));
        }
        let id = insert_file_record(
            &mut tx,
            NewFileRecord {
                stored_path: path_string(&stored_path)?,
                display_name: &title,
                category_id: target.category_id,
                source_path: &attempt.source_path,
                progress: item.progress.as_deref(),
                is_favorite: item.is_favorite,
                tag_ids: &item.tag_ids,
                author_ids: &item.author_ids,
                metadata: &item.metadata,
                jpeg_cover: cover.as_deref(),
            },
        )
        .await?;
        sqlx::query("UPDATE files SET manual_import_id = ? WHERE id = ?")
            .bind(&attempt.attempt)
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(error)?;
        sqlx::query(
            "UPDATE manual_import_attempts SET file_id = ?, phase = 'recorded' WHERE attempt = ?",
        )
        .bind(id)
        .bind(&attempt.attempt)
        .execute(&mut *tx)
        .await
        .map_err(error)?;
        tx.commit().await.map_err(error)?;
        id
    };
    #[cfg(test)]
    tests::checkpoint("recorded", app, Some(&stored_path)).await;
    Ok(id)
}

async fn destination_name(
    app: &ServiceState,
    source: &SourceCandidate,
    title: &str,
    item: &ReviewedItem,
) -> Result<String, String> {
    let name = source
        .path()
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("Invalid filename")?;
    if source.directory().is_some() {
        let stem = sanitize_filename(title);
        let stem = if stem.trim().is_empty() {
            sanitize_filename(name)
        } else {
            stem
        };
        return Ok(format!("{stem}.zip"));
    }
    let extension = source
        .path()
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);
    if let Some(ext @ ("txt" | "epub")) = extension.as_deref() {
        let authors: Vec<String> = if item.author_ids.is_empty() {
            Vec::new()
        } else {
            let mut query = sqlx::QueryBuilder::new("SELECT name FROM authors WHERE id IN (");
            let mut separated = query.separated(", ");
            for &id in &item.author_ids {
                separated.push_bind(id);
            }
            separated.push_unseparated(")");
            query
                .build_query_scalar()
                .fetch_all(&app.pool)
                .await
                .map_err(error)?
        };
        return Ok(sanitize_filename(&build_novel_filename(
            title,
            item.progress.as_deref(),
            &authors,
            &format!(".{ext}"),
        )));
    }
    Ok(name.to_owned())
}

async fn publish(
    app: &ServiceState,
    attempt: &Attempt,
    name: &str,
    artifact: &Artifact,
) -> Result<PathBuf, String> {
    let _position = app.positions.lock().await;
    let directory = attempt.open_target().map_err(error)?;
    let work = cap::open_dir_nofollow(
        &directory,
        Path::new(attempt.work().file_name().ok_or("Invalid work directory")?),
    )
    .map_err(error)?;
    artifact.workspace.check(&work).map_err(error)?;
    let staged = Path::new("staged");
    artifact
        .identity
        .check(&disk::open_at(&work, staged).map_err(error)?)
        .map_err(error)?;
    let candidates = super::storage_files::destination_candidates(attempt.target().join(name));
    let encoded_identity = serde_json::to_string(&artifact.identity).map_err(error)?;
    let mut db = app.pool.acquire().await.map_err(error)?;
    for path in candidates {
        let leaf = path
            .file_name()
            .map(Path::new)
            .ok_or("Invalid destination filename")?;
        if is_reserved(&mut db, attempt, &path).await? {
            continue;
        }
        // Persist the candidate before a directory entry can become visible.
        sqlx::query("UPDATE manual_import_attempts SET final_path = ?, final_identity = ? WHERE attempt = ?")
            .bind(path_string(&path)?).bind(&encoded_identity).bind(&attempt.attempt)
            .execute(&mut *db).await.map_err(error)?;
        let linked = cap::hard_link(&work, staged, &directory, leaf);
        let published = match linked {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.kind() == io::ErrorKind::Unsupported || hard_links_unsupported(&e) => {
                disk::rename_exclusive(&work, staged, &directory, leaf)
            }
            Err(e) => Err(e),
        };
        match published {
            Ok(()) => {
                disk::sync(&work).map_err(error)?;
                disk::sync(&directory).map_err(error)?;
                return Ok(path);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("Cannot publish {}: {e}", path.display())),
        }
    }
    Err("No free destination name".into())
}

fn hard_links_unsupported(error: &io::Error) -> bool {
    #[cfg(unix)]
    return matches!(
        error.raw_os_error(),
        Some(libc::ENOTSUP | libc::ENOSYS | libc::EPERM)
    );
    #[cfg(not(unix))]
    return error.raw_os_error() == Some(1);
}

async fn is_reserved(
    db: &mut SqliteConnection,
    attempt: &Attempt,
    candidate: &Path,
) -> Result<bool, String> {
    let current = locations::root(db).await?;
    for row in locations::paths(db).await? {
        if locations::same_location(&row.resolve(&current), candidate)?
            || locations::same_location(&row.resolve(&attempt.storage_root), candidate)?
        {
            return Ok(true);
        }
    }
    for path in locations::reserved_paths(db, &attempt.attempt).await? {
        if locations::same_location(Path::new(&path), candidate)? {
            return Ok(true);
        }
    }
    Ok(false)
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

/// Release the frozen destination after the confirmation's last item.
pub async fn finish_confirmation(app: &Library, receipts: &[Receipt]) -> Result<(), String> {
    let _position = app.positions.lock().await;
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    locations::relativize(
        &mut tx,
        receipts.iter().map(|receipt| receipt.file_id).collect(),
    )
    .await?;
    tx.commit().await.map_err(error)
}

pub(crate) async fn normalize_after_open(app: &ServiceState) -> Result<(), String> {
    let _position = app.positions.lock().await;
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT f.id FROM files f WHERE f.manual_import_id IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM manual_import_attempts a WHERE a.attempt = f.manual_import_id)",
    ).fetch_all(&mut *tx).await.map_err(error)?;
    locations::relativize(&mut tx, ids.into_iter().collect()).await?;
    tx.commit().await.map_err(error)
}

pub async fn recover(app: &Library, scope: RecoveryScope) -> Result<Vec<RecoveryItem>, String> {
    recover_started(app, scope).await
}

pub fn dismiss_recovery(app: &Library, attempt: Uuid) {
    app.import_writer
        .results
        .lock()
        .expect("Recovery results lock")
        .remove(&attempt);
}

pub(crate) async fn recover_started(
    app: &ServiceState,
    scope: RecoveryScope,
) -> Result<Vec<RecoveryItem>, String> {
    let _writer = app.import_writer.lock().await;
    let keys: Vec<String> = match scope {
        RecoveryScope::Retry(id) => vec![id.to_string()],
        RecoveryScope::Pending => {
            sqlx::query_scalar("SELECT attempt FROM manual_import_attempts ORDER BY rowid")
                .fetch_all(&app.pool)
                .await
                .map_err(error)?
        }
    };
    for key in keys {
        recover_one(app, &key).await?;
    }
    let results = app
        .import_writer
        .results
        .lock()
        .expect("Recovery results lock");
    Ok(match scope {
        RecoveryScope::Pending => results.values().cloned().collect(),
        RecoveryScope::Retry(id) => results.get(&id).cloned().into_iter().collect(),
    })
}

async fn recover_one(app: &ServiceState, key: &str) -> Result<Option<RecoveryItem>, String> {
    let Some(attempt) = load_attempt(&app.pool, key).await? else {
        let id = Uuid::parse_str(key).map_err(error)?;
        return Ok(app
            .import_writer
            .results
            .lock()
            .expect("Recovery results lock")
            .get(&id)
            .cloned());
    };
    let _position = app.positions.lock().await;
    let id = file_id(&app.pool, key).await?;
    let catalog = match (id, attempt.file_id) {
        (Some(id), _) => CatalogPhase::Recorded(id),
        (None, Some(id)) => CatalogPhase::RecordRemoved(id),
        _ => CatalogPhase::BeforeRecord,
    };
    let settled = settle_attempt(app, &attempt, &catalog).await;
    let mut work = cleanup::remaining(&app.pool, &attempt).await?;
    work.push(RecoveryWork::Artifact(attempt.work().to_owned()));
    if let Some(path) = &attempt.final_path {
        work.push(RecoveryWork::Artifact(path.into()));
    }
    let mut actions = vec![];
    if let Some(id) = id {
        actions.push(RecoveryAction::OpenBook(id));
    }
    let state = match settled {
        Ok(state) => {
            work.clear();
            if matches!(state, RecoveryState::NeedsInspection { .. }) {
                actions.push(RecoveryAction::InspectPaths);
            }
            state
        }
        Err(SettleError::Volume) => {
            actions.push(RecoveryAction::CheckAgain);
            RecoveryState::WaitingForVolume(attempt.storage_root.clone().into())
        }
        Err(SettleError::Inspection(reason)) => {
            let paths = work
                .iter()
                .map(|work| match work {
                    RecoveryWork::Artifact(path)
                    | RecoveryWork::CleanSource(path)
                    | RecoveryWork::InspectIsolatedSource(path) => path.clone(),
                })
                .collect();
            actions.extend([RecoveryAction::CheckAgain, RecoveryAction::InspectPaths]);
            RecoveryState::NeedsInspection { paths, reason }
        }
    };
    let result = RecoveryItem {
        attempt: attempt.uuid()?,
        category_id: attempt.category_id,
        category_name: attempt.category_name,
        source: attempt.source_path.into(),
        target_volume: serde_json::from_str(&attempt.target_volume_identity).map_err(error)?,
        target_directory: attempt.target_directory.into(),
        catalog,
        remaining: work,
        actions,
        state,
    };
    app.import_writer
        .results
        .lock()
        .expect("Recovery results lock")
        .insert(result.attempt, result.clone());
    Ok(Some(result))
}

enum SettleError {
    Volume,
    Inspection(String),
}

impl From<String> for SettleError {
    fn from(value: String) -> Self {
        Self::Inspection(value)
    }
}

async fn settle_attempt(
    app: &ServiceState,
    attempt: &Attempt,
    catalog: &CatalogPhase,
) -> Result<RecoveryState, SettleError> {
    let mut auth = Authority::inspect(&app.config_dir, attempt.uuid()?, &attempt.authorization_id)
        .map_err(error)?;
    let dir = attempt.open_target().map_err(|_| SettleError::Volume)?;
    let state = match catalog {
        CatalogPhase::BeforeRecord => {
            if auth.stage() != Stage::RollBackImport {
                return Err("An older snapshot cannot undo a completed import"
                    .to_owned()
                    .into());
            }
            if let Some(path) = &attempt.final_path {
                let mut connection = app.pool.acquire().await.map_err(error)?;
                if is_reserved(&mut connection, attempt, Path::new(path)).await? {
                    return Err(format!("A library record uses {path}").into());
                }
            }
            let attempt = attempt.clone();
            blocking(move || artifact::clear(&attempt, &dir, true)).await?;
            RecoveryState::RolledBack
        }
        CatalogPhase::Recorded(id) => {
            auth.finish_import(&app.config_dir).map_err(error)?;
            let mut source_retained = None;
            if attempt.mode == "move" {
                let final_path = attempt
                    .final_path
                    .as_deref()
                    .ok_or("Missing published file path".to_owned())?;
                // The book can be edited or moved once it has an ID. In that case
                // keep the source unless the same recorded artifact can be proven.
                let pool = &app.pool;
                let row_path: String = sqlx::query_scalar("SELECT path FROM files WHERE id = ? AND COALESCE(storage_kind,'local') = 'local'")
                    .bind(id).fetch_one(pool).await.map_err(error)?;
                let current_root =
                    locations::root(&mut *pool.acquire().await.map_err(error)?).await?;
                let actual =
                    crate::path_resolve::to_absolute("local", &row_path, &current_root, "");
                if !locations::same_location(&actual, Path::new(final_path))? {
                    return Err("The catalog copy has moved. Sources were preserved"
                        .to_owned()
                        .into());
                }
                let file = disk::open(Path::new(final_path)).map_err(error)?;
                let size = attempt
                    .artifact_size
                    .ok_or("Missing artifact length".to_owned())?;
                let sha = attempt
                    .artifact_sha256
                    .clone()
                    .ok_or("Missing artifact checksum".to_owned())?;
                let identity = attempt
                    .final_identity
                    .as_deref()
                    .ok_or("Missing artifact identity".to_owned())?;
                let identity: Object = serde_json::from_str(identity).map_err(error)?;
                blocking(move || artifact::verify(file, &identity, size, &sha)).await?;
                source_retained = cleanup::finish(app, attempt, *id).await?;
            }
            artifact::clear(attempt, &dir, false)?;
            RecoveryState::Imported {
                file_id: *id,
                source_retained,
                warning: attempt.warning.clone(),
            }
        }
        CatalogPhase::RecordRemoved(id) => {
            auth.finish_import(&app.config_dir).map_err(error)?;
            cleanup::restore_isolated(app, attempt).await?;
            artifact::clear(attempt, &dir, false)?;
            RecoveryState::NeedsInspection {
                paths: vec![attempt.source_read_path.clone().into()],
                reason: format!("Book #{id} was removed. The remaining source was preserved"),
            }
        }
    };
    sqlx::query("DELETE FROM manual_import_attempts WHERE attempt = ?")
        .bind(&attempt.attempt)
        .execute(&app.pool)
        .await
        .map_err(error)?;
    if let Err(e) = auth.revoke(&app.config_dir) {
        eprintln!("Could not revoke completed import authority: {e}");
    }
    Ok(state)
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
