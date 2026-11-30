use std::{
    fs::File,
    io::{self, Read},
    path::{Path, PathBuf},
};

use cap_primitives::fs as cap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::{
    CatalogPhase, ImportTarget, RecoveryAction, RecoveryItem, RecoveryState, RecoveryWork,
    authority::{Authority, Stage},
    blocking,
    disk::{self, Object},
    error, locations, path_string, replacement,
};
use crate::{
    commands::file::folder_import::{FileIdentity, SourceCandidate, identity::is_link},
    imports::review::{CatalogConflict, CatalogTitles},
    library::ServiceState,
};

#[derive(Debug, Clone)]
pub(crate) struct DuplicateReview {
    pub title: String,
    pub old: i64,
    pub digest: String,
    pub conflicts: Vec<CatalogConflict>,
    pub source: SourceCandidate,
    pub target: ImportTarget,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
enum Entry {
    File(Object),
    Directory(Object),
    Link(FileIdentity),
}

impl Entry {
    fn read(parent: &File, name: &Path) -> io::Result<Self> {
        let entry = cap::stat(parent, name, cap::FollowSymlinks::No)?;
        if is_link(&entry) {
            return Ok(Self::Link(FileIdentity::from_metadata(&entry)?));
        }
        let file = disk::open_at(parent, name)?;
        let object = Object::of(&file)?;
        Ok(if file.metadata()?.is_dir() {
            Self::Directory(object)
        } else {
            Self::File(object)
        })
    }

    fn check(&self, parent: &File, name: &Path) -> Result<(), String> {
        if Self::read(parent, name).map_err(error)? != *self {
            return Err("The selected source changed. Review the duplicate again".into());
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Locations {
    parent: Object,
    isolation: Object,
}

#[derive(sqlx::FromRow)]
struct Disposal {
    operation: String,
    category_id: i64,
    category_name: String,
    target_directory: String,
    target_volume_identity: String,
    source_path: String,
    source_identity: String,
    source_parent_identity: String,
    isolation_path: String,
    authorization_id: String,
    phase: String,
    platform_receipt: Option<String>,
}

pub(crate) async fn dispose(app: &ServiceState, review: DuplicateReview) -> Result<(), String> {
    let _writer = app.import_writer.lock().await;
    let mut confirmed = review.conflicts;
    confirmed.sort_unstable_by_key(|book| book.id);
    let mut books = Vec::with_capacity(confirmed.len());
    for book in &confirmed {
        books.push(app.book_locks.lock(book.id).await);
    }
    let _position = app.positions.lock().await;
    let mut tx = app.pool.begin().await.map_err(error)?;
    super::check_rules(&mut tx, &review.target).await?;
    let mut current = CatalogTitles::load(&mut tx, review.target.category_id)
        .await?
        .conflicts(&review.title);
    current.sort_unstable_by_key(|book| book.id);
    if current != confirmed
        || !confirmed.iter().any(|book| book.id == review.old)
        || replacement::edit_digest(&mut tx, review.old)
            .await?
            .as_ref()
            != Some(&review.digest)
    {
        return Err("The previous book changed. Review the duplicate again".into());
    }
    let pending: Vec<(String, String)> =
        sqlx::query_as("SELECT source_path, isolation_path FROM duplicate_source_disposals")
            .fetch_all(&mut *tx)
            .await
            .map_err(error)?;
    let catalog = locations::paths(&mut tx).await?;
    let configured = locations::root(&mut tx).await?;
    tx.commit().await.map_err(error)?;
    let previous = confirmed
        .into_iter()
        .map(|book| {
            let path = catalog
                .iter()
                .filter(|row| row.id == book.id && !row.path.is_empty())
                .min_by_key(|row| row.cache)
                .map(|row| row.resolve(&configured))
                .ok_or_else(|| unverified_book(&book, "no local copy to verify"))?;
            Ok((book, path))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let verify = previous.clone();
    let key = Uuid::new_v4();
    let selected = review.source.clone();
    let path = selected.entry_path().to_path_buf();
    let (source, locations, isolation) = blocking(move || {
        verify_previous(&verify)?;
        let (parent, leaf) = disk::parent(&path).map_err(error)?;
        let parent_id = Object::of(&parent).map_err(error)?;
        let entry = Entry::read(&parent, leaf).map_err(error)?;
        match &entry {
            Entry::Link(identity) if selected.link_identity() == Some(*identity) => {
                selected.open_file().map_err(|e| {
                    format!("Cannot verify the selected source: {e}. Review the duplicate again")
                })?;
                if let Some(reason) = locations::catalog_link_overlap(&catalog, &configured, &path)?
                {
                    return Err(reason);
                }
            }
            Entry::Directory(object) | Entry::File(object) => {
                if selected.link_identity().is_some() {
                    return Err("The selected link changed. Review the duplicate again".into());
                }
                let file = match entry {
                    Entry::Directory(_) => {
                        selected.check_directory().map_err(error)?;
                        disk::directory(&path).map_err(error)?
                    }
                    _ => selected.open_file().map_err(error)?,
                };
                object.check(&file).map_err(error)?;
                if let Some(reason) = locations::catalog_overlap(
                    &catalog,
                    &configured,
                    &path,
                    object,
                    matches!(entry, Entry::Directory(_)).then_some(path.as_path()),
                    None,
                )? {
                    return Err(reason);
                }
            }
            _ => return Err("The selected source changed. Review the duplicate again".into()),
        }
        for (source, isolation) in pending {
            if [&source, &isolation]
                .iter()
                .any(|pending| path.starts_with(pending) || Path::new(pending).starts_with(&path))
            {
                return Err(format!("Check the interrupted source disposal at {source}"));
            }
        }
        let sibling = format!(".biblio-duplicate-{key}");
        let directory = disk::create_dir(&parent, Path::new(&sibling), true).map_err(error)?;
        disk::sync(&parent).map_err(error)?;
        let isolation = path.with_file_name(sibling).join(leaf);
        let locations = Locations {
            parent: parent_id,
            isolation: Object::of(&directory).map_err(error)?,
        };
        Ok((entry, locations, isolation))
    })
    .await?;
    let auth = Authority::issue(&app.config_dir, key, Stage::DisposeDuplicate).map_err(error)?;
    let expected_dir = match review.target.directory_object.as_ref() {
        Some(dir) => serde_json::to_string(dir).map_err(error)?,
        None => "null".into(),
    };
    sqlx::query("INSERT INTO duplicate_source_disposals
        (operation, category_id, category_name, storage_root, target_directory, target_volume_identity,
         target_directory_identity, source_path, source_identity, source_parent_identity, source_volume_identity,
         isolation_path, old_file_id, old_edit_digest, authorization_id, phase)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'prepared')")
        .bind(key.to_string()).bind(review.target.category_id).bind(&review.target.category_name)
        .bind(path_string(&review.target.storage_root)?).bind(path_string(&review.target.directory)?)
        .bind(serde_json::to_string(&review.target.volume).map_err(error)?).bind(expected_dir)
        .bind(path_string(review.source.entry_path())?).bind(serde_json::to_string(&source).map_err(error)?)
        .bind(serde_json::to_string(&locations).map_err(error)?)
        .bind(serde_json::to_string(&locations.parent.volume).map_err(error)?)
        .bind(path_string(&isolation)?).bind(review.old).bind(review.digest).bind(auth.id())
        .execute(&app.pool).await.map_err(error)?;
    let original = review.source.entry_path().to_path_buf();
    let isolated = isolation.clone();
    let expected = source.clone();
    let private_identity = locations.isolation.clone();
    blocking(move || {
        let (parent, leaf) = disk::parent(&original).map_err(error)?;
        locations.parent.check(&parent).map_err(error)?;
        let (private, name) = disk::parent(&isolated).map_err(error)?;
        locations.isolation.check(&private).map_err(error)?;
        source.check(&parent, leaf)?;
        disk::rename_exclusive(&parent, leaf, &private, name).map_err(error)?;
        disk::sync(&parent).map_err(error)?;
        disk::sync(&private).map_err(error)?;
        if let Err(reason) = source.check(&private, name) {
            let _ = disk::rename_exclusive(&private, name, &parent, leaf);
            disk::sync(&parent).map_err(error)?;
            disk::sync(&private).map_err(error)?;
            return Err(reason);
        }
        Ok(())
    })
    .await?;
    sqlx::query("UPDATE duplicate_source_disposals SET phase = 'isolated' WHERE operation = ?")
        .bind(key.to_string())
        .execute(&app.pool)
        .await
        .map_err(error)?;
    #[cfg(test)]
    super::tests::checkpoint("duplicate-isolated", app, Some(&isolation)).await;
    #[cfg(feature = "native-import-acceptance")]
    crate::imports::acceptance::wait(app, "duplicate-isolated", &isolation).await;
    let isolated = isolation.clone();
    #[cfg(test)]
    let fake = app.test_platform_disposal.lock().unwrap().clone();
    let recheck = blocking(move || {
        let (private, name) = disk::parent(&isolated).map_err(error)?;
        private_identity.check(&private).map_err(error)?;
        expected.check(&private, name)?;
        if let Err(reason) = verify_previous(&previous) {
            return Ok(Some(reason));
        }
        #[cfg(test)]
        if let Some(fake) = fake {
            return fake(&isolated).map(|()| None);
        }
        crate::commands::file::delete_move::trash_source(&isolated).map(|()| None)
    })
    .await?;
    if let Some(reason) = recheck {
        if let Some(row) = load(app, &key.to_string()).await? {
            settle(app, &row, &auth)
                .await
                .map_err(|error| format!("{reason}. {error}"))?;
        }
        return Err(reason);
    }
    sqlx::query("UPDATE duplicate_source_disposals SET phase = 'handed-off', platform_receipt = 'accepted' WHERE operation = ?")
        .bind(key.to_string()).execute(&app.pool).await.map_err(error)?;
    if let Some(row) = load(app, &key.to_string()).await? {
        let _ = settle(app, &row, &auth).await?;
    }
    Ok(())
}

fn verify_previous(books: &[(CatalogConflict, PathBuf)]) -> Result<(), String> {
    for (book, path) in books {
        let readable = || {
            let mut file = disk::open(&path.canonicalize()?)?;
            if !file.metadata()?.is_file() {
                return Err(io::Error::other("expected a regular file"));
            }
            file.read(&mut [0; 1])?;
            Ok(())
        };
        readable().map_err(|error| unverified_book(book, format_args!("{}: {error}", path.display())))?;
    }
    Ok(())
}

fn unverified_book(book: &CatalogConflict, reason: impl std::fmt::Display) -> String {
    format!(
        "Cannot verify book #{} ({}): {reason}. Review the duplicate again",
        book.id, book.display_name
    )
}

async fn load(app: &ServiceState, key: &str) -> Result<Option<Disposal>, String> {
    sqlx::query_as("SELECT * FROM duplicate_source_disposals WHERE operation = ?")
        .bind(key)
        .fetch_optional(&app.pool)
        .await
        .map_err(error)
}

pub(super) async fn recover(
    app: &ServiceState,
    key: Option<Uuid>,
) -> Result<Vec<RecoveryItem>, String> {
    let _position = app.positions.lock().await;
    let rows = if let Some(key) = key {
        load(app, &key.to_string()).await?.into_iter().collect()
    } else {
        sqlx::query_as("SELECT * FROM duplicate_source_disposals ORDER BY rowid")
            .fetch_all(&app.pool)
            .await
            .map_err(error)?
    };
    let mut results = Vec::new();
    for row in rows {
        let attempt = Uuid::parse_str(&row.operation).map_err(error)?;
        let source = PathBuf::from(&row.source_path);
        let isolation = PathBuf::from(&row.isolation_path);
        let inspected = match Authority::inspect(&app.config_dir, attempt, &row.authorization_id) {
            Ok(auth) if auth.stage() == Stage::DisposeDuplicate => settle(app, &row, &auth).await,
            _ => Err("This profile has no authority to restore the isolated source".into()),
        };
        let (state, actions, remaining) = match inspected {
            Ok(None) => continue,
            Ok(Some(state)) => (state, Vec::new(), Vec::new()),
            Err(reason) => {
                let state = if source
                    .parent()
                    .is_some_and(|parent| disk::directory(parent).is_err())
                {
                    RecoveryState::WaitingForVolume(source.clone())
                } else {
                    RecoveryState::NeedsInspection {
                        paths: vec![source.clone(), isolation.clone()],
                        reason,
                    }
                };
                (
                    state,
                    vec![RecoveryAction::CheckAgain, RecoveryAction::InspectPaths],
                    vec![
                        RecoveryWork::RestoreSource(source.clone()),
                        RecoveryWork::InspectIsolatedSource(isolation),
                    ],
                )
            }
        };
        results.push(RecoveryItem {
            attempt,
            category_id: row.category_id,
            category_name: row.category_name,
            source,
            target_volume: serde_json::from_str(&row.target_volume_identity).map_err(error)?,
            target_directory: row.target_directory.into(),
            catalog: CatalogPhase::NoRecordExpected,
            remaining,
            actions,
            state,
        });
    }
    Ok(results)
}

async fn settle(
    app: &ServiceState,
    row: &Disposal,
    auth: &Authority,
) -> Result<Option<RecoveryState>, String> {
    let accepted = row.platform_receipt.as_deref() == Some("accepted") && row.phase == "handed-off";
    let source = PathBuf::from(&row.source_path);
    let isolation = PathBuf::from(&row.isolation_path);
    let location: Locations = serde_json::from_str(&row.source_parent_identity).map_err(error)?;
    let expected: Entry = serde_json::from_str(&row.source_identity).map_err(error)?;
    let result = blocking(move || {
        let (parent, leaf) = disk::parent(&source).map_err(error)?;
        location.parent.check(&parent).map_err(error)?;
        let (private, name) = match disk::parent(&isolation) {
            Ok(pair) => pair,
            Err(error) if error.kind() == io::ErrorKind::NotFound && accepted => return Ok(None),
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && expected.check(&parent, leaf).is_ok() =>
            {
                return Ok(Some(RecoveryState::SourceRestored));
            }
            Err(e) => return Err(error(e)),
        };
        location.isolation.check(&private).map_err(error)?;
        let result = match Entry::read(&private, name) {
            Ok(found) if found == expected && !accepted => {
                disk::rename_exclusive(&private, name, &parent, leaf).map_err(|e| {
                    format!(
                        "Could not restore {} from {}: {e}",
                        source.display(),
                        isolation.display()
                    )
                })?;
                disk::sync(&parent).map_err(error)?;
                disk::sync(&private).map_err(error)?;
                Some(RecoveryState::SourceRestored)
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound && accepted => None,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound && expected.check(&parent, leaf).is_ok() =>
            {
                Some(RecoveryState::SourceRestored)
            }
            _ => {
                return Err(format!(
                    "The isolated source at {} could not be verified",
                    isolation.display()
                ));
            }
        };
        let dir = isolation
            .parent()
            .and_then(Path::file_name)
            .map(Path::new)
            .ok_or("Invalid isolation path")?;
        cap::remove_dir(&parent, dir).map_err(error)?;
        disk::sync(&parent).map_err(error)?;
        Ok(result)
    })
    .await?;
    sqlx::query("DELETE FROM duplicate_source_disposals WHERE operation = ?")
        .bind(&row.operation)
        .execute(&app.pool)
        .await
        .map_err(error)?;
    auth.revoke(&app.config_dir).map_err(error)?;
    Ok(result)
}
