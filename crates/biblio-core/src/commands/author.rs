use crate::Library;
use crate::commands::Author;
use crate::commands::processing::normalize_author_key;
use crate::commands::validation::validate_author_name;
use serde::Serialize;
use std::collections::HashSet;

pub const FALLBACK_AUTHOR_NAME: &str = "佚名";

#[derive(serde::Serialize, Clone)]
struct AuthorChangeEvent {
    id: i64,
}

#[derive(Clone, PartialEq, Serialize, sqlx::FromRow)]
pub struct AuthorWithUsage {
    pub id: i64,
    pub name: String,
    pub created_at: String,
    /// Wire-format alias: TS reads `usageCount`. See `TagWithUsage` for
    /// the same pattern; we avoid `rename_all = "camelCase"` so other
    /// snake_case fields (created_at) stay aligned with the base
    /// `Author` type.
    #[serde(rename = "usageCount")]
    pub usage_count: i64,
}

pub async fn author_list(
    app: Library,
    include_usage: Option<bool>,
    limit: Option<i64>,
    offset: Option<i64>,
    name_query: Option<String>,
) -> Result<AuthorListResponse, String> {
    let pool = app.pool.clone();

    // `LIMIT -1 OFFSET 0` returns every row in SQLite — lets the unpaginated
    // callers (edit dialog's author picker etc.) reuse the same SQL.
    let limit_val: i64 = limit.unwrap_or(-1);
    let offset_val: i64 = offset.unwrap_or(0);
    let like_pattern = name_query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", s.to_lowercase()));

    let authors: Vec<AuthorWithUsage> =
        match (include_usage.unwrap_or(false), like_pattern.as_deref()) {
            (true, Some(pat)) => sqlx::query_as(
                "SELECT a.id, a.name, a.created_at, COUNT(fa.file_id) as usage_count
             FROM authors a
             LEFT JOIN file_authors fa ON a.id = fa.author_id
             WHERE LOWER(a.name) LIKE ?
             GROUP BY a.id
             ORDER BY a.name
             LIMIT ? OFFSET ?",
            )
            .bind(pat)
            .bind(limit_val)
            .bind(offset_val)
            .fetch_all(&pool)
            .await
            .map_err(|e| e.to_string())?,
            (true, None) => sqlx::query_as(
                "SELECT a.id, a.name, a.created_at, COUNT(fa.file_id) as usage_count
             FROM authors a
             LEFT JOIN file_authors fa ON a.id = fa.author_id
             GROUP BY a.id
             ORDER BY a.name
             LIMIT ? OFFSET ?",
            )
            .bind(limit_val)
            .bind(offset_val)
            .fetch_all(&pool)
            .await
            .map_err(|e| e.to_string())?,
            (false, Some(pat)) => sqlx::query_as(
                "SELECT a.id, a.name, a.created_at, 0 as usage_count
             FROM authors a
             WHERE LOWER(a.name) LIKE ?
             ORDER BY a.name
             LIMIT ? OFFSET ?",
            )
            .bind(pat)
            .bind(limit_val)
            .bind(offset_val)
            .fetch_all(&pool)
            .await
            .map_err(|e| e.to_string())?,
            (false, None) => sqlx::query_as(
                "SELECT a.id, a.name, a.created_at, 0 as usage_count
             FROM authors a
             ORDER BY a.name
             LIMIT ? OFFSET ?",
            )
            .bind(limit_val)
            .bind(offset_val)
            .fetch_all(&pool)
            .await
            .map_err(|e| e.to_string())?,
        };

    Ok(AuthorListResponse { authors })
}

#[derive(Clone, PartialEq, Serialize)]
pub struct AuthorListResponse {
    pub authors: Vec<AuthorWithUsage>,
}

pub async fn author_count(app: Library, name_query: Option<String>) -> Result<i64, String> {
    let pool = app.pool.clone();
    let like_pattern = name_query
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("%{}%", s.to_lowercase()));
    let (total,): (i64,) = if let Some(pat) = like_pattern {
        sqlx::query_as("SELECT COUNT(*) FROM authors WHERE LOWER(name) LIKE ?")
            .bind(pat)
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?
    } else {
        sqlx::query_as("SELECT COUNT(*) FROM authors")
            .fetch_one(&pool)
            .await
            .map_err(|e| e.to_string())?
    };
    Ok(total)
}

pub async fn author_create(app: Library, name: String) -> Result<AuthorCreateResponse, String> {
    let pool = app.pool.clone();

    let validated_name = validate_author_name(&name)?;

    let existing: Option<(i64,)> = sqlx::query_as("SELECT id FROM authors WHERE name = ?")
        .bind(&validated_name)
        .fetch_optional(&pool)
        .await
        .map_err(|e| e.to_string())?;

    if existing.is_some() {
        return Err("AUTHOR_EXISTS".to_string());
    }

    let result = sqlx::query("INSERT INTO authors (name) VALUES (?)")
        .bind(&validated_name)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(AuthorCreateResponse {
        id: result.last_insert_rowid(),
    })
}

pub async fn author_get_or_create(app: Library, name: String) -> Result<Author, String> {
    let pool = app.pool.clone();
    let (author, created) = get_or_create_author(&pool, &name).await?;
    if created {
        let _ = app.emit("author-updated", AuthorChangeEvent { id: author.id });
    }
    Ok(author)
}

async fn get_or_create_author(
    pool: &sqlx::SqlitePool,
    name: &str,
) -> Result<(Author, bool), String> {
    let validated_name = validate_author_name(name)?;

    if let Some(existing) =
        sqlx::query_as::<_, Author>("SELECT id, name, created_at FROM authors WHERE name = ?")
            .bind(&validated_name)
            .fetch_optional(pool)
            .await
            .map_err(|e| e.to_string())?
    {
        return Ok((existing, false));
    }

    let key = normalize_author_key(&validated_name);
    let all: Vec<Author> = sqlx::query_as("SELECT id, name, created_at FROM authors ORDER BY id")
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;
    if let Some(matched) = all
        .into_iter()
        .find(|a| normalize_author_key(&a.name) == key)
    {
        return Ok((matched, false));
    }

    let insert = sqlx::query("INSERT OR IGNORE INTO authors (name) VALUES (?)")
        .bind(&validated_name)
        .execute(pool)
        .await
        .map_err(|e| e.to_string())?;
    if insert.rows_affected() > 0 {
        let row = sqlx::query_as::<_, Author>(
            "SELECT id, name, created_at FROM authors WHERE id = ?",
        )
        .bind(insert.last_insert_rowid())
        .fetch_one(pool)
        .await
        .map_err(|e| e.to_string())?;
        return Ok((row, true));
    }

    let existing =
        sqlx::query_as::<_, Author>("SELECT id, name, created_at FROM authors WHERE name = ?")
            .bind(&validated_name)
            .fetch_one(pool)
            .await
            .map_err(|e| e.to_string())?;
    Ok((existing, false))
}

#[derive(Clone, PartialEq, Serialize)]
pub struct AuthorCreateResponse {
    pub id: i64,
}

pub async fn author_update(
    app: Library,
    id: i64,
    name: String,
) -> Result<AuthorUpdateResponse, String> {
    let pool = app.pool.clone();

    let validated_name = validate_author_name(&name)?;

    // Check if another author with the same name exists
    let existing: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM authors WHERE name = ? AND id != ?")
            .bind(&validated_name)
            .bind(id)
            .fetch_optional(&pool)
            .await
            .map_err(|e| e.to_string())?;

    if existing.is_some() {
        return Err("AUTHOR_EXISTS".to_string());
    }

    sqlx::query("UPDATE authors SET name = ? WHERE id = ?")
        .bind(&validated_name)
        .bind(id)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    let _ = app.emit("author-updated", AuthorChangeEvent { id });

    Ok(AuthorUpdateResponse { success: true })
}

#[derive(Clone, PartialEq, Serialize)]
pub struct AuthorUpdateResponse {
    pub success: bool,
}

pub async fn author_delete(app: Library, id: i64) -> Result<AuthorDeleteResponse, String> {
    let pool = app.pool.clone();

    let affected: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM file_authors WHERE author_id = ?")
        .bind(id)
        .fetch_one(&pool)
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query("DELETE FROM file_authors WHERE author_id = ?")
        .bind(id)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    sqlx::query("DELETE FROM authors WHERE id = ?")
        .bind(id)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    let _ = app.emit("author-deleted", AuthorChangeEvent { id });

    Ok(AuthorDeleteResponse {
        success: true,
        affected_files: affected.0,
    })
}

#[derive(Clone, PartialEq, Serialize)]
pub struct AuthorDeleteResponse {
    pub success: bool,
    pub affected_files: i64,
}

/// Bulk-delete authors with no `file_authors` row referencing them. Used
/// by the `/cleanup` page. Emits one `author-deleted` event with `id: 0`
/// as a bulk sentinel; see `tag_delete_unused` for the rationale.
pub async fn author_unused_count(app: Library) -> Result<i64, String> {
    count_unused_authors(&app.pool).await
}

async fn count_unused_authors(pool: &sqlx::SqlitePool) -> Result<i64, String> {
    let (count,): (i64,) = sqlx::query_as(
        "SELECT COUNT(*) FROM authors WHERE NOT EXISTS (SELECT 1 FROM file_authors WHERE author_id = authors.id)",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| e.to_string())?;
    Ok(count)
}

pub async fn author_affected_file_count(app: Library, ids: Vec<i64>) -> Result<i64, String> {
    let file_ids = affected_file_ids_for_authors(&app.pool, &ids).await?;
    Ok(file_ids.len() as i64)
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

async fn affected_file_ids_for_authors(
    pool: &sqlx::SqlitePool,
    ids: &[i64],
) -> Result<Vec<i64>, String> {
    let unique = dedupe_ids(ids);
    if unique.is_empty() {
        return Ok(Vec::new());
    }
    let mut file_ids = HashSet::new();
    for chunk in unique.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT DISTINCT file_id FROM file_authors WHERE author_id IN ({placeholders})"
        );
        let mut q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql));
        for &id in chunk {
            q = q.bind(id);
        }
        let rows = q.fetch_all(pool).await.map_err(|e| e.to_string())?;
        file_ids.extend(rows);
    }
    let mut sorted: Vec<i64> = file_ids.into_iter().collect();
    sorted.sort_unstable();
    Ok(sorted)
}

pub async fn author_delete_unused(app: Library) -> Result<AuthorDeleteUnusedResponse, String> {
    let pool = app.pool.clone();

    let result = sqlx::query(
        "DELETE FROM authors WHERE NOT EXISTS (SELECT 1 FROM file_authors WHERE author_id = authors.id)",
    )
    .execute(&pool)
    .await
    .map_err(|e| e.to_string())?;

    let deleted = result.rows_affected() as i64;
    if deleted > 0 {
        let _ = app.emit("author-deleted", AuthorChangeEvent { id: 0 });
    }

    Ok(AuthorDeleteUnusedResponse { deleted })
}

#[derive(Clone, PartialEq, Serialize)]
pub struct AuthorDeleteUnusedResponse {
    pub deleted: i64,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct AuthorDeleteWithFilesResponse {
    pub deleted_authors: i64,
    pub deleted_files: i64,
    pub deleted_file_ids: Vec<i64>,
    pub failed_file_id: Option<i64>,
    pub error: Option<String>,
}

/// Delete the named authors together with every file crediting any of them.
/// Files are removed first (strict external-resource-first via `file_delete`);
/// only after every file deletion succeeds are the author rows deleted.
/// If a later deletion fails after earlier files were already deleted, returns
/// `deleted_file_ids` alongside `failed_file_id` and `error` and emits
/// `author-updated` so callers can sync their cached counts and file store.
pub async fn author_delete_with_files(
    app: Library,
    ids: Vec<i64>,
) -> Result<AuthorDeleteWithFilesResponse, String> {
    let unique = dedupe_ids(&ids);
    if unique.is_empty() {
        return Ok(AuthorDeleteWithFilesResponse {
            deleted_authors: 0,
            deleted_files: 0,
            deleted_file_ids: Vec::new(),
            failed_file_id: None,
            error: None,
        });
    }

    let pool = app.pool.clone();
    let file_ids = affected_file_ids_for_authors(&pool, &unique).await?;
    let mut deleted_file_ids = Vec::with_capacity(file_ids.len());
    for file_id in file_ids {
        match super::file::delete_move::file_delete(app.clone(), file_id).await {
            Ok(_) => deleted_file_ids.push(file_id),
            Err(err) => {
                if !deleted_file_ids.is_empty() {
                    let _ = app.emit("author-updated", AuthorChangeEvent { id: 0 });
                }
                return Ok(AuthorDeleteWithFilesResponse {
                    deleted_authors: 0,
                    deleted_files: deleted_file_ids.len() as i64,
                    deleted_file_ids,
                    failed_file_id: Some(file_id),
                    error: Some(err),
                });
            }
        }
    }

    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    let mut deleted_authors = 0i64;
    for chunk in unique.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let link_sql = format!("DELETE FROM file_authors WHERE author_id IN ({placeholders})");
        let mut lq = sqlx::query(sqlx::AssertSqlSafe(link_sql));
        for &id in chunk {
            lq = lq.bind(id);
        }
        lq.execute(&mut *tx).await.map_err(|e| e.to_string())?;

        let author_sql = format!("DELETE FROM authors WHERE id IN ({placeholders})");
        let mut aq = sqlx::query(sqlx::AssertSqlSafe(author_sql));
        for &id in chunk {
            aq = aq.bind(id);
        }
        deleted_authors += aq
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected() as i64;
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    let _ = app.emit("author-deleted", AuthorChangeEvent { id: 0 });
    Ok(AuthorDeleteWithFilesResponse {
        deleted_authors,
        deleted_files: deleted_file_ids.len() as i64,
        deleted_file_ids,
        failed_file_id: None,
        error: None,
    })
}

/// Merge `from_id` into `to_id`: every file linked to the source author
/// is relinked to the target (files already linked to both keep only
/// the target), then the source row is deleted. Single transaction;
/// emits the bulk `author-deleted` sentinel so list views refresh everywhere.
pub async fn author_merge(
    app: Library,
    from_id: i64,
    to_id: i64,
) -> Result<AuthorMergeResponse, String> {
    author_merge_many(app, vec![from_id], to_id).await
}

/// Merge all `from_ids` into `to_id` in one transaction, renaming any
/// affected `.txt` files on disk to reflect the updated author metadata.
pub async fn author_merge_many(
    app: Library,
    from_ids: Vec<i64>,
    to_id: i64,
) -> Result<AuthorMergeResponse, String> {
    let pool = app.pool.clone();
    let (moved, affected_files) = merge_authors_many(&pool, &from_ids, to_id).await?;
    for file_id in affected_files {
        let _ = super::file::rename_file_to_match_metadata(&pool, file_id).await;
    }
    let _ = app.emit("author-deleted", AuthorChangeEvent { id: 0 });
    Ok(AuthorMergeResponse { moved })
}

/// The many-to-one merge itself, pool-scoped for testability.
async fn merge_authors_many(
    pool: &sqlx::SqlitePool,
    from_ids: &[i64],
    to_id: i64,
) -> Result<(i64, Vec<i64>), String> {
    let unique_from = dedupe_ids(from_ids);
    if unique_from.is_empty() {
        return Err("MERGE_EMPTY".to_string());
    }
    if unique_from.contains(&to_id) {
        return Err("MERGE_SAME_AUTHOR".to_string());
    }

    let mut check_ids = Vec::with_capacity(unique_from.len() + 1);
    check_ids.extend_from_slice(&unique_from);
    check_ids.push(to_id);
    let mut found_count = 0usize;
    for chunk in check_ids.chunks(500) {
        let placeholders = vec!["?"; chunk.len()].join(",");
        let sql = format!("SELECT id FROM authors WHERE id IN ({placeholders})");
        let mut q = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql));
        for &id in chunk {
            q = q.bind(id);
        }
        found_count += q.fetch_all(pool).await.map_err(|e| e.to_string())?.len();
    }
    if found_count != check_ids.len() {
        return Err("AUTHOR_NOT_FOUND".to_string());
    }

    let affected_files = affected_file_ids_for_authors(pool, &unique_from).await?;

    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    let mut moved = 0i64;
    for &from_id in &unique_from {
        // OR IGNORE: a file linked to both authors would collide on the
        // (file_id, author_id) PK; those links stay and get dropped by the
        // DELETE below instead.
        moved += sqlx::query("UPDATE OR IGNORE file_authors SET author_id = ? WHERE author_id = ?")
            .bind(to_id)
            .bind(from_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?
            .rows_affected() as i64;
        sqlx::query("DELETE FROM file_authors WHERE author_id = ?")
            .bind(from_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query("DELETE FROM authors WHERE id = ?")
            .bind(from_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok((moved, affected_files))
}

#[derive(Clone, PartialEq, Serialize)]
pub struct AuthorMergeResponse {
    /// Files newly linked to the target author (files already linked
    /// to both don't count — they kept their existing target link).
    pub moved: i64,
}

pub async fn author_assign(
    app: Library,
    file_id: i64,
    author_ids: Vec<i64>,
) -> Result<AuthorAssignResponse, String> {
    let pool = app.pool.clone();
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;

    for author_id in &author_ids {
        sqlx::query("INSERT OR IGNORE INTO file_authors (file_id, author_id) VALUES (?, ?)")
            .bind(file_id)
            .bind(author_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    let _ = super::file::rename_file_to_match_metadata(&pool, file_id).await;

    Ok(AuthorAssignResponse { success: true })
}

#[derive(Clone, PartialEq, Serialize)]
pub struct AuthorAssignResponse {
    pub success: bool,
}

pub async fn author_unassign(
    app: Library,
    file_id: i64,
    author_ids: Vec<i64>,
) -> Result<AuthorUnassignResponse, String> {
    let pool = app.pool.clone();
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;

    for author_id in &author_ids {
        sqlx::query("DELETE FROM file_authors WHERE file_id = ? AND author_id = ?")
            .bind(file_id)
            .bind(author_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    tx.commit().await.map_err(|e| e.to_string())?;

    let _ = super::file::rename_file_to_match_metadata(&pool, file_id).await;

    Ok(AuthorUnassignResponse { success: true })
}

#[derive(Clone, PartialEq, Serialize)]
pub struct AuthorUnassignResponse {
    pub success: bool,
}

pub async fn author_set(
    app: Library,
    file_id: i64,
    author_ids: Vec<i64>,
) -> Result<AuthorSetResponse, String> {
    let unique_ids = dedupe_ids(&author_ids);
    if unique_ids.is_empty() {
        return Err("AUTHOR_REQUIRED".to_string());
    }
    let pool = app.pool.clone();

    // Replace the full set of authors atomically: a mid-loop failure must not
    // leave the file with a partially-applied author set.
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;

    // First remove all existing author assignments for this file
    sqlx::query("DELETE FROM file_authors WHERE file_id = ?")
        .bind(file_id)
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;

    // Then add the new author assignments
    for author_id in &unique_ids {
        sqlx::query("INSERT INTO file_authors (file_id, author_id) VALUES (?, ?)")
            .bind(file_id)
            .bind(author_id)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }

    tx.commit().await.map_err(|e| e.to_string())?;

    let _ = super::file::rename_file_to_match_metadata(&pool, file_id).await;

    Ok(AuthorSetResponse { success: true })
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct AuthorSetResponse {
    pub success: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Minimal authors + file_authors schema for merge tests.
    async fn seeded_pool() -> sqlx::SqlitePool {
        let pool = sqlx::SqlitePool::connect(":memory:").await.unwrap();
        sqlx::query(
            "CREATE TABLE authors (\
                id INTEGER PRIMARY KEY AUTOINCREMENT,\
                name TEXT NOT NULL UNIQUE\
            );\
            CREATE TABLE file_authors (\
                file_id INTEGER NOT NULL,\
                author_id INTEGER NOT NULL,\
                PRIMARY KEY (file_id, author_id)\
            );\
            INSERT INTO authors (id, name) VALUES (1, 'Alpha'), (2, 'Beta');\
            INSERT INTO file_authors (file_id, author_id) VALUES \
                (10, 1), (20, 1), (20, 2), (30, 2);",
        )
        .execute(&pool)
        .await
        .unwrap();
        // Seed layout: file 10 has only the source author, file 20 has
        // both, file 30 has only the target.
        pool
    }

    #[tokio::test]
    async fn merge_relinks_files_and_deletes_source() {
        let pool = seeded_pool().await;
        let (moved, affected) = merge_authors_many(&pool, &[1], 2).await.unwrap();
        // file 10 newly links to target; file 20 already had it.
        assert_eq!(moved, 1);
        assert_eq!(affected, vec![10, 20]);

        let links: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT file_id, author_id FROM file_authors ORDER BY file_id, author_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(links, vec![(10, 2), (20, 2), (30, 2)]);

        let authors: Vec<(i64,)> = sqlx::query_as("SELECT id FROM authors ORDER BY id")
            .fetch_all(&pool)
            .await
            .unwrap();
        assert_eq!(authors, vec![(2,)]);
    }

    #[tokio::test]
    async fn merge_many_combines_multiple_sources_into_target() {
        let pool = seeded_pool().await;
        sqlx::query("INSERT INTO authors (id, name) VALUES (3, 'Gamma'), (4, 'Unused')")
            .execute(&pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO file_authors (file_id, author_id) VALUES (40, 3)")
            .execute(&pool)
            .await
            .unwrap();

        assert_eq!(count_unused_authors(&pool).await.unwrap(), 1);
        assert_eq!(
            affected_file_ids_for_authors(&pool, &[1, 3, 1])
                .await
                .unwrap(),
            vec![10, 20, 40]
        );

        let (moved, affected) = merge_authors_many(&pool, &[1, 3, 4], 2).await.unwrap();
        assert_eq!(moved, 2);
        assert_eq!(affected, vec![10, 20, 40]);

        let links: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT file_id, author_id FROM file_authors ORDER BY file_id, author_id",
        )
        .fetch_all(&pool)
        .await
        .unwrap();
        assert_eq!(links, vec![(10, 2), (20, 2), (30, 2), (40, 2)]);
        assert_eq!(count_unused_authors(&pool).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn merge_rejects_same_author_empty_and_missing_rows() {
        let pool = seeded_pool().await;
        assert_eq!(
            merge_authors_many(&pool, &[], 2).await.unwrap_err(),
            "MERGE_EMPTY"
        );
        assert_eq!(
            merge_authors_many(&pool, &[1], 1).await.unwrap_err(),
            "MERGE_SAME_AUTHOR"
        );
        assert_eq!(
            merge_authors_many(&pool, &[1], 99).await.unwrap_err(),
            "AUTHOR_NOT_FOUND"
        );
        assert_eq!(
            merge_authors_many(&pool, &[99], 2).await.unwrap_err(),
            "AUTHOR_NOT_FOUND"
        );
        // Nothing was written by the rejected merges.
        let count: (i64,) = sqlx::query_as("SELECT COUNT(*) FROM file_authors")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count.0, 4);
    }

    #[tokio::test]
    async fn get_or_create_folds_nfc_and_case() {
        let pool = crate::commands::test_helpers::setup_db().await;
        let (first, created_first) = get_or_create_author(&pool, FALLBACK_AUTHOR_NAME)
            .await
            .unwrap();
        assert!(created_first);
        assert_eq!(first.name, FALLBACK_AUTHOR_NAME);

        let (second, created_second) = get_or_create_author(&pool, FALLBACK_AUTHOR_NAME)
            .await
            .unwrap();
        assert!(!created_second);
        assert_eq!(second.id, first.id);

        // NFD vs NFC katakana variant collapses to the same row.
        let (nfc_row, created_nfc) = get_or_create_author(&pool, "ブッパ").await.unwrap();
        assert!(created_nfc);
        let (nfd_row, created_nfd) = get_or_create_author(&pool, "フ\u{3099}ッパ")
            .await
            .unwrap();
        assert!(!created_nfd);
        assert_eq!(nfd_row.id, nfc_row.id);
    }

    #[tokio::test]
    async fn delete_with_files_removes_files_and_authors_and_author_set_rejects_empty() {
        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("storage");
        std::fs::create_dir_all(storage.join("novel")).unwrap();
        let source_a = dir.path().join("a.txt");
        let source_b = dir.path().join("b.txt");
        std::fs::write(&source_a, b"text a").unwrap();
        std::fs::write(&source_b, b"text b").unwrap();

        let lib = Library::open(dir.path().join("profile"), |_, _| {})
            .await
            .unwrap();
        crate::commands::settings::settings_set(
            lib.clone(),
            "storage_path".into(),
            storage.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
        let novel = crate::commands::category::category_for_slug(lib.clone(), "novel".into())
            .await
            .unwrap();
        let a_id = author_create(lib.clone(), "Author A".into())
            .await
            .unwrap()
            .id;
        let b_id = author_create(lib.clone(), "Author B".into())
            .await
            .unwrap()
            .id;
        let file_a = crate::commands::file::create_replace::file_create(
            lib.clone(),
            source_a.to_string_lossy().into_owned(),
            "Book A".into(),
            Some(novel.id),
            None,
            Some(vec![a_id]),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .id;
        let file_b = crate::commands::file::create_replace::file_create(
            lib.clone(),
            source_b.to_string_lossy().into_owned(),
            "Book B".into(),
            Some(novel.id),
            None,
            Some(vec![b_id]),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .id;

        assert_eq!(
            author_set(lib.clone(), file_a, Vec::new())
                .await
                .unwrap_err(),
            "AUTHOR_REQUIRED"
        );
        assert_eq!(
            author_affected_file_count(lib.clone(), vec![a_id])
                .await
                .unwrap(),
            1
        );

        let res = author_delete_with_files(lib.clone(), vec![a_id])
            .await
            .unwrap();
        assert_eq!(res.deleted_authors, 1);
        assert_eq!(res.deleted_files, 1);
        assert_eq!(res.deleted_file_ids, vec![file_a]);
        assert!(res.failed_file_id.is_none());
        assert!(res.error.is_none());

        let remaining_files: Vec<i64> = sqlx::query_scalar("SELECT id FROM files")
            .fetch_all(&lib.pool)
            .await
            .unwrap();
        assert_eq!(remaining_files, vec![file_b]);
        let remaining_authors: Vec<i64> = sqlx::query_scalar("SELECT id FROM authors")
            .fetch_all(&lib.pool)
            .await
            .unwrap();
        assert_eq!(remaining_authors, vec![b_id]);
    }

    #[tokio::test]
    async fn author_delete_with_files_reports_partial_deletions_on_later_failure() {
        use std::sync::{Arc, Mutex};

        let dir = tempfile::tempdir().unwrap();
        let storage = dir.path().join("storage");
        std::fs::create_dir_all(storage.join("novel")).unwrap();
        let source_1 = dir.path().join("first.txt");
        let source_2 = dir.path().join("second.txt");
        std::fs::write(&source_1, b"text 1").unwrap();
        std::fs::write(&source_2, b"text 2").unwrap();

        let events: Arc<Mutex<Vec<(&'static str, serde_json::Value)>>> =
            Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let lib = Library::open(dir.path().join("profile"), move |name, payload| {
            sink.lock().unwrap().push((name, payload));
        })
        .await
        .unwrap();
        crate::commands::settings::settings_set(
            lib.clone(),
            "storage_path".into(),
            storage.to_string_lossy().into_owned(),
        )
        .await
        .unwrap();
        let novel = crate::commands::category::category_for_slug(lib.clone(), "novel".into())
            .await
            .unwrap();
        let author_id = author_create(lib.clone(), "Locked Author".into())
            .await
            .unwrap()
            .id;

        let file_1 = crate::commands::file::create_replace::file_create(
            lib.clone(),
            source_1.to_string_lossy().into_owned(),
            "Part One".into(),
            Some(novel.id),
            None,
            Some(vec![author_id]),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .id;
        let file_2 = crate::commands::file::create_replace::file_create(
            lib.clone(),
            source_2.to_string_lossy().into_owned(),
            "Part Two".into(),
            Some(novel.id),
            None,
            Some(vec![author_id]),
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
        .id;

        // Replace file_2's stored file on disk with a directory so fs::remove_file fails.
        let stored_2: String = sqlx::query_scalar("SELECT path FROM files WHERE id = ?")
            .bind(file_2)
            .fetch_one(&lib.pool)
            .await
            .unwrap();
        let abs_2 = storage.join(&stored_2);
        std::fs::remove_file(&abs_2).unwrap();
        std::fs::create_dir(&abs_2).unwrap();

        events.lock().unwrap().clear();
        let res = author_delete_with_files(lib.clone(), vec![author_id])
            .await
            .unwrap();
        assert_eq!(res.deleted_authors, 0);
        assert_eq!(res.deleted_files, 1);
        assert_eq!(res.deleted_file_ids, vec![file_1]);
        assert_eq!(res.failed_file_id, Some(file_2));
        assert!(res.error.is_some());

        let emitted = events.lock().unwrap().clone();
        assert!(
            emitted
                .iter()
                .any(|(name, p)| *name == "file-deleted" && p["id"] == file_1),
            "expected file-deleted for {file_1}: {emitted:?}"
        );
        assert!(
            emitted.iter().any(|(name, _)| *name == "author-updated"),
            "expected author-updated event: {emitted:?}"
        );
        assert!(
            !emitted
                .iter()
                .any(|(name, p)| *name == "file-deleted" && p["id"] == file_2),
            "must not emit file-deleted for failed file {file_2}: {emitted:?}"
        );
        assert!(
            !emitted.iter().any(|(name, _)| *name == "author-deleted"),
            "must not emit author-deleted on partial failure: {emitted:?}"
        );

        let remaining_files: Vec<i64> = sqlx::query_scalar("SELECT id FROM files")
            .fetch_all(&lib.pool)
            .await
            .unwrap();
        assert_eq!(remaining_files, vec![file_2]);
        let author_exists: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM authors WHERE id = ?")
            .bind(author_id)
            .fetch_one(&lib.pool)
            .await
            .unwrap();
        assert_eq!(author_exists, 1);

        let _ = std::fs::remove_dir(&abs_2);
    }
}
