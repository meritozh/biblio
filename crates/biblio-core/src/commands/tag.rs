use crate::Library;
use crate::commands::validation::{validate_color, validate_tag_name};
use serde::Serialize;
use std::collections::HashSet;

#[derive(serde::Serialize, Clone)]
struct TagChangeEvent {
    id: i64,
}

#[derive(Clone, PartialEq, Serialize, sqlx::FromRow)]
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

#[derive(Clone, PartialEq, Serialize)]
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

#[derive(Clone, PartialEq, Serialize)]
pub struct TagCreateResponse {
    pub id: i64,
}

pub async fn tag_update(
    app: Library,
    id: i64,
    name: Option<String>,
    color: Option<String>,
) -> Result<TagUpdateResponse, String> {
    let pool = app.pool.clone();

    if let Some(n) = name {
        let validated_name = validate_tag_name(&n)?;
        let existing: Option<(i64,)> =
            sqlx::query_as("SELECT id FROM tags WHERE name = ? AND id != ?")
                .bind(&validated_name)
                .bind(id)
                .fetch_optional(&pool)
                .await
                .map_err(|e| e.to_string())?;
        if existing.is_some() {
            return Err("TAG_EXISTS".to_string());
        }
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

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TagUpdateResponse {
    pub success: bool,
}

pub async fn tag_delete(app: Library, id: i64) -> Result<TagDeleteResponse, String> {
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

#[derive(Clone, PartialEq, Serialize)]
pub struct TagDeleteResponse {
    pub success: bool,
    pub affected_files: i64,
}

fn dedupe_ids(ids: &[i64]) -> Vec<i64> {
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(ids.len());
    for &id in ids {
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

pub async fn tag_unused_count(app: Library) -> Result<i64, String> {
    count_unused_tags(&app.pool).await
}

async fn count_unused_tags(pool: &sqlx::SqlitePool) -> Result<i64, String> {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM tags WHERE NOT EXISTS (SELECT 1 FROM file_tags WHERE tag_id = tags.id)",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(count)
}

/// Bulk-delete tags with no `file_tags` row referencing them. Emits one
/// `tag-deleted` event (with `id: 0` as a bulk sentinel) instead of one per row.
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

#[derive(Clone, PartialEq, Serialize)]
pub struct TagDeleteUnusedResponse {
    pub deleted: i64,
}

#[derive(Clone, PartialEq, Serialize)]
pub struct TagDeleteManyResponse {
    pub deleted: i64,
}

pub async fn tag_delete_many(
    app: Library,
    ids: Vec<i64>,
) -> Result<TagDeleteManyResponse, String> {
    let deleted = delete_tags_many(&app.pool, &ids).await?;
    if deleted > 0 {
        let _ = app.emit("tag-deleted", TagChangeEvent { id: 0 });
    }
    Ok(TagDeleteManyResponse { deleted })
}

async fn delete_tags_many(pool: &sqlx::SqlitePool, ids: &[i64]) -> Result<i64, String> {
    let unique = dedupe_ids(ids);
    if unique.is_empty() {
        return Ok(0);
    }
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    let mut deleted = 0i64;
    for chunk in unique.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let link_sql = format!("DELETE FROM file_tags WHERE tag_id IN ({placeholders})");
        let mut lq = sqlx::query(sqlx::AssertSqlSafe(link_sql));
        for &id in chunk {
            lq = lq.bind(id);
        }
        lq.execute(&mut *tx).await.map_err(|e| e.to_string())?;

        let tag_sql = format!("DELETE FROM tags WHERE id IN ({placeholders})");
        let mut tq = sqlx::query(sqlx::AssertSqlSafe(tag_sql));
        for &id in chunk {
            tq = tq.bind(id);
        }
        deleted += tq
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected() as i64;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(deleted)
}

#[derive(Clone, PartialEq, Serialize)]
pub struct TagMergeResponse {
    pub moved: i64,
}

pub async fn tag_merge(app: Library, from_id: i64, to_id: i64) -> Result<TagMergeResponse, String> {
    tag_merge_many(app, vec![from_id], to_id).await
}

pub async fn tag_merge_many(
    app: Library,
    from_ids: Vec<i64>,
    to_id: i64,
) -> Result<TagMergeResponse, String> {
    let moved = merge_tags_many(&app.pool, &from_ids, to_id).await?;
    let _ = app.emit("tag-deleted", TagChangeEvent { id: 0 });
    Ok(TagMergeResponse { moved })
}

async fn merge_tags_many(
    pool: &sqlx::SqlitePool,
    from_ids: &[i64],
    to_id: i64,
) -> Result<i64, String> {
    let unique_from = dedupe_ids(from_ids);
    if unique_from.is_empty() {
        return Err("MERGE_EMPTY".to_string());
    }
    if unique_from.contains(&to_id) {
        return Err("MERGE_SAME_TAG".to_string());
    }

    let mut check_ids = Vec::with_capacity(unique_from.len() + 1);
    check_ids.extend_from_slice(&unique_from);
    check_ids.push(to_id);
    let mut found_count = 0usize;
    for chunk in check_ids.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!("SELECT id FROM tags WHERE id IN ({placeholders})");
        let mut q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql));
        for &id in chunk {
            q = q.bind(id);
        }
        found_count += q.fetch_all(pool).await.map_err(|e| e.to_string())?.len();
    }
    if found_count != check_ids.len() {
        return Err("TAG_NOT_FOUND".to_string());
    }

    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    let mut moved = 0i64;
    for &from_id in &unique_from {
        moved += sqlx::query("UPDATE OR IGNORE file_tags SET tag_id = ? WHERE tag_id = ?")
            .bind(to_id)
            .bind(from_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected() as i64;
        sqlx::query("DELETE FROM file_tags WHERE tag_id = ?")
            .bind(from_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM tags WHERE id = ?")
            .bind(from_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(moved)
}

pub async fn tag_assign(
    app: Library,
    file_id: i64,
    tag_ids: Vec<i64>,
) -> Result<TagAssignResponse, String> {
    let pool = app.pool.clone();
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;

    for tag_id in tag_ids {
        sqlx::query("INSERT OR IGNORE INTO file_tags (file_id, tag_id) VALUES (?, ?)")
            .bind(file_id)
            .bind(tag_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    Ok(TagAssignResponse { success: true })
}

#[derive(Clone, PartialEq, Serialize)]
pub struct TagAssignResponse {
    pub success: bool,
}

pub async fn tag_unassign(
    app: Library,
    file_id: i64,
    tag_ids: Vec<i64>,
) -> Result<TagUnassignResponse, String> {
    let pool = app.pool.clone();
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;

    for tag_id in tag_ids {
        sqlx::query("DELETE FROM file_tags WHERE file_id = ? AND tag_id = ?")
            .bind(file_id)
            .bind(tag_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    Ok(TagUnassignResponse { success: true })
}

#[derive(Clone, PartialEq, Serialize)]
pub struct TagUnassignResponse {
    pub success: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn seeded_pool() -> sqlx::SqlitePool {
        let pool = sqlx::SqlitePool::connect(":memory:").await.unwrap();
        sqlx::query(
            "CREATE TABLE tags (\
                id INTEGER PRIMARY KEY AUTOINCREMENT,\
                name TEXT NOT NULL UNIQUE,\
                color TEXT,\
                created_at DATETIME DEFAULT CURRENT_TIMESTAMP\
            );\
            CREATE TABLE file_tags (\
                file_id INTEGER NOT NULL,\
                tag_id INTEGER NOT NULL,\
                PRIMARY KEY (file_id, tag_id)\
            );\
            INSERT INTO tags (id, name) VALUES (1, 'Sci-Fi'), (2, 'Space'), (3, 'Opera'), (4, 'Orphan');\
            INSERT INTO file_tags (file_id, tag_id) VALUES \
                (10, 1), (20, 1), (20, 2), (30, 2), (40, 3);",
        )
        .execute(&pool)
        .await
        .unwrap();
        pool
    }

    #[tokio::test]
    async fn merge_many_combines_tags_and_counts_unused() {
        let pool = seeded_pool().await;
        assert_eq!(count_unused_tags(&pool).await.unwrap(), 1);

        let moved = merge_tags_many(&pool, &[1, 3, 4], 2).await.unwrap();
        assert_eq!(moved, 2);
        assert_eq!(count_unused_tags(&pool).await.unwrap(), 0);

        let links: Vec<(i64, i64)> =
            sqlx::query_as("SELECT file_id, tag_id FROM file_tags ORDER BY file_id, tag_id")
                .fetch_all(&pool)
                .await
                .unwrap();
        assert_eq!(links, vec![(10, 2), (20, 2), (30, 2), (40, 2)]);
    }

    #[tokio::test]
    async fn merge_rejects_empty_same_or_missing_tags() {
        let pool = seeded_pool().await;
        assert_eq!(
            merge_tags_many(&pool, &[], 2).await.unwrap_err(),
            "MERGE_EMPTY"
        );
        assert_eq!(
            merge_tags_many(&pool, &[1, 2], 2).await.unwrap_err(),
            "MERGE_SAME_TAG"
        );
        assert_eq!(
            merge_tags_many(&pool, &[1], 99).await.unwrap_err(),
            "TAG_NOT_FOUND"
        );
    }

    #[tokio::test]
    async fn delete_many_drops_tags_and_links() {
        let pool = seeded_pool().await;
        let deleted = delete_tags_many(&pool, &[1, 4, 1]).await.unwrap();
        assert_eq!(deleted, 2);

        let remaining: Vec<i64> = sqlx::query_scalar("SELECT id FROM tags ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(remaining, vec![2, 3]);
    }

    #[tokio::test]
    async fn tag_update_rejects_name_collision() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        let a = tag_create(lib.clone(), "Alpha".into(), None)
            .await
            .unwrap()
            .id;
        let _b = tag_create(lib.clone(), "Beta".into(), None)
            .await
            .unwrap()
            .id;

        assert_eq!(
            tag_update(lib.clone(), a, Some("Beta".into()), None)
                .await
                .unwrap_err(),
            "TAG_EXISTS"
        );
        assert!(
            tag_update(lib, a, Some("Alpha".into()), None)
                .await
                .is_ok()
        );
    }
}
