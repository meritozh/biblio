use super::*;

/// Returns the destination category name when saving would move the local file.
pub async fn file_category_move_preview(
    app: Library,
    id: i64,
    category_id: i64,
) -> Result<Option<String>, String> {
    let roots = settings::load_path_roots(&app.pool).await?;
    let mut db = app.pool.acquire().await.map_err(|error| error.to_string())?;
    Ok(category_move(&mut db, id, category_id, &roots.storage_path)
        .await?
        .map(|(_, _, name)| name))
}

pub async fn file_update(
    app: Library,
    id: i64,
    display_name: Option<String>,
    category_id: Option<i64>,
    progress: Option<String>,
) -> Result<FileUpdateResponse, String> {
    let display_name = display_name.as_deref().map(validate_display_name).transpose()?;
    let pool = &app.pool;
    let roots = settings::load_path_roots(pool).await?;

    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    let moved = match category_id {
        Some(category_id) => {
            move_to_category(&mut tx, id, category_id, &roots.storage_path).await?
        }
        None => None,
    };

    if display_name.is_some() || category_id.is_some() || progress.is_some() {
        sqlx::query(
            "UPDATE files SET display_name = COALESCE(?, display_name),
             category_id = COALESCE(?, category_id), progress = COALESCE(?, progress),
             updated_at = CURRENT_TIMESTAMP WHERE id = ?",
        )
        .bind(display_name)
        .bind(category_id)
        .bind(progress)
        .bind(id)
        .execute(&mut *tx)
        .await
        .map_err(|error| error.to_string())?;
    }

    let renamed = create_replace::rename_stored_text(&mut tx, id, &roots.storage_path).await?;
    tx.commit().await.map_err(|error| error.to_string())?;
    if let Some(renamed) = renamed {
        renamed.keep();
    }
    if let Some(moved) = moved {
        moved.keep();
    }

    Ok(FileUpdateResponse { success: true })
}

async fn move_to_category(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: i64,
    category_id: i64,
    storage_path: &str,
) -> Result<Option<UndoableMove>, String> {
    let Some((source, target_folder, _)) = category_move(tx, id, category_id, storage_path).await?
    else {
        return Ok(None);
    };
    let filename = source.file_name().ok_or("Invalid filename")?;
    fs::create_dir_all(&target_folder).map_err(|error| format!("Failed to create folder: {error}"))?;
    let target = get_unique_destination(&target_folder.join(filename));
    storage_files::move_stored_file(tx, id, &source, &target, storage_path)
        .await
        .map(Some)
}

async fn category_move(
    db: &mut sqlx::SqliteConnection,
    id: i64,
    category_id: i64,
    storage_path: &str,
) -> Result<Option<(PathBuf, PathBuf, String)>, String> {
    let file: Option<(String, bool, Option<i64>)> = sqlx::query_as(
        "SELECT path, in_storage AND COALESCE(storage_kind, 'local') <> 'remote', category_id
         FROM files WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(&mut *db)
    .await
    .map_err(|error| error.to_string())?;
    let Some((stored_path, in_storage, current_category)) = file else {
        return Ok(None);
    };
    if current_category == Some(category_id) {
        return Ok(None);
    }

    let (folder, name): (Option<String>, String) =
        sqlx::query_as("SELECT folder_name, name FROM categories WHERE id = ?")
            .bind(category_id)
            .fetch_optional(db)
            .await
            .map_err(|error| error.to_string())?
            .ok_or("CATEGORY_NOT_FOUND")?;
    if !in_storage {
        return Ok(None);
    }

    if storage_path.is_empty() {
        return Err("STORAGE_PATH_NOT_CONFIGURED".into());
    }
    let root = std::path::Path::new(storage_path);
    let storage = root
        .canonicalize()
        .map_err(|error| format!("Failed to resolve storage path: {error}"))?;
    let folder = folder.unwrap_or_else(|| sanitize_folder_name(&name));
    let source = crate::path_resolve::to_absolute("local", &stored_path, storage_path, "");
    let source_folder = source
        .parent()
        .ok_or("Invalid filename")?
        .canonicalize()
        .map_err(|error| format!("Failed to resolve source folder: {error}"))?;
    if !source_folder.starts_with(&storage) || source_folder == storage.join(&folder) {
        return Ok(None);
    }
    Ok(Some((source, root.join(folder), name)))
}

#[derive(Serialize)]
pub struct FileUpdateResponse {
    pub success: bool,
}

pub async fn file_set_favorite(
    app: Library,
    id: i64,
    is_favorite: bool,
) -> Result<FileUpdateResponse, String> {
    let pool = app.pool.clone();

    let result = sqlx::query("UPDATE files SET is_favorite = ? WHERE id = ?")
        .bind(is_favorite)
        .bind(id)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    if result.rows_affected() == 0 {
        return Err("File not found".to_string());
    }

    Ok(FileUpdateResponse { success: true })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commands::test_helpers::Profile, schema::NOVEL};

    #[tokio::test]
    async fn category_save_with_blank_title_moves_nothing() {
        let profile = Profile::new().await;
        let original_category = profile.category(NOVEL).await;
        let target_category = profile.category(NOVEL).await;
        let target = category::category_get(profile.app.clone(), target_category)
            .await
            .unwrap();
        let target_folder = profile.storage.join(target.folder_name.unwrap());
        let source = profile.sources.join("book.txt");
        fs::write(&source, b"book contents").unwrap();
        let imported = file_create(
            profile.app.clone(),
            source.to_string_lossy().into_owned(),
            "A Book".into(),
            Some(original_category),
            None,
            None,
            None,
            Some("Reading".into()),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let book = create_replace::file_get(profile.app.clone(), imported.id)
            .await
            .unwrap();
        let result = file_update(
            profile.app.clone(),
            imported.id,
            Some("  ".into()),
            Some(target_category),
            Some("Finished".into()),
        )
        .await;

        assert_eq!(result.err().as_deref(), Some("Display name cannot be empty"));
        let saved = create_replace::file_get(profile.app.clone(), imported.id)
            .await
            .unwrap();
        assert_eq!(saved.category_id, Some(original_category));
        assert_eq!(saved.display_name, "A Book");
        assert_eq!(saved.progress.as_deref(), Some("Reading"));
        assert_eq!(saved.path, book.path);
        assert_eq!(fs::read(&book.path).unwrap(), b"book contents");
        assert_eq!(fs::read_dir(target_folder).unwrap().count(), 0);
    }
}
