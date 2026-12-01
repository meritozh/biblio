use super::*;
/// Minimum query length, in Unicode characters, for an FTS5 trigram lookup.
/// Trigram only indexes 3-character windows, so anything shorter has no
/// indexed term to match.
const TRIGRAM_MIN_CHARS: usize = 3;

/// Latin tokens shorter than this stay exact-only — edit-distance expansion
/// on 3-char words is too noisy (almost every neighbor hits something).
const FUZZY_MIN_CHARS: usize = 4;

/// Cap fuzzy expansions per token so a long typo doesn't explode the MATCH
/// expression into hundreds of OR clauses.
const FUZZY_VARIANT_CAP: usize = 16;

/// What kind of SQL filter to apply for a typed search query. Returned by
/// [`prepare_search_filter`] so `file_list` / `file_lucky` can pick the
/// matching SQL.
pub(super) enum SearchFilter {
    /// Use FTS5 `MATCH` with the given expression. Fast, ranked.
    Fts(String),
    /// Use `display_name LIKE %p% OR path LIKE %p%` with the given pattern
    /// (already wrapped with `%` and SQL wildcards escaped). Used for
    /// queries shorter than the trigram window.
    Like(String),
}

/// Translate a user-typed query into either an FTS5 MATCH expression or a
/// LIKE fallback for sub-trigram-length queries.
///
/// Strategy:
///   1. Replace every FTS5 operator character (`"'`:()-+*^`) with a space
///      so we never accidentally parse a user's punctuation as syntax.
///   2. Split on whitespace; if no remaining token is ≥ 3 chars, fall back
///      to `LIKE '%q%'` against the trimmed raw query — trigram indexes
///      3-character windows and returns nothing for shorter input.
///   3. Otherwise quote each ≥3-char token and AND them together. The
///      trigram tokenizer matches substrings inside indexed text, so we
///      don't need a `*` prefix marker.
///   4. For Latin alphanumeric tokens ≥ 4 chars, OR in edit-distance-1
///      variants (single deletion + adjacent transposition) so typos like
///      `kafaka` still hit `kafka`. CJK stays exact — a wrong character is
///      a different word, not a typo in the Latin sense.
///
/// Returns None if the query has no usable content (all whitespace, all
/// punctuation, etc.) — callers should treat that as "no filter" rather
/// than issuing an empty MATCH (which FTS5 rejects).
pub(super) fn prepare_search_filter(raw: &str) -> Option<SearchFilter> {
    let sanitized: String = raw
        .chars()
        .map(|c| match c {
            '"' | '\'' | ':' | '(' | ')' | '+' | '-' | '*' | '^' => ' ',
            c => c,
        })
        .collect();

    let terms: Vec<&str> = sanitized
        .split_whitespace()
        .filter(|t| !t.is_empty())
        .collect();

    if terms.is_empty() {
        return None;
    }

    // FTS5's trigram tokenizer only indexes 3-char windows, so a sub-trigram
    // token can never MATCH and — ANDed with the rest — would zero out the
    // whole query (e.g. "JP 火影忍者" returned nothing). Keep only tokens long
    // enough for the index; drop the shorter ones from the FTS expression.
    let fts_terms: Vec<&str> = terms
        .iter()
        .copied()
        .filter(|t| t.chars().count() >= TRIGRAM_MIN_CHARS)
        .collect();

    if fts_terms.is_empty() {
        // No token reaches the trigram window — fall back to a LIKE scan over
        // the raw trimmed query. Escape `%`, `_`, and `\` so the user can't
        // smuggle wildcards into the pattern.
        let pattern = raw
            .trim()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        if pattern.is_empty() {
            return None;
        }
        return Some(SearchFilter::Like(format!("%{}%", pattern)));
    }

    // Each token becomes either `"exact"` or `("exact" OR "fuzzy" …)`.
    // FTS5 requires an explicit AND next to parenthesized OR groups.
    let clauses: Vec<String> = fts_terms.iter().map(|t| fts_clause_for_term(t)).collect();
    Some(SearchFilter::Fts(clauses.join(" AND ")))
}

fn quote_fts_term(term: &str) -> String {
    format!("\"{}\"", term)
}

/// Latin alphanumeric tokens are eligible for typo expansion. Everything
/// else (CJK, punctuation leftovers, short words) stays exact-only.
fn is_fuzzy_eligible(term: &str) -> bool {
    let len = term.chars().count();
    len >= FUZZY_MIN_CHARS && term.chars().all(|c| c.is_ascii_alphanumeric())
}

/// Build the MATCH clause for one token, optionally OR-ing edit-distance-1
/// neighbors for Latin typos.
fn fts_clause_for_term(term: &str) -> String {
    let exact = quote_fts_term(term);
    if !is_fuzzy_eligible(term) {
        return exact;
    }

    let variants = edit_distance_1_variants(term);
    if variants.is_empty() {
        return exact;
    }

    let mut parts = Vec::with_capacity(1 + variants.len());
    parts.push(exact);
    for variant in variants {
        parts.push(quote_fts_term(&variant));
    }
    format!("({})", parts.join(" OR "))
}

/// Generate deletion + adjacent-transposition variants. Substitutions and
/// insertions are skipped: the fan-out is huge and trigram already covers
/// many near-miss substrings for free.
fn edit_distance_1_variants(term: &str) -> Vec<String> {
    let chars: Vec<char> = term.chars().collect();
    let mut out: Vec<String> = Vec::new();

    for i in 0..chars.len() {
        let deleted: String = chars
            .iter()
            .enumerate()
            .filter(|(j, _)| *j != i)
            .map(|(_, c)| *c)
            .collect();
        if deleted.chars().count() >= TRIGRAM_MIN_CHARS {
            out.push(deleted);
        }
    }

    for i in 0..chars.len().saturating_sub(1) {
        let mut swapped = chars.clone();
        swapped.swap(i, i + 1);
        out.push(swapped.into_iter().collect());
    }

    out.sort_unstable();
    out.dedup();
    out.retain(|v| v != term);
    out.truncate(FUZZY_VARIANT_CAP);
    out
}

/// Thin alias over [`listing::file_list`] with a required `query`. Kept so
/// older callers / integration tests keep working; new code should invoke
/// `file_list` with an optional `query` instead.
pub async fn file_search(
    app: Library,
    query: String,
    category_id: Option<i64>,
    tag_ids: Option<Vec<i64>>,
    _metadata_filters: Option<Vec<MetadataFilter>>,
    sort_by: Option<String>,
    sort_desc: Option<bool>,
    conditions: Option<Vec<FilterCondition>>,
    limit: Option<i32>,
    offset: Option<i32>,
) -> Result<FileListResponse, String> {
    super::listing::file_list(
        app,
        category_id,
        tag_ids,
        None,
        sort_by,
        sort_desc,
        conditions,
        Some(query),
        limit,
        offset,
    )
    .await
}

pub async fn file_lucky(
    app: Library,
    category_id: Option<i64>,
    query: Option<String>,
    conditions: Option<Vec<FilterCondition>>,
    limit: Option<i32>,
) -> Result<Vec<FileListItem>, String> {
    let pool = app.pool.clone();
    let limit = limit.unwrap_or(3).clamp(1, 12);
    let (filter_sql, filter_binds) = build_filter_sql(conditions.as_deref().unwrap_or(&[]), "f");

    let mut where_tail = String::new();
    if let Some(cat_id) = category_id {
        where_tail.push_str(&format!(" AND f.category_id = {}", cat_id));
    }
    where_tail.push_str(&filter_sql);

    let trimmed_query = query.as_deref().map(str::trim).filter(|q| !q.is_empty());

    let files: Vec<FileEntry> = if let Some(q) = trimmed_query {
        let Some(search_filter) = prepare_search_filter(q) else {
            return Ok(Vec::new());
        };
        let (row_query, bind_value) = match &search_filter {
            SearchFilter::Fts(expr) => (
                format!(
                    "SELECT f.id, f.path, f.display_name, f.category_id, f.file_status, f.in_storage, f.original_path, f.progress, f.storage_kind, f.remote_provider, f.local_cache_path, f.is_favorite, f.created_at, f.updated_at \
                     FROM files f \
                     JOIN files_fts ON files_fts.rowid = f.id \
                     WHERE files_fts MATCH ?{} \
                     ORDER BY RANDOM() LIMIT {}",
                    where_tail, limit
                ),
                expr.clone(),
            ),
            SearchFilter::Like(pattern) => (
                format!(
                    "SELECT f.id, f.path, f.display_name, f.category_id, f.file_status, f.in_storage, f.original_path, f.progress, f.storage_kind, f.remote_provider, f.local_cache_path, f.is_favorite, f.created_at, f.updated_at \
                     FROM files f \
                     WHERE (f.display_name LIKE ? ESCAPE '\\' OR f.path LIKE ? ESCAPE '\\'){} \
                     ORDER BY RANDOM() LIMIT {}",
                    where_tail, limit
                ),
                pattern.clone(),
            ),
        };

        let mut row_stmt = sqlx::query_as::<_, FileEntry>(&row_query).bind(&bind_value);
        if matches!(search_filter, SearchFilter::Like(_)) {
            row_stmt = row_stmt.bind(&bind_value);
        }
        for b in &filter_binds {
            row_stmt = row_stmt.bind(b);
        }
        row_stmt.fetch_all(&pool).await.map_err(|e| e.to_string())?
    } else {
        let row_query = format!(
            "SELECT f.id, f.path, f.display_name, f.category_id, f.file_status, f.in_storage, f.original_path, f.progress, f.storage_kind, f.remote_provider, f.local_cache_path, f.is_favorite, f.created_at, f.updated_at \
             FROM files f \
             WHERE 1=1{} \
             ORDER BY RANDOM() LIMIT {}",
            where_tail, limit
        );
        let mut row_stmt = sqlx::query_as::<_, FileEntry>(&row_query);
        for b in &filter_binds {
            row_stmt = row_stmt.bind(b);
        }
        row_stmt.fetch_all(&pool).await.map_err(|e| e.to_string())?
    };

    hydrate_file_items(&pool, files).await
}

pub async fn file_check_status(
    app: Library,
    file_ids: Option<Vec<i64>>,
) -> Result<FileCheckStatusResponse, String> {
    let pool = app.pool.clone();

    let files: Vec<FileEntry> = match file_ids {
        Some(ids) => {
            let placeholders = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
            let query = format!(
                "SELECT id, path, display_name, category_id, file_status, in_storage, original_path, progress, storage_kind, remote_provider, local_cache_path, is_favorite, created_at, updated_at FROM files WHERE id IN ({})",
                placeholders
            );
            sqlx::query_as(&query)
                .fetch_all(&pool)
                .await
                .map_err(|e| e.to_string())?
        }
        None => {
            sqlx::query_as("SELECT id, path, display_name, category_id, file_status, in_storage, original_path, progress, storage_kind, remote_provider, local_cache_path, is_favorite, created_at, updated_at FROM files")
                .fetch_all(&pool)
                .await
                .map_err(|e| e.to_string())?
        }
    };

    // Resolve stored relative path to absolute before stat-ing. Without
    // the resolve, `Path::exists()` would test a non-existent relative
    // path and mark every row as 'missing' once paths went root-relative.
    //
    // Remote-row behavior CHANGED with the path-relativization refactor:
    // previously this
    // function stat'd every row's path verbatim, which for remote rows
    // was a Baidu provider path (e.g. `/apps/biblio/<base64>.cbz`) that
    // never exists locally → every remote was incorrectly marked
    // 'missing' on every check. The branch below treats remote rows as
    // 'available' unless a local cache exists AND that cache file is
    // gone. Either case (no cache, or cache present and intact) leaves
    // the row available; only a missing cache flips a remote to
    // 'missing'. This matches "is the user's view of this row still
    // usable?" — what the file_status column actually means.
    let roots = super::settings::load_path_roots(&pool).await?;

    let mut updated = Vec::new();
    for file in files {
        let kind = file.storage_kind.as_deref().unwrap_or("local");
        let abs = crate::path_resolve::to_absolute(
            kind,
            &file.path,
            &roots.storage_path,
            &roots.app_root,
        );
        let exists = if kind == "remote" {
            file.local_cache_path
                .as_ref()
                .filter(|s| !s.is_empty())
                .map(|p| crate::path_resolve::cache_to_absolute(p, &roots.storage_path).exists())
                .unwrap_or(true)
        } else {
            abs.exists()
        };
        let new_status = if exists { "available" } else { "missing" };

        if file.file_status != new_status {
            sqlx::query("UPDATE files SET file_status = ? WHERE id = ?")
                .bind(new_status)
                .bind(file.id)
                .execute(&pool)
                .await
                .map_err(|e| e.to_string())?;

            updated.push(FileStatusUpdate {
                id: file.id,
                status: new_status.to_string(),
            });
        }
    }

    Ok(FileCheckStatusResponse { updated })
}

#[derive(Serialize)]
pub struct FileStatusUpdate {
    pub id: i64,
    pub status: String,
}

#[derive(Serialize)]
pub struct FileCheckStatusResponse {
    pub updated: Vec<FileStatusUpdate>,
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
    // Commit the new copy before retiring the old one. A validation, copy,
    // cover or database error must leave the curated library entry intact.
    let mut created = file_create(
        app.clone(),
        path,
        display_name,
        category_id,
        tag_ids,
        author_ids,
        metadata,
        progress,
        is_favorite,
        cover_data,
        cover_mime_type,
        staged_cover_path,
    )
    .await?;
    if let Err(error) = removal::remove(&app, existing_file_id).await {
        let cleanup_warning = format!("The existing record was not deleted: {error}");
        created.warning = Some(match created.warning {
            Some(source_warning) => format!("{source_warning}\n{cleanup_warning}"),
            None => cleanup_warning,
        });
    }
    Ok(created)
}

#[cfg(test)]
mod tests {
    use super::{FileCreateResponse, file_replace};
    use crate::{
        commands::{file::create_replace::file_get, test_helpers::Profile},
        schema::{COMIC, NOVEL},
    };
    use std::{fs, path::Path};

    async fn replace(
        profile: &Profile,
        old_id: i64,
        source: &Path,
        schema: &str,
    ) -> FileCreateResponse {
        file_replace(
            profile.app.clone(),
            old_id,
            source.to_str().unwrap().into(),
            "Replacement".into(),
            Some(profile.category(schema).await),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn replace_removes_the_old_cache() {
        let profile = Profile::new().await;
        let old_cache = profile.storage.join(".cache/previous.txt");
        fs::create_dir_all(old_cache.parent().unwrap()).unwrap();
        fs::write(&old_cache, b"old cache").unwrap();
        let source = profile.sources.join("incoming.txt");
        fs::write(&source, b"new text").unwrap();
        // The old split copy's remote parts have already been deleted.
        sqlx::raw_sql(
            "INSERT INTO files (id, path, display_name, storage_kind, remote_container, local_cache_path)
             VALUES (77, 'placeholder', 'Old book', 'remote', 'bbx1-split', '.cache/previous.txt');
             INSERT INTO reader_books (file_id, paragraph_byte, restart_byte) VALUES (77, 2, 3);",
        )
        .execute(&profile.app.pool)
        .await
        .unwrap();

        let created = replace(&profile, 77, &source, NOVEL).await;
        assert!(created.warning.is_none());
        assert!(created.source_disposed);
        assert!(!old_cache.exists());
        assert_eq!(
            file_get(profile.app.clone(), 77).await.err().as_deref(),
            Some("File not found")
        );
        let position: Option<i64> =
            sqlx::query_scalar("SELECT restart_byte FROM reader_books WHERE file_id = 77")
                .fetch_optional(&profile.app.pool)
                .await
                .unwrap();
        assert_eq!(position, None);
        let new_record = file_get(profile.app.clone(), created.id).await.unwrap();
        assert_eq!(fs::read(new_record.path).unwrap(), b"new text");
    }

    #[tokio::test]
    async fn replace_of_an_external_record_keeps_its_file() {
        let profile = Profile::new().await;
        let external = profile.sources.join("previous.txt");
        fs::write(&external, b"previous text").unwrap();
        let source = profile.sources.join("incoming.txt");
        fs::write(&source, b"new text").unwrap();
        let old_id =
            sqlx::query("INSERT INTO files (path, display_name) VALUES (?, 'External book')")
                .bind(external.to_str().unwrap())
                .execute(&profile.app.pool)
                .await
                .unwrap()
                .last_insert_rowid();

        let created = replace(&profile, old_id, &source, NOVEL).await;
        assert!(created.warning.is_none());
        assert_eq!(fs::read(external).unwrap(), b"previous text");
        assert_eq!(
            file_get(profile.app.clone(), old_id).await.err().as_deref(),
            Some("File not found")
        );
        let new_record = file_get(profile.app.clone(), created.id).await.unwrap();
        assert_eq!(fs::read(new_record.path).unwrap(), b"new text");
    }

    #[tokio::test]
    async fn replace_cleanup_failure_keeps_both_records_and_warns() {
        let profile = Profile::with_failing_trash().await;
        let source = profile.sources.join("incoming");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("page.png"), b"new page").unwrap();
        let old_path = profile.storage.join("previous.txt");
        fs::create_dir(&old_path).unwrap();
        let old_id = sqlx::query(
            "INSERT INTO files (path, display_name, in_storage) VALUES ('previous.txt', 'Old book', 1)",
        )
        .execute(&profile.app.pool)
        .await
        .unwrap()
        .last_insert_rowid();

        let created = replace(&profile, old_id, &source, COMIC).await;
        assert!(!created.source_disposed);
        let warning = created.warning.unwrap();
        let (source_warning, cleanup_warning) = warning.split_once('\n').unwrap();
        assert_eq!(
            source_warning,
            format!("The source stayed at {}: Trash is unavailable", source.display())
        );
        assert!(cleanup_warning.starts_with("The existing record was not deleted: file: "));
        assert_eq!(fs::read(source.join("page.png")).unwrap(), b"new page");
        assert!(old_path.is_dir());
        assert_eq!(
            file_get(profile.app.clone(), old_id).await.unwrap().display_name,
            "Old book"
        );
        let new_record = file_get(profile.app.clone(), created.id).await.unwrap();
        let archive = fs::File::open(new_record.path).unwrap();
        assert_eq!(zip::ZipArchive::new(archive).unwrap().len(), 1);
    }
}
