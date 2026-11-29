pub(super) mod identity;
mod scan;

pub use identity::FileIdentity;
pub use scan::{
    DirectoryInventory, DirectoryMember, DirectoryMemberKind, ImportMode, ScanSkip, ScanSkipReason,
    SourceCandidate, SourceScan, scan_sources,
};
pub(super) use scan::legacy_commit_source;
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

/// Legacy callers identify the selected root after their last import. Only the
/// durable writer has evidence to clear source members; leave any remaining
/// content in place and remove the selected root only if it is empty.
pub async fn import_finalize(
    app: Library,
    folder_root: String,
    had_folder_imports: bool,
) -> Result<(), String> {
    if !had_folder_imports {
        return Ok(());
    }
    super::manual_import::finalize_legacy_folder(&app, PathBuf::from(folder_root)).await
}

#[cfg(test)]
mod tests;
