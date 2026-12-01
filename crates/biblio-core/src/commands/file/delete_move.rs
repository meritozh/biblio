use super::*;

/// Moves an incoming duplicate to the Trash during import review.
pub async fn file_delete_source(app: Library, path: String) -> Result<(), String> {
    app.trash.put(std::path::Path::new(&path))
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
                removal::is_inside_storage(std::path::Path::new(&file.path), storage.as_deref());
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
    async fn duplicate_trash_goes_through_the_trash_port() {
        let failed = Profile::with_failing_trash().await;
        let source = failed.sources.join("duplicate.txt");
        fs::write(&source, b"incoming").unwrap();
        assert!(
            file_delete_source(failed.app.clone(), source.to_str().unwrap().into())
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

        file_delete_source(profile.app.clone(), path.into())
            .await
            .unwrap();
        file_delete_source(profile.app.clone(), path.into())
            .await
            .unwrap();

        assert!(!source.exists());
        assert_eq!(profile.trash.put_paths(), vec![source]);
        assert_eq!(fs::read(stored).unwrap(), b"stored");
    }
}
