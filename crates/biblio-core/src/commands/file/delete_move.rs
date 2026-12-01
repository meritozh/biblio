use super::*;
use std::path::Path;

/// Moves an incoming duplicate to the Trash during import review.
pub async fn file_delete_source(
    app: Library,
    path: String,
    folder_root: Option<String>,
) -> Result<(), String> {
    if let Some(root) = folder_root.as_deref() {
        folder_import::check_import_root(&app, Path::new(root)).await?;
    }
    let path = Path::new(&path);
    if let Some(storage) = settings::storage_get_path(app.clone())
        .await?
        .filter(|path| !path.is_empty())
    {
        let storage = fs::canonicalize(storage)
            .map_err(|error| format!("Failed to resolve storage path: {error}"))?;
        // Trash moves the picked entry, including a symlink itself.
        let parent_is_stored = path.parent().is_some_and(|parent| {
            parent
                .canonicalize()
                .is_ok_and(|parent| parent.starts_with(&storage))
        });
        if parent_is_stored || path.canonicalize().is_ok_and(|path| path.starts_with(&storage)) {
            return Err("SOURCE_ALREADY_IN_STORAGE".into());
        }
    }
    app.trash.put(path)
}

pub async fn file_delete(app: Library, id: i64) -> Result<FileDeleteResponse, String> {
    removal::remove(&app, id).await?;
    Ok(FileDeleteResponse { success: true })
}

/// Lists the records being removed with their current local storage membership.
pub async fn file_removal_preview(app: Library, ids: Vec<i64>) -> Result<Vec<FileListItem>, String> {
    let storage = settings::storage_get_path(app.clone())
        .await?
        .and_then(|path| fs::canonicalize(path).ok());
    let mut files = listing::file_list_by_ids(app, ids).await?;
    for file in &mut files {
        if file.storage_kind.as_deref() != Some("remote") && file.in_storage {
            file.in_storage =
                removal::is_inside_storage(Path::new(&file.path), storage.as_deref());
        }
    }
    Ok(files)
}

#[derive(Serialize)]
pub struct FileDeleteResponse {
    pub success: bool,
}

#[cfg(test)]
mod tests {
    use super::file_delete_source;
    use crate::commands::{category::category_get, test_helpers::Profile};
    use std::fs;

    #[tokio::test]
    async fn duplicate_trash_refuses_storage_and_its_files() {
        let profile = Profile::new().await;
        let stored = profile.storage.join("duplicate.txt");
        fs::write(&stored, b"stored").unwrap();

        for path in [&stored, &profile.storage] {
            let result = file_delete_source(profile.app.clone(), path.to_str().unwrap().into(), None)
                .await;
            assert_eq!(result.err().as_deref(), Some("SOURCE_ALREADY_IN_STORAGE"));
        }
        assert_eq!(fs::read(stored).unwrap(), b"stored");
        assert!(profile.trash.put_paths().is_empty());
    }

    #[tokio::test]
    async fn duplicate_trash_goes_through_the_trash_port() {
        let failed = Profile::with_failing_trash().await;
        let source = failed.sources.join("duplicate.txt");
        fs::write(&source, b"incoming").unwrap();
        assert!(
            file_delete_source(failed.app.clone(), source.to_str().unwrap().into(), None)
                .await
                .is_err()
        );
        assert_eq!(fs::read(source).unwrap(), b"incoming");

        let profile = Profile::new().await;
        let category = category_get(profile.app.clone(), profile.category("novel").await)
            .await
            .unwrap();
        let stored = profile
            .storage
            .join(category.folder_name.unwrap())
            .join("duplicate.txt");
        fs::write(&stored, b"stored").unwrap();
        let source = profile.sources.join("duplicate.txt");
        fs::write(&source, b"incoming").unwrap();
        let path = source.to_str().unwrap();

        file_delete_source(profile.app.clone(), path.into(), None)
            .await
            .unwrap();
        file_delete_source(profile.app.clone(), path.into(), None)
            .await
            .unwrap();

        assert!(!source.exists());
        assert_eq!(profile.trash.put_paths(), vec![source]);
        assert_eq!(fs::read(stored).unwrap(), b"stored");
    }
}
