use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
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

#[derive(PartialEq, Eq, Hash)]
enum Location {
    InDirectory(Object, OsString),
    Unavailable(PathBuf),
}

fn location(path: &Path) -> Result<Location, String> {
    probe_location(path).map_err(|error| format!("Cannot verify {}: {error}", path.display()))
}

fn probe_location(path: &Path) -> io::Result<Location> {
    let Some((parent, leaf)) = path.parent().zip(path.file_name()) else {
        return Ok(Location::Unavailable(path.to_owned()));
    };
    if parent.as_os_str().is_empty() {
        return Ok(Location::Unavailable(path.to_owned()));
    }
    match parent.canonicalize().and_then(|path| disk::directory(&path)) {
        Ok(directory) => Ok(Location::InDirectory(
            Object::of(&directory)?,
            disk::name_key(&directory, Path::new(leaf)),
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Location::Unavailable(path.to_owned())),
        Err(error) => Err(error),
    }
}

/// Compare paths even when the leaf itself is missing.
pub(super) fn same_location(a: &Path, b: &Path) -> Result<bool, String> {
    if a == b {
        return Ok(true);
    }
    Ok(location(a)? == location(b)?)
}

pub(super) fn catalog_link_overlap(
    locals: &[LocalPath],
    root: &str,
    source: &Path,
) -> Result<Option<String>, String> {
    let selected = location(source)?;
    for row in locals {
        let path = row.resolve(root);
        if path.as_os_str().is_empty() {
            continue;
        }
        let absolute = std::path::absolute(&path).map_err(|e| e.to_string())?;
        match follows_link(&absolute, &mut PathBuf::new(), &selected, &mut 40) {
            Ok(true) => {
                return Ok(Some(format!(
                    "Book #{} ({}) uses {}",
                    row.id,
                    row.display_name,
                    path.display()
                )));
            }
            Ok(false) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) => {}
            Err(error) => return Err(format!("Cannot verify {}: {error}", path.display())),
        }
    }
    Ok(None)
}

// Resolve targets in order so a link used along the way remains visible.
// Canonicalizing the final path would only give us the file it reaches.
fn follows_link(
    path: &Path,
    resolved: &mut PathBuf,
    selected: &Location,
    links_left: &mut usize,
) -> io::Result<bool> {
    for component in path.components() {
        match component {
            Component::ParentDir => {
                resolved.pop();
            }
            Component::CurDir => {}
            Component::Normal(name) => {
                let entry = resolved.join(name);
                if fs::symlink_metadata(&entry)?.is_symlink() {
                    if probe_location(&entry)? == *selected {
                        return Ok(true);
                    }
                    *links_left = links_left
                        .checked_sub(1)
                        .ok_or_else(|| io::Error::other("Too many symbolic links"))?;
                    if follows_link(&fs::read_link(entry)?, resolved, selected, links_left)? {
                        return Ok(true);
                    }
                } else {
                    resolved.push(name);
                }
            }
            _ => resolved.push(component),
        }
    }
    Ok(false)
}

/// Check recorded locations against the source and inspect directory members where the object now lives.
pub(super) fn catalog_overlap(
    locals: &[LocalPath],
    root: &str,
    source: &Path,
    expected: &Object,
    tree_path: Option<&Path>,
    ignore: Option<i64>,
) -> Result<Option<String>, String> {
    let source_location = location(source)?;
    let mut managed_objects = HashMap::new();
    for entry in locals {
        if Some(entry.id) == ignore {
            continue;
        }
        let actual = entry.resolve(root);
        if actual.as_os_str().is_empty() {
            continue;
        }
        let in_tree = if let Some(tree_path) = tree_path {
            actual.ancestors().try_fold(false, |found, ancestor| {
                Ok::<_, String>(found
                    || same_location(ancestor, source)?
                    || (tree_path != source && same_location(ancestor, tree_path)?))
            })?
        } else {
            false
        };
        let resolved = actual.canonicalize().unwrap_or_else(|_| actual.clone());
        let in_tree = in_tree || tree_path.is_some_and(|path| resolved.starts_with(path));
        let aliases_object = match disk::open(&resolved) {
            Ok(file) => {
                let identity = Object::of(&file).map_err(|e| e.to_string())?;
                if tree_path.is_some() {
                    managed_objects.insert(identity.clone(), (entry, actual.clone()));
                }
                identity == *expected
            }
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
    if let Some(path) = tree_path.filter(|_| !managed_objects.is_empty()) {
        let dir = disk::directory(path).map_err(|e| format!("Cannot verify {}: {e}", path.display()))?;
        expected.check(&dir).map_err(|e| e.to_string())?;
        if let Some((entry, path)) = tree_overlap(dir, &managed_objects, path)? {
            return Ok(Some(format!("{} uses {}", entry.display_name, path.display())));
        }
    }
    Ok(None)
}

fn tree_overlap<'a>(
    root: File,
    managed: &'a HashMap<Object, (&'a LocalPath, PathBuf)>,
    source: &Path,
) -> Result<Option<(&'a LocalPath, &'a Path)>, String> {
    use cap_primitives::fs as cap;
    use crate::commands::file::folder_import::identity::is_link;
    let mut directories = vec![(root, source.to_path_buf())];
    while let Some((directory, path)) = directories.pop() {
        let entries = cap::read_dir(&directory, Path::new("."))
            .map_err(|e| format!("Cannot verify {}: {e}", path.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("Cannot verify {}: {e}", path.display()))?;
            let leaf = entry.file_name();
            let metadata = cap::stat(&directory, Path::new(&leaf), cap::FollowSymlinks::No)
                .map_err(|e| format!("Cannot verify {}: {e}", path.join(&leaf).display()))?;
            if is_link(&metadata) || !(metadata.is_file() || metadata.is_dir()) {
                continue;
            }
            let object = disk::open_at(&directory, Path::new(&leaf))
                .map_err(|e| format!("Cannot verify {}: {e}", path.join(&leaf).display()))?;
            let identity = Object::of(&object).map_err(|e| e.to_string())?;
            if let Some((entry, recorded_path)) = managed.get(&identity) {
                return Ok(Some((entry, recorded_path)));
            }
            if metadata.is_dir() {
                directories.push((object, path.join(leaf)));
            }
        }
    }
    Ok(None)
}

async fn source_reservations(db: &mut SqliteConnection) -> Result<Vec<(PathBuf, bool)>, String> {
    let rows: Vec<(String, bool)> = sqlx::query_as(
        "SELECT source_read_path, 1 FROM manual_import_attempts WHERE mode = 'move' AND file_id IS NULL
         UNION ALL
         SELECT CASE m.relative_path WHEN '' THEN a.source_read_path ELSE a.source_read_path || '/' || m.relative_path END, 0
         FROM manual_import_members m JOIN manual_import_attempts a USING(attempt)
         WHERE a.file_id IS NOT NULL AND m.cleanup_state IN ('pending', 'isolating', 'isolated')
         UNION ALL
         SELECT isolation_path, 1 FROM manual_import_members
         WHERE isolation_path IS NOT NULL AND cleanup_state IN ('isolating', 'isolated')
         UNION ALL SELECT source_path, 1 FROM duplicate_source_disposals
         UNION ALL SELECT isolation_path, 1 FROM duplicate_source_disposals"
    ).fetch_all(db).await.map_err(|error| error.to_string())?;
    Ok(rows.into_iter().map(|(path, tree)| (path.into(), tree)).collect())
}

fn intersects_location(path: &Path, tree: bool, reserved: &Path, reserved_tree: bool) -> Result<bool, String> {
    if same_location(path, reserved)? {
        return Ok(true);
    }
    if reserved_tree {
        for ancestor in path.ancestors().skip(1) {
            if same_location(ancestor, reserved)? {
                return Ok(true);
            }
        }
    }
    if tree {
        for ancestor in reserved.ancestors().skip(1) {
            if same_location(ancestor, path)? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

pub(crate) async fn guard_source_location(pool: &SqlitePool, path: &Path, tree: bool) -> Result<(), String> {
    let mut db = pool.acquire().await.map_err(|error| error.to_string())?;
    check_source_location(&mut db, path, tree).await
}

pub(super) async fn check_source_location(db: &mut SqliteConnection, path: &Path, tree: bool) -> Result<(), String> {
    for (reserved, reserved_tree) in source_reservations(db).await? {
        if intersects_location(path, tree, &reserved, reserved_tree)? {
            return Err(format!("The import operation still uses {}", reserved.display()));
        }
    }
    Ok(())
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
    if old_root != new_root {
        let prospective = Path::new(new_root);
        for (reserved, reserved_tree) in source_reservations(&mut tx).await? {
            if !new_root.is_empty() && intersects_location(prospective, false, &reserved, reserved_tree)? {
                return Err(format!("The import operation still uses {}", reserved.display()));
            }
            for entry in &entries {
                let old = entry.resolve(&old_root);
                let new = entry.resolve(new_root);
                if old != new && intersects_location(&new, false, &reserved, reserved_tree)? {
                    return Err(format!("Cannot move #{} into the reserved import at {}", entry.id, reserved.display()));
                }
            }
        }
    }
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
        let loc = match probe_location(&entry.resolve(&configured)) {
            Ok(loc) => loc,
            Err(error) if error.kind() == io::ErrorKind::NotADirectory => continue,
            // With an unknown alias, leave the paths as recorded and let each book resolve on open.
            Err(_) => return Ok(()),
        };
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
            || probe_location(absolute).ok().and_then(|loc| occupied.get(&loc)).copied() != Some(1)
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
        if !file.metadata().is_ok_and(|metadata| metadata.is_file())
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
    let active = app.import_writer.directories.lock().unwrap().keys().cloned().collect::<Vec<_>>();
    for path in busy.into_iter().map(PathBuf::from).chain(active) {
        if same_location(&old, &path)? {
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
    if old == new {
        return update_category(tx, id, new_name, new_folder).await;
    }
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
    let apply = match (old_matches, new_matches) {
        (true, true) if old == new => true,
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
    if apply && old != new {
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
    }
    if apply {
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
