//! Commit the changes made in the file editor together.
use super::*;
use crate::commands::{
    cover::compress_cover_bytes,
    validation::{validate_metadata_key, validate_metadata_value},
};

pub enum CoverChange {
    Keep,
    Replace(Vec<u8>),
    Remove,
}

pub struct FileEdit {
    pub title: String,
    pub category: Option<i64>,
    pub progress: String,
    pub add_tags: Vec<i64>,
    pub remove_tags: Vec<i64>,
    pub authors: Option<Vec<i64>>,
    pub values: Vec<MetadataInput>,
    pub remove_values: Vec<String>,
    pub cover: CoverChange,
}

pub async fn save(db: Library, id: i64, edit: FileEdit) -> Result<(), String> {
    let title = validate_display_name(&edit.title)?;
    let cover = match &edit.cover {
        CoverChange::Replace(bytes) => Some(compress_cover_bytes(bytes)?),
        _ => None,
    };
    let mut tx = db.pool.begin().await.map_err(|e| e.to_string())?;
    let row = sqlx::query_as::<_, (String, bool, Option<i64>, Option<String>)>(
        "SELECT path,in_storage,category_id,storage_kind FROM files WHERE id=?",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| e.to_string())?;
    let category = edit.category.or(row.2);
    sqlx::query("UPDATE files SET display_name=?,category_id=?,progress=?,updated_at=CURRENT_TIMESTAMP WHERE id=?")
        .bind(title).bind(category).bind(edit.progress).bind(id).execute(&mut *tx).await.map_err(|e|e.to_string())?;
    for tag in edit.remove_tags {
        sqlx::query("DELETE FROM file_tags WHERE file_id=? AND tag_id=?")
            .bind(id)
            .bind(tag)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    for tag in edit.add_tags {
        sqlx::query("INSERT OR IGNORE INTO file_tags(file_id,tag_id) VALUES(?,?)")
            .bind(id)
            .bind(tag)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    if let Some(authors) = edit.authors {
        sqlx::query("DELETE FROM file_authors WHERE file_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        for author in authors {
            sqlx::query("INSERT INTO file_authors(file_id,author_id) VALUES(?,?)")
                .bind(id)
                .bind(author)
                .execute(&mut *tx)
                .await
                .map_err(|e| e.to_string())?;
        }
    }
    for key in edit.remove_values {
        sqlx::query("DELETE FROM metadata WHERE file_id=? AND key=?")
            .bind(id)
            .bind(key)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    for entry in edit.values {
        sqlx::query("INSERT INTO metadata(file_id,key,value,data_type) VALUES(?,?,?,?)
            ON CONFLICT(file_id,key) DO UPDATE SET value=excluded.value,data_type=excluded.data_type")
            .bind(id).bind(validate_metadata_key(&entry.key)?).bind(validate_metadata_value(&entry.value)?)
            .bind(entry.data_type.unwrap_or_else(||"text".into())).execute(&mut *tx).await.map_err(|e|e.to_string())?;
    }
    if let Some(bytes) = cover {
        sqlx::query(
            "INSERT OR REPLACE INTO covers(file_id,data,mime_type) VALUES(?,?,'image/jpeg')",
        )
        .bind(id)
        .bind(bytes)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
    } else if matches!(edit.cover, CoverChange::Remove) {
        sqlx::query("DELETE FROM covers WHERE file_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    let mut moved = None;
    if row.1
        && row.3.as_deref() != Some("remote")
        && row.2 != category
        && let Some(target) = category
        && let Some((source, destination, root)) =
            create_replace::category_destination(&db.pool, &row.0, target).await?
    {
        let path = move_file(&source, &destination)?;
        let stored = crate::path_resolve::to_relative_local(&path.to_string_lossy(), &root);
        if let Err(error) = sqlx::query("UPDATE files SET path=? WHERE id=?")
            .bind(stored)
            .bind(id)
            .execute(&mut *tx)
            .await
        {
            fs::rename(&path, &source).map_err(|e| format!("{error}; restoring file: {e}"))?;
            return Err(error.to_string());
        }
        moved = Some((source, path));
    }
    if let Err(error) = tx.commit().await {
        if let Some((source, path)) = moved {
            fs::rename(path, source).map_err(|e| format!("{error}; restoring file: {e}"))?;
        }
        return Err(error.to_string());
    }
    let _ = rename_file_to_match_metadata(&db.pool, id).await;
    Ok(())
}
