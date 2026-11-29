mod identity;
mod scan;

pub use identity::FileIdentity;
pub use scan::{
    DirectoryInventory, DirectoryMember, DirectoryMemberKind, ImportMode, ScanSkip, ScanSkipReason,
    SourceCandidate, SourceScan, scan_sources,
};
pub(crate) use scan::{directory_inventory, scan_for_target, source_footprint, storage_identity};

use super::*;

pub async fn list_files_in_folder(
    path: String,
    schema_slug: Option<String>,
) -> Result<Vec<String>, String> {
    tokio::task::spawn_blocking(move || {
        let root = PathBuf::from(path);
        if !root.exists() {
            return Err("PATH_NOT_FOUND".into());
        }
        if !root.is_dir() {
            return Err("NOT_A_DIRECTORY".into());
        }
        let scanned = scan::expand_legacy(vec![root], schema_slug.as_deref())
            .pop()
            .expect("one result per selected root");
        if let Some(error) = scanned.skipped.iter().find_map(|skip| match &skip.reason {
            ScanSkipReason::ReadFailed(error) => Some(error),
            _ => None,
        }) {
            return Err(format!("Failed to scan folder: {error}"));
        }
        Ok(scanned
            .candidates
            .iter()
            .filter_map(|source| source.path().to_str().map(str::to_owned))
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct DropExpansion {
    pub files: Vec<String>,
    /// Selected directory root for each path found during expansion.
    pub path_folder_roots: std::collections::HashMap<String, String>,
    pub empty_folders: Vec<String>,
}

pub async fn expand_drop_paths(
    paths: Vec<String>,
    schema_slug: Option<String>,
) -> Result<DropExpansion, String> {
    tokio::task::spawn_blocking(move || {
        let mut expansion = DropExpansion {
            files: Vec::new(),
            path_folder_roots: std::collections::HashMap::new(),
            empty_folders: Vec::new(),
        };
        let paths = paths.into_iter().map(PathBuf::from).collect();
        for result in scan::expand_legacy(paths, schema_slug.as_deref()) {
            for candidate in result.candidates {
                let Some(path) = candidate.path().to_str() else {
                    continue;
                };
                if let Some(root) = candidate.folder_root().and_then(|root| root.to_str()) {
                    expansion.path_folder_roots.insert(path.into(), root.into());
                }
                expansion.files.push(path.into());
            }
            if result.skipped.iter().any(|item| {
                item.path == result.root && item.reason == ScanSkipReason::EmptyDirectory
            }) && let Some(root) = result.root.to_str()
            {
                expansion.empty_folders.push(root.into());
            }
        }
        expansion
    })
    .await
    .map_err(|e| e.to_string())
}

/// Post-commit cleanup for folder imports. Called by the frontend after
/// every per-file `file_create` in the batch succeeds.
///
/// Behavior:
/// - No-op when `had_folder_imports` is false (pure-archive folder picks
///   keep their picked root untouched, matching pre-feature behavior).
/// - No-op when `import_mode` is `'copy'` (copy semantics keep originals).
/// - Refuses to touch anything inside `storage_path` (defense in depth).
/// - Walks `folder_root` bottom-up and removes empty subdirectories.
///   If after the walk the root itself is empty, removes it. If
///   non-empty (the user had stray non-image files), leaves it alone
///   and logs to stderr — the import already succeeded; cleanup is
///   best-effort and never fails the call.
pub async fn import_finalize(
    app: Library,
    folder_root: String,
    had_folder_imports: bool,
) -> Result<(), String> {
    if !had_folder_imports {
        return Ok(());
    }

    let pool = app.pool.clone();

    let import_mode: Option<(String,)> =
        sqlx::query_as("SELECT value FROM app_settings WHERE key = 'import_mode'")
            .fetch_optional(&pool)
            .await
            .map_err(|e| e.to_string())?;
    if import_mode.map(|(v,)| v == "copy").unwrap_or(false) {
        return Ok(());
    }

    let root = PathBuf::from(&folder_root);
    if !root.exists() {
        // file_create already removed every leaf; nothing to do.
        return Ok(());
    }
    if !root.is_dir() {
        return Err("FOLDER_ROOT_NOT_A_DIRECTORY".to_string());
    }

    // Defense in depth: never recurse into anything under storage_path.
    let storage_path: Option<(String,)> =
        sqlx::query_as("SELECT value FROM app_settings WHERE key = 'storage_path'")
            .fetch_optional(&pool)
            .await
            .map_err(|e| e.to_string())?;
    if let Some((sp,)) = storage_path {
        if !sp.is_empty() {
            let storage_canonical = std::path::Path::new(&sp)
                .canonicalize()
                .map_err(|e| format!("Failed to resolve storage path: {e}"))?;
            let root_canonical = root
                .canonicalize()
                .map_err(|e| format!("Failed to resolve folder root: {e}"))?;
            if root_canonical.starts_with(&storage_canonical) {
                return Err("FOLDER_ROOT_INSIDE_STORAGE".to_string());
            }
        }
    }

    /// True iff `dir` recursively contains no real content — only
    /// OS-metadata junk. Dotfiles (`.DS_Store`, `.localized`, …) plus
    /// Windows Explorer junk (`Thumbs.db`, `desktop.ini`) are transparent:
    /// the OS seeds them everywhere it's been opened, and they would
    /// otherwise block cleanup of folders that are otherwise empty after
    /// `file_create` removed the leaf source dirs. Mirrors the
    /// `is_ignorable_metadata` convention used by `folder_is_image_leaf`
    /// and `folder_walk`.
    fn has_only_ignorable_content(dir: &std::path::Path) -> std::io::Result<bool> {
        use crate::pipeline::archive::is_ignorable_metadata;
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if is_ignorable_metadata(&name_str) {
                continue;
            }
            let p = entry.path();
            if p.is_dir() {
                if !has_only_ignorable_content(&p)? {
                    return Ok(false);
                }
            } else {
                return Ok(false);
            }
        }
        Ok(true)
    }

    match has_only_ignorable_content(&root) {
        Ok(true) => {
            // `remove_dir_all` nukes the dir tree including the hidden
            // metadata we treated as transparent above.
            if let Err(e) = std::fs::remove_dir_all(&root) {
                eprintln!(
                    "import_finalize: remove_dir_all failed for {}: {e}",
                    root.display()
                );
            }
            Ok(())
        }
        Ok(false) => {
            eprintln!(
                "import_finalize: {} not removed (real files remain after leaf cleanup)",
                root.display()
            );
            Ok(())
        }
        Err(e) => {
            eprintln!(
                "import_finalize: cleanup failed for {}: {e}",
                root.display()
            );
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests;
