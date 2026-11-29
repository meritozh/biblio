use super::*;

const SELECT_COLS: &str = "f.id, f.path, f.display_name, f.category_id, f.file_status, \
    f.in_storage, f.original_path, f.progress, f.storage_kind, f.remote_provider, \
    f.local_cache_path, f.is_favorite, f.created_at, f.updated_at";

/// A filtered, ordered shelf. The same scope supplies pages and file positions.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FileScope {
    pub category_id: Option<i64>,
    pub status: Option<String>,
    pub sort_by: Option<String>,
    pub sort_desc: Option<bool>,
    pub conditions: Vec<FilterCondition>,
    pub query: Option<String>,
}

struct ScopeSql {
    from_where: String,
    order: String,
    binds: Vec<String>,
}

impl FileScope {
    async fn sql(&self, pool: &sqlx::SqlitePool) -> Result<ScopeSql, String> {
        let by = self.sort_by.as_deref();
        let desc = self.sort_desc.unwrap_or(true);
        let (sort_join, mut order) = match by {
            Some(key) if key.starts_with("field:") => {
                custom_sort_clause(pool, key, desc, "f").await
            }
            _ => None,
        }
        .unwrap_or_else(|| (String::new(), order_by_clause(by, desc, "f")));
        order.push_str(", f.id ASC");

        let mut binds = Vec::new();
        let q = self.query.as_deref().unwrap_or_default().trim();
        let (text_join, predicate) = match prepare_search_filter(q) {
            Some(SearchFilter::Fts(expr)) => {
                binds.push(expr);
                (
                    " JOIN files_fts ON files_fts.rowid = f.id",
                    "files_fts MATCH ?",
                )
            }
            Some(SearchFilter::Like(pattern)) => {
                binds.extend([pattern.clone(), pattern]);
                (
                    "",
                    "(f.display_name LIKE ? ESCAPE '\\' OR f.path LIKE ? ESCAPE '\\')",
                )
            }
            None if q.is_empty() => ("", "1 = 1"),
            None => {
                return Ok(ScopeSql {
                    from_where: "FROM files f WHERE 0".into(),
                    order: "ORDER BY f.id".into(),
                    binds,
                });
            }
        };
        let mut from_where = format!("FROM files f{text_join}{sort_join} WHERE {predicate}");
        if let Some(id) = self.category_id {
            from_where.push_str(&format!(" AND f.category_id = {id}"));
        }
        if let Some(status) = &self.status {
            if !matches!(status.as_str(), "available" | "missing" | "moved") {
                return Err(format!("Invalid file_status filter: {status}"));
            }
            from_where.push_str(" AND f.file_status = ?");
            binds.push(status.clone());
        }
        let (filter_sql, filter_binds) = build_filter_sql(&self.conditions, "f");
        from_where.push_str(&filter_sql);
        binds.extend(filter_binds);
        Ok(ScopeSql {
            from_where,
            order,
            binds,
        })
    }

    pub async fn page(
        &self,
        app: &Library,
        offset: i64,
        limit: i64,
    ) -> Result<FileListResponse, String> {
        let sql = self.sql(&app.pool).await?;
        let mut tx = app.pool.begin().await.map_err(|e| e.to_string())?;
        let rows_sql = format!(
            "SELECT {SELECT_COLS} {} {} LIMIT ? OFFSET ?",
            sql.from_where, sql.order
        );
        let count_sql = format!("SELECT COUNT(*) {}", sql.from_where);
        let mut rows = sqlx::query_as::<_, FileEntry>(&rows_sql);
        let mut count = sqlx::query_scalar::<_, i64>(&count_sql);
        for bind in &sql.binds {
            rows = rows.bind(bind);
            count = count.bind(bind);
        }
        let files = rows
            .bind(limit)
            .bind(offset)
            .fetch_all(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        let total = count.fetch_one(&mut *tx).await.map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(FileListResponse {
            files: hydrate_file_items(&app.pool, files).await?,
            total,
        })
    }

    /// The current total and the zero-based file index, if the file matches.
    pub async fn locate(&self, app: &Library, id: i64) -> Result<(i64, Option<i64>), String> {
        let sql = self.sql(&app.pool).await?;
        let rank = format!(
            "SELECT COUNT(*), MAX(CASE WHEN id = ? THEN idx END) FROM (
                SELECT f.id, ROW_NUMBER() OVER ({}) - 1 AS idx {}
            )",
            sql.order, sql.from_where
        );
        let mut query = sqlx::query_as::<_, (i64, Option<i64>)>(&rank).bind(id);
        for bind in &sql.binds {
            query = query.bind(bind);
        }
        query.fetch_one(&app.pool).await.map_err(|e| e.to_string())
    }
}

/// Paginated file list with optional free-text query.
pub async fn file_list(
    app: Library,
    category_id: Option<i64>,
    _tag_ids: Option<Vec<i64>>,
    status: Option<String>,
    sort_by: Option<String>,
    sort_desc: Option<bool>,
    conditions: Option<Vec<FilterCondition>>,
    query: Option<String>,
    limit: Option<i32>,
    offset: Option<i32>,
) -> Result<FileListResponse, String> {
    FileScope {
        category_id,
        status,
        sort_by,
        sort_desc,
        conditions: conditions.unwrap_or_default(),
        query,
    }
    .page(&app, offset.unwrap_or(0).into(), limit.unwrap_or(50).into())
    .await
}

#[derive(Serialize)]
pub struct FileListResponse {
    pub files: Vec<FileListItem>,
    pub total: i64,
}

/// Hydrate a list of `FileEntry` rows into `FileListItem`s by fetching their
/// associated tags and authors. Matches the per-file loop used inside `file_list`.
pub(super) async fn hydrate_file_items(
    pool: &sqlx::SqlitePool,
    files: Vec<FileEntry>,
) -> Result<Vec<FileListItem>, String> {
    // Same boundary-resolve shape as file_list — load roots once, then
    // rebuild absolute paths from the stored relative values per row.
    let roots = crate::commands::settings::load_path_roots(pool).await?;

    let mut items = Vec::with_capacity(files.len());
    for file in files {
        let tags: Vec<Tag> = sqlx::query_as(
            "SELECT t.id, t.name, t.color, t.created_at FROM tags t
             INNER JOIN file_tags ft ON t.id = ft.tag_id WHERE ft.file_id = ?",
        )
        .bind(file.id)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;

        let authors: Vec<Author> = sqlx::query_as(
            "SELECT a.id, a.name, a.created_at FROM authors a
             INNER JOIN file_authors fa ON a.id = fa.author_id WHERE fa.file_id = ?",
        )
        .bind(file.id)
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;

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

        items.push(FileListItem {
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
            tags,
            authors,
        });
    }
    Ok(items)
}

/// Fetch a set of files by id, hydrated with tags/authors so the
/// frontend's `fileStore.byId` can be populated directly. Used by the
/// collection drill-down: `collection_list` returns ids only; the route
/// hydrates the drilled-into collection's rows on click so the FileList
/// grid finds them in `byId` regardless of which page they sit on in
/// the main paginated view. Also used for the post-fetch cover-row
/// hydration so novel collection cards can render `<NovelCover>` with
/// the picked member's tags + display_name.
pub async fn file_list_by_ids(app: Library, ids: Vec<i64>) -> Result<Vec<FileListItem>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let pool = app.pool.clone();

    // SQLite has a 999-parameter limit; chunk to stay safely under it. For
    // the comic-drill use case `ids.len()` is rarely above a few hundred,
    // but the chunked loop keeps the command honest for larger drills.
    const CHUNK: usize = 500;
    let mut files: Vec<FileEntry> = Vec::with_capacity(ids.len());
    for chunk in ids.chunks(CHUNK) {
        let placeholders = std::iter::repeat("?")
            .take(chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let query = format!(
            "SELECT f.id, f.path, f.display_name, f.category_id, f.file_status,
                    f.in_storage, f.original_path, f.progress, f.storage_kind, f.remote_provider, f.local_cache_path, f.is_favorite, f.created_at, f.updated_at
             FROM files f WHERE f.id IN ({placeholders})",
        );
        let mut q = sqlx::query_as::<_, FileEntry>(&query);
        for id in chunk {
            q = q.bind(id);
        }
        let mut rows: Vec<FileEntry> = q
            .fetch_all(&pool)
            .await
            .map_err(|e| format!("Failed to load files by ids: {e}"))?;
        files.append(&mut rows);
    }
    hydrate_file_items(&pool, files).await
}

/// Visible custom fields for one native catalog page, in the schema's card order.
pub async fn card_metadata(
    app: Library,
    ids: Vec<i64>,
) -> Result<std::collections::HashMap<i64, Vec<(String, String)>>, String> {
    let mut values = std::collections::HashMap::<_, Vec<_>>::new();
    for chunk in ids.chunks(500) {
        let mut query=sqlx::QueryBuilder::new(
            "SELECT f.id,s.label,m.value FROM files f JOIN categories c ON c.id=f.category_id
             JOIN schema_fields s ON s.schema_id=c.schema_slug AND s.card_visible AND s.semantic IS NULL
             JOIN metadata m ON m.file_id=f.id AND m.key=s.field_key WHERE f.id IN (");
        let mut ids = query.separated(", ");
        for id in chunk {
            ids.push_bind(id);
        }
        query.push(") ORDER BY f.id,s.order_index,s.id");
        for (id, label, value) in query
            .build_query_as::<(i64, String, String)>()
            .fetch_all(&app.pool)
            .await
            .map_err(|e| e.to_string())?
        {
            values.entry(id).or_default().push((label, value));
        }
    }
    Ok(values)
}
