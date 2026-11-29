use crate::Library;
use crate::commands::validation::{validate_tag_name, validate_color};
use serde::Serialize;

#[derive(serde::Serialize, Clone)]
struct TagChangeEvent {
    id: i64,
}

#[derive(Serialize, sqlx::FromRow)]
pub struct TagWithUsage {
    pub id: i64,
    pub name: String,
    pub color: Option<String>,
    pub created_at: String,
    /// Wire-format alias: the TS consumer reads `usageCount`. Other Tag
    /// fields stay snake_case to match the base `Tag` type, so we rename
    /// per-field instead of `rename_all = "camelCase"`.
    #[serde(rename = "usageCount")]
    pub usage_count: i64,
}

pub async fn tag_list(
    app: Library,
    include_usage: Option<bool>,
    limit: Option<i64>,
    offset: Option<i64>,
    name_query: Option<String>,
) -> Result<TagListResponse, String> {
    let pool = app.pool.clone();

    // SQLite's `LIMIT -1 OFFSET 0` returns every row, which lets a single
    // SQL string handle both the paginated and "give me all of them"
    // call sites without branching on the option twice.
    let limit_val: i64 = limit.unwrap_or(-1);
    let offset_val: i64 = offset.unwrap_or(0);
    // Trim + lower-case once; empty after trim is "no filter" (same as
    // None) so callers don't have to special-case the empty input box.
    let like_pattern = name_query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", s.to_lowercase()));

    let tags: Vec<TagWithUsage> = match (include_usage.unwrap_or(false), like_pattern.as_deref()) {
        (true, Some(pat)) => sqlx::query_as(
            "SELECT t.id, t.name, t.color, t.created_at, COUNT(ft.file_id) as usage_count
             FROM tags t
             LEFT JOIN file_tags ft ON t.id = ft.tag_id
             WHERE LOWER(t.name) LIKE ?
             GROUP BY t.id
             ORDER BY t.name
             LIMIT ? OFFSET ?",
        )
        .bind(pat)
        .bind(limit_val)
        .bind(offset_val)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
        (true, None) => sqlx::query_as(
            "SELECT t.id, t.name, t.color, t.created_at, COUNT(ft.file_id) as usage_count
             FROM tags t
             LEFT JOIN file_tags ft ON t.id = ft.tag_id
             GROUP BY t.id
             ORDER BY t.name
             LIMIT ? OFFSET ?",
        )
        .bind(limit_val)
        .bind(offset_val)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
        (false, Some(pat)) => sqlx::query_as(
            "SELECT t.id, t.name, t.color, t.created_at, 0 as usage_count
             FROM tags t
             WHERE LOWER(t.name) LIKE ?
             ORDER BY t.name
             LIMIT ? OFFSET ?",
        )
        .bind(pat)
        .bind(limit_val)
        .bind(offset_val)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
        (false, None) => sqlx::query_as(
            "SELECT t.id, t.name, t.color, t.created_at, 0 as usage_count
             FROM tags t
             ORDER BY t.name
             LIMIT ? OFFSET ?",
        )
        .bind(limit_val)
        .bind(offset_val)
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())?,
    };

    Ok(TagListResponse { tags })
}

#[derive(Serialize)]
pub struct TagListResponse {
    pub tags: Vec<TagWithUsage>,
}

pub async fn tag_count(app: Library, name_query: Option<String>) -> Result<i64, String> {
    let pool = app.pool.clone();
    let like_pattern = name_query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", s.to_lowercase()));
    let (total,): (i64,) = if let Some(pat) = like_pattern {
        sqlx::query_as("SELECT COUNT(*) FROM tags WHERE LOWER(name) LIKE ?")
            .bind(pat)
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?
    } else {
        sqlx::query_as("SELECT COUNT(*) FROM tags")
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?
    };
    Ok(total)
}

pub async fn tag_create(
    app: Library,
    name: String,
    color: Option<String>,
) -> Result<TagCreateResponse, String> {
    let pool = app.pool.clone();

    let validated_name = validate_tag_name(&name)?;

    let validated_color = if let Some(c) = color {
        Some(validate_color(&c)?)
    } else {
        None
    };

    let existing: Option<(i64,)> = sqlx::query_as("SELECT id FROM tags WHERE name = ?")
        .bind(&validated_name)
        .fetch_optional(&pool)
        .await
        .map_err(|e| e.to_string())?;

    if existing.is_some() {
        return Err("TAG_EXISTS".to_string());
    }

    let result = sqlx::query("INSERT INTO tags (name, color) VALUES (?, ?)")
        .bind(&validated_name)
        .bind(&validated_color)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(TagCreateResponse {
        id: result.last_insert_rowid(),
    })
}

#[derive(Serialize)]
pub struct TagCreateResponse {
    pub id: i64,
}

pub async fn tag_update(
    app: Library,
    id: i64,
    name: Option<String>,
    color: Option<String>,
) -> Result<TagUpdateResponse, String> {
    let _position = app.positions.lock().await;
    let pool = app.pool.clone();

    if let Some(n) = name {
        let validated_name = validate_tag_name(&n)?;
        sqlx::query("UPDATE tags SET name = ? WHERE id = ?")
            .bind(&validated_name)
            .bind(id)
            .execute(&pool)
            .await
            .map_err(|e| e.to_string())?;
    }

    if let Some(c) = color {
        let validated_color = validate_color(&c)?;
        sqlx::query("UPDATE tags SET color = ? WHERE id = ?")
            .bind(&validated_color)
            .bind(id)
            .execute(&pool)
            .await
            .map_err(|e| e.to_string())?;
    }

    let _ = app.emit("tag-updated", TagChangeEvent { id });

    Ok(TagUpdateResponse { success: true })
}

#[derive(Serialize)]
pub struct TagUpdateResponse {
    pub success: bool,
}

pub async fn tag_delete(
    app: Library,
    id: i64,
) -> Result<TagDeleteResponse, String> {
    let _position = app.positions.lock().await;
    let pool = app.pool.clone();

    let affected: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM file_tags WHERE tag_id = ?")
        .bind(id)
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query("DELETE FROM file_tags WHERE tag_id = ?")
        .bind(id)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query("DELETE FROM tags WHERE id = ?")
        .bind(id)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    let _ = app.emit("tag-deleted", TagChangeEvent { id });

    Ok(TagDeleteResponse {
        success: true,
        affected_files: affected.0,
    })
}

#[derive(Serialize)]
pub struct TagDeleteResponse {
    pub success: bool,
    pub affected_files: i64,
}

/// Bulk-delete tags with no `file_tags` row referencing them. Used by the
/// `/cleanup` page. Emits one `tag-deleted` event (with `id: 0` as a bulk
/// sentinel) instead of one per row — the existing listener re-fetches
/// the full tag list on any event, so a thundering herd of N events
/// would just trigger N redundant refetches.
pub async fn tag_delete_unused(app: Library) -> Result<TagDeleteUnusedResponse, String> {
    let pool = app.pool.clone();

    let result = sqlx::query(
        "DELETE FROM tags WHERE NOT EXISTS (SELECT 1 FROM file_tags WHERE tag_id = tags.id)",
    )
    .execute(&pool)
    .await
    .map_err(|e| e.to_string())?;

    let deleted = result.rows_affected() as i64;
    if deleted > 0 {
        let _ = app.emit("tag-deleted", TagChangeEvent { id: 0 });
    }

    Ok(TagDeleteUnusedResponse { deleted })
}

#[derive(Serialize)]
pub struct TagDeleteUnusedResponse {
    pub deleted: i64,
}

pub async fn tag_assign(
    app: Library,
    file_id: i64,
    tag_ids: Vec<i64>,
) -> Result<TagAssignResponse, String> {
    let _book = app.book_locks.lock(file_id).await;
    let pool = app.pool.clone();

    for tag_id in tag_ids {
        sqlx::query("INSERT OR IGNORE INTO file_tags (file_id, tag_id) VALUES (?, ?)")
            .bind(file_id)
            .bind(tag_id)
            .execute(&pool)
            .await
            .map_err(|e| e.to_string())?;
    }

    Ok(TagAssignResponse { success: true })
}

#[derive(Serialize)]
pub struct TagAssignResponse {
    pub success: bool,
}

pub async fn tag_unassign(
    app: Library,
    file_id: i64,
    tag_ids: Vec<i64>,
) -> Result<TagUnassignResponse, String> {
    let _book = app.book_locks.lock(file_id).await;
    let pool = app.pool.clone();

    for tag_id in tag_ids {
        sqlx::query("DELETE FROM file_tags WHERE file_id = ? AND tag_id = ?")
            .bind(file_id)
            .bind(tag_id)
            .execute(&pool)
            .await
            .map_err(|e| e.to_string())?;
    }

    Ok(TagUnassignResponse { success: true })
}

#[derive(Serialize)]
pub struct TagUnassignResponse {
    pub success: bool,
}