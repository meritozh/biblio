use super::*;
pub async fn file_get(app: Library, id: i64) -> Result<FileWithDetails, String> {
    let pool = app.pool.clone();

    let file: FileEntry = sqlx::query_as(
        "SELECT id, path, display_name, category_id, file_status, in_storage, original_path, progress, storage_kind, remote_provider, local_cache_path, is_favorite, created_at, updated_at FROM files WHERE id = ?"
    )
    .bind(id)
    .fetch_optional(&pool)
    .await
    .map_err(|e| e.to_string())?
    .ok_or("File not found")?;

    let category: Option<Category> = if let Some(cat_id) = file.category_id {
        sqlx::query_as("SELECT id, name, description, icon, is_default, folder_name, schema_slug, view_config, created_at FROM categories WHERE id = ?")
            .bind(cat_id)
            .fetch_optional(&pool)
            .await
            .map_err(|e| e.to_string())?
    } else {
        None
    };

    let tags: Vec<Tag> = sqlx::query_as(
        "SELECT t.id, t.name, t.color, t.created_at FROM tags t
         INNER JOIN file_tags ft ON t.id = ft.tag_id WHERE ft.file_id = ?",
    )
    .bind(id)
    .fetch_all(&pool)
    .await
    .map_err(|e| e.to_string())?;

    let authors: Vec<Author> = sqlx::query_as(
        "SELECT a.id, a.name, a.created_at FROM authors a
         INNER JOIN file_authors fa ON a.id = fa.author_id WHERE fa.file_id = ?",
    )
    .bind(id)
    .fetch_all(&pool)
    .await
    .map_err(|e| e.to_string())?;

    let metadata: Vec<Metadata> =
        sqlx::query_as("SELECT id, file_id, key, value, data_type FROM metadata WHERE file_id = ?")
            .bind(id)
            .fetch_all(&pool)
            .await
            .map_err(|e| e.to_string())?;

    // Resolve stored relative paths → absolute at the IPC boundary.
    let roots = crate::commands::settings::load_path_roots(&pool).await?;
    let storage_kind_ref = file.storage_kind.as_deref().unwrap_or("local");
    let abs_path = crate::path_resolve::to_absolute(
        storage_kind_ref,
        &file.path,
        &roots.storage_path,
        &roots.app_root,
    )
    .to_string_lossy()
    .to_string();
    let abs_cache = file.local_cache_path.as_ref().map(|p| {
        crate::path_resolve::cache_to_absolute(p, &roots.storage_path)
            .to_string_lossy()
            .to_string()
    });

    Ok(FileWithDetails {
        id: file.id,
        path: abs_path,
        display_name: file.display_name,
        category_id: file.category_id,
        file_status: file.file_status,
        in_storage: file.in_storage,
        original_path: file.original_path,
        progress: file.progress,
        storage_kind: file.storage_kind,
        remote_provider: file.remote_provider,
        local_cache_path: abs_cache,
        is_favorite: file.is_favorite,
        created_at: file.created_at,
        updated_at: file.updated_at,
        category,
        tags,
        authors,
        metadata,
    })
}

pub async fn file_create(
    app: Library,
    path: String,
    display_name: String,
    category_id: Option<i64>,
    tag_ids: Option<Vec<i64>>,
    author_ids: Option<Vec<i64>>,
    metadata: Option<Vec<MetadataInput>>,
    progress: Option<String>,
    is_favorite: Option<bool>,
    cover_data: Option<Vec<u8>>,
    cover_mime_type: Option<String>,
    staged_cover_path: Option<String>,
) -> Result<FileCreateResponse, String> {
    use super::manual_import::{self, ReviewedItem};

    let category = category_id.ok_or("CATEGORY_REQUIRED")?;
    let target = manual_import::target(&app, category).await?;
    let source = manual_import::legacy_source(&target, PathBuf::from(path)).await?;
    // Inline cover bytes take precedence. Keep a staged cover until the file
    // and its catalog entry have been committed.
    let cover = cover_data.or_else(|| {
        staged_cover_path.as_deref().and_then(|path| app.covers.get(path).map(|(bytes, _)| bytes))
    });
    let _ = cover_mime_type;
    let id = uuid::Uuid::new_v4();
    let receipt = manual_import::commit(&app, &target, ReviewedItem {
        attempt: id,
        confirmation: id,
        item: id,
        source,
        display_name,
        progress,
        is_favorite: is_favorite.unwrap_or(false),
        tag_ids: tag_ids.unwrap_or_default(),
        author_ids: author_ids.unwrap_or_default(),
        metadata: metadata.unwrap_or_default(),
        cover,
    }).await?;
    let normalize_warning = manual_import::finish_confirmation(&app, std::slice::from_ref(&receipt)).await.err();
    if let Some(path) = staged_cover_path {
        app.covers.take(&path);
    }
    Ok(FileCreateResponse { id: receipt.file_id, warning: receipt.warning.or(receipt.source_retained).or(normalize_warning) })
}

pub(super) struct NewFileRecord<'a> {
    pub(super) stored_path: &'a str,
    pub(super) display_name: &'a str,
    pub(super) category_id: i64,
    pub(super) source_path: &'a str,
    pub(super) progress: Option<&'a str>,
    pub(super) is_favorite: bool,
    pub(super) tag_ids: &'a [i64],
    pub(super) author_ids: &'a [i64],
    pub(super) metadata: &'a [MetadataInput],
    pub(super) jpeg_cover: Option<&'a [u8]>,
}

/// Write the file and its details together in the caller's transaction.
pub(super) async fn insert_file_record(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    record: NewFileRecord<'_>,
) -> Result<i64, String> {
    let result = sqlx::query(
        "INSERT INTO files (path, display_name, category_id, in_storage, original_path, file_status, progress, is_favorite) VALUES (?, ?, ?, 1, ?, 'available', ?, ?)",
    )
    .bind(record.stored_path)
    .bind(record.display_name)
    .bind(record.category_id)
    .bind(record.source_path)
    .bind(record.progress)
    .bind(record.is_favorite)
    .execute(&mut **tx)
    .await
    .map_err(|e| e.to_string())?;

    let file_id = result.last_insert_rowid();

    for tag_id in record.tag_ids {
        sqlx::query("INSERT INTO file_tags (file_id, tag_id) VALUES (?, ?)")
            .bind(file_id)
            .bind(tag_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| e.to_string())?;
    }

    for author_id in record.author_ids {
        sqlx::query("INSERT INTO file_authors (file_id, author_id) VALUES (?, ?)")
            .bind(file_id)
            .bind(author_id)
            .execute(&mut **tx)
            .await
            .map_err(|e| e.to_string())?;
    }

    for metadata in record.metadata {
        sqlx::query("INSERT INTO metadata (file_id, key, value, data_type) VALUES (?, ?, ?, ?)")
            .bind(file_id)
            .bind(&metadata.key)
            .bind(&metadata.value)
            .bind(metadata.data_type.as_deref().unwrap_or("text"))
            .execute(&mut **tx)
            .await
            .map_err(|e| e.to_string())?;
    }

    if let Some(cover) = record.jpeg_cover {
        sqlx::query("INSERT OR REPLACE INTO covers (file_id, data, mime_type) VALUES (?, ?, ?)")
            .bind(file_id)
            .bind(cover)
            .bind("image/jpeg")
            .execute(&mut **tx)
            .await
            .map_err(|e| format!("Failed to save cover: {e}"))?;
    }

    Ok(file_id)
}

pub async fn file_replace(
    app: Library,
    existing_file_id: i64,
    path: String,
    display_name: String,
    category_id: Option<i64>,
    tag_ids: Option<Vec<i64>>,
    author_ids: Option<Vec<i64>>,
    metadata: Option<Vec<MetadataInput>>,
    progress: Option<String>,
    is_favorite: Option<bool>,
    cover_data: Option<Vec<u8>>,
    cover_mime_type: Option<String>,
    staged_cover_path: Option<String>,
) -> Result<FileCreateResponse, String> {
    use super::manual_import::{self, ReviewedItem};

    let category = category_id.ok_or("CATEGORY_REQUIRED")?;
    let target = manual_import::target(&app, category).await?;
    let source = manual_import::legacy_source(&target, PathBuf::from(path)).await?;
    let mut tx = app.pool.begin().await.map_err(|e| e.to_string())?;
    let version = manual_import::replacement_version(&mut tx, existing_file_id).await?;
    tx.commit().await.map_err(|e| e.to_string())?;
    let cover = cover_data.or_else(|| {
        staged_cover_path.as_deref().and_then(|path| app.covers.get(path).map(|(bytes, _)| bytes))
    });
    let _ = cover_mime_type;
    let id = uuid::Uuid::new_v4();
    let receipt = manual_import::commit_replacement(&app, &target, ReviewedItem {
        attempt: id, confirmation: id, item: id, source, display_name, progress,
        is_favorite: is_favorite.unwrap_or(false),
        tag_ids: tag_ids.unwrap_or_default(),
        author_ids: author_ids.unwrap_or_default(),
        metadata: metadata.unwrap_or_default(),
        cover,
    }, version).await?;
    let normalize_warning = manual_import::finish_confirmation(&app, std::slice::from_ref(&receipt)).await.err();
    if let Some(path) = staged_cover_path {
        app.covers.take(&path);
    }
    Ok(FileCreateResponse { id: receipt.file_id, warning: receipt.warning.or(receipt.source_retained).or(normalize_warning) })
}

/// Rename a file on disk to match current metadata, updating DB atomically.
/// Only renames .txt files. No-op for other extensions.
/// Uses a transaction: DB update first, then fs rename; rollback on rename failure.
pub async fn rename_file_to_match_metadata(
    app: &Library,
    file_id: i64,
) -> Result<(), String> {
    let _position = app.positions.lock().await;
    let pool = &app.pool;
    let file_info: Option<(String, String, Option<String>, String)> = sqlx::query_as(
        "SELECT path, display_name, progress, COALESCE(storage_kind, 'local') FROM files WHERE id = ?"
    )
    .bind(file_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| e.to_string())?;

    let Some((stored_path, display_name, progress, storage_kind)) = file_info else {
        return Ok(());
    };

    // The stored path is relative to storage_path (post-v11). Resolve to
    // an absolute path for the on-disk rename, then strip the prefix
    // again on the way back into the DB.
    let roots = crate::commands::settings::load_path_roots(pool).await?;
    let current_path = crate::path_resolve::to_absolute(
        &storage_kind,
        &stored_path,
        &roots.storage_path,
        &roots.app_root,
    );

    let ext_lower = current_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase());

    // Only rename text files
    if !matches!(ext_lower.as_deref(), Some("txt")) {
        return Ok(());
    }
    let ext_with_dot = ext_lower
        .as_ref()
        .map(|e| format!(".{}", e))
        .unwrap_or_default();

    let author_rows: Vec<(String,)> = sqlx::query_as(
        "SELECT a.name FROM authors a JOIN file_authors fa ON a.id = fa.author_id WHERE fa.file_id = ?"
    )
    .bind(file_id)
    .fetch_all(pool)
    .await
    .unwrap_or_default();
    let author_names_vec: Vec<String> = author_rows.into_iter().map(|(n,)| n).collect();

    let clean = build_novel_filename(
        &display_name,
        progress.as_deref(),
        &author_names_vec,
        &ext_with_dot,
    );
    let sanitized = sanitize_filename(&clean);

    let Some(parent) = current_path.parent() else {
        return Ok(());
    };

    let new_path = get_unique_destination(&parent.join(&sanitized));
    if new_path == current_path {
        return Ok(());
    }
    for path in [&current_path, &new_path] {
        super::manual_import::locations::guard_source_location(pool, path, false).await?;
    }
    let new_path_str = new_path.to_string_lossy().to_string();
    let new_stored = crate::path_resolve::to_relative_local(&new_path_str, &roots.storage_path);

    // Transaction: update DB first, then rename file
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    sqlx::query("UPDATE files SET path = ? WHERE id = ?")
        .bind(&new_stored)
        .bind(file_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    match fs::rename(&current_path, &new_path) {
        Ok(_) => {
            tx.commit().await.map_err(|e| e.to_string())?;
            Ok(())
        }
        Err(e) => {
            let _ = tx.rollback().await;
            Err(format!("Failed to rename file: {}", e))
        }
    }
}

#[derive(Serialize)]
pub struct FileCreateResponse {
    pub id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Physically move a file into the target category's folder and update
/// `files.path`. No category-equality or in_storage guards — the caller
/// decides whether the move should be attempted. Returns `Ok(true)` when
/// the file was actually moved, `Ok(false)` when it was already in the
/// destination folder.
async fn relocate_file_to_category_folder(
    pool: &sqlx::SqlitePool,
    file_id: i64,
    stored_path: &str,
    target_category_id: i64,
) -> Result<bool, String> {
    let storage_row: Option<(String,)> =
        sqlx::query_as("SELECT value FROM app_settings WHERE key = 'storage_path'")
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;

    let storage_path = match storage_row {
        Some((p,)) if !p.is_empty() => PathBuf::from(&p),
        _ => return Err("STORAGE_PATH_NOT_CONFIGURED".to_string()),
    };
    let storage_canonical = storage_path
        .canonicalize()
        .map_err(|e| format!("Failed to resolve storage path: {}", e))?;
    let storage_canonical_str = storage_canonical.to_string_lossy().to_string();

    let cat_row: Option<(Option<String>, String)> =
        sqlx::query_as("SELECT folder_name, name FROM categories WHERE id = ?")
            .bind(target_category_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;
    let folder_name = match cat_row {
        Some((Some(folder), _)) => folder,
        Some((None, name)) => sanitize_folder_name(&name),
        None => return Err("CATEGORY_NOT_FOUND".to_string()),
    };

    let dest_folder = storage_canonical.join(&folder_name);
    if !dest_folder.exists() {
        fs::create_dir_all(&dest_folder).map_err(|e| format!("Failed to create folder: {}", e))?;
    }

    // Caller passes the stored (relative) path. Resolve to an absolute
    // filesystem path for the on-disk operations; the relativizer at the
    // bottom strips the prefix again before UPDATE.
    let current_pb =
        crate::path_resolve::to_absolute("local", stored_path, &storage_canonical_str, "");
    if let Some(parent) = current_pb.parent() {
        if parent == dest_folder {
            return Ok(false);
        }
    }

    let filename = current_pb
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid filename")?;

    let dest_path = dest_folder.join(filename);
    for path in [&current_pb, &dest_path] {
        super::manual_import::locations::guard_source_location(pool, path, false).await?;
    }
    let final_path = move_file(&current_pb, &dest_path)?;
    let final_path_str = final_path.to_string_lossy().to_string();
    let new_stored =
        crate::path_resolve::to_relative_local(&final_path_str, &storage_canonical_str);

    sqlx::query("UPDATE files SET path = ? WHERE id = ?")
        .bind(&new_stored)
        .bind(file_id)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(true)
}

/// Move a file to the folder of a different category when category_id changes.
/// Updates files.path in the DB to match. No-op when the file isn't in storage,
/// the category hasn't actually changed, or the file is already in the target
/// folder. Caller is responsible for updating files.category_id.
pub(super) async fn move_file_to_category_folder(
    app: &Library,
    file_id: i64,
    new_category_id: Option<i64>,
) -> Result<(), String> {
    let _position = app.positions.lock().await;
    let pool = &app.pool;
    let file_info: Option<(String, bool, Option<i64>)> =
        sqlx::query_as("SELECT path, in_storage, category_id FROM files WHERE id = ?")
            .bind(file_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?;

    let Some((current_path, in_storage, current_category)) = file_info else {
        return Ok(());
    };

    if !in_storage || current_category == new_category_id {
        return Ok(());
    }

    let cat_id = new_category_id.ok_or_else(|| "CATEGORY_REQUIRED".to_string())?;
    relocate_file_to_category_folder(pool, file_id, &current_path, cat_id).await?;
    Ok(())
}
