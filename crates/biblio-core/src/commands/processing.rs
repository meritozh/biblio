use async_trait::async_trait;
use serde::Serialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::RwLock;

use crate::pipeline::{FileContext, NodeError, Phase2Node, PipelineEnv, PipelineSettings};
use crate::services::import_worker::ImportJob;

// Re-export the pipeline types that appear in FilePreparedImport's serde
// shape. Keeping them under this path preserves existing call sites; new
// code can import them from crate::pipeline directly.
pub use crate::pipeline::{DuplicateInfo, ExtractedField};

/// The per-file result streamed to the frontend via the `file-prepared`
/// event. Serde shape must stay stable.
///
/// Cover bytes used to ride along here as a base64 string; for a large
/// import batch that accumulated tens of MB of base64 in JS state per file
/// (review dialog never released them until close) and was crashing the
/// macOS WebContent process. The bytes now stay in `PreparedCoverCache` on
/// the Rust side; `cover_mime_type` here is the "has a staged cover" signal
/// and the frontend fetches the preview via `prepared_cover_get` on demand.
#[derive(PartialEq, Debug, Clone, Serialize, serde::Deserialize)]
pub struct FilePreparedImport {
    pub path: String,
    pub file_name: String,
    pub display_name: String,
    pub category_id: Option<i64>,
    pub tag_ids: Vec<i64>,
    pub author_ids: Vec<i64>,
    pub metadata: Vec<ExtractedField>,
    pub unresolved_author_names: Vec<String>,
    pub cover_mime_type: Option<String>,
    pub progress: Option<String>,
    pub suggested_tags: Vec<String>,
    pub duplicate_of: Option<DuplicateInfo>,
    /// Cross-batch duplicate signal. Set to None under the queue model;
    /// cross-session duplicate detection now lives client-side because
    /// "the batch" no longer has a defined boundary.
    pub batch_duplicate_group: Option<String>,
    /// True when the source path is a directory of images. Tells the
    /// review UI to surface a "Folder → .zip" hint, since the import
    /// flow will package the folder on commit.
    pub source_is_directory: bool,
}

/// Per-import-batch staging for cover bytes produced by Phase 2 and
/// consumed at commit time by `file_create` / `file_replace`. Keyed by
/// the source path the frontend already carries in `item.path`.
///
/// Cleared explicitly via `prepared_cover_clear` (the import dialog calls
/// it when the user closes the dialog without committing). Individual
/// entries drop as commits consume them via `take`, so the cache stays
/// lean even mid-batch. Crucially, `cancel_processing` does NOT clear
/// the cache — the commit button calls cancel right before reading these
/// bytes, so clearing there would silently lose every auto-staged cover.
pub struct PreparedCoverCache(Arc<RwLock<HashMap<String, StagedCover>>>);

struct StagedCover {
    data: Vec<u8>,
    mime_type: String,
}

impl PreparedCoverCache {
    pub fn new() -> Self {
        Self(Arc::new(RwLock::new(HashMap::new())))
    }

    fn insert(&self, path: String, data: Vec<u8>, mime_type: String) {
        if let Ok(mut map) = self.0.write() {
            map.insert(path, StagedCover { data, mime_type });
        }
    }

    pub(crate) fn get(&self, path: &str) -> Option<(Vec<u8>, String)> {
        let map = self.0.read().ok()?;
        let cover = map.get(path)?;
        Some((cover.data.clone(), cover.mime_type.clone()))
    }

    pub fn take(&self, path: &str) -> Option<(Vec<u8>, String)> {
        let mut map = self.0.write().ok()?;
        let cover = map.remove(path)?;
        Some((cover.data, cover.mime_type))
    }

    fn clear(&self) {
        if let Ok(mut map) = self.0.write() {
            map.clear();
        }
    }
}

/// Cover preview bytes for a path the Phase-2 pipeline staged but the user
/// has not yet committed. Encoded base64 to keep parity with `cover_get`
/// — the form drops the result straight into a Blob URL and releases the
/// base64 string immediately, so the heap never holds more than one cover
/// at a time even when many rows are visible.
#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct PreparedCover {
    pub data: String,
    pub mime_type: String,
}

pub async fn prepared_cover_get(
    app: crate::Library,
    path: String,
) -> Result<PreparedCover, String> {
    use base64::Engine;
    let cache = &app.covers;
    let (bytes, mime_type) = cache
        .get(&path)
        .ok_or_else(|| "STAGED_COVER_NOT_FOUND".to_string())?;
    Ok(PreparedCover {
        data: base64::engine::general_purpose::STANDARD.encode(&bytes),
        mime_type,
    })
}

pub async fn prepared_cover_clear(app: crate::Library) {
    let cache = &app.covers;
    cache.clear();
}

#[derive(Debug, Clone, Serialize)]
struct ProcessingProgressEvent {
    current: usize,
    total: usize,
    current_file: String,
    status: String,
}

const EXISTING_FILES_SELECT: &str = "SELECT id, path, display_name, category_id, file_status, in_storage, original_path, progress, storage_kind, remote_provider, local_cache_path, is_favorite, created_at, updated_at FROM files";

pub async fn cancel_processing(app: crate::Library) {
    let cancelled = &app.cancel;
    // Cancel every batch claimed so far. A batch enqueued AFTER this call
    // claims a higher generation and is unaffected, so re-adding files after
    // a cancel no longer un-cancels the still-draining prior batch.
    cancelled.cancel_all();
    // Intentionally do NOT clear `PreparedCoverCache` here. One caller of
    // this command is the import dialog's commit button, which fires it to
    // halt still-queued analysis work right BEFORE running the commit loop
    // that reads staged cover bytes via `cache.take(...)`. Clearing the
    // cache here would silently drop covers for every file the user is
    // about to commit (the manually-uploaded ones survive only because
    // `file_create` short-circuits on inline `cover_data`). Callers that
    // genuinely want to discard staged bytes — like the dialog-close path
    // — invoke `prepared_cover_clear` explicitly.
}

/// Push a batch of paths into the import worker queue and return immediately.
///
/// The worker drains jobs serially in the order received; the user can call
/// this again while previous work is in flight and the new paths append to
/// the queue. Each call resets the shared cancel flag so a prior cancel
/// doesn't poison new work.
///
/// `path_folder_roots` is a per-path map of source folder — keys are entries
/// in `paths`, values are the absolute folder paths the user picked. Empty
/// for non-folder picks. Drives per-comic parent-dir author hints; the
/// suppression rule is applied per call (a folder pick that lands one comic
/// IS-the-root suppresses the candidate, matching the previous behavior).
pub async fn enqueue_import(
    app: crate::Library,
    paths: Vec<String>,
    path_folder_roots: Option<HashMap<String, String>>,
    category_id: Option<i64>,
) -> Result<(), String> {
    // Claim a fresh cancellation generation for this batch. A prior cancel
    // only covers earlier generations, so this batch starts un-cancelled
    // without resetting (and thereby un-cancelling) any still-draining batch.
    let generation = app.cancel.begin();

    let path_folder_roots = path_folder_roots.unwrap_or_default();
    let parent_authors = derive_parent_authors(&paths, &path_folder_roots);

    let sender = &app.queues.import;
    for raw in paths {
        let path = PathBuf::from(&raw);
        let candidates = parent_authors.get(&path).cloned().unwrap_or_default();
        let job = ImportJob {
            path,
            parent_authors: candidates,
            category_id,
            generation,
        };
        sender.send(job).map_err(|e| {
            format!("Import queue is closed: {e}. The worker has stopped accepting jobs.")
        })?;
    }

    Ok(())
}

/// Per-path analysis driver invoked by the import worker. Builds the env,
/// dispatches by kind, and lets the pipeline's nodes emit
/// `processing-progress` and `file-prepared` events as it runs.
pub(crate) async fn process_import_path(
    app: &crate::Services,
    path: PathBuf,
    parent_authors: Vec<String>,
    category_id: Option<i64>,
    generation: u64,
) -> Result<(), String> {
    let emit_error = |reason: &str| {
        eprintln!("import: {} for {}", reason, path.to_string_lossy());
        let _ = app.emit(
            "import-analysis-failed",
            serde_json::json!({"current_file":path,"status":reason}),
        );
        let _ = app.emit(
            "processing-progress",
            &ProcessingProgressEvent {
                current: 1,
                total: 1,
                // Match on the full path the frontend placeholder was created
                // with (the listener keys by path) so the error actually lands
                // instead of leaving the item pending.
                current_file: path.to_string_lossy().to_string(),
                status: "error".into(),
            },
        );
    };

    // Category-first routing: when the import UI passed a target category,
    // the category picks the pipeline and only validates that the input fits
    // it (so "Novel category + dropped .zip" surfaces as an error instead of
    // silently running the comic pipeline). Without one, the path's own
    // category is the target.
    let pool = app.pool.clone();
    let (category_id, category) = match category_id {
        Some(cat_id) => {
            let row: Option<(String,)> =
                sqlx::query_as("SELECT schema_slug FROM categories WHERE id = ?")
                    .bind(cat_id)
                    .fetch_optional(&pool)
                    .await
                    .map_err(|e| format!("Failed to load category: {e}"))?;
            let Some((slug,)) = row else {
                emit_error("target category not found");
                return Ok(());
            };
            let category = crate::category::for_slug(&slug);
            if !category.accepts(&path) {
                emit_error("input does not match the selected category's schema");
                return Ok(());
            }
            (cat_id, category)
        }
        None => {
            let Some(category) = crate::category::for_path(&path) else {
                emit_error("unsupported file type");
                return Ok(());
            };
            let row: Option<(i64,)> =
                sqlx::query_as("SELECT id FROM categories WHERE schema_slug = ?")
                    .bind(category.slug)
                    .fetch_optional(&pool)
                    .await
                    .map_err(|e| format!("Failed to load category: {e}"))?;
            let Some((cat_id,)) = row else {
                emit_error("target category not found");
                return Ok(());
            };
            (cat_id, category)
        }
    };

    let env = build_pipeline_env(app, generation, Some(category_id), category).await?;
    let pipeline = category.pipeline().add_phase2(EmitPreparedNode).build();

    let mut candidates_map: HashMap<PathBuf, Vec<String>> = HashMap::new();
    candidates_map.insert(path.clone(), parent_authors);

    pipeline
        .run_batch(vec![path], Arc::clone(&env), candidates_map)
        .await;

    Ok(())
}

pub(crate) async fn build_pipeline_env(
    app: &crate::Services,
    generation: u64,
    requested_category_id: Option<i64>,
    category: &'static crate::category::Spec,
) -> Result<Arc<PipelineEnv>, String> {
    use super::{Author, FileEntry, Tag};

    let cancel = Arc::clone(&app.cancel);

    let pool = app.pool.clone();

    let authors: Vec<Author> = sqlx::query_as("SELECT id, name, created_at FROM authors")
        .fetch_all(&pool)
        .await
        .map_err(|e| format!("Failed to load authors: {e}"))?;

    let tags: Vec<Tag> = sqlx::query_as("SELECT id, name, color, created_at FROM tags")
        .fetch_all(&pool)
        .await
        .map_err(|e| format!("Failed to load tags: {e}"))?;

    let existing_files: Vec<FileEntry> = sqlx::query_as(EXISTING_FILES_SELECT)
        .fetch_all(&pool)
        .await
        .map_err(|e| format!("Failed to load existing files: {e}"))?;

    // Author lookup keys are NFC-normalized + lowercased so suggestions
    // sourced from APFS file paths (often NFD) collide with the same name
    // sourced from the LLM (typically NFC). Without this, NFD/NFC variants
    // of the same name slip past resolution and become duplicate authors.
    let author_map: HashMap<String, i64> = authors
        .iter()
        .map(|a| (normalize_author_key(&a.name), a.id))
        .collect();
    let tag_map: HashMap<String, i64> =
        tags.iter().map(|t| (t.name.to_lowercase(), t.id)).collect();

    let tag_names: Vec<String> = tags.iter().map(|t| t.name.clone()).collect();

    let llm_config = super::llm::load_config(&pool).await?;
    let analyze_content = llm_config.analyze_content;

    // Load the two path roots so duplicate detection (and future pipeline
    // nodes that stat existing rows) can resolve stored relative paths.
    let roots = super::settings::load_path_roots(&pool).await?;

    Ok(Arc::new(PipelineEnv {
        pool,
        llm_config,
        app: app.clone(),
        cancel,
        cancel_generation: generation,
        author_map,
        tag_map,
        tag_names,
        existing_files,
        requested_category_id,
        category,
        storage_path: roots.storage_path,
        app_root: roots.app_root,
        settings: PipelineSettings { analyze_content },
    }))
}

/// Apply the existing per-root parent-author candidate logic to a single
/// enqueue's paths. Each call is its own mini-batch — folder picks that
/// arrive together get the suppression rule (skip when the only comic from
/// a root IS the root directory itself); paths from different enqueue
/// calls don't cross-contaminate.
fn derive_parent_authors(
    paths: &[String],
    path_folder_roots: &HashMap<String, String>,
) -> HashMap<PathBuf, Vec<String>> {
    // Group only comics by their picked root. Novels never get parent-dir
    // author hints (they have their own metadata pipeline).
    let mut comics_per_root: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for raw in paths {
        let path = PathBuf::from(raw);
        if crate::category::for_path(&path) != Some(&crate::category::COMIC) {
            continue;
        }
        if let Some(root) = path_folder_roots.get(raw) {
            comics_per_root.entry(root.clone()).or_default().push(path);
        }
    }

    let mut by_path: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for (root, comics_in_root) in comics_per_root {
        let root_path = PathBuf::from(&root);
        let Some(name) = root_path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
        else {
            continue;
        };

        // Skip when the only comic from this root IS the root directory
        // (folder-as-comic auto-zip). Canonicalize both sides so trailing
        // slashes / symlinks don't produce false negatives.
        let suppress = matches!(
            comics_in_root.as_slice(),
            [single] if single.is_dir()
                && root_path.canonicalize().ok() == single.canonicalize().ok()
        );
        if suppress {
            continue;
        }

        let cleaned = clean_folder_author_name(&name);
        if cleaned.is_empty() {
            continue;
        }
        let candidates = vec![cleaned];

        for path in comics_in_root {
            by_path.insert(path, candidates.clone());
        }
    }

    by_path
}

/// Build the event payload from the per-file context. The cover bytes are
/// removed from `ctx` and stashed in `PreparedCoverCache`; the event itself
/// only carries the mime type as the "has a staged cover" signal.
fn drain_into_prepared(
    ctx: &mut FileContext,
    category_id: Option<i64>,
    cache: &PreparedCoverCache,
) -> FilePreparedImport {
    let path = ctx.file_path.to_string_lossy().to_string();
    let cover_mime_type = match ctx.cover.take() {
        Some(c) => {
            let mime = c.mime_type.clone();
            cache.insert(path.clone(), c.data, c.mime_type);
            Some(mime)
        }
        None => None,
    };
    let display_name = ctx
        .display_name
        .clone()
        .unwrap_or_else(|| ctx.file_name.clone());
    let source_is_directory = ctx.file_path.is_dir();
    FilePreparedImport {
        path,
        file_name: ctx.file_name.clone(),
        display_name,
        category_id,
        tag_ids: ctx.tag_ids.clone(),
        author_ids: ctx.author_ids.clone(),
        metadata: ctx.extracted_metadata.clone(),
        unresolved_author_names: ctx.unresolved_authors.clone(),
        cover_mime_type,
        progress: ctx.progress.clone(),
        suggested_tags: ctx.suggested_tags.clone(),
        duplicate_of: ctx.duplicate_of.clone(),
        batch_duplicate_group: None,
        source_is_directory,
    }
}

/// Phase-2 node that emits the streaming `file-prepared` event as each
/// file finishes. Defined in the command layer because the pipeline is
/// intentionally agnostic of `FilePreparedImport`.
struct EmitPreparedNode;

#[async_trait]
impl Phase2Node for EmitPreparedNode {
    fn name(&self) -> &'static str {
        "EmitPrepared"
    }

    async fn run(&self, ctx: &mut FileContext, env: &PipelineEnv) -> Result<(), NodeError> {
        let cache = &env.app.covers;
        let prepared = drain_into_prepared(ctx, env.requested_category_id, cache);
        let _ = env.app.emit("file-prepared", &prepared);
        Ok(())
    }
}

/// Canonical key used to compare author names across sources (LLM, folder
/// path, DB). NFC + trim + lowercase so APFS-NFD filename slices collide
/// with the LLM's NFC output.
pub(crate) fn normalize_author_key(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.nfc().collect::<String>().trim().to_lowercase()
}

/// Strip the surrounding bracket convention from a folder name and return
/// the author candidate. Folder authors overwhelmingly use `[author]` or
/// `[author] series-title` shapes, so a static rule is both faster and
/// more reliable than the LLM round-trip we used to do here. Falls back
/// to the trimmed raw name when no leading bracket is found, matching
/// the pre-LLM behavior.
fn clean_folder_author_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some(end) = rest.find(']') {
            let inner = rest[..end].trim();
            if !inner.is_empty() {
                return inner.to_string();
            }
        }
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_folder_author_strips_outer_brackets() {
        assert_eq!(clean_folder_author_name("[SAVAN]"), "SAVAN");
        assert_eq!(clean_folder_author_name("[作者A]"), "作者A");
        assert_eq!(
            clean_folder_author_name("[ハ\u{309a}ニックアメリカ]"),
            "ハ\u{309a}ニックアメリカ"
        );
    }

    #[test]
    fn clean_folder_author_extracts_first_bracket_group() {
        assert_eq!(clean_folder_author_name("[作者] 系列名"), "作者");
        assert_eq!(clean_folder_author_name("[XTER] title vol1"), "XTER");
    }

    #[test]
    fn clean_folder_author_falls_back_when_no_brackets() {
        assert_eq!(clean_folder_author_name("plain name"), "plain name");
        assert_eq!(clean_folder_author_name("  spaced  "), "spaced");
    }

    #[test]
    fn clean_folder_author_handles_empty_brackets() {
        assert_eq!(clean_folder_author_name("[]"), "[]");
        assert_eq!(clean_folder_author_name("[ ] series"), "[ ] series");
    }

    #[test]
    fn clean_folder_author_ignores_unbalanced_or_nested() {
        assert_eq!(clean_folder_author_name("[unterminated"), "[unterminated");
        assert_eq!(clean_folder_author_name("title [extra]"), "title [extra]");
    }

    #[tokio::test]
    async fn existing_files_select_hydrates_file_entry_with_favorite() {
        let pool = sqlx::SqlitePool::connect(":memory:").await.unwrap();
        sqlx::query(
            "CREATE TABLE files (\
                id INTEGER PRIMARY KEY, \
                path TEXT NOT NULL, \
                display_name TEXT NOT NULL, \
                category_id INTEGER, \
                file_status TEXT NOT NULL, \
                in_storage BOOLEAN NOT NULL, \
                original_path TEXT, \
                progress TEXT, \
                storage_kind TEXT, \
                remote_provider TEXT, \
                local_cache_path TEXT, \
                is_favorite BOOLEAN NOT NULL DEFAULT 0, \
                created_at TEXT NOT NULL, \
                updated_at TEXT NOT NULL\
            )",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO files (\
                id, path, display_name, category_id, file_status, in_storage, \
                original_path, progress, storage_kind, remote_provider, \
                local_cache_path, is_favorite, created_at, updated_at\
            ) VALUES (\
                1, '/tmp/book.txt', 'Book', NULL, 'available', 0, \
                NULL, NULL, 'local', NULL, NULL, 1, 'now', 'now'\
            )",
        )
        .execute(&pool)
        .await
        .unwrap();

        let files: Vec<crate::commands::FileEntry> = sqlx::query_as(EXISTING_FILES_SELECT)
            .fetch_all(&pool)
            .await
            .unwrap();

        assert_eq!(files.len(), 1);
        assert!(files[0].is_favorite);
    }
}

pub fn discard_prepared_cover(library: &crate::Library, path: &str) {
    library.covers.take(path);
}
