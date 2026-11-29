mod local;

use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, Mutex, Weak},
};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use super::{
    Attempt, ReviewedItem, artifact,
    authority::{Authority, Stage},
    blocking,
    disk::{self, Object},
    error, file_id, load_attempt, locations,
};
use crate::{
    commands::remote::disposal::{self, RemoteManifest},
    library::ServiceState,
    path_resolve,
};

#[derive(Default)]
pub(crate) struct BookLocks(Mutex<BTreeMap<i64, Weak<AsyncMutex<()>>>>);

impl BookLocks {
    pub(crate) async fn lock(&self, id: i64) -> OwnedMutexGuard<()> {
        let lock = {
            let mut books = self.0.lock().unwrap();
            books.retain(|_, lock| lock.strong_count() != 0);
            if let Some(lock) = books.get(&id).and_then(Weak::upgrade) {
                lock
            } else {
                let lock = Arc::new(AsyncMutex::new(()));
                books.insert(id, Arc::downgrade(&lock));
                lock
            }
        };
        lock.lock_owned().await
    }

    pub(crate) async fn pair(
        &self,
        a: i64,
        b: i64,
    ) -> (OwnedMutexGuard<()>, Option<OwnedMutexGuard<()>>) {
        let first = self.lock(a.min(b)).await;
        let second = if a == b {
            None
        } else {
            Some(self.lock(a.max(b)).await)
        };
        (first, second)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct BookVersion {
    pub id: i64,
    pub edit: String,
    paths: BookObjects,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct BookObjects {
    local: Option<LocalObject>,
    cache: Option<LocalObject>,
    remote: Option<Result<RemoteManifest, String>>,
    #[serde(default)]
    isolated: Vec<local::IsolatedCopy>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct LocalObject {
    path: PathBuf,
    object: Option<Object>,
}

type SavedBook = (String, Option<i64>, Option<String>, bool);
type SavedReader = (
    i64,
    i64,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);
type SavedCover = (Option<String>, Vec<u8>);

pub(super) async fn edit_digest(
    db: &mut SqliteConnection,
    old: i64,
) -> Result<Option<String>, String> {
    let book: Option<SavedBook> = sqlx::query_as(
        "SELECT display_name, category_id, progress, is_favorite FROM files WHERE id = ?",
    )
    .bind(old)
    .fetch_optional(&mut *db)
    .await
    .map_err(error)?;
    let Some(book) = book else { return Ok(None) };
    let authors: Vec<(i64, String)> = sqlx::query_as(
        "SELECT a.id, a.name FROM file_authors f JOIN authors a ON a.id = f.author_id WHERE f.file_id = ? ORDER BY a.id"
    ).bind(old).fetch_all(&mut *db).await.map_err(error)?;
    let tags: Vec<(i64, String, Option<String>)> = sqlx::query_as(
        "SELECT t.id, t.name, t.color FROM file_tags f JOIN tags t ON t.id = f.tag_id WHERE f.file_id = ? ORDER BY t.id"
    ).bind(old).fetch_all(&mut *db).await.map_err(error)?;
    let metadata: Vec<(String, String, String)> =
        sqlx::query_as("SELECT key, data_type, value FROM metadata WHERE file_id = ? ORDER BY key")
            .bind(old)
            .fetch_all(&mut *db)
            .await
            .map_err(error)?;
    let cover: Option<SavedCover> =
        sqlx::query_as("SELECT mime_type, data FROM covers WHERE file_id = ?")
            .bind(old)
            .fetch_optional(&mut *db)
            .await
            .map_err(error)?;
    let cover = cover.map(|(mime, bytes)| {
        (
            mime,
            Sha256::digest(bytes)
                .into_iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>(),
        )
    });
    let reader: Option<SavedReader> = sqlx::query_as(
        "SELECT paragraph_byte, restart_byte, source_stamp, position_codec, encoding, rule_id FROM reader_books WHERE file_id = ?"
    ).bind(old).fetch_optional(&mut *db).await.map_err(error)?;
    let values =
        serde_json::to_vec(&(1u8, book, authors, tags, metadata, cover, reader)).map_err(error)?;
    let checksum = Sha256::digest(values)
        .into_iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Ok(Some(format!("v1:{checksum}")))
}

async fn objects(db: &mut SqliteConnection, old: i64) -> Result<BookObjects, String> {
    let (path, in_storage, kind, cache): (String, bool, String, Option<String>) = sqlx::query_as(
        "SELECT path, in_storage, storage_kind, local_cache_path FROM files WHERE id = ?",
    )
    .bind(old)
    .fetch_one(&mut *db)
    .await
    .map_err(error)?;
    let root = locations::root(db).await?;
    let local_path = (kind == "local" && in_storage)
        .then(|| path_resolve::to_absolute("local", &path, &root, ""));
    let cache_path = cache
        .filter(|cache| !cache.is_empty())
        .map(|cache| path_resolve::cache_to_absolute(&cache, &root));
    let (local, cache) = blocking(move || {
        let inspect = |path: PathBuf| {
            let object = disk::open(&path)
                .ok()
                .filter(|file| file.metadata().is_ok_and(|meta| meta.is_file()))
                .and_then(|file| Object::of(&file).ok());
            LocalObject { path, object }
        };
        Ok((local_path.map(inspect), cache_path.map(inspect)))
    })
    .await?;
    let remote = if kind == "remote" {
        Some(
            disposal::manifest(db, old)
                .await
                .and_then(|manifest| manifest.ok_or("Missing remote objects".into())),
        )
    } else {
        None
    };
    Ok(BookObjects {
        local,
        cache,
        remote,
        isolated: Vec::new(),
    })
}

pub(crate) async fn replacement_version(
    db: &mut SqliteConnection,
    old: i64,
) -> Result<BookVersion, String> {
    let edit = edit_digest(db, old)
        .await?
        .ok_or("The previous book has been removed")?;
    Ok(BookVersion {
        id: old,
        edit,
        paths: objects(db, old).await?,
    })
}

pub(super) async fn verify_version(
    db: &mut SqliteConnection,
    version: &BookVersion,
) -> Result<(), String> {
    if edit_digest(db, version.id).await?.as_deref() != Some(version.edit.as_str()) {
        return Err("The previous book was edited and was kept".into());
    }
    if objects(db, version.id).await? != version.paths {
        return Err("The previous book's file locations changed".into());
    }
    Ok(())
}

pub(super) async fn register(
    db: &mut SqliteConnection,
    attempt: &str,
    version: &BookVersion,
) -> Result<(), String> {
    if disposal::pending_replacement(db, version.id)
        .await?
        .is_some()
    {
        return Err("The previous book already has an unfinished replacement".into());
    }
    sqlx::query("UPDATE manual_import_attempts SET old_file_id = ?, old_edit_digest = ?, old_object_snapshot = ?, replacement_phase = 'pending' WHERE attempt = ?")
        .bind(version.id).bind(&version.edit)
        .bind(serde_json::to_string(&version.paths).map_err(error)?)
        .bind(attempt).execute(db).await.map_err(error)?;
    Ok(())
}

pub(super) async fn inherit(
    db: &mut SqliteConnection,
    old: i64,
    new: i64,
    item: &ReviewedItem,
    use_old_cover: bool,
) -> Result<(), String> {
    for (inherit, sql) in [
        (
            item.author_ids.is_empty(),
            "INSERT INTO file_authors (file_id, author_id) SELECT ?, author_id FROM file_authors WHERE file_id = ?",
        ),
        (
            item.tag_ids.is_empty(),
            "INSERT INTO file_tags (file_id, tag_id) SELECT ?, tag_id FROM file_tags WHERE file_id = ?",
        ),
        (
            item.metadata.is_empty(),
            "INSERT INTO metadata (file_id, key, value, data_type) SELECT ?, key, value, data_type FROM metadata WHERE file_id = ?",
        ),
    ] {
        if inherit {
            sqlx::query(sql)
                .bind(new)
                .bind(old)
                .execute(&mut *db)
                .await
                .map_err(error)?;
        }
    }
    sqlx::query(
        "UPDATE files SET is_favorite = (SELECT is_favorite FROM files WHERE id = ?),
          progress = COALESCE(NULLIF(TRIM(?), ''), (SELECT progress FROM files WHERE id = ?)) WHERE id = ?"
    ).bind(old).bind(&item.progress).bind(old).bind(new).execute(&mut *db).await.map_err(error)?;
    if use_old_cover {
        sqlx::query("INSERT OR IGNORE INTO covers (file_id, data, mime_type) SELECT ?, data, mime_type FROM covers WHERE file_id = ?")
            .bind(new).bind(old).execute(&mut *db).await.map_err(error)?;
    }
    Ok(())
}

#[derive(Debug, Clone)]
pub struct ConfirmedReplacement {
    pub(super) attempt: uuid::Uuid,
    pub(super) old: i64,
    pub(super) new: i64,
    pub(super) digest: String,
}

impl ConfirmedReplacement {
    pub fn old_file_id(&self) -> i64 {
        self.old
    }
    pub fn new_file_id(&self) -> i64 {
        self.new
    }
}

impl PartialEq for ConfirmedReplacement {
    fn eq(&self, other: &Self) -> bool {
        (self.attempt, self.old, self.new, &self.digest)
            == (other.attempt, other.old, other.new, &other.digest)
    }
}
impl Eq for ConfirmedReplacement {}

impl Attempt {
    pub(super) fn replacement(&self) -> Result<Option<ConfirmedReplacement>, String> {
        if self.replacement_phase.as_deref() != Some("pending") {
            return Ok(None);
        }
        let old = self
            .old_file_id
            .ok_or("Replacement is missing its previous book ID")?;
        let new = self
            .file_id
            .ok_or("Replacement is missing its new book ID")?;
        let digest = self
            .old_edit_digest
            .clone()
            .ok_or("Replacement is missing its previous edit version")?;
        Ok(Some(ConfirmedReplacement {
            attempt: self.uuid()?,
            old,
            new,
            digest,
        }))
    }

    fn old_objects(&self) -> Result<BookObjects, String> {
        serde_json::from_str(
            self.old_object_snapshot
                .as_deref()
                .ok_or("Missing previous book object identities")?,
        )
        .map_err(error)
    }
}

pub(super) async fn ending(
    app: &ServiceState,
    replacement: &ConfirmedReplacement,
) -> Result<Option<String>, String> {
    let mut tx = app.pool.begin().await.map_err(error)?;
    let new: Option<String> = sqlx::query_scalar(
        "SELECT manual_import_id FROM files WHERE id = ? AND manual_import_id IS NOT NULL",
    )
    .bind(replacement.new)
    .fetch_optional(&mut *tx)
    .await
    .map_err(error)?;
    let old = edit_digest(&mut tx, replacement.old).await?;
    let result = match (new, old) {
        (_, None) => Some("The previous book was already removed".into()),
        (None, Some(_)) => Some("The new book was deleted. The previous book was kept".into()),
        (Some(key), Some(_)) if key != replacement.attempt.to_string() => {
            Some("The replacement record changed. The previous book was kept".into())
        }
        (_, Some(digest)) if digest != replacement.digest => {
            Some("The previous book was edited and was kept".into())
        }
        _ => None,
    };
    Ok(result)
}

pub(super) async fn settle_isolated(
    app: &ServiceState,
    attempt: &Attempt,
    restore: bool,
) -> Result<Vec<PathBuf>, String> {
    let mut paths = attempt.old_objects()?;
    let isolated = std::mem::take(&mut paths.isolated);
    let mut pending = Vec::new();
    for copy in isolated {
        let path = copy.path();
        let to_settle = copy.clone();
        if blocking(move || to_settle.settle(restore)).await.is_err() {
            pending.push(path);
            paths.isolated.push(copy);
        }
    }
    save_objects(&app.pool, &attempt.attempt, &paths).await?;
    Ok(pending)
}

async fn save_objects(
    pool: &sqlx::SqlitePool,
    key: &str,
    paths: &BookObjects,
) -> Result<(), String> {
    sqlx::query("UPDATE manual_import_attempts SET old_object_snapshot = ? WHERE attempt = ?")
        .bind(serde_json::to_string(paths).map_err(error)?)
        .bind(key)
        .execute(pool)
        .await
        .map_err(error)?;
    Ok(())
}

pub(super) async fn available(
    app: &ServiceState,
    attempt: &Attempt,
    replacement: &ConfirmedReplacement,
    verify_remote: bool,
) -> Result<(Vec<crate::commands::remote::RemotePartReceipt>, bool), String> {
    verify_new(app, attempt, replacement).await?;
    let paths = attempt.old_objects()?;
    let mut tx = app.pool.begin().await.map_err(error)?;
    if objects(&mut tx, replacement.old).await? != paths {
        return Err("The previous book's file locations changed".into());
    }
    tx.commit().await.map_err(error)?;
    if let Some(remote) = paths.remote {
        remote?;
        if verify_remote {
            return disposal::check_replacement(app, replacement.old).await;
        }
        let saved = disposal::saved_receipts(&app.pool, replacement.old).await?;
        let complete = !saved.is_empty() && saved.iter().all(|receipt| receipt.state == "complete");
        return Ok((saved, complete));
    }
    if paths
        .local
        .iter()
        .chain(&paths.cache)
        .any(|path| path.object.is_none())
    {
        return Err("The previous file identity needs verification".into());
    }
    Ok((Vec::new(), true))
}

pub(super) async fn dispose(app: &ServiceState, key: &str, first: bool) -> Result<(), String> {
    let Some(attempt) = load_attempt(&app.pool, key).await? else {
        return Ok(());
    };
    let Some(replacement) = attempt.replacement()? else {
        return Ok(());
    };
    let _books = app.book_locks.pair(replacement.old, replacement.new).await;
    let _position = app.positions.lock().await;
    if let Some(reason) = ending(app, &replacement).await? {
        return Err(reason);
    }
    let auth = Authority::inspect(
        &app.config_dir,
        replacement.attempt,
        &attempt.authorization_id,
    )
    .map_err(error)?;
    if auth.stage() != Stage::FinishImport || attempt.phase != "settled" {
        return Err("Check the imported file before removing the previous book".into());
    }
    verify_new(app, &attempt, &replacement).await?;
    let mut paths = attempt.old_objects()?;
    let mut tx = app.pool.begin().await.map_err(error)?;
    let actual = objects(&mut tx, replacement.old).await?;
    tx.commit().await.map_err(error)?;
    if actual != paths {
        return Err("The previous book's file locations changed".into());
    }
    for local in paths.local.iter().chain(&paths.cache) {
        if local.object.is_none() {
            return Err(format!(
                "The previous file identity needs verification at {}",
                local.path.display()
            ));
        }
    }
    if let Some(remote) = &paths.remote {
        remote.as_ref().map_err(Clone::clone)?;
        disposal::delete_replacement(app, key, replacement.old, first).await?;
    }
    let mut tx = app.pool.begin().await.map_err(error)?;
    let root = locations::root(&mut tx).await?;
    let catalog = locations::paths(&mut tx).await?;
    tx.commit().await.map_err(error)?;
    for (index, local) in paths.local.iter().chain(&paths.cache).enumerate() {
        let object = local.object.as_ref().unwrap();
        if let Some(other) = locations::catalog_overlap(
            &catalog,
            &root,
            &local.path,
            object,
            false,
            Some(replacement.old),
        )? {
            return Err(other);
        }
        let directory = format!(".biblio-replaced-{key}-{index}");
        let local = local.clone();
        let copy = blocking(move || local::IsolatedCopy::reserve(&local, &directory)).await?;
        paths.isolated.push(copy);
    }
    if !paths.isolated.is_empty() {
        save_objects(&app.pool, key, &paths).await?;
    }
    for copy in &paths.isolated {
        let copy = copy.clone();
        if let Err(reason) = blocking(move || copy.stage()).await {
            if let Some(attempt) = load_attempt(&app.pool, key).await? {
                let _ = settle_isolated(app, &attempt, true).await;
            }
            return Err(reason);
        }
    }
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    sqlx::query("DELETE FROM files WHERE id = ?")
        .bind(replacement.old)
        .execute(&mut *tx)
        .await
        .map_err(error)?;
    sqlx::query(
        "UPDATE manual_import_attempts SET replacement_phase = 'removed' WHERE attempt = ?",
    )
    .bind(key)
    .execute(&mut *tx)
    .await
    .map_err(error)?;
    tx.commit().await.map_err(error)?;
    if let Some(attempt) = load_attempt(&app.pool, key).await? {
        let pending = settle_isolated(app, &attempt, false).await?;
        if !pending.is_empty() {
            return Err(format!(
                "The old record was retired. Check the isolated file at {}",
                pending[0].display()
            ));
        }
    }
    sqlx::query("DELETE FROM manual_import_attempts WHERE attempt = ?")
        .bind(key)
        .execute(&app.pool)
        .await
        .map_err(error)?;
    auth.revoke(&app.config_dir).map_err(error)
}

async fn verify_new(
    app: &ServiceState,
    attempt: &Attempt,
    replacement: &ConfirmedReplacement,
) -> Result<(), String> {
    if file_id(&app.pool, &attempt.attempt).await? != Some(replacement.new) {
        return Err("The imported replacement is no longer available".into());
    }
    let path: Option<String> =
        sqlx::query_scalar("SELECT path FROM files WHERE id = ? AND storage_kind = 'local'")
            .bind(replacement.new)
            .fetch_optional(&app.pool)
            .await
            .map_err(error)?;
    let path = path.ok_or("The new copy is no longer stored locally")?;
    let root = locations::root(&mut *app.pool.acquire().await.map_err(error)?).await?;
    let path = path_resolve::to_absolute("local", &path, &root, "");
    let identity: Object = serde_json::from_str(
        attempt
            .final_identity
            .as_deref()
            .ok_or("Missing new copy identity")?,
    )
    .map_err(error)?;
    let size = attempt.artifact_size.ok_or("Missing new copy size")?;
    let sha = attempt
        .artifact_sha256
        .clone()
        .ok_or("Missing new copy checksum")?;
    blocking(move || artifact::verify(disk::open(&path).map_err(error)?, &identity, size, &sha))
        .await
}
