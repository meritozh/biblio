use super::*;
use crate::commands::vndb::VNDB_ID_METADATA_KEY;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;

mod parser;
#[cfg(test)]
mod tests;

use parser::{
    CategoryKind, Installment, InstallmentKind, InstallmentValue, ParsedTitle, ProgressRelation,
    SecondaryFilenameEvidence, compare_progress, format_installments, parse_filename_secondary,
    parse_title,
};

const MAX_CLIQUE_SIZE: usize = 24;
const MAX_STAR_LEAVES: usize = 24;
const MAX_SHA_BUCKET_SIZE: usize = 64;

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
}

#[derive(Clone, Debug)]
struct FileMetaProbe {
    id: i64,
    category_id: Option<i64>,
    abs_local_path: Option<PathBuf>,
    file_size: Option<u64>,
    size_approximate: bool,
    is_missing_on_disk: bool,
}

#[derive(Clone, Debug)]
struct FileContext {
    row: ScanFileRow,
    abs_path_str: String,
    abs_cache_str: Option<String>,
    authors: Vec<Author>,
    credible_author_ids: HashSet<i64>,
    parsed: ParsedTitle,
    secondary: SecondaryFilenameEvidence,
    merged_editions: Vec<String>,
    vndb_id: Option<String>,
    file_size: Option<u64>,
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

pub async fn file_duplicate_groups(
    app: Library,
    category_id: Option<i64>,
) -> Result<DuplicateScanResponse, String> {
    let pool = app.pool.clone();

    let rows: Vec<ScanFileRow> = if let Some(cid) = category_id {
        sqlx::query_as(
            "SELECT f.id, f.path, f.display_name, f.category_id, f.file_status, f.in_storage,
                    f.original_path, f.progress, f.storage_kind, f.remote_provider,
                    f.local_cache_path, f.is_favorite, f.created_at, f.updated_at,
                    f.remote_size, f.remote_container, c.schema_slug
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
                    f.remote_size, f.remote_container, c.schema_slug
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
        let abs_cache_str = row.local_cache_path.as_ref().map(|p| {
            crate::path_resolve::cache_to_absolute(p, &roots.storage_path)
                .to_string_lossy()
                .to_string()
        });
        resolved_paths.insert(row.id, (abs_path_str, abs_cache_str));

        let is_remote = storage_kind_ref == "remote";
        if is_remote {
            probes.push(FileMetaProbe {
                id: row.id,
                category_id: row.category_id,
                abs_local_path: None,
                file_size: row.remote_size.and_then(|s| u64::try_from(s).ok()),
                size_approximate: row.remote_container.as_deref() == Some("bbx1"),
                is_missing_on_disk: row.file_status != "available",
            });
        } else {
            probes.push(FileMetaProbe {
                id: row.id,
                category_id: row.category_id,
                abs_local_path: Some(abs_path),
                file_size: None,
                size_approximate: false,
                is_missing_on_disk: row.file_status != "available",
            });
        }
    }

    // Pass 1 (blocking I/O): stat local files and compute SHA-256 on same-size collisions.
    let (probed_map, identical_edges) = tokio::task::spawn_blocking(move || {
        probe_sizes_and_sha256(probes)
    })
    .await
    .map_err(|e| format!("Duplicate scan worker failed: {e}"))?;

    // Build parsed contexts per file.
    let mut contexts: HashMap<i64, FileContext> = HashMap::with_capacity(rows.len());
    let mut ordered_ids: Vec<i64> = Vec::with_capacity(rows.len());
    for row in rows {
        let id = row.id;
        ordered_ids.push(id);
        let kind = CategoryKind::from_slug(row.schema_slug.as_deref());
        let parsed = parse_title(&row.display_name, kind, row.progress.as_deref());
        let sec_source = row.original_path.as_deref().unwrap_or(&row.path);
        let secondary = parse_filename_secondary(sec_source, kind);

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
                authors,
                credible_author_ids,
                parsed,
                secondary,
                merged_editions,
                vndb_id,
                file_size: probe.and_then(|p| p.file_size),
                size_approximate: probe.is_some_and(|p| p.size_approximate),
                is_missing_on_disk: probe.is_some_and(|p| p.is_missing_on_disk),
            },
        );
    }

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

    // Pass 2a: category-scoped structured `(core, installments)` buckets.
    let mut title_buckets: BTreeMap<(Option<i64>, String, Vec<Installment>), Vec<i64>> =
        BTreeMap::new();
    for &id in &ordered_ids {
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
                let Some(pair) = (DuplicatePair {
                    file_a: ids[i],
                    file_b: ids[j],
                })
                .canonical() else {
                    continue;
                };
                if matched_edges.contains_key(&pair) {
                    continue;
                }
                if let Some(m) = evaluate_title_pair(&contexts[&pair.file_a], &contexts[&pair.file_b]) {
                    matched_edges.insert(pair, m);
                }
            }
        }
    }

    // Pass 2b: VNDB cross-language work matching within each category.
    let mut vndb_buckets: BTreeMap<(Option<i64>, String), Vec<i64>> = BTreeMap::new();
    for &id in &ordered_ids {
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
                let Some(pair) = (DuplicatePair {
                    file_a: ids[i],
                    file_b: ids[j],
                })
                .canonical() else {
                    continue;
                };
                if matched_edges.contains_key(&pair) {
                    continue;
                }
                if let Some(m) = evaluate_vndb_pair(&contexts[&pair.file_a], &contexts[&pair.file_b]) {
                    matched_edges.insert(pair, m);
                }
            }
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

// ── Blocking Size + SHA-256 Pass ──────────────────────────────────────────────

fn probe_sizes_and_sha256(
    mut probes: Vec<FileMetaProbe>,
) -> (HashMap<i64, FileMetaProbe>, Vec<DuplicatePair>) {
    let mut size_buckets: HashMap<(Option<i64>, u64), Vec<(i64, PathBuf)>> = HashMap::new();
    for probe in &mut probes {
        let Some(abs_path) = probe.abs_local_path.as_ref() else {
            continue;
        };
        match std::fs::metadata(abs_path) {
            Ok(meta) if meta.is_file() => {
                let len = meta.len();
                probe.file_size = Some(len);
                if len > 0 {
                    size_buckets
                        .entry((probe.category_id, len))
                        .or_default()
                        .push((probe.id, abs_path.clone()));
                }
            }
            _ => {
                probe.file_size = None;
                probe.is_missing_on_disk = true;
            }
        }
    }

    let mut hash_pairs: Vec<DuplicatePair> = Vec::new();
    for ((_cid, _len), entries) in size_buckets {
        if entries.len() < 2 || entries.len() > MAX_SHA_BUCKET_SIZE {
            continue;
        }
        let mut by_digest: HashMap<[u8; 32], Vec<i64>> = HashMap::new();
        for (id, path) in entries {
            if let Ok(digest) = stream_sha256(&path) {
                by_digest.entry(digest).or_default().push(id);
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
    (by_id, hash_pairs)
}

fn stream_sha256(path: &std::path::Path) -> std::io::Result<[u8; 32]> {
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
    Ok(hasher.finalize().into())
}

// ── Pair Evaluation ───────────────────────────────────────────────────────────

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

fn have_corroborating_signal(a: &FileContext, b: &FileContext, author_rel: AuthorRelation) -> bool {
    if author_rel == AuthorRelation::Shared {
        return true;
    }
    if !a.size_approximate
        && !b.size_approximate
        && let (Some(sa), Some(sb)) = (a.file_size, b.file_size)
        && sa == sb
        && sa > 0
    {
        return true;
    }
    if a.parsed.progress.is_some()
        && b.parsed.progress.is_some()
        && compare_progress(a.parsed.progress.as_ref(), b.parsed.progress.as_ref())
            != ProgressRelation::Disjoint
    {
        return true;
    }
    false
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

fn evaluate_title_pair(a: &FileContext, b: &FileContext) -> Option<PairMatch> {
    // 1. Copy suffix `(N)` guard.
    let copy_suffix = match (a.parsed.ambiguous_copy_suffix, b.parsed.ambiguous_copy_suffix) {
        (Some(n1), Some(n2)) if n1 != n2 => return None,
        (Some(n), None) | (None, Some(n)) => Some(n),
        (Some(_), Some(_)) | (None, None) => None,
    };

    // 2. Secondary filename explicit installment conflicts.
    if has_secondary_installment_conflict(a, b) {
        return None;
    }

    // 3. Novel cumulative vs disjoint progress.
    let mut cumulative_progress: Option<(&str, &str)> = None;
    if CategoryKind::from_slug(a.row.schema_slug.as_deref()) == CategoryKind::Novel {
        match compare_progress(a.parsed.progress.as_ref(), b.parsed.progress.as_ref()) {
            ProgressRelation::Disjoint => return None,
            ProgressRelation::Cumulative => {
                if let (Some(pa), Some(pb)) = (&a.parsed.progress, &b.parsed.progress) {
                    cumulative_progress = Some((pa.raw.as_str(), pb.raw.as_str()));
                }
            }
            ProgressRelation::EqualOrCompatible => {}
        }
    }

    // 4. Author & edition evidence.
    let author_rel = compare_authors(a, b);
    let editions_differ = a.merged_editions != b.merged_editions;
    let edition_reason = diff_edition_label(&a.merged_editions, &b.merged_editions);

    // 5. Classify tier & explainable reasons.
    if author_rel == AuthorRelation::Disjoint {
        if copy_suffix.is_some() {
            return None;
        }
        let mut reasons = vec!["Same title".to_string(), "Different authors".to_string()];
        if let Some(r) = edition_reason {
            reasons.push(r);
        }
        return Some(PairMatch {
            tier: DuplicateTier::NeedsReview,
            reasons,
        });
    }

    if let Some(n) = copy_suffix {
        let corroborated = have_corroborating_signal(a, b, author_rel);
        if n == 1 && corroborated {
            let tier = if editions_differ || cumulative_progress.is_some() {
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
            if let Some(r) = edition_reason {
                reasons.push(r);
            }
            if let Some((pa, pb)) = cumulative_progress {
                reasons.push(format!("Different progress ({pa} vs {pb})"));
            }
            return Some(PairMatch { tier, reasons });
        }
        if n == 1 && !corroborated {
            let mut reasons = vec![
                "Same title".to_string(),
                "Copy-like suffix (1) — review carefully".to_string(),
            ];
            if let Some(r) = edition_reason {
                reasons.push(r);
            }
            return Some(PairMatch {
                tier: DuplicateTier::NeedsReview,
                reasons,
            });
        }
        if !corroborated {
            return None;
        }
        let mut reasons = vec![
            "Same title".to_string(),
            format!("Copy-like suffix ({n}) — review carefully"),
        ];
        if let Some(r) = edition_reason {
            reasons.push(r);
        }
        return Some(PairMatch {
            tier: DuplicateTier::NeedsReview,
            reasons,
        });
    }

    if editions_differ || cumulative_progress.is_some() {
        let mut reasons = vec!["Same title".to_string()];
        if author_rel == AuthorRelation::Shared {
            reasons.push("Same author".to_string());
        }
        if let Some(r) = edition_reason {
            reasons.push(r);
        }
        if let Some((pa, pb)) = cumulative_progress {
            reasons.push(format!("Different progress ({pa} vs {pb})"));
        }
        return Some(PairMatch {
            tier: DuplicateTier::DifferentEditions,
            reasons,
        });
    }

    let mut reasons = vec![if author_rel == AuthorRelation::Shared {
        "Same title & author".to_string()
    } else {
        "Same title".to_string()
    }];
    if !a.parsed.installments.is_empty() {
        reasons.push("Same installment".to_string());
    }
    Some(PairMatch {
        tier: DuplicateTier::LikelySameWork,
        reasons,
    })
}

fn has_secondary_installment_conflict(a: &FileContext, b: &FileContext) -> bool {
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

fn evaluate_vndb_pair(a: &FileContext, b: &FileContext) -> Option<PairMatch> {
    let exp_a = combined_explicit_installments(a);
    let exp_b = combined_explicit_installments(b);
    if exp_a != exp_b {
        return None;
    }
    let copy_suffix = match (a.parsed.ambiguous_copy_suffix, b.parsed.ambiguous_copy_suffix) {
        (Some(n1), Some(n2)) if n1 != n2 => return None,
        (Some(n), None) | (None, Some(n)) => Some(n),
        _ => None,
    };
    let author_rel = compare_authors(a, b);
    if let Some(n) = copy_suffix
        && n >= 2
        && !have_corroborating_signal(a, b, author_rel)
    {
        return None;
    }

    let vid = a.vndb_id.as_deref().unwrap_or("vndb");
    let mut reasons = vec![format!("Same VNDB ID ({vid})")];
    if a.parsed.core == b.parsed.core && !a.parsed.core.is_empty() {
        reasons.push("Same title".to_string());
    }
    if let Some(r) = diff_edition_label(&a.merged_editions, &b.merged_editions) {
        reasons.push(r);
    }

    let tier = if a.parsed.core == b.parsed.core
        && a.parsed.installments == b.parsed.installments
        && a.merged_editions == b.merged_editions
        && author_rel != AuthorRelation::Disjoint
        && copy_suffix.is_none()
    {
        DuplicateTier::LikelySameWork
    } else {
        DuplicateTier::DifferentEditions
    };
    Some(PairMatch { tier, reasons })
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
