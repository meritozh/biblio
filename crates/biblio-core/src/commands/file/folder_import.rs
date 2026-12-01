use super::*;
use std::{cmp::Reverse, collections::HashSet, path::Path};

/// True iff every non-hidden direct child of `dir` is an image file
/// AND `dir` contains no subdirectories. Hidden entries are ignored.
fn folder_is_image_leaf(dir: &std::path::Path) -> std::io::Result<bool> {
    use crate::pipeline::archive::{is_ignorable_metadata, is_image_filename};
    let mut saw_image = false;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        // OS-metadata junk (dotfiles, Thumbs.db, desktop.ini) is transparent:
        // a folder of pages plus a stray Thumbs.db is still a comic leaf.
        if is_ignorable_metadata(&name_str) {
            continue;
        }
        let p = entry.path();
        if p.is_dir() {
            return Ok(false);
        }
        if p.is_file() {
            if !is_image_filename(&name_str) {
                return Ok(false);
            }
            saw_image = true;
        }
    }
    Ok(saw_image)
}

/// Recursively enumerate non-hidden files under `dir`. Image-leaf
/// subdirectories collapse to a single directory entry (the comic
/// pipeline zips them on commit). See `list_files_in_folder` for the
/// rationale behind the leaf-only collapse rule.
fn folder_walk(dir: &std::path::Path, out: &mut Vec<String>) -> std::io::Result<()> {
    use crate::pipeline::archive::is_ignorable_metadata;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        // Skip OS-metadata junk so it isn't emitted as a bogus standalone
        // import path (matches the leaf detector's transparency rule).
        if is_ignorable_metadata(&name_str) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            if folder_is_image_leaf(&path)? {
                if let Some(s) = path.to_str() {
                    out.push(s.to_string());
                }
            } else {
                folder_walk(&path, out)?;
            }
        } else if path.is_file() {
            if let Some(s) = path.to_str() {
                out.push(s.to_string());
            }
        }
    }
    Ok(())
}

/// Scan a single folder root using the import-aware walker. Result is
/// sorted so repeated scans produce stable ordering. If the root itself
/// is an image leaf, the root path is the only entry returned.
///
/// `schema` decides folder semantics. Galgame treats the picked folder as
/// ONE unit (a game is an opaque tree of executables/scripts/assets, not a
/// collapsible set of leaves) — it returns `[root]` and never walks or
/// image-leaf-tests, so `file_create` zips the whole directory on commit.
/// Comic/novel keep the image-leaf collapse + recursive walk.
fn scan_folder_root(
    root: &std::path::Path,
    schema: &str,
) -> std::io::Result<Vec<String>> {
    if schema == crate::schema::GALGAME {
        // The picked folder is the game. Don't descend — there's no
        // filesystem signal that would make walking it correct, and the
        // commit step archives the whole tree.
        return Ok(root
            .to_str()
            .map(|s| vec![s.to_string()])
            .unwrap_or_default());
    }
    let mut files = Vec::new();
    if folder_is_image_leaf(root)? {
        if let Some(s) = root.to_str() {
            files.push(s.to_string());
        }
    } else {
        folder_walk(root, &mut files)?;
    }
    files.sort();
    Ok(files)
}

/// Image-folder leaf collapse: a directory whose non-hidden direct
/// children are all image files (and which has no subdirectories) is
/// emitted as a single path. `file_prepare_import` routes such dir
/// paths through the comic pipeline; `file_create` zips them on commit.
/// The walker descends through every other directory, so a
/// `library/[author]/[work]/*.jpg` tree resolves to one comic per
/// `[work]` folder. Multi-level structures like
/// `vol/chapter-1/*.jpg, vol/chapter-2/*.jpg` are split into per-chapter
/// comics — there is no filesystem-only signal that distinguishes
/// sibling chapters of one comic from sibling comics of one author, so
/// this leaf-only rule errs on the side of finer-grained imports.
/// Result is sorted so repeated folder picks produce stable ordering.
pub async fn list_files_in_folder(
    path: String,
    schema_slug: Option<String>,
) -> Result<Vec<String>, String> {
    let root = std::path::Path::new(&path);
    if !root.exists() {
        return Err("PATH_NOT_FOUND".to_string());
    }
    if !root.is_dir() {
        return Err("NOT_A_DIRECTORY".to_string());
    }
    let schema = schema_slug
        .as_deref()
        .unwrap_or(crate::schema::NOVEL)
        .to_ascii_lowercase();
    scan_folder_root(root, &schema).map_err(|e| format!("Failed to scan folder: {e}"))
}

#[derive(Serialize)]
pub struct DropExpansion {
    /// Resolved file paths: standalone files passed through, plus the
    /// recursive contents of every dropped folder (with image-leaf
    /// collapse, matching `list_files_in_folder`).
    pub files: Vec<String>,
    /// Maps each enumerated path to the folder root the user dropped.
    /// Standalone-file drops are absent from this map — they take the
    /// same code path as `FilePicker.handlePickFiles`.
    pub path_folder_roots: std::collections::HashMap<String, String>,
    /// Folder roots that contained no importable entries. Reported so
    /// the UI can surface them, mirroring `FilePicker.handlePickFolder`.
    pub empty_folders: Vec<String>,
}

/// Resolve OS-level drop paths into the same shape `FilePicker` produces.
/// Handles a mixed batch where some paths are files and others are
/// folders — files pass through untouched; folders are walked with the
/// same image-leaf rules as the explicit folder picker. Missing paths
/// are skipped silently (a stale Finder drag can race a filesystem move
/// and a hard error would block the rest of the batch).
pub async fn expand_drop_paths(
    app: Library,
    paths: Vec<String>,
    schema_slug: Option<String>,
) -> Result<DropExpansion, String> {
    let mut files = Vec::new();
    let mut path_folder_roots = std::collections::HashMap::new();
    let mut empty_folders = Vec::new();
    let schema = schema_slug
        .as_deref()
        .unwrap_or(crate::schema::NOVEL)
        .to_ascii_lowercase();

    for raw in paths {
        let p = std::path::Path::new(&raw);
        if !p.exists() {
            continue;
        }
        if p.is_file() {
            files.push(raw);
        } else if p.is_dir() {
            check_import_root(&app, p).await?;
            let scanned = scan_folder_root(p, &schema)
                .map_err(|e| format!("Failed to scan folder {raw}: {e}"))?;
            if scanned.is_empty() {
                empty_folders.push(raw);
                continue;
            }
            for f in scanned {
                path_folder_roots.insert(f.clone(), raw.clone());
                files.push(f);
            }
        }
    }

    Ok(DropExpansion {
        files,
        path_folder_roots,
        empty_folders,
    })
}

pub async fn check_import_root(app: &Library, root: &Path) -> Result<(), String> {
    let Some(storage) = settings::storage_get_path(app.clone())
        .await?
        .filter(|path| !path.is_empty())
    else {
        return Ok(());
    };
    let storage = fs::canonicalize(storage)
        .map_err(|error| format!("Failed to resolve storage path: {error}"))?;
    let root = root.canonicalize()
        .map_err(|error| format!("Failed to resolve folder root: {error}"))?;
    if storage.starts_with(root) {
        return Err("SOURCE_CONTAINS_STORAGE".into());
    }
    Ok(())
}

/// Removes the directories that this import left empty: for each path in
/// `disposed`, its ancestors up to and including `folder_root`, deepest
/// first. Does nothing in Copy mode.
pub async fn import_finalize(
    app: Library,
    folder_root: String,
    disposed: Vec<String>,
) -> Result<(), String> {
    if disposed.is_empty()
        || settings::settings_get(app.clone(), "import_mode".into())
            .await?
            .as_deref()
            == Some("copy")
    {
        return Ok(());
    }

    let root = Path::new(&folder_root);
    let canonical_root = match root.canonicalize() {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("Failed to resolve folder root: {e}")),
    };
    if !canonical_root.is_dir() {
        return Err("FOLDER_ROOT_NOT_A_DIRECTORY".to_string());
    }

    let storage = settings::storage_get_path(app)
        .await?
        .filter(|path| !path.is_empty())
        .map(|path| {
            fs::canonicalize(path).map_err(|e| format!("Failed to resolve storage path: {e}"))
        })
        .transpose()?;

    let mut directories = HashSet::new();
    for source in &disposed {
        directories.extend(
            Path::new(source)
                .ancestors()
                .skip(1)
                .take_while(|dir| dir.starts_with(root)),
        );
    }
    let mut directories: Vec<_> = directories.into_iter().collect();
    directories.sort_unstable_by_key(|dir| Reverse(dir.components().count()));

    for dir in directories {
        let canonical = match dir.canonicalize() {
            Ok(path) => path,
            Err(e) => {
                eprintln!("import_finalize: failed to resolve {}: {e}", dir.display());
                continue;
            }
        };
        if !canonical.starts_with(&canonical_root)
            || storage.as_ref().is_some_and(|storage| {
                storage.starts_with(&canonical) || canonical.starts_with(storage)
            })
        {
            continue;
        }
        if let Err(e) = fs::remove_dir(dir) {
            eprintln!("import_finalize: failed to remove {}: {e}", dir.display());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::test_helpers::Profile,
        schema::{COMIC, NOVEL},
    };

    #[tokio::test]
    async fn expansion_refuses_a_picked_root_containing_storage() {
        let profile = Profile::new().await;
        let root = &profile.sources;
        let storage = root.join("storage");
        let sibling = root.join("new.txt");
        fs::create_dir(&storage).unwrap();
        fs::write(&sibling, b"new book").unwrap();
        settings::settings_set(
            profile.app.clone(),
            "storage_path".into(),
            storage.to_str().unwrap().into(),
        )
        .await
        .unwrap();

        for picked in [root, &storage] {
            let result = expand_drop_paths(
                profile.app.clone(),
                vec![picked.to_str().unwrap().into()],
                Some(NOVEL.into()),
            )
            .await;
            assert_eq!(result.err().as_deref(), Some("SOURCE_CONTAINS_STORAGE"));
        }
        assert_eq!(fs::read(sibling).unwrap(), b"new book");
        assert!(storage.is_dir());
        assert!(profile.trash.put_paths().is_empty());
    }

    #[tokio::test]
    async fn finalize_removes_only_directories_emptied_by_this_import() {
        let profile = Profile::new().await;
        let root = profile.sources.join("selected");
        let emptied = root.join("series/volume");
        let already_empty = root.join("already-empty");
        let metadata_only = root.join("metadata-only");
        for dir in [&emptied, &already_empty, &metadata_only] {
            fs::create_dir_all(dir).unwrap();
        }
        let metadata = metadata_only.join(".DS_Store");
        fs::write(&metadata, b"Finder metadata").unwrap();

        import_finalize(
            profile.app.clone(),
            root.display().to_string(),
            vec![
                emptied.join("book.txt").display().to_string(),
                metadata_only.join("comic").display().to_string(),
            ],
        )
        .await
        .unwrap();

        assert!(!root.join("series").exists());
        assert!(already_empty.is_dir());
        assert_eq!(fs::read(metadata).unwrap(), b"Finder metadata");

        let fully_emptied = profile.sources.join("fully-emptied");
        fs::create_dir_all(fully_emptied.join("series/volume")).unwrap();
        import_finalize(
            profile.app.clone(),
            fully_emptied.display().to_string(),
            vec![
                fully_emptied
                    .join("series/volume/book.txt")
                    .display()
                    .to_string(),
            ],
        )
        .await
        .unwrap();

        assert!(!fully_emptied.exists());
        assert!(profile.sources.is_dir());
    }

    #[tokio::test]
    async fn finalize_after_a_trash_failure_leaves_the_source_tree_intact() {
        let profile = Profile::with_failing_trash().await;
        let category = profile.category(COMIC).await;
        let root = profile.sources.join("selected");
        let source = root.join("series/comic");
        let empty_dir = source.join(".empty-assets");
        fs::create_dir_all(&empty_dir).unwrap();
        fs::write(source.join("page.png"), b"page").unwrap();
        fs::write(source.join(".notes"), b"notes").unwrap();
        let path = source.display().to_string();
        let result = file_create(
            profile.app.clone(),
            path.clone(),
            "Comic".into(),
            Some(category),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert!(!result.source_disposed);
        assert!(result.warning.is_some());

        import_finalize(
            profile.app.clone(),
            root.display().to_string(),
            result.source_disposed.then_some(path).into_iter().collect(),
        )
        .await
        .unwrap();

        assert_eq!(fs::read(source.join("page.png")).unwrap(), b"page");
        assert_eq!(fs::read(source.join(".notes")).unwrap(), b"notes");
        assert!(empty_dir.is_dir());
    }

    #[tokio::test]
    async fn finalize_never_removes_the_storage_folder_or_its_ancestors() {
        let profile = Profile::new().await;
        let root = &profile.sources;
        let storage = root.join("keep/storage");
        let emptied = root.join("emptied");
        fs::create_dir_all(&storage).unwrap();
        fs::create_dir(&emptied).unwrap();
        // The configured path can change after the source is disposed.
        settings::settings_set(
            profile.app.clone(),
            "storage_path".into(),
            storage.display().to_string(),
        )
        .await
        .unwrap();

        import_finalize(
            profile.app.clone(),
            root.display().to_string(),
            vec![
                storage.join("old-book.txt").display().to_string(),
                emptied.join("book.txt").display().to_string(),
            ],
        )
        .await
        .unwrap();

        assert!(!emptied.exists());
        assert!(storage.is_dir());
        assert!(root.join("keep").is_dir());
        assert!(root.is_dir());
    }
}
