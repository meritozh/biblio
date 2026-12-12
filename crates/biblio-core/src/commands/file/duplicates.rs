use super::*;
use crate::commands::vndb::VNDB_ID_METADATA_KEY;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;

mod cover_hash;
mod fuzzy;
mod novel_containment;
mod parser;
#[cfg(test)]
mod tests;

use cover_hash::{
    CoverFingerprint, CoverRelation, compare_covers, compute_boilerplate_covers,
    load_or_compute_cover_fingerprints,
};
use fuzzy::find_fuzzy_title_candidates;
use novel_containment::{
    CONTAINMENT_THRESHOLD, TEXT_FP_VERSION, compute_novel_shingles_from_path, containment_ratio,
    decode_shingles, encode_shingles,
};
use parser::{
    CategoryKind, ComicProgress, Installment, InstallmentKind, InstallmentValue, ParsedTitle,
    ProgressRelation, SecondaryFilenameEvidence, compare_progress, format_installments,
    parse_filename_secondary, parse_title, sanitize_progress_field,
};

const FILE_FP_VERSION: i64 = TEXT_FP_VERSION;
const MAX_CLIQUE_SIZE: usize = 24;
const MAX_STAR_LEAVES: usize = 24;
const MAX_SHA_BUCKET_SIZE: usize = 64;
const MAX_AUTHOR_COVER_BUCKET: usize = 80;
const MAX_AUTHOR_NOVELS_FOR_TEXT: usize = 40;

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub struct DuplicateScanOptions {
    pub category_id: Option<i64>,
    pub include_omnibus: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateTier {
    IdenticalFiles,
    LikelySameWork,
    DifferentEditions,
    NeedsReview,
}

impl DuplicateTier {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IdenticalFiles => "identical_files",
            Self::LikelySameWork => "likely_same_work",
            Self::DifferentEditions => "different_editions",
            Self::NeedsReview => "needs_review",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Serialize, Deserialize)]
pub struct DuplicatePair {
    pub file_a: i64,
    pub file_b: i64,
}

impl DuplicatePair {
    pub fn canonical(self) -> Option<Self> {
        if self.file_a == self.file_b {
            None
        } else {
            Some(Self {
                file_a: self.file_a.min(self.file_b),
                file_b: self.file_a.max(self.file_b),
            })
        }
    }
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct DuplicateFileItem {
    #[serde(flatten)]
    pub file: FileListItem,
    pub file_size: Option<u64>,
    pub size_approximate: bool,
    pub is_missing_on_disk: bool,
    pub edition_markers: Vec<String>,
    pub has_cover: bool,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct DuplicateGroup {
    pub id: String,
    pub label: String,
    pub category_id: Option<i64>,
    pub tier: DuplicateTier,
    pub reasons: Vec<String>,
    pub anchor_file_id: Option<i64>,
    pub pairs: Vec<DuplicatePair>,
    pub files: Vec<DuplicateFileItem>,
}

#[derive(Clone, PartialEq, Debug, Serialize)]
pub struct DuplicateScanResponse {
    pub groups: Vec<DuplicateGroup>,
    pub dismissed_pair_count: i64,
}

#[derive(Clone, Debug, sqlx::FromRow)]
struct ScanFileRow {
    id: i64,
    path: String,
    display_name: String,
    category_id: Option<i64>,
    file_status: String,
    in_storage: bool,
    original_path: Option<String>,
    progress: Option<String>,
    storage_kind: Option<String>,
    remote_provider: Option<String>,
    local_cache_path: Option<String>,
    is_favorite: bool,
    created_at: String,
    updated_at: String,
    remote_size: Option<i64>,
    remote_container: Option<String>,
    schema_slug: Option<String>,
    has_cover: bool,
}

#[derive(Clone, Debug)]
struct CachedFileFingerprint {
    file_size: i64,
    mtime_secs: i64,
    mtime_nanos: i64,
    plaintext_sha256: Option<String>,
    text_norm_len: Option<i64>,
    text_shingles: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
struct FileMetaProbe {
    id: i64,
    category_id: Option<i64>,
    is_remote: bool,
    abs_local_path: Option<PathBuf>,
    file_size: Option<u64>,
    mtime: Option<(i64, i64)>,
    size_approximate: bool,
    is_missing_on_disk: bool,
}

#[derive(Clone, Debug)]
struct FileContext {
    row: ScanFileRow,
    abs_path_str: String,
    abs_cache_str: Option<String>,
    local_readable_path: Option<PathBuf>,
    authors: Vec<Author>,
    credible_author_ids: HashSet<i64>,
    parsed: ParsedTitle,
    secondary: SecondaryFilenameEvidence,
    merged_editions: Vec<String>,
    vndb_id: Option<String>,
    file_size: Option<u64>,
    mtime: Option<(i64, i64)>,
    size_approximate: bool,
    is_missing_on_disk: bool,
}

#[derive(Clone, Debug)]
struct PairMatch {
    tier: DuplicateTier,
    reasons: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthorRelation {
    Shared,
    Disjoint,
    Unknown,
}

#[derive(Clone, Copy, Debug, Default)]
struct CandidateSource {
    exact_title: bool,
    fuzzy_title: bool,
    vndb: bool,
    same_author: bool,
    omnibus: bool,
}

pub async fn file_duplicate_groups(
    app: Library,
    category_id: Option<i64>,
) -> Result<DuplicateScanResponse, String> {
    file_duplicate_groups_with_options(
        app,
        DuplicateScanOptions {
            category_id,
            include_omnibus: false,
        },
    )
    .await
}

pub async fn file_duplicate_groups_with_options(
    app: Library,
    options: DuplicateScanOptions,
) -> Result<DuplicateScanResponse, String> {
    let pool = app.pool.clone();
    let category_id = options.category_id;

    let rows: Vec<ScanFileRow> = if let Some(cid) = category_id {
        sqlx::query_as(
            "SELECT f.id, f.path, f.display_name, f.category_id, f.file_status, f.in_storage,
                    f.original_path, f.progress, f.storage_kind, f.remote_provider,
                    f.local_cache_path, f.is_favorite, f.created_at, f.updated_at,
                    f.remote_size, f.remote_container, c.schema_slug,
                    EXISTS (SELECT 1 FROM covers WHERE file_id = f.id) AS has_cover
             FROM files f
             LEFT JOIN categories c ON c.id = f.category_id
             WHERE f.category_id = ?",
        )
        .bind(cid)
        .fetch_all(&pool)
        .await
    } else {
        sqlx::query_as(
            "SELECT f.id, f.path, f.display_name, f.category_id, f.file_status, f.in_storage,
                    f.original_path, f.progress, f.storage_kind, f.remote_provider,
                    f.local_cache_path, f.is_favorite, f.created_at, f.updated_at,
                    f.remote_size, f.remote_container, c.schema_slug,
                    EXISTS (SELECT 1 FROM covers WHERE file_id = f.id) AS has_cover
             FROM files f
             LEFT JOIN categories c ON c.id = f.category_id",
        )
        .fetch_all(&pool)
        .await
    }
    .map_err(|e| format!("Failed to load files for duplicate scan: {e}"))?;

    let author_rows: Vec<(i64, i64, String, String)> = if let Some(cid) = category_id {
        sqlx::query_as(
            "SELECT fa.file_id, a.id, a.name, a.created_at
             FROM file_authors fa
             INNER JOIN authors a ON a.id = fa.author_id
             INNER JOIN files f ON f.id = fa.file_id
             WHERE f.category_id = ?",
        )
        .bind(cid)
        .fetch_all(&pool)
        .await
    } else {
        sqlx::query_as(
            "SELECT fa.file_id, a.id, a.name, a.created_at
             FROM file_authors fa
             INNER JOIN authors a ON a.id = fa.author_id",
        )
        .fetch_all(&pool)
        .await
    }
    .map_err(|e| format!("Failed to load file authors: {e}"))?;

    let vndb_rows: Vec<(i64, String)> = if let Some(cid) = category_id {
        sqlx::query_as(
            "SELECT m.file_id, m.value
             FROM metadata m
             INNER JOIN files f ON f.id = m.file_id
             WHERE f.category_id = ? AND m.key = ?",
        )
        .bind(cid)
        .bind(VNDB_ID_METADATA_KEY)
        .fetch_all(&pool)
        .await
    } else {
        sqlx::query_as("SELECT file_id, value FROM metadata WHERE key = ?")
            .bind(VNDB_ID_METADATA_KEY)
            .fetch_all(&pool)
            .await
    }
    .map_err(|e| format!("Failed to load VNDB metadata: {e}"))?;

    let dismissed_rows: Vec<(i64, i64)> = if let Some(cid) = category_id {
        sqlx::query_as(
            "SELECT DISTINCT d.file_a, d.file_b
             FROM duplicate_dismissals d
             INNER JOIN files fa ON fa.id = d.file_a
             INNER JOIN files fb ON fb.id = d.file_b
             WHERE fa.category_id = ? OR fb.category_id = ?",
        )
        .bind(cid)
        .bind(cid)
        .fetch_all(&pool)
        .await
    } else {
        sqlx::query_as("SELECT file_a, file_b FROM duplicate_dismissals")
            .fetch_all(&pool)
            .await
    }
    .map_err(|e| format!("Failed to load duplicate dismissals: {e}"))?;

    let dismissed_pair_count = dismissed_rows.len() as i64;
    let dismissed_pairs: HashSet<DuplicatePair> = dismissed_rows
        .into_iter()
        .filter_map(|(a, b)| DuplicatePair { file_a: a, file_b: b }.canonical())
        .collect();

    if rows.len() < 2 {
        return Ok(DuplicateScanResponse {
            groups: Vec::new(),
            dismissed_pair_count,
        });
    }

    let roots = crate::commands::settings::load_path_roots(&pool).await?;

    let mut authors_by_file: HashMap<i64, Vec<Author>> = HashMap::new();
    for (file_id, id, name, created_at) in author_rows {
        authors_by_file.entry(file_id).or_default().push(Author {
            id,
            name,
            created_at,
        });
    }

    let mut vndb_by_file: HashMap<i64, String> = HashMap::new();
    for (file_id, value) in vndb_rows {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            vndb_by_file.insert(file_id, trimmed.to_owned());
        }
    }

    let all_file_ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
    let mut cached_file_fps = load_cached_file_fingerprints(&pool, &all_file_ids).await?;

    let mut resolved_paths: HashMap<i64, (String, Option<String>)> =
        HashMap::with_capacity(rows.len());
    let mut probes: Vec<FileMetaProbe> = Vec::with_capacity(rows.len());
    for row in &rows {
        let storage_kind_ref = row.storage_kind.as_deref().unwrap_or("local");
        let abs_path = crate::path_resolve::to_absolute(
            storage_kind_ref,
            &row.path,
            &roots.storage_path,
            &roots.app_root,
        );
        let abs_path_str = abs_path.to_string_lossy().to_string();
        let abs_cache_pb = row
            .local_cache_path
            .as_deref()
            .filter(|p| !p.trim().is_empty())
            .map(|p| crate::path_resolve::cache_to_absolute(p, &roots.storage_path));
        let abs_cache_str = abs_cache_pb
            .as_ref()
            .map(|p| p.to_string_lossy().to_string());
        resolved_paths.insert(row.id, (abs_path_str, abs_cache_str));

        let is_remote = storage_kind_ref == "remote";
        if is_remote {
            probes.push(FileMetaProbe {
                id: row.id,
                category_id: row.category_id,
                is_remote: true,
                abs_local_path: abs_cache_pb,
                file_size: row.remote_size.and_then(|s| u64::try_from(s).ok()),
                mtime: None,
                size_approximate: row.remote_container.as_deref() == Some("bbx1"),
                is_missing_on_disk: row.file_status != "available",
            });
        } else {
            probes.push(FileMetaProbe {
                id: row.id,
                category_id: row.category_id,
                is_remote: false,
                abs_local_path: Some(abs_path),
                file_size: None,
                mtime: None,
                size_approximate: false,
                is_missing_on_disk: row.file_status != "available",
            });
        }
    }

    // Pass 1 (blocking I/O): stat local files and compute SHA-256 on same-size collisions
    // using cached plaintext_sha256 entries whenever size & subsecond mtime still match.
    let cached_sha_for_worker: HashMap<i64, (i64, i64, i64, String)> = cached_file_fps
        .iter()
        .filter_map(|(&id, fp)| {
            fp.plaintext_sha256.as_ref().map(|sha| {
                (
                    id,
                    (fp.file_size, fp.mtime_secs, fp.mtime_nanos, sha.clone()),
                )
            })
        })
        .collect();
    let (probed_map, identical_edges, sha_updates) = tokio::task::spawn_blocking(move || {
        probe_sizes_and_sha256(probes, &cached_sha_for_worker)
    })
    .await
    .map_err(|e| format!("Duplicate scan worker failed: {e}"))?;

    if !sha_updates.is_empty() {
        persist_plaintext_sha_updates(&pool, &sha_updates).await?;
        for (id, file_size, mtime_secs, mtime_nanos, sha) in sha_updates {
            let entry = cached_file_fps
                .entry(id)
                .or_insert_with(|| CachedFileFingerprint {
                    file_size,
                    mtime_secs,
                    mtime_nanos,
                    plaintext_sha256: Some(sha.clone()),
                    text_norm_len: None,
                    text_shingles: None,
                });
            if entry.file_size != file_size
                || entry.mtime_secs != mtime_secs
                || entry.mtime_nanos != mtime_nanos
            {
                entry.text_norm_len = None;
                entry.text_shingles = None;
            }
            entry.file_size = file_size;
            entry.mtime_secs = mtime_secs;
            entry.mtime_nanos = mtime_nanos;
            entry.plaintext_sha256 = Some(sha);
        }
    }

    // Build parsed contexts per file.
    let mut contexts: HashMap<i64, FileContext> = HashMap::with_capacity(rows.len());
    let mut ordered_ids: Vec<i64> = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.id;
        ordered_ids.push(id);
        let kind = CategoryKind::from_slug(row.schema_slug.as_deref());
        let parsed = parse_title(&row.display_name, kind, row.progress.as_deref());
        let is_remote = row.storage_kind.as_deref() == Some("remote");
        let secondary = match row.original_path.as_deref() {
            Some(orig) => parse_filename_secondary(orig, kind),
            None if !is_remote => parse_filename_secondary(&row.path, kind),
            None => SecondaryFilenameEvidence::default(),
        };

        let mut merged_editions = parsed.edition_markers.clone();
        merged_editions.extend(secondary.edition_markers.iter().cloned());
        merged_editions.sort();
        merged_editions.dedup();

        let authors = authors_by_file.remove(&id).unwrap_or_default();
        let credible_author_ids = authors
            .iter()
            .filter(|a| !is_placeholder_author(&a.name))
            .map(|a| a.id)
            .collect();
        let vndb_id = vndb_by_file.remove(&id);
        let (abs_path_str, abs_cache_str) = resolved_paths
            .remove(&id)
            .unwrap_or_else(|| (row.path.clone(), row.local_cache_path.clone()));
        let probe = probed_map.get(&id);

        contexts.insert(
            id,
            FileContext {
                row,
                abs_path_str,
                abs_cache_str,
                local_readable_path: probe.and_then(|p| p.abs_local_path.clone()),
                authors,
                credible_author_ids,
                parsed,
                secondary,
                merged_editions,
                vndb_id,
                file_size: probe.and_then(|p| p.file_size),
                mtime: probe.and_then(|p| p.mtime),
                size_approximate: probe.is_some_and(|p| p.size_approximate),
                is_missing_on_disk: probe.is_some_and(|p| p.is_missing_on_disk),
            },
        );
    }

    // Stage 1: exact SHA-256 hits never need downstream cover/text verification.
    let mut matched_edges: HashMap<DuplicatePair, PairMatch> = HashMap::new();
    for pair in identical_edges {
        matched_edges.insert(
            pair,
            PairMatch {
                tier: DuplicateTier::IdenticalFiles,
                reasons: vec!["Identical file bytes (SHA-256)".to_string()],
            },
        );
    }

    // Stage 2: pure in-memory candidate generation followed by cheap early exclusions.
    let mut candidates = collect_candidates(
        &ordered_ids,
        &contexts,
        &matched_edges,
        &dismissed_pairs,
        options.include_omnibus,
    );
    candidates.retain(|pair, source| {
        passes_cheap_precheck(&contexts[&pair.file_a], &contexts[&pair.file_b], *source)
    });

    // Stage 3: strictly on-demand cover fingerprinting & novel text containment ONLY for candidates
    // that survived Stage 1 & Stage 2.
    let mut need_cover_ids: BTreeSet<i64> = BTreeSet::new();
    let mut need_novel_pairs: Vec<DuplicatePair> = Vec::new();
    for (pair, source) in &candidates {
        let a = &contexts[&pair.file_a];
        let b = &contexts[&pair.file_b];
        if a.row.has_cover && b.row.has_cover && pair_needs_cover(a, b, *source) {
            need_cover_ids.insert(pair.file_a);
            need_cover_ids.insert(pair.file_b);
        }
        if !source.omnibus && local_txt_path(a).is_some() && local_txt_path(b).is_some() {
            need_novel_pairs.push(*pair);
        }
    }

    let need_cover_vec: Vec<i64> = need_cover_ids.into_iter().collect();
    let cover_fps = load_or_compute_cover_fingerprints(&pool, &need_cover_vec).await?;

    let mut loaded_cover_ids_by_cat: BTreeMap<Option<i64>, Vec<i64>> = BTreeMap::new();
    for &id in cover_fps.keys() {
        loaded_cover_ids_by_cat
            .entry(contexts[&id].row.category_id)
            .or_default()
            .push(id);
    }
    let mut boilerplate_by_cat: HashMap<Option<i64>, HashSet<String>> = HashMap::new();
    for (cat_id, cat_ids) in &loaded_cover_ids_by_cat {
        let bp = compute_boilerplate_covers(cat_ids, |id| &contexts[&id].parsed.core, &cover_fps);
        boilerplate_by_cat.insert(*cat_id, bp);
    }
    let empty_boilerplate: HashSet<String> = HashSet::new();

    let novel_overlaps = compute_novel_overlaps(
        &pool,
        &need_novel_pairs,
        &contexts,
        &mut cached_file_fps,
    )
    .await?;

    // Stage 4: single unified classifier for all surviving candidates.
    for (pair, source) in candidates {
        let a = &contexts[&pair.file_a];
        let b = &contexts[&pair.file_b];
        let bp = boilerplate_by_cat
            .get(&a.row.category_id)
            .unwrap_or(&empty_boilerplate);
        let cover_rel = cover_rel_for(a, b, &cover_fps, bp);
        let overlap = novel_overlaps.get(&pair).copied();
        if let Some(m) = classify_candidate_pair(a, b, source, cover_rel, overlap) {
            matched_edges.insert(pair, m);
        }
    }

    // Filter out persistent dismissed pairs and group without transitive regrouping.
    let surviving_edges: Vec<(DuplicatePair, PairMatch)> = matched_edges
        .into_iter()
        .filter(|(pair, _)| !dismissed_pairs.contains(pair))
        .collect();

    if surviving_edges.is_empty() {
        return Ok(DuplicateScanResponse {
            groups: Vec::new(),
            dismissed_pair_count,
        });
    }

    let raw_groups = build_conflict_free_groups(&contexts, surviving_edges);

    // Bulk-load tags only for files appearing in emitted groups.
    let matched_file_ids: Vec<i64> = raw_groups
        .iter()
        .flat_map(|g| g.file_ids.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut tags_by_file = load_tags_for_files(&pool, &matched_file_ids).await?;

    let mut hydrated_by_id: HashMap<i64, DuplicateFileItem> =
        HashMap::with_capacity(matched_file_ids.len());
    for file_id in matched_file_ids {
        if let Some(ctx) = contexts.remove(&file_id) {
            let tags = tags_by_file.remove(&file_id).unwrap_or_default();
            let has_cover = ctx.row.has_cover;
            hydrated_by_id.insert(
                file_id,
                DuplicateFileItem {
                    file: FileListItem {
                        id: ctx.row.id,
                        path: ctx.abs_path_str,
                        display_name: ctx.row.display_name,
                        category_id: ctx.row.category_id,
                        file_status: ctx.row.file_status,
                        in_storage: ctx.row.in_storage,
                        original_path: ctx.row.original_path,
                        progress: ctx.row.progress,
                        storage_kind: ctx.row.storage_kind,
                        remote_provider: ctx.row.remote_provider,
                        local_cache_path: ctx.abs_cache_str,
                        is_favorite: ctx.row.is_favorite,
                        created_at: ctx.row.created_at,
                        updated_at: ctx.row.updated_at,
                        tags,
                        authors: ctx.authors,
                    },
                    file_size: ctx.file_size,
                    size_approximate: ctx.size_approximate,
                    is_missing_on_disk: ctx.is_missing_on_disk,
                    edition_markers: ctx.merged_editions,
                    has_cover,
                },
            );
        }
    }

    let groups: Vec<DuplicateGroup> = raw_groups
        .into_iter()
        .filter_map(|g| {
            let files: Vec<DuplicateFileItem> = g
                .file_ids
                .iter()
                .filter_map(|id| hydrated_by_id.get(id).cloned())
                .collect();
            if files.len() < 2 {
                return None;
            }
            Some(DuplicateGroup {
                id: g.id,
                label: g.label,
                category_id: g.category_id,
                tier: g.tier,
                reasons: g.reasons,
                anchor_file_id: g.anchor_file_id,
                pairs: g.pairs,
                files,
            })
        })
        .collect();

    Ok(DuplicateScanResponse {
        groups,
        dismissed_pair_count,
    })
}

pub async fn file_duplicate_dismiss(
    app: Library,
    pairs: Vec<DuplicatePair>,
) -> Result<i64, String> {
    let canonical: BTreeSet<DuplicatePair> =
        pairs.into_iter().filter_map(DuplicatePair::canonical).collect();
    if canonical.is_empty() {
        return Ok(0);
    }
    let mut tx = app
        .pool
        .begin()
        .await
        .map_err(|e| format!("Failed to start dismissal transaction: {e}"))?;
    let mut affected = 0i64;
    for pair in canonical {
        let res = sqlx::query(
            "INSERT OR IGNORE INTO duplicate_dismissals (file_a, file_b) VALUES (?, ?)",
        )
        .bind(pair.file_a)
        .bind(pair.file_b)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("Failed to persist dismissal: {e}"))?;
        affected += res.rows_affected() as i64;
    }
    tx.commit()
        .await
        .map_err(|e| format!("Failed to commit dismissals: {e}"))?;
    Ok(affected)
}

pub async fn file_duplicate_undismiss(
    app: Library,
    pairs: Vec<DuplicatePair>,
) -> Result<i64, String> {
    let canonical: BTreeSet<DuplicatePair> =
        pairs.into_iter().filter_map(DuplicatePair::canonical).collect();
    if canonical.is_empty() {
        return Ok(0);
    }
    let mut tx = app
        .pool
        .begin()
        .await
        .map_err(|e| format!("Failed to start undismiss transaction: {e}"))?;
    let mut affected = 0i64;
    for pair in canonical {
        let res = sqlx::query("DELETE FROM duplicate_dismissals WHERE file_a = ? AND file_b = ?")
            .bind(pair.file_a)
            .bind(pair.file_b)
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("Failed to remove dismissal: {e}"))?;
        affected += res.rows_affected() as i64;
    }
    tx.commit()
        .await
        .map_err(|e| format!("Failed to commit undismiss: {e}"))?;
    Ok(affected)
}

pub async fn file_duplicate_reset_dismissals(
    app: Library,
    category_id: Option<i64>,
) -> Result<i64, String> {
    let res = if let Some(cid) = category_id {
        sqlx::query(
            "DELETE FROM duplicate_dismissals
             WHERE file_a IN (SELECT id FROM files WHERE category_id = ?)
                OR file_b IN (SELECT id FROM files WHERE category_id = ?)",
        )
        .bind(cid)
        .bind(cid)
        .execute(&app.pool)
        .await
    } else {
        sqlx::query("DELETE FROM duplicate_dismissals")
            .execute(&app.pool)
            .await
    }
    .map_err(|e| format!("Failed to reset dismissals: {e}"))?;
    Ok(res.rows_affected() as i64)
}

// ── Blocking Size + Cached Plaintext SHA-256 Pass ─────────────────────────────

#[derive(sqlx::FromRow)]
struct FileFingerprintRow {
    file_id: i64,
    file_size: i64,
    mtime_secs: i64,
    mtime_nanos: i64,
    plaintext_sha256: Option<String>,
    text_norm_len: Option<i64>,
    text_shingles: Option<Vec<u8>>,
}

async fn load_cached_file_fingerprints(
    pool: &sqlx::SqlitePool,
    file_ids: &[i64],
) -> Result<HashMap<i64, CachedFileFingerprint>, String> {
    let mut map = HashMap::new();
    if file_ids.is_empty() {
        return Ok(map);
    }
    for chunk in file_ids.chunks(500) {
        let placeholders = std::iter::repeat("?")
            .take(chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT file_id, file_size, mtime_secs, mtime_nanos, plaintext_sha256, text_norm_len, text_shingles
             FROM file_fingerprints
             WHERE version = ? AND file_id IN ({placeholders})"
        );
        let mut q = sqlx::query_as::<_, FileFingerprintRow>(sqlx::AssertSqlSafe(sql))
            .bind(FILE_FP_VERSION);
        for id in chunk {
            q = q.bind(id);
        }
        let rows = q
            .fetch_all(pool)
            .await
            .map_err(|e| format!("Failed to load cached file fingerprints: {e}"))?;
        for r in rows {
            map.insert(
                r.file_id,
                CachedFileFingerprint {
                    file_size: r.file_size,
                    mtime_secs: r.mtime_secs,
                    mtime_nanos: r.mtime_nanos,
                    plaintext_sha256: r.plaintext_sha256,
                    text_norm_len: r.text_norm_len,
                    text_shingles: r.text_shingles,
                },
            );
        }
    }
    Ok(map)
}

async fn persist_plaintext_sha_updates(
    pool: &sqlx::SqlitePool,
    updates: &[(i64, i64, i64, i64, String)],
) -> Result<(), String> {
    let mut tx = pool
        .begin()
        .await
        .map_err(|e| format!("Failed to start file fingerprint transaction: {e}"))?;
    for (file_id, file_size, mtime_secs, mtime_nanos, sha) in updates {
        sqlx::query(
            "INSERT INTO file_fingerprints (file_id, version, file_size, mtime_secs, mtime_nanos, plaintext_sha256)
             VALUES (?, ?, ?, ?, ?, ?)
             ON CONFLICT(file_id) DO UPDATE SET
                 version = excluded.version,
                 file_size = excluded.file_size,
                 mtime_secs = excluded.mtime_secs,
                 mtime_nanos = excluded.mtime_nanos,
                 plaintext_sha256 = excluded.plaintext_sha256,
                 text_norm_len = CASE
                     WHEN file_fingerprints.version = excluded.version
                      AND file_fingerprints.file_size = excluded.file_size
                      AND file_fingerprints.mtime_secs = excluded.mtime_secs
                      AND file_fingerprints.mtime_nanos = excluded.mtime_nanos
                     THEN file_fingerprints.text_norm_len
                     ELSE NULL
                 END,
                 text_shingles = CASE
                     WHEN file_fingerprints.version = excluded.version
                      AND file_fingerprints.file_size = excluded.file_size
                      AND file_fingerprints.mtime_secs = excluded.mtime_secs
                      AND file_fingerprints.mtime_nanos = excluded.mtime_nanos
                     THEN file_fingerprints.text_shingles
                     ELSE NULL
                 END,
                 updated_at = datetime('now')",
        )
        .bind(file_id)
        .bind(FILE_FP_VERSION)
        .bind(file_size)
        .bind(mtime_secs)
        .bind(mtime_nanos)
        .bind(sha)
        .execute(&mut *tx)
        .await
        .map_err(|e| format!("Failed to cache plaintext SHA-256: {e}"))?;
    }
    tx.commit()
        .await
        .map_err(|e| format!("Failed to commit plaintext SHA-256 cache: {e}"))?;
    Ok(())
}

fn file_mtime(meta: &std::fs::Metadata) -> (i64, i64) {
    let Ok(modified) = meta.modified() else {
        return (0, 0);
    };
    match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as i64, i64::from(d.subsec_nanos())),
        Err(e) => {
            let d = e.duration();
            (-(d.as_secs() as i64), -(i64::from(d.subsec_nanos())))
        }
    }
}

fn probe_sizes_and_sha256(
    mut probes: Vec<FileMetaProbe>,
    cached_sha: &HashMap<i64, (i64, i64, i64, String)>,
) -> (
    HashMap<i64, FileMetaProbe>,
    Vec<DuplicatePair>,
    Vec<(i64, i64, i64, i64, String)>,
) {
    let mut size_buckets: HashMap<(Option<i64>, u64), Vec<(i64, PathBuf, i64, i64, i64)>> =
        HashMap::new();
    for probe in &mut probes {
        let Some(abs_path) = probe.abs_local_path.as_ref() else {
            continue;
        };
        match std::fs::metadata(abs_path) {
            Ok(meta) if meta.is_file() => {
                let len = meta.len();
                let (mtime_secs, mtime_nanos) = file_mtime(&meta);
                probe.file_size = Some(len);
                probe.mtime = Some((mtime_secs, mtime_nanos));
                probe.size_approximate = false;
                if len > 0 {
                    size_buckets
                        .entry((probe.category_id, len))
                        .or_default()
                        .push((probe.id, abs_path.clone(), len as i64, mtime_secs, mtime_nanos));
                }
            }
            _ => {
                probe.abs_local_path = None;
                if !probe.is_remote {
                    probe.file_size = None;
                    probe.is_missing_on_disk = true;
                }
            }
        }
    }

    let mut hash_pairs: Vec<DuplicatePair> = Vec::new();
    let mut sha_updates: Vec<(i64, i64, i64, i64, String)> = Vec::new();
    for ((_cid, _len), entries) in size_buckets {
        if entries.len() < 2 || entries.len() > MAX_SHA_BUCKET_SIZE {
            continue;
        }
        let mut by_digest: HashMap<String, Vec<i64>> = HashMap::new();
        for (id, path, file_size_i64, mtime_secs, mtime_nanos) in entries {
            if let Some((c_size, c_secs, c_nanos, c_sha)) = cached_sha.get(&id)
                && *c_size == file_size_i64
                && *c_secs == mtime_secs
                && *c_nanos == mtime_nanos
            {
                by_digest.entry(c_sha.clone()).or_default().push(id);
                continue;
            }
            if let Ok(digest_hex) = stream_sha256_hex(&path) {
                sha_updates.push((id, file_size_i64, mtime_secs, mtime_nanos, digest_hex.clone()));
                by_digest.entry(digest_hex).or_default().push(id);
            }
        }
        for (_, mut ids) in by_digest {
            if ids.len() < 2 {
                continue;
            }
            ids.sort_unstable();
            for i in 0..ids.len() {
                for j in (i + 1)..ids.len() {
                    if let Some(pair) = (DuplicatePair {
                        file_a: ids[i],
                        file_b: ids[j],
                    })
                    .canonical()
                    {
                        hash_pairs.push(pair);
                    }
                }
            }
        }
    }

    let by_id = probes.into_iter().map(|p| (p.id, p)).collect();
    (by_id, hash_pairs, sha_updates)
}

fn stream_sha256_hex(path: &std::path::Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    Ok(out)
}

// ── Pair Evaluation ───────────────────────────────────────────────────────────

fn cover_rel_for(
    a: &FileContext,
    b: &FileContext,
    cover_fps: &HashMap<i64, CoverFingerprint>,
    boilerplate: &HashSet<String>,
) -> CoverRelation {
    compare_covers(
        cover_fps.get(&a.row.id),
        cover_fps.get(&b.row.id),
        boilerplate,
    )
}

fn is_placeholder_author(name: &str) -> bool {
    matches!(
        name.trim().to_lowercase().as_str(),
        "佚名" | "unknown" | "anonymous" | "无名" | "無名" | "匿名"
    )
}

fn compare_authors(a: &FileContext, b: &FileContext) -> AuthorRelation {
    if a.credible_author_ids.is_empty() || b.credible_author_ids.is_empty() {
        return AuthorRelation::Unknown;
    }
    if a.credible_author_ids.is_disjoint(&b.credible_author_ids) {
        AuthorRelation::Disjoint
    } else {
        AuthorRelation::Shared
    }
}

fn exact_same_non_approx_size(a: &FileContext, b: &FileContext) -> bool {
    !a.size_approximate
        && !b.size_approximate
        && matches!((a.file_size, b.file_size), (Some(sa), Some(sb)) if sa == sb && sa > 0)
}

fn have_copy_suffix_corroboration(
    a: &FileContext,
    b: &FileContext,
    author_rel: AuthorRelation,
    cover_rel: CoverRelation,
    kind: CategoryKind,
) -> bool {
    if matches!(
        cover_rel,
        CoverRelation::MatchStrong | CoverRelation::MatchModerate
    ) {
        return true;
    }
    if exact_same_non_approx_size(a, b) {
        return true;
    }
    if kind == CategoryKind::Novel
        && a.parsed.progress.is_some()
        && b.parsed.progress.is_some()
        && compare_progress(a.parsed.progress.as_ref(), b.parsed.progress.as_ref())
            != ProgressRelation::Disjoint
    {
        return true;
    }
    if author_rel == AuthorRelation::Shared
        && let (Some(sa), Some(sb)) = (a.file_size, b.file_size)
        && sa > 0
        && sb > 0
    {
        let ratio = sa.max(sb) as f64 / sa.min(sb) as f64;
        if ratio <= 1.05 {
            return true;
        }
    }
    false
}

fn have_strong_copy_corroboration(
    a: &FileContext,
    b: &FileContext,
    cover_rel: CoverRelation,
) -> bool {
    matches!(
        cover_rel,
        CoverRelation::MatchStrong | CoverRelation::MatchModerate
    ) || exact_same_non_approx_size(a, b)
}

fn incompatible_copy_suffix(a: &FileContext, b: &FileContext) -> Result<Option<u32>, ()> {
    match (a.parsed.ambiguous_copy_suffix, b.parsed.ambiguous_copy_suffix) {
        (Some(n1), Some(n2)) if n1 != n2 => Err(()),
        (Some(n), None) | (None, Some(n)) => Ok(Some(n)),
        (Some(_), Some(_)) | (None, None) => Ok(None),
    }
}

fn diff_edition_label(ed_a: &[String], ed_b: &[String]) -> Option<String> {
    let sa: BTreeSet<&str> = ed_a.iter().map(String::as_str).collect();
    let sb: BTreeSet<&str> = ed_b.iter().map(String::as_str).collect();
    let diff: Vec<&str> = sa.symmetric_difference(&sb).copied().collect();
    if diff.is_empty() {
        None
    } else {
        Some(format!("Different editions ({})", diff.join(", ")))
    }
}

fn is_year_only_edition_diff(ed_a: &[String], ed_b: &[String]) -> bool {
    let sa: BTreeSet<&str> = ed_a.iter().map(String::as_str).collect();
    let sb: BTreeSet<&str> = ed_b.iter().map(String::as_str).collect();
    let mut any = false;
    for marker in sa.symmetric_difference(&sb) {
        any = true;
        if !marker.starts_with("year:") {
            return false;
        }
    }
    any
}

enum ComicProgressDecision {
    Compatible,
    EditionDiff(String),
    NeedsReviewDiff(String),
    Exclude,
}

fn comic_progress_label(ctx: &FileContext) -> Option<String> {
    match ctx.parsed.comic_progress.as_ref()? {
        ComicProgress::Complete(s) => Some(s.clone()),
        ComicProgress::RawMarker(s) => sanitize_progress_field(ctx.row.progress.as_deref())
            .map(str::to_owned)
            .or_else(|| Some(s.clone())),
        ComicProgress::Installment(inst) => sanitize_progress_field(ctx.row.progress.as_deref())
            .map(str::to_owned)
            .or_else(|| format_installments(std::slice::from_ref(inst))),
    }
}

fn evaluate_comic_progress(
    a: &FileContext,
    b: &FileContext,
    cover_rel: CoverRelation,
) -> ComicProgressDecision {
    let covers_match = matches!(
        cover_rel,
        CoverRelation::MatchStrong | CoverRelation::MatchModerate
    );
    match (&a.parsed.comic_progress, &b.parsed.comic_progress) {
        (None, None) | (Some(ComicProgress::Complete(_)), Some(ComicProgress::Complete(_))) => {
            ComicProgressDecision::Compatible
        }
        (Some(ComicProgress::Installment(ia)), Some(ComicProgress::Installment(ib))) => {
            if ia == ib {
                ComicProgressDecision::Compatible
            } else {
                ComicProgressDecision::Exclude
            }
        }
        (Some(ComicProgress::RawMarker(ra)), Some(ComicProgress::RawMarker(rb))) => {
            if ra == rb {
                ComicProgressDecision::Compatible
            } else {
                ComicProgressDecision::Exclude
            }
        }
        (Some(ComicProgress::Installment(_)), Some(ComicProgress::RawMarker(_)))
        | (Some(ComicProgress::RawMarker(_)), Some(ComicProgress::Installment(_))) => {
            ComicProgressDecision::Exclude
        }
        (Some(ComicProgress::Complete(_)), Some(ComicProgress::Installment(_) | ComicProgress::RawMarker(_)))
        | (Some(ComicProgress::Installment(_) | ComicProgress::RawMarker(_)), Some(ComicProgress::Complete(_))) => {
            if covers_match {
                let ra = comic_progress_label(a).unwrap_or_default();
                let rb = comic_progress_label(b).unwrap_or_default();
                ComicProgressDecision::EditionDiff(format!("Different progress ({ra} vs {rb})"))
            } else {
                ComicProgressDecision::Exclude
            }
        }
        (Some(ComicProgress::Installment(_) | ComicProgress::RawMarker(_)), None) => {
            if covers_match {
                let ra = comic_progress_label(a).unwrap_or_default();
                ComicProgressDecision::EditionDiff(format!("Different progress ({ra})"))
            } else {
                ComicProgressDecision::Exclude
            }
        }
        (None, Some(ComicProgress::Installment(_) | ComicProgress::RawMarker(_))) => {
            if covers_match {
                let rb = comic_progress_label(b).unwrap_or_default();
                ComicProgressDecision::EditionDiff(format!("Different progress ({rb})"))
            } else {
                ComicProgressDecision::Exclude
            }
        }
        (Some(ComicProgress::Complete(c)), None) | (None, Some(ComicProgress::Complete(c))) => {
            if cover_rel == CoverRelation::Different {
                ComicProgressDecision::Exclude
            } else if covers_match {
                ComicProgressDecision::EditionDiff(format!("Different progress ({c})"))
            } else {
                ComicProgressDecision::NeedsReviewDiff(format!("Different progress ({c})"))
            }
        }
    }
}

fn cover_reason_label(cover_rel: CoverRelation) -> Option<&'static str> {
    match cover_rel {
        CoverRelation::MatchStrong => Some("Matching cover"),
        CoverRelation::MatchModerate => Some("Similar cover"),
        CoverRelation::Different | CoverRelation::UnavailableOrInconclusive => None,
    }
}

// ── Stage 2: Pure In-Memory Candidate Generation & Early Exclusions ───────────

fn add_candidate(
    candidates: &mut BTreeMap<DuplicatePair, CandidateSource>,
    matched_edges: &HashMap<DuplicatePair, PairMatch>,
    dismissed_pairs: &HashSet<DuplicatePair>,
    id_a: i64,
    id_b: i64,
    mark: impl FnOnce(&mut CandidateSource),
) {
    let Some(pair) = (DuplicatePair {
        file_a: id_a,
        file_b: id_b,
    })
    .canonical() else {
        return;
    };
    if matched_edges.contains_key(&pair) || dismissed_pairs.contains(&pair) {
        return;
    }
    mark(candidates.entry(pair).or_default());
}

fn collect_candidates(
    ordered_ids: &[i64],
    contexts: &HashMap<i64, FileContext>,
    matched_edges: &HashMap<DuplicatePair, PairMatch>,
    dismissed_pairs: &HashSet<DuplicatePair>,
    include_omnibus: bool,
) -> BTreeMap<DuplicatePair, CandidateSource> {
    let mut candidates: BTreeMap<DuplicatePair, CandidateSource> = BTreeMap::new();

    // 1. Exact structured `(category_id, core, installments)` buckets.
    let mut title_buckets: BTreeMap<(Option<i64>, String, Vec<Installment>), Vec<i64>> =
        BTreeMap::new();
    for &id in ordered_ids {
        let ctx = &contexts[&id];
        if ctx.parsed.core.chars().count() < 2 {
            continue;
        }
        title_buckets
            .entry((
                ctx.row.category_id,
                ctx.parsed.core.clone(),
                ctx.parsed.installments.clone(),
            ))
            .or_default()
            .push(id);
    }
    for (_, mut ids) in title_buckets {
        if ids.len() < 2 {
            continue;
        }
        ids.sort_unstable();
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                add_candidate(
                    &mut candidates,
                    matched_edges,
                    dismissed_pairs,
                    ids[i],
                    ids[j],
                    |s| s.exact_title = true,
                );
            }
        }
    }

    // 2. VNDB cross-language work buckets.
    let mut vndb_buckets: BTreeMap<(Option<i64>, String), Vec<i64>> = BTreeMap::new();
    for &id in ordered_ids {
        let ctx = &contexts[&id];
        if let Some(vid) = &ctx.vndb_id {
            vndb_buckets
                .entry((ctx.row.category_id, vid.to_lowercase()))
                .or_default()
                .push(id);
        }
    }
    for (_, mut ids) in vndb_buckets {
        if ids.len() < 2 {
            continue;
        }
        ids.sort_unstable();
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                add_candidate(
                    &mut candidates,
                    matched_edges,
                    dismissed_pairs,
                    ids[i],
                    ids[j],
                    |s| s.vndb = true,
                );
            }
        }
    }

    // 3. Bounded fuzzy title matching within `(category_id, installments)`.
    let mut fuzzy_partitions: BTreeMap<(Option<i64>, Vec<Installment>), Vec<i64>> = BTreeMap::new();
    for &id in ordered_ids {
        let ctx = &contexts[&id];
        fuzzy_partitions
            .entry((ctx.row.category_id, ctx.parsed.installments.clone()))
            .or_default()
            .push(id);
    }
    for (_, mut part_ids) in fuzzy_partitions {
        if part_ids.len() < 2 {
            continue;
        }
        part_ids.sort_unstable();
        for (pair, _sim) in find_fuzzy_title_candidates(&part_ids, |id| &contexts[&id].parsed.core) {
            add_candidate(
                &mut candidates,
                matched_edges,
                dismissed_pairs,
                pair.file_a,
                pair.file_b,
                |s| s.fuzzy_title = true,
            );
        }
    }

    // 4. Same credible author buckets for cross-language covers (non-Novel) & novel text containment.
    let mut by_author_cover: HashMap<(Option<i64>, i64), Vec<i64>> = HashMap::new();
    let mut by_author_novel: HashMap<(Option<i64>, i64), Vec<i64>> = HashMap::new();
    for &id in ordered_ids {
        let ctx = &contexts[&id];
        let kind = CategoryKind::from_slug(ctx.row.schema_slug.as_deref());
        let is_local_novel = local_txt_path(ctx).is_some();
        for &author_id in &ctx.credible_author_ids {
            if kind != CategoryKind::Novel && ctx.row.has_cover {
                by_author_cover
                    .entry((ctx.row.category_id, author_id))
                    .or_default()
                    .push(id);
            }
            if is_local_novel {
                by_author_novel
                    .entry((ctx.row.category_id, author_id))
                    .or_default()
                    .push(id);
            }
        }
    }

    for (_, mut ids) in by_author_cover {
        ids.sort_unstable();
        ids.dedup();
        if ids.len() < 2 || ids.len() > MAX_AUTHOR_COVER_BUCKET {
            continue;
        }
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                let a = &contexts[&ids[i]];
                let b = &contexts[&ids[j]];
                if a.parsed.installments == b.parsed.installments {
                    add_candidate(
                        &mut candidates,
                        matched_edges,
                        dismissed_pairs,
                        ids[i],
                        ids[j],
                        |s| s.same_author = true,
                    );
                }
            }
        }
    }

    for (_, mut ids) in by_author_novel {
        ids.sort_unstable();
        ids.dedup();
        if ids.len() < 2 || ids.len() > MAX_AUTHOR_NOVELS_FOR_TEXT {
            continue;
        }
        for i in 0..ids.len() {
            for j in (i + 1)..ids.len() {
                let a = &contexts[&ids[i]];
                let b = &contexts[&ids[j]];
                if a.parsed.installments == b.parsed.installments {
                    add_candidate(
                        &mut candidates,
                        matched_edges,
                        dismissed_pairs,
                        ids[i],
                        ids[j],
                        |s| s.same_author = true,
                    );
                }
            }
        }
    }

    // 5. Optional omnibus coverage (`include_omnibus == true`).
    if include_omnibus {
        let mut by_core: BTreeMap<(Option<i64>, String), Vec<i64>> = BTreeMap::new();
        for &id in ordered_ids {
            let ctx = &contexts[&id];
            if ctx.parsed.core.chars().count() < 2 {
                continue;
            }
            by_core
                .entry((ctx.row.category_id, ctx.parsed.core.clone()))
                .or_default()
                .push(id);
        }
        for (_, mut ids) in by_core {
            if ids.len() < 2 {
                continue;
            }
            ids.sort_unstable();
            let mut omnibuses = Vec::new();
            let mut singles = Vec::new();
            for id in ids {
                let insts = &contexts[&id].parsed.installments;
                let has_omni = insts.iter().any(|i| i.kind == InstallmentKind::Omnibus);
                let has_excluded = insts.iter().any(|i| {
                    matches!(
                        i.kind,
                        InstallmentKind::Omnibus | InstallmentKind::Spinoff | InstallmentKind::Extra
                    )
                });
                if has_omni {
                    omnibuses.push(id);
                } else if !has_excluded {
                    singles.push(id);
                }
            }
            if omnibuses.is_empty() || singles.is_empty() {
                continue;
            }
            for &omni_id in &omnibuses {
                for &single_id in &singles {
                    if compare_authors(&contexts[&omni_id], &contexts[&single_id])
                        != AuthorRelation::Disjoint
                    {
                        add_candidate(
                            &mut candidates,
                            matched_edges,
                            dismissed_pairs,
                            omni_id,
                            single_id,
                            |s| s.omnibus = true,
                        );
                    }
                }
            }
        }
    }

    candidates
}

fn passes_cheap_precheck(a: &FileContext, b: &FileContext, source: CandidateSource) -> bool {
    if incompatible_copy_suffix(a, b).is_err() {
        return false;
    }
    if source.omnibus
        && !source.exact_title
        && !source.fuzzy_title
        && !source.vndb
        && !source.same_author
    {
        return true;
    }

    if a.parsed.installments != b.parsed.installments {
        return false;
    }
    if has_explicit_secondary_installment_conflict(a, b) {
        return false;
    }

    let has_both_covers = a.row.has_cover && b.row.has_cover;
    if !has_both_covers
        && has_bare_secondary_installment_conflict(a, b, CoverRelation::UnavailableOrInconclusive)
    {
        return false;
    }

    let kind = CategoryKind::from_slug(a.row.schema_slug.as_deref());
    if kind == CategoryKind::Novel {
        if compare_progress(a.parsed.progress.as_ref(), b.parsed.progress.as_ref())
            == ProgressRelation::Disjoint
        {
            return false;
        }
    } else {
        let max_cover = if has_both_covers {
            CoverRelation::MatchStrong
        } else {
            CoverRelation::UnavailableOrInconclusive
        };
        if matches!(
            evaluate_comic_progress(a, b, max_cover),
            ComicProgressDecision::Exclude
        ) {
            return false;
        }
    }

    if source.fuzzy_title
        && !source.exact_title
        && !source.vndb
        && compare_authors(a, b) != AuthorRelation::Shared
        && !has_both_covers
        && !(local_txt_path(a).is_some() && local_txt_path(b).is_some())
    {
        return false;
    }

    true
}

fn pair_needs_cover(a: &FileContext, b: &FileContext, source: CandidateSource) -> bool {
    let kind = CategoryKind::from_slug(a.row.schema_slug.as_deref());
    kind == CategoryKind::Comic
        || (source.same_author
            && !source.exact_title
            && !source.fuzzy_title
            && !source.vndb
            && !source.omnibus)
        || source.fuzzy_title
        || source.vndb
        || incompatible_copy_suffix(a, b).is_ok_and(|c| c.is_some())
        || compare_authors(a, b) == AuthorRelation::Disjoint
}

// ── Stage 3: On-Demand Novel Text Containment ─────────────────────────────────

async fn compute_novel_overlaps(
    pool: &sqlx::SqlitePool,
    candidate_pairs: &[DuplicatePair],
    contexts: &HashMap<i64, FileContext>,
    cached_file_fps: &mut HashMap<i64, CachedFileFingerprint>,
) -> Result<HashMap<DuplicatePair, f64>, String> {
    let mut overlaps = HashMap::new();
    if candidate_pairs.is_empty() {
        return Ok(overlaps);
    }

    let mut candidate_file_ids: BTreeSet<i64> = BTreeSet::new();
    for pair in candidate_pairs {
        candidate_file_ids.insert(pair.file_a);
        candidate_file_ids.insert(pair.file_b);
    }

    let mut shingles_by_file: HashMap<i64, Vec<u64>> = HashMap::new();
    let mut to_compute: Vec<(i64, PathBuf, i64, i64, i64, Option<String>)> = Vec::new();
    for fid in candidate_file_ids {
        let ctx = &contexts[&fid];
        let Some(path) = local_txt_path(ctx) else {
            continue;
        };
        let cur_size = ctx.file_size.unwrap_or(0) as i64;
        let (cur_mtime_secs, cur_mtime_nanos) = ctx.mtime.unwrap_or((0, 0));
        if let Some(cached) = cached_file_fps.get(&fid)
            && cached.file_size == cur_size
            && cached.mtime_secs == cur_mtime_secs
            && cached.mtime_nanos == cur_mtime_nanos
            && let Some(raw_shingles) = cached.text_shingles.as_ref()
        {
            shingles_by_file.insert(fid, decode_shingles(raw_shingles));
            continue;
        }
        let existing_sha = cached_file_fps
            .get(&fid)
            .filter(|c| {
                c.file_size == cur_size
                    && c.mtime_secs == cur_mtime_secs
                    && c.mtime_nanos == cur_mtime_nanos
            })
            .and_then(|c| c.plaintext_sha256.clone());
        to_compute.push((
            fid,
            path.clone(),
            cur_size,
            cur_mtime_secs,
            cur_mtime_nanos,
            existing_sha,
        ));
    }

    if !to_compute.is_empty() {
        let computed = tokio::task::spawn_blocking(move || {
            to_compute
                .into_iter()
                .filter_map(|(fid, path, size, mtime_secs, mtime_nanos, existing_sha)| {
                    let (norm_len, shingles) = compute_novel_shingles_from_path(&path)?;
                    let encoded = encode_shingles(&shingles);
                    Some((
                        fid,
                        size,
                        mtime_secs,
                        mtime_nanos,
                        existing_sha,
                        norm_len,
                        shingles,
                        encoded,
                    ))
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|e| format!("Novel containment worker failed: {e}"))?;

        if !computed.is_empty() {
            let mut tx = pool
                .begin()
                .await
                .map_err(|e| format!("Failed to start novel fingerprint transaction: {e}"))?;
            for (
                fid,
                size,
                mtime_secs,
                mtime_nanos,
                existing_sha,
                norm_len,
                shingles,
                encoded,
            ) in computed
            {
                sqlx::query(
                    "INSERT INTO file_fingerprints (
                         file_id, version, file_size, mtime_secs, mtime_nanos, plaintext_sha256, text_norm_len, text_shingles
                     ) VALUES (?, ?, ?, ?, ?, ?, ?, ?)
                     ON CONFLICT(file_id) DO UPDATE SET
                         version = excluded.version,
                         file_size = excluded.file_size,
                         mtime_secs = excluded.mtime_secs,
                         mtime_nanos = excluded.mtime_nanos,
                         plaintext_sha256 = COALESCE(
                             CASE
                                 WHEN file_fingerprints.version = excluded.version
                                  AND file_fingerprints.file_size = excluded.file_size
                                  AND file_fingerprints.mtime_secs = excluded.mtime_secs
                                  AND file_fingerprints.mtime_nanos = excluded.mtime_nanos
                                 THEN file_fingerprints.plaintext_sha256
                                 ELSE NULL
                             END,
                             excluded.plaintext_sha256
                         ),
                         text_norm_len = excluded.text_norm_len,
                         text_shingles = excluded.text_shingles,
                         updated_at = datetime('now')",
                )
                .bind(fid)
                .bind(FILE_FP_VERSION)
                .bind(size)
                .bind(mtime_secs)
                .bind(mtime_nanos)
                .bind(existing_sha)
                .bind(norm_len)
                .bind(&encoded)
                .execute(&mut *tx)
                .await
                .map_err(|e| format!("Failed to persist novel text fingerprint: {e}"))?;

                let cache_entry = cached_file_fps
                    .entry(fid)
                    .or_insert_with(|| CachedFileFingerprint {
                        file_size: size,
                        mtime_secs,
                        mtime_nanos,
                        plaintext_sha256: None,
                        text_norm_len: Some(norm_len),
                        text_shingles: Some(encoded.clone()),
                    });
                cache_entry.file_size = size;
                cache_entry.mtime_secs = mtime_secs;
                cache_entry.mtime_nanos = mtime_nanos;
                cache_entry.text_norm_len = Some(norm_len);
                cache_entry.text_shingles = Some(encoded);
                shingles_by_file.insert(fid, shingles);
            }
            tx.commit()
                .await
                .map_err(|e| format!("Failed to commit novel text fingerprints: {e}"))?;
        }
    }

    for &pair in candidate_pairs {
        let (Some(sh_a), Some(sh_b)) = (
            shingles_by_file.get(&pair.file_a),
            shingles_by_file.get(&pair.file_b),
        ) else {
            continue;
        };
        if let Some(ratio) = containment_ratio(sh_a, sh_b)
            && ratio >= CONTAINMENT_THRESHOLD
        {
            overlaps.insert(pair, ratio);
        }
    }

    Ok(overlaps)
}

// ── Stage 4: Unified Pair Classification ──────────────────────────────────────

struct NovelOverlapInfo {
    reason: String,
    is_partial: bool,
    target_tier: DuplicateTier,
}

fn build_novel_overlap_info(
    a: &FileContext,
    b: &FileContext,
    ratio: f64,
    has_cumulative_progress: bool,
) -> NovelOverlapInfo {
    let pct = (ratio * 100.0).round() as u32;
    let size_disparity = match (a.file_size, b.file_size) {
        (Some(sa), Some(sb)) if sa > 0 && sb > 0 => (sa.max(sb) as f64 / sa.min(sb) as f64) > 1.15,
        _ => false,
    };
    let is_partial = size_disparity || has_cumulative_progress;
    let reason = if is_partial {
        format!("Novel text overlap ({pct}%) — shorter version contained in longer")
    } else {
        format!("Novel text overlap ({pct}%)")
    };
    let target_tier = if is_partial
        || a.merged_editions != b.merged_editions
        || a.parsed.core != b.parsed.core
    {
        DuplicateTier::DifferentEditions
    } else {
        DuplicateTier::LikelySameWork
    };
    NovelOverlapInfo {
        reason,
        is_partial,
        target_tier,
    }
}

fn apply_novel_overlap(
    tier: &mut DuplicateTier,
    reasons: &mut Vec<String>,
    novel: Option<&NovelOverlapInfo>,
) {
    let Some(novel) = novel else {
        return;
    };
    if !reasons.iter().any(|r| r.starts_with("Novel text overlap")) {
        reasons.push(novel.reason.clone());
    }
    if *tier == DuplicateTier::NeedsReview {
        *tier = novel.target_tier;
    } else if *tier == DuplicateTier::LikelySameWork
        && novel.is_partial
        && novel.target_tier == DuplicateTier::DifferentEditions
    {
        *tier = DuplicateTier::DifferentEditions;
    }
}

fn classify_candidate_pair(
    a: &FileContext,
    b: &FileContext,
    source: CandidateSource,
    cover_rel: CoverRelation,
    novel_overlap: Option<f64>,
) -> Option<PairMatch> {
    let copy_suffix = incompatible_copy_suffix(a, b).ok()?;
    let author_rel = compare_authors(a, b);
    let kind = CategoryKind::from_slug(a.row.schema_slug.as_deref());

    if source.omnibus
        && !source.exact_title
        && !source.fuzzy_title
        && !source.vndb
        && !source.same_author
    {
        return classify_omnibus_match(author_rel, cover_rel);
    }

    if a.parsed.installments != b.parsed.installments {
        return None;
    }
    if has_secondary_installment_conflict(a, b, cover_rel) {
        return None;
    }

    let mut cumulative_progress: Option<(&str, &str)> = None;
    let mut comic_edition_reason: Option<String> = None;
    let mut comic_needs_review_reason: Option<String> = None;
    if kind == CategoryKind::Novel {
        match compare_progress(a.parsed.progress.as_ref(), b.parsed.progress.as_ref()) {
            ProgressRelation::Disjoint => return None,
            ProgressRelation::Cumulative => {
                if let (Some(pa), Some(pb)) = (&a.parsed.progress, &b.parsed.progress) {
                    cumulative_progress = Some((pa.raw.as_str(), pb.raw.as_str()));
                }
            }
            ProgressRelation::EqualOrCompatible => {}
        }
    } else {
        match evaluate_comic_progress(a, b, cover_rel) {
            ComicProgressDecision::Exclude => return None,
            ComicProgressDecision::EditionDiff(r) => comic_edition_reason = Some(r),
            ComicProgressDecision::NeedsReviewDiff(r) => comic_needs_review_reason = Some(r),
            ComicProgressDecision::Compatible => {}
        }
    }

    let novel_info = novel_overlap
        .map(|ratio| build_novel_overlap_info(a, b, ratio, cumulative_progress.is_some()));

    if source.vndb {
        return classify_vndb_match(
            a,
            b,
            kind,
            copy_suffix,
            author_rel,
            cover_rel,
            novel_info.as_ref(),
        );
    }

    if source.exact_title {
        return classify_exact_title_match(
            a,
            b,
            kind,
            copy_suffix,
            author_rel,
            cover_rel,
            cumulative_progress,
            comic_edition_reason,
            comic_needs_review_reason,
            novel_info.as_ref(),
        );
    }

    if source.fuzzy_title {
        return classify_fuzzy_title_match(
            a,
            b,
            kind,
            author_rel,
            cover_rel,
            cumulative_progress,
            comic_edition_reason,
            comic_needs_review_reason,
            novel_info.as_ref(),
        );
    }

    if source.same_author {
        return classify_same_author_discovery(
            a,
            b,
            kind,
            author_rel,
            cover_rel,
            cumulative_progress,
            comic_edition_reason.or(comic_needs_review_reason),
            novel_info.as_ref(),
        );
    }

    None
}

fn classify_vndb_match(
    a: &FileContext,
    b: &FileContext,
    kind: CategoryKind,
    copy_suffix: Option<u32>,
    author_rel: AuthorRelation,
    cover_rel: CoverRelation,
    novel_info: Option<&NovelOverlapInfo>,
) -> Option<PairMatch> {
    if let Some(n) = copy_suffix
        && n >= 2
        && !have_copy_suffix_corroboration(a, b, author_rel, cover_rel, kind)
    {
        return None;
    }

    let vid = a.vndb_id.as_deref().unwrap_or("vndb");
    let mut reasons = vec![format!("Same VNDB ID ({vid})")];
    if a.parsed.core == b.parsed.core && !a.parsed.core.is_empty() {
        reasons.push("Same title".to_string());
    }
    if let Some(cr) = cover_reason_label(cover_rel) {
        reasons.push(cr.to_string());
    }
    if let Some(r) = diff_edition_label(&a.merged_editions, &b.merged_editions) {
        reasons.push(r);
    }

    let mut tier = if a.parsed.core == b.parsed.core
        && a.parsed.installments == b.parsed.installments
        && a.merged_editions == b.merged_editions
        && author_rel != AuthorRelation::Disjoint
        && copy_suffix.is_none()
    {
        DuplicateTier::LikelySameWork
    } else {
        DuplicateTier::DifferentEditions
    };
    apply_novel_overlap(&mut tier, &mut reasons, novel_info);
    Some(PairMatch { tier, reasons })
}

#[allow(clippy::too_many_arguments)]
fn classify_exact_title_match(
    a: &FileContext,
    b: &FileContext,
    kind: CategoryKind,
    copy_suffix: Option<u32>,
    author_rel: AuthorRelation,
    cover_rel: CoverRelation,
    cumulative_progress: Option<(&str, &str)>,
    comic_edition_reason: Option<String>,
    comic_needs_review_reason: Option<String>,
    novel_info: Option<&NovelOverlapInfo>,
) -> Option<PairMatch> {
    let editions_differ = a.merged_editions != b.merged_editions;
    let edition_reason = diff_edition_label(&a.merged_editions, &b.merged_editions);
    let year_only_edition_diff =
        kind == CategoryKind::Comic && is_year_only_edition_diff(&a.merged_editions, &b.merged_editions);
    if year_only_edition_diff && cover_rel == CoverRelation::Different {
        return None;
    }

    let mut result = if let Some(n) = copy_suffix {
        if author_rel == AuthorRelation::Disjoint || cover_rel == CoverRelation::Different {
            return None;
        }
        let corroborated = have_copy_suffix_corroboration(a, b, author_rel, cover_rel, kind);
        if n == 1 && corroborated {
            let force_needs_review = comic_needs_review_reason.is_some()
                || (year_only_edition_diff && cover_rel == CoverRelation::UnavailableOrInconclusive);
            let tier = if force_needs_review {
                DuplicateTier::NeedsReview
            } else if editions_differ
                || cumulative_progress.is_some()
                || comic_edition_reason.is_some()
            {
                DuplicateTier::DifferentEditions
            } else {
                DuplicateTier::LikelySameWork
            };
            let mut reasons = vec![if author_rel == AuthorRelation::Shared {
                "Same title & author".to_string()
            } else {
                "Same title".to_string()
            }];
            reasons.push(format!("Copy-like suffix ({n})"));
            if let Some(cr) = cover_reason_label(cover_rel) {
                reasons.push(cr.to_string());
            }
            if let Some(r) = edition_reason {
                reasons.push(r);
            }
            if let Some((pa, pb)) = cumulative_progress {
                reasons.push(format!("Different progress ({pa} vs {pb})"));
            }
            if let Some(r) = comic_edition_reason.or(comic_needs_review_reason) {
                reasons.push(r);
            }
            PairMatch { tier, reasons }
        } else if n == 1 {
            let mut reasons = vec![
                "Same title".to_string(),
                "Copy-like suffix (1) — review carefully".to_string(),
            ];
            if let Some(r) = edition_reason {
                reasons.push(r);
            }
            if let Some(r) = comic_edition_reason.or(comic_needs_review_reason) {
                reasons.push(r);
            }
            PairMatch {
                tier: DuplicateTier::NeedsReview,
                reasons,
            }
        } else {
            if !have_strong_copy_corroboration(a, b, cover_rel) {
                return None;
            }
            let mut reasons = vec![
                "Same title".to_string(),
                format!("Copy-like suffix ({n}) — review carefully"),
            ];
            if let Some(cr) = cover_reason_label(cover_rel) {
                reasons.push(cr.to_string());
            }
            if let Some(r) = edition_reason {
                reasons.push(r);
            }
            if let Some(r) = comic_edition_reason.or(comic_needs_review_reason) {
                reasons.push(r);
            }
            PairMatch {
                tier: DuplicateTier::NeedsReview,
                reasons,
            }
        }
    } else if author_rel == AuthorRelation::Disjoint {
        if kind == CategoryKind::Comic && cover_rel == CoverRelation::Different {
            if !editions_differ {
                return None;
            }
            let mut reasons = vec![
                "Same title".to_string(),
                "Different authors".to_string(),
                "Different covers".to_string(),
            ];
            if let Some(r) = edition_reason {
                reasons.push(r);
            }
            PairMatch {
                tier: DuplicateTier::NeedsReview,
                reasons,
            }
        } else {
            let mut reasons = vec!["Same title".to_string(), "Different authors".to_string()];
            if let Some(cr) = cover_reason_label(cover_rel) {
                reasons.push(cr.to_string());
            }
            if let Some(r) = edition_reason {
                reasons.push(r);
            }
            if let Some((pa, pb)) = cumulative_progress {
                reasons.push(format!("Different progress ({pa} vs {pb})"));
            }
            if let Some(r) = comic_edition_reason.or_else(|| comic_needs_review_reason.clone()) {
                reasons.push(r);
            }
            let tier = if cover_rel == CoverRelation::MatchStrong
                && comic_needs_review_reason.is_none()
                && !year_only_edition_diff
            {
                DuplicateTier::DifferentEditions
            } else {
                DuplicateTier::NeedsReview
            };
            PairMatch { tier, reasons }
        }
    } else if kind == CategoryKind::Comic && cover_rel == CoverRelation::Different {
        if !editions_differ {
            return None;
        }
        let mut reasons = vec!["Same title".to_string()];
        if author_rel == AuthorRelation::Shared {
            reasons.push("Same author".to_string());
        }
        reasons.push("Different covers".to_string());
        if let Some(r) = edition_reason {
            reasons.push(r);
        }
        if let Some(r) = comic_edition_reason.or(comic_needs_review_reason) {
            reasons.push(r);
        }
        PairMatch {
            tier: DuplicateTier::NeedsReview,
            reasons,
        }
    } else if let Some(nr_reason) = comic_needs_review_reason {
        let mut reasons = vec!["Same title".to_string()];
        if author_rel == AuthorRelation::Shared {
            reasons.push("Same author".to_string());
        }
        if let Some(cr) = cover_reason_label(cover_rel) {
            reasons.push(cr.to_string());
        }
        if let Some(r) = edition_reason {
            reasons.push(r);
        }
        reasons.push(nr_reason);
        PairMatch {
            tier: DuplicateTier::NeedsReview,
            reasons,
        }
    } else if kind == CategoryKind::Comic
        && cover_rel == CoverRelation::UnavailableOrInconclusive
        && !editions_differ
        && comic_edition_reason.is_none()
        && matches!((a.file_size, b.file_size), (Some(sa), Some(sb)) if sa > 0 && sb > 0 && (sa.max(sb) as f64 / sa.min(sb) as f64) >= 2.5)
    {
        let mut reasons = vec!["Same title".to_string()];
        if author_rel == AuthorRelation::Shared {
            reasons.push("Same author".to_string());
        }
        reasons.push("Large file size difference".to_string());
        PairMatch {
            tier: DuplicateTier::NeedsReview,
            reasons,
        }
    } else if year_only_edition_diff && cover_rel == CoverRelation::UnavailableOrInconclusive {
        let mut reasons = vec!["Same title".to_string()];
        if author_rel == AuthorRelation::Shared {
            reasons.push("Same author".to_string());
        }
        if let Some(r) = edition_reason {
            reasons.push(r);
        }
        if let Some(r) = comic_edition_reason {
            reasons.push(r);
        }
        PairMatch {
            tier: DuplicateTier::NeedsReview,
            reasons,
        }
    } else if editions_differ || cumulative_progress.is_some() || comic_edition_reason.is_some() {
        let mut reasons = vec!["Same title".to_string()];
        if author_rel == AuthorRelation::Shared {
            reasons.push("Same author".to_string());
        }
        if let Some(cr) = cover_reason_label(cover_rel) {
            reasons.push(cr.to_string());
        }
        if let Some(r) = edition_reason {
            reasons.push(r);
        }
        if let Some((pa, pb)) = cumulative_progress {
            reasons.push(format!("Different progress ({pa} vs {pb})"));
        }
        if let Some(r) = comic_edition_reason {
            reasons.push(r);
        }
        PairMatch {
            tier: DuplicateTier::DifferentEditions,
            reasons,
        }
    } else {
        let mut reasons = vec![if author_rel == AuthorRelation::Shared {
            "Same title & author".to_string()
        } else {
            "Same title".to_string()
        }];
        if let Some(cr) = cover_reason_label(cover_rel) {
            reasons.push(cr.to_string());
        }
        if !a.parsed.installments.is_empty() {
            reasons.push("Same installment".to_string());
        }
        PairMatch {
            tier: DuplicateTier::LikelySameWork,
            reasons,
        }
    };

    apply_novel_overlap(&mut result.tier, &mut result.reasons, novel_info);
    Some(result)
}

#[allow(clippy::too_many_arguments)]
fn classify_fuzzy_title_match(
    a: &FileContext,
    b: &FileContext,
    kind: CategoryKind,
    author_rel: AuthorRelation,
    cover_rel: CoverRelation,
    cumulative_progress: Option<(&str, &str)>,
    comic_edition_reason: Option<String>,
    comic_needs_review_reason: Option<String>,
    novel_info: Option<&NovelOverlapInfo>,
) -> Option<PairMatch> {
    if kind == CategoryKind::Comic && cover_rel == CoverRelation::Different {
        return None;
    }
    if author_rel == AuthorRelation::Disjoint
        && cover_rel != CoverRelation::MatchStrong
        && novel_info.is_none()
    {
        return None;
    }
    let covers_match = matches!(
        cover_rel,
        CoverRelation::MatchStrong | CoverRelation::MatchModerate
    );
    if !covers_match && author_rel != AuthorRelation::Shared && novel_info.is_none() {
        return None;
    }

    let editions_differ = a.merged_editions != b.merged_editions;
    let mut reasons = vec!["Similar title".to_string()];
    if let Some(cr) = cover_reason_label(cover_rel) {
        reasons.push(cr.to_string());
    }
    match author_rel {
        AuthorRelation::Shared => reasons.push("Same author".to_string()),
        AuthorRelation::Disjoint => reasons.push("Different authors".to_string()),
        AuthorRelation::Unknown => {}
    }
    if let Some(r) = diff_edition_label(&a.merged_editions, &b.merged_editions) {
        reasons.push(r);
    }
    if let Some((pa, pb)) = cumulative_progress {
        reasons.push(format!("Different progress ({pa} vs {pb})"));
    }
    if let Some(r) = comic_edition_reason
        .clone()
        .or_else(|| comic_needs_review_reason.clone())
    {
        reasons.push(r);
    }

    let mut tier = if comic_needs_review_reason.is_some() {
        DuplicateTier::NeedsReview
    } else if cover_rel == CoverRelation::MatchStrong {
        if editions_differ || cumulative_progress.is_some() || comic_edition_reason.is_some() {
            DuplicateTier::DifferentEditions
        } else {
            DuplicateTier::LikelySameWork
        }
    } else if editions_differ || cumulative_progress.is_some() || comic_edition_reason.is_some() {
        DuplicateTier::DifferentEditions
    } else {
        DuplicateTier::NeedsReview
    };

    apply_novel_overlap(&mut tier, &mut reasons, novel_info);
    Some(PairMatch { tier, reasons })
}

#[allow(clippy::too_many_arguments)]
fn classify_same_author_discovery(
    a: &FileContext,
    b: &FileContext,
    kind: CategoryKind,
    author_rel: AuthorRelation,
    cover_rel: CoverRelation,
    cumulative_progress: Option<(&str, &str)>,
    comic_prog_reason: Option<String>,
    novel_info: Option<&NovelOverlapInfo>,
) -> Option<PairMatch> {
    if author_rel != AuthorRelation::Shared {
        return None;
    }

    if kind == CategoryKind::Novel {
        let novel = novel_info?;
        let mut reasons = vec!["Same author".to_string(), novel.reason.clone()];
        if let Some(r) = diff_edition_label(&a.merged_editions, &b.merged_editions) {
            reasons.push(r);
        }
        if let Some((pa, pb)) = cumulative_progress {
            reasons.push(format!("Different progress ({pa} vs {pb})"));
        }
        return Some(PairMatch {
            tier: novel.target_tier,
            reasons,
        });
    }

    if cover_rel != CoverRelation::MatchStrong {
        return None;
    }

    let same_core = a.parsed.core == b.parsed.core && !a.parsed.core.is_empty();
    let editions_differ = a.merged_editions != b.merged_editions;
    let mut reasons = vec!["Matching cover".to_string(), "Same author".to_string()];
    if !same_core {
        reasons.push("Different titles".to_string());
    }
    if let Some(r) = diff_edition_label(&a.merged_editions, &b.merged_editions) {
        reasons.push(r);
    }
    if let Some(r) = comic_prog_reason {
        reasons.push(r);
    }
    let tier = if same_core
        && !editions_differ
        && reasons.iter().all(|r| !r.starts_with("Different progress"))
    {
        DuplicateTier::LikelySameWork
    } else {
        DuplicateTier::DifferentEditions
    };
    Some(PairMatch { tier, reasons })
}

fn classify_omnibus_match(
    author_rel: AuthorRelation,
    cover_rel: CoverRelation,
) -> Option<PairMatch> {
    if author_rel == AuthorRelation::Disjoint {
        return None;
    }
    let covers_match = matches!(
        cover_rel,
        CoverRelation::MatchStrong | CoverRelation::MatchModerate
    );
    let tier = if author_rel == AuthorRelation::Shared || covers_match {
        DuplicateTier::DifferentEditions
    } else {
        DuplicateTier::NeedsReview
    };
    let mut reasons = vec!["Omnibus may cover single volume/part".to_string()];
    if author_rel == AuthorRelation::Shared {
        reasons.push("Same author".to_string());
    }
    if let Some(cr) = cover_reason_label(cover_rel) {
        reasons.push(cr.to_string());
    }
    Some(PairMatch { tier, reasons })
}

fn has_explicit_secondary_installment_conflict(a: &FileContext, b: &FileContext) -> bool {
    let exp_a = combined_explicit_installments(a);
    let exp_b = combined_explicit_installments(b);
    if exp_a == exp_b {
        return false;
    }
    // When both display titles share the same bare-number installment (e.g. `Series 1`),
    // tolerate one filename explicitly spelling it out (e.g. `Series Vol.1.cbz` vs `download.cbz`)
    // as long as the extra filename markers only restate those bare numbers.
    let non_empty_sec = match (
        a.secondary.explicit_installments.is_empty(),
        b.secondary.explicit_installments.is_empty(),
    ) {
        (true, false) => &b.secondary.explicit_installments,
        (false, true) => &a.secondary.explicit_installments,
        _ => return true,
    };
    if a.parsed.installments != b.parsed.installments {
        return true;
    }
    let bare_values: HashSet<&InstallmentValue> = a
        .parsed
        .installments
        .iter()
        .filter(|i| i.kind == InstallmentKind::BareNumber)
        .map(|i| &i.value)
        .collect();
    if bare_values.is_empty() || bare_values.len() != a.parsed.installments.len() {
        return true;
    }
    let only_restates_bare = non_empty_sec.len() == bare_values.len()
        && non_empty_sec.iter().all(|sec| {
            matches!(
                sec.kind,
                InstallmentKind::Volume | InstallmentKind::Chapter | InstallmentKind::Episode
            ) && bare_values.contains(&sec.value)
        });
    !only_restates_bare
}

fn has_bare_secondary_installment_conflict(
    a: &FileContext,
    b: &FileContext,
    cover_rel: CoverRelation,
) -> bool {
    a.parsed.installments.is_empty()
        && b.parsed.installments.is_empty()
        && !a.secondary.bare_numbers.is_empty()
        && !b.secondary.bare_numbers.is_empty()
        && a.secondary.core == b.secondary.core
        && !a.secondary.core.is_empty()
        && a.secondary.bare_numbers != b.secondary.bare_numbers
        && cover_rel != CoverRelation::MatchStrong
}

fn has_secondary_installment_conflict(
    a: &FileContext,
    b: &FileContext,
    cover_rel: CoverRelation,
) -> bool {
    has_explicit_secondary_installment_conflict(a, b)
        || has_bare_secondary_installment_conflict(a, b, cover_rel)
}

fn combined_explicit_installments(ctx: &FileContext) -> Vec<Installment> {
    let mut all: Vec<Installment> = ctx
        .parsed
        .installments
        .iter()
        .filter(|i| i.kind != InstallmentKind::BareNumber)
        .cloned()
        .collect();
    all.extend(ctx.secondary.explicit_installments.iter().cloned());
    all.sort();
    all.dedup();
    all
}

fn local_txt_path(ctx: &FileContext) -> Option<&PathBuf> {
    if CategoryKind::from_slug(ctx.row.schema_slug.as_deref()) != CategoryKind::Novel {
        return None;
    }
    let p = ctx.local_readable_path.as_ref()?;
    let is_txt = p
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("txt"));
    if is_txt { Some(p) } else { None }
}

// ── Conflict-Free 3-Phase Grouping ────────────────────────────────────────────

struct RawGroup {
    id: String,
    label: String,
    category_id: Option<i64>,
    tier: DuplicateTier,
    reasons: Vec<String>,
    anchor_file_id: Option<i64>,
    pairs: Vec<DuplicatePair>,
    file_ids: Vec<i64>,
}

fn build_conflict_free_groups(
    contexts: &HashMap<i64, FileContext>,
    edges: Vec<(DuplicatePair, PairMatch)>,
) -> Vec<RawGroup> {
    let mut partitions: BTreeMap<(Option<i64>, DuplicateTier), HashMap<DuplicatePair, PairMatch>> =
        BTreeMap::new();
    for (pair, m) in edges {
        let cat_id = contexts.get(&pair.file_a).and_then(|c| c.row.category_id);
        partitions
            .entry((cat_id, m.tier))
            .or_default()
            .insert(pair, m);
    }

    let mut out: Vec<RawGroup> = Vec::new();
    for ((category_id, tier), edge_map) in partitions {
        let mut adj: BTreeMap<i64, BTreeSet<i64>> = BTreeMap::new();
        for pair in edge_map.keys() {
            adj.entry(pair.file_a).or_default().insert(pair.file_b);
            adj.entry(pair.file_b).or_default().insert(pair.file_a);
        }

        // Phase A: Full cliques of size >= 3.
        loop {
            let mut seeds: Vec<(usize, i64)> = adj
                .iter()
                .filter(|(_, nbrs)| nbrs.len() >= 2)
                .map(|(&id, nbrs)| (nbrs.len(), id))
                .collect();
            if seeds.is_empty() {
                break;
            }
            seeds.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

            let mut found_clique: Option<Vec<i64>> = None;
            for &(_, seed) in &seeds {
                let mut candidates: Vec<i64> = adj[&seed].iter().copied().collect();
                candidates.sort_by(|a, b| {
                    adj.get(b)
                        .map_or(0, BTreeSet::len)
                        .cmp(&adj.get(a).map_or(0, BTreeSet::len))
                        .then(a.cmp(b))
                });
                // Try growing a maximal greedy clique from `seed` and each neighbor.
                let mut best: Vec<i64> = Vec::new();
                for &first_nbr in &candidates {
                    let mut clique = vec![seed, first_nbr];
                    for &cand in &candidates {
                        if clique.len() >= MAX_CLIQUE_SIZE {
                            break;
                        }
                        if cand == first_nbr {
                            continue;
                        }
                        if clique
                            .iter()
                            .all(|&member| adj.get(&member).is_some_and(|n| n.contains(&cand)))
                        {
                            clique.push(cand);
                        }
                    }
                    if clique.len() >= 3 && clique.len() > best.len() {
                        best = clique;
                    }
                }
                if best.len() >= 3 {
                    found_clique = Some(best);
                    break;
                }
            }

            let Some(mut clique) = found_clique else {
                break;
            };
            clique.sort_unstable();
            let mut pairs = Vec::new();
            for i in 0..clique.len() {
                for j in (i + 1)..clique.len() {
                    if let Some(p) = (DuplicatePair {
                        file_a: clique[i],
                        file_b: clique[j],
                    })
                    .canonical()
                    {
                        remove_edge(&mut adj, p);
                        pairs.push(p);
                    }
                }
            }
            clique.sort_by(|a, b| sort_file_ids(contexts, *a, *b));
            out.push(finalize_raw_group(
                contexts,
                &edge_map,
                category_id,
                tier,
                None,
                pairs,
                clique,
            ));
        }

        // Phase B: Anchored stars of degree >= 2.
        loop {
            let best_anchor = adj
                .iter()
                .filter(|(_, nbrs)| nbrs.len() >= 2)
                .max_by(|(id_a, n_a), (id_b, n_b)| {
                    n_a.len().cmp(&n_b.len()).then(id_b.cmp(id_a))
                })
                .map(|(&id, _)| id);
            let Some(anchor) = best_anchor else {
                break;
            };
            let mut leaves: Vec<i64> = adj[&anchor].iter().copied().take(MAX_STAR_LEAVES).collect();
            let mut pairs = Vec::with_capacity(leaves.len());
            for &leaf in &leaves {
                if let Some(p) = (DuplicatePair {
                    file_a: anchor,
                    file_b: leaf,
                })
                .canonical()
                {
                    remove_edge(&mut adj, p);
                    pairs.push(p);
                }
            }
            pairs.sort_unstable();
            leaves.sort_by(|a, b| sort_file_ids(contexts, *a, *b));
            let mut file_ids = Vec::with_capacity(1 + leaves.len());
            file_ids.push(anchor);
            file_ids.extend(leaves);
            out.push(finalize_raw_group(
                contexts,
                &edge_map,
                category_id,
                tier,
                Some(anchor),
                pairs,
                file_ids,
            ));
        }

        // Phase C: Remaining isolated pairs.
        let mut isolated: Vec<DuplicatePair> = Vec::new();
        for (&u, nbrs) in &adj {
            for &v in nbrs {
                if u < v {
                    isolated.push(DuplicatePair {
                        file_a: u,
                        file_b: v,
                    });
                }
            }
        }
        isolated.sort_unstable();
        for pair in isolated {
            let mut file_ids = vec![pair.file_a, pair.file_b];
            file_ids.sort_by(|a, b| sort_file_ids(contexts, *a, *b));
            out.push(finalize_raw_group(
                contexts,
                &edge_map,
                category_id,
                tier,
                None,
                vec![pair],
                file_ids,
            ));
        }
    }

    out.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then(b.file_ids.len().cmp(&a.file_ids.len()))
            .then(a.label.to_lowercase().cmp(&b.label.to_lowercase()))
            .then(a.id.cmp(&b.id))
    });
    out
}

fn sort_file_ids(contexts: &HashMap<i64, FileContext>, a: i64, b: i64) -> std::cmp::Ordering {
    let da = contexts
        .get(&a)
        .map(|c| c.row.display_name.to_lowercase())
        .unwrap_or_default();
    let db = contexts
        .get(&b)
        .map(|c| c.row.display_name.to_lowercase())
        .unwrap_or_default();
    da.cmp(&db).then(a.cmp(&b))
}

fn remove_edge(adj: &mut BTreeMap<i64, BTreeSet<i64>>, pair: DuplicatePair) {
    if let Some(nbrs) = adj.get_mut(&pair.file_a) {
        nbrs.remove(&pair.file_b);
    }
    if let Some(nbrs) = adj.get_mut(&pair.file_b) {
        nbrs.remove(&pair.file_a);
    }
}

fn finalize_raw_group(
    contexts: &HashMap<i64, FileContext>,
    edge_map: &HashMap<DuplicatePair, PairMatch>,
    category_id: Option<i64>,
    tier: DuplicateTier,
    anchor_file_id: Option<i64>,
    mut pairs: Vec<DuplicatePair>,
    file_ids: Vec<i64>,
) -> RawGroup {
    pairs.sort_unstable();
    let cat_key = category_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "none".into());
    let anchor_key = anchor_file_id
        .map(|id| id.to_string())
        .unwrap_or_else(|| "none".into());
    let pairs_csv = pairs
        .iter()
        .map(|p| format!("{}-{}", p.file_a, p.file_b))
        .collect::<Vec<_>>()
        .join(",");
    let id = format!("cat:{cat_key}:{}:{anchor_key}:{pairs_csv}", tier.as_str());

    let mut reasons = Vec::new();
    let mut seen_reasons = HashSet::new();
    for pair in &pairs {
        if let Some(m) = edge_map.get(pair) {
            for r in &m.reasons {
                if seen_reasons.insert(r.clone()) {
                    reasons.push(r.clone());
                }
            }
        }
    }

    let label = build_group_label(contexts, anchor_file_id, &file_ids);

    RawGroup {
        id,
        label,
        category_id,
        tier,
        reasons,
        anchor_file_id,
        pairs,
        file_ids,
    }
}

fn build_group_label(
    contexts: &HashMap<i64, FileContext>,
    anchor_file_id: Option<i64>,
    file_ids: &[i64],
) -> String {
    let first = anchor_file_id
        .or_else(|| file_ids.first().copied())
        .and_then(|id| contexts.get(&id));
    let Some(first_ctx) = first else {
        return "Duplicate group".into();
    };
    let same_core = file_ids.iter().all(|id| {
        contexts
            .get(id)
            .is_some_and(|c| c.parsed.core == first_ctx.parsed.core)
    });
    if same_core && !first_ctx.parsed.display_core.is_empty() {
        let same_inst = file_ids.iter().all(|id| {
            contexts
                .get(id)
                .is_some_and(|c| c.parsed.installments == first_ctx.parsed.installments)
        });
        if same_inst
            && let Some(inst) = format_installments(&first_ctx.parsed.installments)
        {
            return format!("{} · {inst}", first_ctx.parsed.display_core);
        }
        return first_ctx.parsed.display_core.clone();
    }
    first_ctx.row.display_name.clone()
}

// ── Bulk Tag Loader ───────────────────────────────────────────────────────────

async fn load_tags_for_files(
    pool: &sqlx::SqlitePool,
    file_ids: &[i64],
) -> Result<HashMap<i64, Vec<Tag>>, String> {
    let mut map: HashMap<i64, Vec<Tag>> = HashMap::new();
    if file_ids.is_empty() {
        return Ok(map);
    }
    const CHUNK: usize = 500;
    for chunk in file_ids.chunks(CHUNK) {
        let placeholders = std::iter::repeat("?")
            .take(chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let query = format!(
            "SELECT ft.file_id, t.id, t.name, t.color, t.created_at
             FROM tags t
             INNER JOIN file_tags ft ON t.id = ft.tag_id
             WHERE ft.file_id IN ({placeholders})"
        );
        let mut q = sqlx::query_as::<_, (i64, i64, String, Option<String>, String)>(
            sqlx::AssertSqlSafe(query),
        );
        for id in chunk {
            q = q.bind(id);
        }
        let rows = q
            .fetch_all(pool)
            .await
            .map_err(|e| format!("Failed to load duplicate group tags: {e}"))?;
        for (file_id, id, name, color, created_at) in rows {
            map.entry(file_id).or_default().push(Tag {
                id,
                name,
                color,
                created_at,
            });
        }
    }
    Ok(map)
}
