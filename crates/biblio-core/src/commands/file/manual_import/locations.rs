use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs::File,
    io,
    path::{Path, PathBuf},
};

use sqlx::{SqliteConnection, SqlitePool};
use uuid::Uuid;

use super::{
    authority::{Authority, Stage},
    disk::{self, Object},
};
use crate::{library::ServiceState, path_resolve};

#[derive(Debug, sqlx::FromRow)]
pub(super) struct LocalPath {
    pub id: i64,
    pub display_name: String,
    pub path: String,
    pub cache: bool,
}

impl LocalPath {
    pub fn resolve(&self, root: &str) -> PathBuf {
        path_resolve::to_absolute("local", &self.path, root, "")
    }

    async fn change(&self, tx: &mut SqliteConnection, path: &Path) -> Result<(), String> {
        let sql = if self.cache {
            "UPDATE files SET local_cache_path = ? WHERE id = ?"
        } else {
            "UPDATE files SET path = ? WHERE id = ?"
        };
        sqlx::query(sql)
            .bind(path.to_str().ok_or("Invalid local path")?)
            .bind(self.id)
            .execute(tx)
            .await
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}

pub(super) async fn paths(db: &mut SqliteConnection) -> Result<Vec<LocalPath>, String> {
    sqlx::query_as(
        "SELECT id, display_name, path, 0 AS cache FROM files WHERE COALESCE(storage_kind, 'local') = 'local'
         UNION ALL
         SELECT id, display_name, local_cache_path, 1 AS cache FROM files WHERE local_cache_path IS NOT NULL",
    )
    .fetch_all(db).await.map_err(|e| e.to_string())
}

pub(super) async fn root(db: &mut SqliteConnection) -> Result<String, String> {
    Ok(
        sqlx::query_scalar::<_, String>(
            "SELECT value FROM app_settings WHERE key = 'storage_path'",
        )
        .fetch_optional(db)
        .await
        .map_err(|e| e.to_string())?
        .unwrap_or_default(),
    )
}

pub(super) async fn reserved_paths(
    db: &mut SqliteConnection,
    skip: &str,
) -> Result<Vec<String>, String> {
    sqlx::query_scalar("SELECT final_path FROM manual_import_attempts WHERE attempt <> ? AND final_path IS NOT NULL")
        .bind(skip).fetch_all(db).await.map_err(|e| e.to_string())
}

fn parent_if_present(path: &Path) -> Result<Option<(File, &Path)>, String> {
    let Some(parent) = path.parent() else {
        return Ok(None);
    };
    let Some(name) = path.file_name() else {
        return Ok(None);
    };
    if parent.as_os_str().is_empty() {
        return Ok(None);
    }
    match parent
        .canonicalize()
        .and_then(|path| disk::directory(&path))
    {
        Ok(dir) => Ok(Some((dir, Path::new(name)))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Cannot verify {}: {error}", path.display())),
    }
}

#[derive(PartialEq, Eq, Hash)]
enum Location {
    InDirectory(Object, OsString),
    Unavailable(PathBuf),
}

fn location(path: &Path) -> Result<Location, String> {
    let Some((directory, leaf)) = parent_if_present(path)? else {
        return Ok(Location::Unavailable(path.to_owned()));
    };
    let parent = Object::of(&directory).map_err(|e| e.to_string())?;
    Ok(Location::InDirectory(
        parent,
        disk::name_key(&directory, leaf),
    ))
}

/// Compare paths even when the leaf itself is missing.
pub(super) fn same_location(a: &Path, b: &Path) -> Result<bool, String> {
    if a == b {
        return Ok(true);
    }
    Ok(location(a)? == location(b)?)
}

pub(super) fn catalog_overlap(
    locals: &[LocalPath],
    root: &str,
    source: &Path,
    expected: &Object,
    tree: bool,
    ignore: Option<i64>,
) -> Result<Option<String>, String> {
    let source_location = location(source)?;
    for entry in locals {
        if Some(entry.id) == ignore {
            continue;
        }
        let actual = entry.resolve(root);
        if actual.as_os_str().is_empty() {
            continue;
        }
        let in_tree = tree
            && actual.ancestors().try_fold(false, |found, ancestor| {
                if found {
                    Ok(true)
                } else {
                    same_location(ancestor, source)
                }
            })?;
        let resolved = actual.canonicalize().unwrap_or_else(|_| actual.clone());
        let aliases_object = match disk::open(&resolved) {
            Ok(file) => Object::of(&file).map_err(|e| e.to_string())? == *expected,
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) if in_tree || resolved.starts_with(source) => {
                return Err(format!("Cannot verify {}: {e}", actual.display()));
            }
            Err(_) => false,
        };
        if in_tree
            || resolved.starts_with(source)
            || location(&actual)? == source_location
            || aliases_object
        {
            return Ok(Some(format!(
                "{} uses {}",
                entry.display_name,
                actual.display()
            )));
        }
    }
    Ok(None)
}

pub(crate) async fn save_root(app: &ServiceState, new_root: &str) -> Result<(), String> {
    let _position = app.positions.lock().await;
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|e| e.to_string())?;
    let old_root = root(&mut tx).await?;
    if old_root != new_root {
        let unchecked: Vec<String> =
            sqlx::query_scalar("SELECT old_path FROM category_directory_renames")
                .fetch_all(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        for path in unchecked {
            if let Some(parent) = Path::new(&path).parent()
                && same_location(parent, Path::new(&old_root))?
            {
                return Err(format!(
                    "Check the interrupted category rename at {path} before saving a new root"
                ));
            }
        }
    }
    let entries = paths(&mut tx).await?;
    let reservations: Vec<(String, Option<i64>)> = sqlx::query_as(
        "SELECT final_path, file_id FROM manual_import_attempts WHERE final_path IS NOT NULL",
    )
    .fetch_all(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    let mut reserved = HashMap::new();
    for (path, owner) in reservations {
        reserved.insert(location(Path::new(&path))?, owner);
    }
    let mut effective = entries
        .iter()
        .map(|row| row.resolve(new_root))
        .collect::<Vec<_>>();
    let mut pin = vec![false; entries.len()];
    let proposed = effective
        .iter()
        .map(|p| location(p))
        .collect::<Result<Vec<_>, _>>()?;
    let mut planned = HashMap::new();
    for (i, key) in proposed.iter().enumerate() {
        if let Some(j) = planned.insert(key, i) {
            pin[i] = true;
            pin[j] = true;
        }
        if reserved
            .get(key)
            .is_some_and(|owner| *owner != Some(entries[i].id))
        {
            pin[i] = true;
        }
    }
    for (i, row) in entries.iter().enumerate().filter(|(i, _)| pin[*i]) {
        let previous = row.resolve(&old_root);
        let verified = previous
            .canonicalize()
            .map_err(|e| format!("Cannot preserve #{} at {}: {e}", row.id, previous.display()))?;
        let file = disk::open(&verified)
            .map_err(|e| format!("Cannot preserve #{} at {}: {e}", row.id, verified.display()))?;
        if !file.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err(format!(
                "Cannot verify the book #{} at {}",
                row.id,
                verified.display()
            ));
        }
        let identity = Object::of(&file).map_err(|e| e.to_string())?;
        let rechecked = previous
            .canonicalize()
            .and_then(|path| disk::open(&path))
            .map_err(|e| format!("Cannot preserve #{} at {}: {e}", row.id, previous.display()))?;
        identity.check(&rechecked).map_err(|e| e.to_string())?;
        effective[i] = if Path::new(&row.path).is_absolute() {
            previous
        } else {
            verified
        };
    }
    let mut seen = HashMap::new();
    for (i, path) in effective.iter().enumerate() {
        let key = location(path)?;
        if let Some(j) = seen.insert(key, i) {
            return Err(format!(
                "Conflicting paths for #{} and #{} at {}",
                entries[i].id,
                entries[j].id,
                path.display()
            ));
        }
        if reserved
            .get(&location(path)?)
            .is_some_and(|owner| *owner != Some(entries[i].id))
        {
            return Err(format!(
                "Conflicting import reservation for #{} at {}",
                entries[i].id,
                path.display()
            ));
        }
        if pin[i] && !Path::new(&entries[i].path).is_absolute() {
            entries[i].change(&mut tx, path).await?;
        }
    }
    sqlx::query("INSERT OR REPLACE INTO app_settings (key, value) VALUES ('storage_path', ?)")
        .bind(new_root)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

pub(super) async fn relativize(db: &mut SqliteConnection, ids: HashSet<i64>) -> Result<(), String> {
    if ids.is_empty() {
        return Ok(());
    }
    let configured = root(db).await?;
    let Ok(current) = Path::new(&configured).canonicalize() else {
        return Ok(());
    };
    let entries = paths(db).await?;
    let mut occupied = HashMap::new();
    let mut stored = entries
        .iter()
        .map(|entry| entry.path.clone())
        .collect::<HashSet<_>>();
    for entry in &entries {
        let loc = location(&entry.resolve(&configured))?;
        *occupied.entry(loc).or_insert(0) += 1;
    }
    for row in entries.iter().filter(|entry| {
        !entry.cache && ids.contains(&entry.id) && Path::new(&entry.path).is_absolute()
    }) {
        let absolute = Path::new(&row.path);
        let Ok(relative) = absolute.strip_prefix(&current) else {
            continue;
        };
        let Some(name) = relative.to_str() else {
            continue;
        };
        if name.is_empty()
            || stored.contains(name)
            || occupied.get(&location(absolute)?).copied() != Some(1)
        {
            continue;
        }
        let resolved = Path::new(&configured).join(relative);
        let Ok(file) = disk::open(absolute) else {
            continue;
        };
        let Ok(rebased) = resolved.canonicalize().and_then(|path| disk::open(&path)) else {
            continue;
        };
        if !file.metadata().map_err(|e| e.to_string())?.is_file()
            || Object::of(&file)
                .and_then(|identity| identity.check(&rebased))
                .is_err()
        {
            continue;
        }
        row.change(db, relative).await?;
        stored.insert(name.to_owned());
    }
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Rename {
    operation: String,
    category_id: i64,
    old_name: String,
    new_name: String,
    old_path: String,
    new_path: String,
    directory_identity: String,
    authorization_id: String,
}

pub(crate) async fn rename_category(
    app: &ServiceState,
    id: i64,
    old_name: &str,
    new_name: &str,
    old_folder: &str,
    new_folder: &str,
) -> Result<(), String> {
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|e| e.to_string())?;
    let duplicate: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE name = ? AND id <> ?)")
            .bind(new_name)
            .bind(id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    if duplicate {
        return Err("CATEGORY_NAME_EXISTS".into());
    }
    let configured = root(&mut tx).await?;
    if configured.is_empty() {
        return update_category(tx, id, new_name, new_folder).await;
    }
    let root = Path::new(&configured)
        .canonicalize()
        .map_err(|e| format!("Storage path unavailable: {e}"))?;
    let old = root.join(disk::leaf(Path::new(old_folder)).map_err(|e| e.to_string())?);
    let new = root.join(disk::leaf(Path::new(new_folder)).map_err(|e| e.to_string())?);
    let busy: Vec<String> =
        sqlx::query_scalar("SELECT target_directory FROM manual_import_attempts")
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    for path in busy {
        if same_location(&old, Path::new(&path))? {
            return Err(format!(
                "Finish the import at {} before renaming this category",
                old.display()
            ));
        }
    }
    let already_pending: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM category_directory_renames WHERE category_id = ?)",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    if already_pending {
        return Err("The previous category rename is awaiting verification".into());
    }
    let existing = match disk::open(&old) {
        Ok(existing) if existing.metadata().map_err(|e| e.to_string())?.is_dir() => existing,
        Ok(_) => return Err(format!("{} is not a directory", old.display())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return update_category(tx, id, new_name, new_folder).await;
        }
        Err(e) => return Err(format!("Cannot open {}: {e}", old.display())),
    };
    let identity = Object::of(&existing).map_err(|e| e.to_string())?;
    let operation = Uuid::new_v4();
    let auth = Authority::issue(&app.config_dir, operation, Stage::RenameCategory)
        .map_err(|e| e.to_string())?;
    let rename = Rename {
        operation: operation.to_string(),
        category_id: id,
        old_name: old_name.into(),
        new_name: new_name.into(),
        old_path: old.to_str().ok_or("Invalid category directory")?.into(),
        new_path: new.to_str().ok_or("Invalid category directory")?.into(),
        directory_identity: serde_json::to_string(&identity).map_err(|e| e.to_string())?,
        authorization_id: auth.id(),
    };
    sqlx::query("INSERT INTO category_directory_renames (operation, category_id, old_name, new_name, old_path, new_path, volume_identity, directory_identity, authorization_id, phase) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, 'prepared')")
        .bind(&rename.operation).bind(id).bind(old_name).bind(new_name).bind(&rename.old_path).bind(&rename.new_path)
        .bind(serde_json::to_string(&identity.volume).map_err(|e| e.to_string())?)
        .bind(&rename.directory_identity).bind(&rename.authorization_id)
        .execute(&mut *tx).await.map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;

    resolve_rename(app, rename, auth, true).await
}

async fn update_category(
    mut tx: sqlx::Transaction<'_, sqlx::Sqlite>,
    id: i64,
    name: &str,
    folder: &str,
) -> Result<(), String> {
    sqlx::query("UPDATE categories SET name = ?, folder_name = ? WHERE id = ?")
        .bind(name)
        .bind(folder)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())
}

async fn resolve_rename(
    app: &ServiceState,
    rename: Rename,
    auth: Authority,
    start: bool,
) -> Result<(), String> {
    let expected: Object =
        serde_json::from_str(&rename.directory_identity).map_err(|e| e.to_string())?;
    let old = Path::new(&rename.old_path);
    let new = Path::new(&rename.new_path);
    let (parent, old_leaf) = disk::parent(old).map_err(|e| e.to_string())?;
    let new_leaf = new
        .file_name()
        .map(Path::new)
        .ok_or("Invalid new category directory")?;
    if new.parent() != old.parent() {
        return Err("Category directory is outside its old parent".into());
    }
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(|e| e.to_string())?;
    let current: String = sqlx::query_scalar("SELECT name FROM categories WHERE id = ?")
        .bind(rename.category_id)
        .fetch_one(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    if current != rename.old_name {
        return Err("Category changed during rename".into());
    }
    let duplicate: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM categories WHERE name = ? AND id <> ?)")
            .bind(&rename.new_name)
            .bind(rename.category_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    if duplicate {
        return Err("CATEGORY_NAME_EXISTS".into());
    }
    let old_matches = disk::open_at(&parent, old_leaf)
        .and_then(|file| expected.check(&file))
        .is_ok();
    let new_matches = disk::open_at(&parent, new_leaf)
        .and_then(|file| expected.check(&file))
        .is_ok();
    let mut failure = None;
    let moved = match (old_matches, new_matches) {
        (true, false) if start => {
            match disk::rename_exclusive(&parent, old_leaf, &parent, new_leaf) {
                Ok(()) => {
                    disk::sync(&parent).map_err(|e| e.to_string())?;
                    expected
                        .check(&disk::open_at(&parent, new_leaf).map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                    #[cfg(test)]
                    super::tests::checkpoint("renamed", app, None).await;
                    true
                }
                Err(e) => {
                    failure = Some(format!(
                        "Cannot rename {} to {}: {e}",
                        old.display(),
                        new.display()
                    ));
                    false
                }
            }
        }
        (true, false) => false,
        (false, true) => {
            disk::sync(&parent).map_err(|e| e.to_string())?;
            true
        }
        _ => {
            return Err(format!(
                "Cannot verify category directory at {} or {}",
                old.display(),
                new.display()
            ));
        }
    };
    if moved {
        let configured = root(&mut tx).await?;
        let entries = paths(&mut tx).await?;
        for entry in &entries {
            let resolved = entry.resolve(&configured);
            let mut affected = None;
            for prefix in resolved.ancestors() {
                if same_location(prefix, old)? {
                    affected = Some(resolved.strip_prefix(prefix).map_err(|e| e.to_string())?);
                    break;
                }
            }
            if let Some(relative) = affected {
                let destination = if Path::new(&entry.path).is_absolute() {
                    new.join(relative)
                } else {
                    new_leaf.join(relative)
                };
                entry.change(&mut tx, &destination).await?;
            }
        }
        sqlx::query("UPDATE categories SET name = ?, folder_name = ? WHERE id = ?")
            .bind(&rename.new_name)
            .bind(new_leaf.to_str().ok_or("Invalid path")?)
            .bind(rename.category_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    sqlx::query("DELETE FROM category_directory_renames WHERE operation = ?")
        .bind(&rename.operation)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;
    auth.revoke(&app.config_dir).map_err(|e| e.to_string())?;
    failure.map_or(Ok(()), Err)
}

pub(crate) async fn recover_renames(app: &ServiceState) -> Result<(), String> {
    let pending: Vec<Rename> = sqlx::query_as("SELECT * FROM category_directory_renames")
        .fetch_all(&app.pool)
        .await
        .map_err(|e| e.to_string())?;
    for row in pending {
        let attempt = Uuid::parse_str(&row.operation).map_err(|e| e.to_string())?;
        if let Ok(auth) = Authority::inspect(&app.config_dir, attempt, &row.authorization_id)
            && auth.stage() == Stage::RenameCategory
            && let Err(error) = resolve_rename(app, row, auth, false).await
        {
            eprintln!("Category rename awaits verification: {error}");
        }
    }
    Ok(())
}

pub(super) async fn check_pending_rename(pool: &SqlitePool, target: &Path) -> Result<(), String> {
    let paths: Vec<(String, String)> =
        sqlx::query_as("SELECT old_path, new_path FROM category_directory_renames")
            .fetch_all(pool)
            .await
            .map_err(|e| e.to_string())?;
    for (old, new) in paths {
        if same_location(target, Path::new(&old))? || same_location(target, Path::new(&new))? {
            return Err(format!(
                "The category directory at {} awaits verification",
                target.display()
            ));
        }
    }
    Ok(())
}
