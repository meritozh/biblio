use super::DuplicatePair;
use image::imageops::FilterType;
use image::{DynamicImage, ImageReader};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::io::Cursor;

pub(crate) const COVER_FP_VERSION: i64 = 1;
pub(crate) const COVER_BACKFILL_BATCH: i64 = 400;
const BOILERPLATE_MIN_FILES: usize = 4;
const BOILERPLATE_MIN_CORES: usize = 3;
const DIRECT_PAIRWISE_LIMIT: usize = 2000;
const MIH_BUCKET_CAP: usize = 64;

#[derive(Clone, Debug)]
pub(crate) struct CoverFingerprint {
    pub cover_sha256: String,
    pub dhash_h: u64,
    pub dhash_v: u64,
    pub spread_left_h: Option<u64>,
    pub spread_left_v: Option<u64>,
    pub spread_right_h: Option<u64>,
    pub spread_right_v: Option<u64>,
    pub aspect_milli: i64,
    pub color_sig: [u8; 27],
    pub is_low_contrast: bool,
    pub is_grayscale: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CoverRelation {
    MatchStrong,
    MatchModerate,
    Different,
    UnavailableOrInconclusive,
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

fn compute_dhash_hv(img: &DynamicImage) -> (u64, u64, f64) {
    let luma_h = img.resize_exact(9, 8, FilterType::Triangle).to_luma8();
    let mut dhash_h: u64 = 0;
    let mut sum = 0.0f64;
    let mut sum_sq = 0.0f64;
    for y in 0..8u32 {
        for x in 0..9u32 {
            let p = f64::from(luma_h.get_pixel(x, y)[0]);
            sum += p;
            sum_sq += p * p;
            if x < 8 {
                let right = f64::from(luma_h.get_pixel(x + 1, y)[0]);
                if p > right {
                    let bit = y * 8 + x;
                    dhash_h |= 1u64 << bit;
                }
            }
        }
    }
    let count = 72.0f64;
    let mean = sum / count;
    let variance = (sum_sq / count - mean * mean).max(0.0);
    let stddev = variance.sqrt();

    let luma_v = img.resize_exact(8, 9, FilterType::Triangle).to_luma8();
    let mut dhash_v: u64 = 0;
    for y in 0..8u32 {
        for x in 0..8u32 {
            if luma_v.get_pixel(x, y)[0] > luma_v.get_pixel(x, y + 1)[0] {
                let bit = y * 8 + x;
                dhash_v |= 1u64 << bit;
            }
        }
    }

    (dhash_h, dhash_v, stddev)
}

pub(crate) fn compute_cover_fingerprint(bytes: &[u8]) -> Option<CoverFingerprint> {
    let cover_sha256 = hex_encode(&Sha256::digest(bytes));
    let reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let img = reader.decode().ok()?;
    let (w, h) = (img.width(), img.height());
    if w < 16 || h < 16 {
        return None;
    }

    let aspect_milli = ((u64::from(w) * 1000) / u64::from(h)) as i64;
    let (dhash_h, dhash_v, luma_stddev) = compute_dhash_hv(&img);

    let (spread_left_h, spread_left_v, spread_right_h, spread_right_v) =
        if u64::from(w) * 100 >= u64::from(h) * 115 {
            let half_w = w / 2;
            let left = img.crop_imm(0, 0, half_w, h);
            let right = img.crop_imm(w - half_w, 0, half_w, h);
            let (lh, lv, _) = compute_dhash_hv(&left);
            let (rh, rv, _) = compute_dhash_hv(&right);
            (Some(lh), Some(lv), Some(rh), Some(rv))
        } else {
            (None, None, None, None)
        };

    let small_rgb = img.resize_exact(3, 3, FilterType::Triangle).to_rgb8();
    let raw_rgb = small_rgb.into_raw();
    if raw_rgb.len() != 27 {
        return None;
    }
    let mut color_sig = [0u8; 27];
    color_sig.copy_from_slice(&raw_rgb);

    let mut chroma_sum = 0.0f64;
    for chunk in color_sig.chunks_exact(3) {
        let max_c = chunk[0].max(chunk[1]).max(chunk[2]);
        let min_c = chunk[0].min(chunk[1]).min(chunk[2]);
        chroma_sum += f64::from(max_c - min_c);
    }
    let is_grayscale = (chroma_sum / 9.0) < 12.0;

    let ones_h = dhash_h.count_ones();
    let ones_v = dhash_v.count_ones();
    let is_low_contrast = luma_stddev < 12.0
        || !(6..=58).contains(&ones_h)
        || !(6..=58).contains(&ones_v);

    Some(CoverFingerprint {
        cover_sha256,
        dhash_h,
        dhash_v,
        spread_left_h,
        spread_left_v,
        spread_right_h,
        spread_right_v,
        aspect_milli,
        color_sig,
        is_low_contrast,
        is_grayscale,
    })
}

#[derive(sqlx::FromRow)]
struct CachedCoverRow {
    file_id: i64,
    cover_sha256: String,
    dhash_h: i64,
    dhash_v: i64,
    spread_left_h: Option<i64>,
    spread_left_v: Option<i64>,
    spread_right_h: Option<i64>,
    spread_right_v: Option<i64>,
    aspect_milli: i64,
    color_sig: Vec<u8>,
    is_low_contrast: i64,
    is_grayscale: i64,
}

impl CachedCoverRow {
    fn into_fingerprint(self) -> Option<(i64, CoverFingerprint)> {
        if self.aspect_milli <= 0 || self.color_sig.len() != 27 {
            return None;
        }
        let mut color_sig = [0u8; 27];
        color_sig.copy_from_slice(&self.color_sig);
        Some((
            self.file_id,
            CoverFingerprint {
                cover_sha256: self.cover_sha256,
                dhash_h: self.dhash_h as u64,
                dhash_v: self.dhash_v as u64,
                spread_left_h: self.spread_left_h.map(|v| v as u64),
                spread_left_v: self.spread_left_v.map(|v| v as u64),
                spread_right_h: self.spread_right_h.map(|v| v as u64),
                spread_right_v: self.spread_right_v.map(|v| v as u64),
                aspect_milli: self.aspect_milli,
                color_sig,
                is_low_contrast: self.is_low_contrast != 0,
                is_grayscale: self.is_grayscale != 0,
            },
        ))
    }
}

struct ComputedBatchEntry {
    file_id: i64,
    cover_sha256: String,
    fp: Option<CoverFingerprint>,
}

pub(crate) async fn load_and_backfill_cover_fingerprints(
    pool: &sqlx::SqlitePool,
    file_ids: &[i64],
) -> Result<(HashMap<i64, CoverFingerprint>, i64), String> {
    let mut fps: HashMap<i64, CoverFingerprint> = HashMap::new();
    if file_ids.is_empty() {
        return Ok((fps, 0));
    }

    let mut missing: Vec<i64> = Vec::new();
    for chunk in file_ids.chunks(500) {
        let placeholders = std::iter::repeat("?")
            .take(chunk.len())
            .collect::<Vec<_>>()
            .join(",");

        let select_cached = format!(
            "SELECT file_id, cover_sha256, dhash_h, dhash_v,
                    spread_left_h, spread_left_v, spread_right_h, spread_right_v,
                    aspect_milli, color_sig, is_low_contrast, is_grayscale
             FROM cover_fingerprints
             WHERE version = ? AND file_id IN ({placeholders})"
        );
        let mut q = sqlx::query_as::<_, CachedCoverRow>(sqlx::AssertSqlSafe(select_cached))
            .bind(COVER_FP_VERSION);
        for id in chunk {
            q = q.bind(id);
        }
        let cached_rows = q
            .fetch_all(pool)
            .await
            .map_err(|e| format!("Failed to load cached cover fingerprints: {e}"))?;
        for row in cached_rows {
            if let Some((fid, fp)) = row.into_fingerprint() {
                fps.insert(fid, fp);
            }
        }

        let select_missing = format!(
            "SELECT c.file_id
             FROM covers c
             LEFT JOIN cover_fingerprints fp
               ON fp.file_id = c.file_id AND fp.version = ?
             WHERE c.file_id IN ({placeholders}) AND fp.file_id IS NULL
             ORDER BY c.file_id"
        );
        let mut qm =
            sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(select_missing)).bind(COVER_FP_VERSION);
        for id in chunk {
            qm = qm.bind(id);
        }
        let mut chunk_missing = qm
            .fetch_all(pool)
            .await
            .map_err(|e| format!("Failed to find unindexed covers: {e}"))?;
        missing.append(&mut chunk_missing);
    }

    missing.sort_unstable();
    missing.dedup();
    let batch_len = missing.len().min(COVER_BACKFILL_BATCH as usize);
    let pending_remaining = (missing.len() - batch_len) as i64;
    let batch = &missing[..batch_len];

    if batch.is_empty() {
        return Ok((fps, 0));
    }

    // Load and decode in bounded chunks to keep peak BLOB memory low.
    let mut to_upsert: Vec<ComputedBatchEntry> = Vec::with_capacity(batch.len());
    for chunk in batch.chunks(100) {
        let placeholders = std::iter::repeat("?")
            .take(chunk.len())
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!("SELECT file_id, data FROM covers WHERE file_id IN ({placeholders})");
        let mut q = sqlx::query_as::<_, (i64, Vec<u8>)>(sqlx::AssertSqlSafe(sql));
        for id in chunk {
            q = q.bind(id);
        }
        let blobs = q
            .fetch_all(pool)
            .await
            .map_err(|e| format!("Failed to read cover blobs for fingerprinting: {e}"))?;

        let computed = tokio::task::spawn_blocking(move || {
            blobs
                .into_iter()
                .map(|(file_id, bytes)| {
                    let fp = compute_cover_fingerprint(&bytes);
                    let cover_sha256 = fp
                        .as_ref()
                        .map(|f| f.cover_sha256.clone())
                        .unwrap_or_else(|| hex_encode(&Sha256::digest(&bytes)));
                    ComputedBatchEntry {
                        file_id,
                        cover_sha256,
                        fp,
                    }
                })
                .collect::<Vec<_>>()
        })
        .await
        .map_err(|e| format!("Cover fingerprint worker failed: {e}"))?;

        to_upsert.extend(computed);
    }

    let mut tx = pool
        .begin()
        .await
        .map_err(|e| format!("Failed to begin cover fingerprint transaction: {e}"))?;

    for entry in to_upsert {
        if let Some(fp) = entry.fp {
            sqlx::query(
                "INSERT OR REPLACE INTO cover_fingerprints (
                     file_id, version, cover_sha256, dhash_h, dhash_v,
                     spread_left_h, spread_left_v, spread_right_h, spread_right_v,
                     aspect_milli, color_sig, is_low_contrast, is_grayscale
                 ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(entry.file_id)
            .bind(COVER_FP_VERSION)
            .bind(&fp.cover_sha256)
            .bind(fp.dhash_h as i64)
            .bind(fp.dhash_v as i64)
            .bind(fp.spread_left_h.map(|v| v as i64))
            .bind(fp.spread_left_v.map(|v| v as i64))
            .bind(fp.spread_right_h.map(|v| v as i64))
            .bind(fp.spread_right_v.map(|v| v as i64))
            .bind(fp.aspect_milli)
            .bind(fp.color_sig.as_slice())
            .bind(i64::from(fp.is_low_contrast))
            .bind(i64::from(fp.is_grayscale))
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("Failed to cache cover fingerprint: {e}"))?;
            fps.insert(entry.file_id, fp);
        } else {
            // Persist a sentinel row so corrupt/tiny covers aren't re-decoded on every scan.
            sqlx::query(
                "INSERT OR REPLACE INTO cover_fingerprints (
                     file_id, version, cover_sha256, dhash_h, dhash_v,
                     spread_left_h, spread_left_v, spread_right_h, spread_right_v,
                     aspect_milli, color_sig, is_low_contrast, is_grayscale
                 ) VALUES (?, ?, ?, 0, 0, NULL, NULL, NULL, NULL, 0, ?, 1, 0)",
            )
            .bind(entry.file_id)
            .bind(COVER_FP_VERSION)
            .bind(&entry.cover_sha256)
            .bind([0u8; 27].as_slice())
            .execute(&mut *tx)
            .await
            .map_err(|e| format!("Failed to cache sentinel cover fingerprint: {e}"))?;
        }
    }

    tx.commit()
        .await
        .map_err(|e| format!("Failed to commit cover fingerprints: {e}"))?;

    Ok((fps, pending_remaining))
}

pub(crate) fn compute_boilerplate_covers<'a>(
    file_ids: &[i64],
    core_of: impl Fn(i64) -> &'a str,
    fps: &HashMap<i64, CoverFingerprint>,
) -> HashSet<String> {
    let mut by_sha: HashMap<&str, (usize, HashSet<&str>)> = HashMap::new();
    for &id in file_ids {
        let Some(fp) = fps.get(&id) else {
            continue;
        };
        if fp.aspect_milli <= 0 {
            continue;
        }
        let entry = by_sha
            .entry(fp.cover_sha256.as_str())
            .or_insert_with(|| (0, HashSet::new()));
        entry.0 += 1;
        let core = core_of(id);
        if !core.is_empty() {
            entry.1.insert(core);
        }
    }
    by_sha
        .into_iter()
        .filter(|(_, (count, cores))| {
            *count >= BOILERPLATE_MIN_FILES && cores.len() >= BOILERPLATE_MIN_CORES
        })
        .map(|(sha, _)| sha.to_owned())
        .collect()
}

fn is_usable<'a>(
    fp: Option<&'a CoverFingerprint>,
    boilerplate: &HashSet<String>,
) -> Option<&'a CoverFingerprint> {
    let fp = fp?;
    if fp.aspect_milli <= 0 || fp.is_low_contrast || boilerplate.contains(&fp.cover_sha256) {
        return None;
    }
    Some(fp)
}

fn check_spread_half(
    landscape: &CoverFingerprint,
    portrait: &CoverFingerprint,
) -> Option<(u32, u32, u32)> {
    let (lh, lv, rh, rv) = (
        landscape.spread_left_h?,
        landscape.spread_left_v?,
        landscape.spread_right_h?,
        landscape.spread_right_v?,
    );
    let dlh = (lh ^ portrait.dhash_h).count_ones();
    let dlv = (lv ^ portrait.dhash_v).count_ones();
    let drh = (rh ^ portrait.dhash_h).count_ones();
    let drv = (rv ^ portrait.dhash_v).count_ones();
    let left_sum = dlh + dlv;
    let right_sum = drh + drv;
    if left_sum <= right_sum {
        Some((dlh, dlv, left_sum))
    } else {
        Some((drh, drv, right_sum))
    }
}

pub(crate) fn compare_covers(
    a: Option<&CoverFingerprint>,
    b: Option<&CoverFingerprint>,
    boilerplate: &HashSet<String>,
) -> CoverRelation {
    let (Some(a), Some(b)) = (is_usable(a, boilerplate), is_usable(b, boilerplate)) else {
        return CoverRelation::UnavailableOrInconclusive;
    };

    let dist_h = (a.dhash_h ^ b.dhash_h).count_ones();
    let dist_v = (a.dhash_v ^ b.dhash_v).count_ones();
    let dist_sum = dist_h + dist_v;

    let max_aspect = a.aspect_milli.max(b.aspect_milli) as f64;
    let min_aspect = a.aspect_milli.min(b.aspect_milli) as f64;
    let aspect_ratio = max_aspect / min_aspect;

    let color_sum: u32 = a
        .color_sig
        .iter()
        .zip(b.color_sig.iter())
        .map(|(&x, &y)| u32::from(x.abs_diff(y)))
        .sum();
    let color_dist = f64::from(color_sum) / (27.0 * 255.0);
    let either_gray = a.is_grayscale || b.is_grayscale;

    // 1. Full-cover match checks.
    if aspect_ratio <= 1.18
        && dist_h <= 10
        && dist_v <= 10
        && dist_sum <= 16
        && (color_dist <= 0.22 || (either_gray && dist_sum <= 14))
    {
        return CoverRelation::MatchStrong;
    }

    if aspect_ratio <= 1.25
        && dist_h <= 15
        && dist_v <= 15
        && dist_sum <= 26
        && (color_dist <= 0.30 || (either_gray && dist_sum <= 22))
    {
        return CoverRelation::MatchModerate;
    }

    // 2. Portrait vs double-page spread half match.
    let mut best_spread: Option<(u32, u32, u32)> = None;
    if (1.65..=2.35).contains(&aspect_ratio) {
        best_spread = if a.aspect_milli > b.aspect_milli {
            check_spread_half(a, b)
        } else {
            check_spread_half(b, a)
        };
        if let Some((dh, dv, sum)) = best_spread {
            if dh <= 9 && dv <= 9 && sum <= 15 {
                return CoverRelation::MatchStrong;
            }
            if dh <= 13 && dv <= 13 && sum <= 24 {
                return CoverRelation::MatchModerate;
            }
        }
    }

    // 3. Rejection threshold.
    let best_combined_dist = best_spread.map_or(dist_sum, |(_, _, s)| dist_sum.min(s));
    if best_combined_dist >= 38
        || (best_combined_dist >= 30 && !either_gray && color_dist >= 0.36)
    {
        return CoverRelation::Different;
    }

    CoverRelation::UnavailableOrInconclusive
}

pub(crate) fn find_cover_candidates(
    category_file_ids: &[i64],
    fps: &HashMap<i64, CoverFingerprint>,
    boilerplate: &HashSet<String>,
) -> Vec<DuplicatePair> {
    let mut valid: Vec<i64> = category_file_ids
        .iter()
        .copied()
        .filter(|id| is_usable(fps.get(id), boilerplate).is_some())
        .collect();
    valid.sort_unstable();
    valid.dedup();

    if valid.len() < 2 {
        return Vec::new();
    }

    if valid.len() <= DIRECT_PAIRWISE_LIMIT {
        let mut pairs = Vec::new();
        for i in 0..valid.len() {
            let a_id = valid[i];
            let fp_a = fps.get(&a_id);
            for &b_id in &valid[(i + 1)..] {
                let fp_b = fps.get(&b_id);
                if compare_covers(fp_a, fp_b, boilerplate) == CoverRelation::MatchStrong
                    && let Some(pair) = (DuplicatePair {
                        file_a: a_id,
                        file_b: b_id,
                    })
                    .canonical()
                {
                    pairs.push(pair);
                }
            }
        }
        return pairs;
    }

    // 4-band 16-bit Multi-Index Hashing on dhash_h and dhash_v.
    let mut band_buckets: [HashMap<u16, Vec<i64>>; 8] = std::array::from_fn(|_| HashMap::new());
    for &id in &valid {
        let fp = &fps[&id];
        for b in 0..4usize {
            let key_h = ((fp.dhash_h >> (b * 16)) & 0xFFFF) as u16;
            band_buckets[b].entry(key_h).or_default().push(id);
            let key_v = ((fp.dhash_v >> (b * 16)) & 0xFFFF) as u16;
            band_buckets[4 + b].entry(key_v).or_default().push(id);
        }
    }

    let mut seen_pairs: HashSet<DuplicatePair> = HashSet::new();
    for bucket_map in band_buckets {
        for ids in bucket_map.into_values() {
            if ids.len() < 2 || ids.len() > MIH_BUCKET_CAP {
                continue;
            }
            for i in 0..ids.len() {
                for j in (i + 1)..ids.len() {
                    if let Some(pair) = (DuplicatePair {
                        file_a: ids[i],
                        file_b: ids[j],
                    })
                    .canonical()
                    {
                        seen_pairs.insert(pair);
                    }
                }
            }
        }
    }

    let mut out: Vec<DuplicatePair> = seen_pairs
        .into_iter()
        .filter(|pair| {
            compare_covers(fps.get(&pair.file_a), fps.get(&pair.file_b), boilerplate)
                == CoverRelation::MatchStrong
        })
        .collect();
    out.sort_unstable();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, Rgb, RgbImage};

    fn encode_jpeg(img: &RgbImage, quality: u8) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
        img.write_with_encoder(enc).unwrap();
        out.into_inner()
    }

    fn encode_png(img: &RgbImage) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        DynamicImage::ImageRgb8(img.clone())
            .write_to(&mut out, ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    fn rich_artwork_image(seed: u8, w: u32, h: u32, banner: bool) -> RgbImage {
        let mut img = RgbImage::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let fx = x as f32 / w as f32;
                let fy = y as f32 / h as f32;
                let (mut r, mut g, mut b) = match seed % 4 {
                    0 => (
                        (230.0 * (1.0 - fx) + 20.0) as u8,
                        (210.0 * fy + 30.0) as u8,
                        (180.0 * ((fx * 3.14).sin().abs())) as u8,
                    ),
                    1 => (
                        (40.0 + 190.0 * fx * fy) as u8,
                        (235.0 * (1.0 - fy)) as u8,
                        (220.0 * (1.0 - fx)) as u8,
                    ),
                    2 => (
                        (220.0 * (fx * 6.0).cos().abs()) as u8,
                        (40.0 + 180.0 * (1.0 - fx)) as u8,
                        (240.0 * fy) as u8,
                    ),
                    _ => (
                        (30.0 + 200.0 * (fy * 5.0).sin().abs()) as u8,
                        (220.0 * fx) as u8,
                        (230.0 * (1.0 - fy)) as u8,
                    ),
                };
                // Distinct geometric shapes per seed for strong directional gradients.
                let cx = ((seed as f32 * 0.23) % 0.6) + 0.2;
                let cy = ((seed as f32 * 0.37) % 0.6) + 0.2;
                let dist = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                if dist < 0.22 {
                    r = 250u8.saturating_sub(r / 3);
                    g = 240u8.saturating_sub(g / 2);
                    b = 30;
                }
                if ((x + (seed as u32) * 13) / 24 + (y + (seed as u32) * 7) / 24) % 2 == 0 {
                    r = r.saturating_add(18);
                } else {
                    b = b.saturating_add(20);
                }
                if banner && y > (h * 4 / 5) && y < (h * 9 / 10) && x > (w / 5) && x < (w * 4 / 5) {
                    r = 250;
                    g = 250;
                    b = 250;
                }
                img.put_pixel(x, y, Rgb([r, g, b]));
            }
        }
        img
    }

    #[test]
    fn matches_identical_reencoded_and_spread_covers_while_rejecting_distinct_and_blank() {
        let base_img = rich_artwork_image(0, 120, 160, false);
        let base_bytes = encode_jpeg(&base_img, 85);
        let reencoded_png = encode_png(&rich_artwork_image(0, 120, 160, true));
        let distinct_bytes = encode_jpeg(&rich_artwork_image(2, 120, 160, false), 85);

        let fp_base = compute_cover_fingerprint(&base_bytes).unwrap();
        let fp_reenc = compute_cover_fingerprint(&reencoded_png).unwrap();
        let fp_diff = compute_cover_fingerprint(&distinct_bytes).unwrap();
        assert!(!fp_base.is_low_contrast);
        assert!(!fp_diff.is_low_contrast);

        let empty_bp = HashSet::new();
        assert_eq!(
            compare_covers(Some(&fp_base), Some(&fp_base), &empty_bp),
            CoverRelation::MatchStrong
        );
        let banner_rel = compare_covers(Some(&fp_base), Some(&fp_reenc), &empty_bp);
        assert!(
            matches!(banner_rel, CoverRelation::MatchStrong | CoverRelation::MatchModerate),
            "expected strong/moderate match for banner variant, got {banner_rel:?}"
        );
        assert_eq!(
            compare_covers(Some(&fp_base), Some(&fp_diff), &empty_bp),
            CoverRelation::Different
        );

        // Spread image: right half contains `base_img` landscape double-page.
        let left_img = rich_artwork_image(1, 120, 160, false);
        let mut spread = RgbImage::new(240, 160);
        for y in 0..160 {
            for x in 0..120 {
                spread.put_pixel(x, y, *left_img.get_pixel(x, y));
                spread.put_pixel(120 + x, y, *base_img.get_pixel(x, y));
            }
        }
        let fp_spread = compute_cover_fingerprint(&encode_jpeg(&spread, 85)).unwrap();
        assert_eq!(
            compare_covers(Some(&fp_base), Some(&fp_spread), &empty_bp),
            CoverRelation::MatchStrong
        );

        // Solid low-contrast cover -> inconclusive.
        let blank = RgbImage::from_pixel(120, 160, Rgb([200, 200, 200]));
        let fp_blank = compute_cover_fingerprint(&encode_jpeg(&blank, 85)).unwrap();
        assert!(fp_blank.is_low_contrast);
        assert_eq!(
            compare_covers(Some(&fp_base), Some(&fp_blank), &empty_bp),
            CoverRelation::UnavailableOrInconclusive
        );

        // Boilerplate cover repeated across >= 4 files & >= 3 distinct cores -> excluded.
        let mut fps = HashMap::new();
        for id in 1..=4 {
            fps.insert(id, fp_base.clone());
        }
        let cores = HashMap::from([(1, "a"), (2, "b"), (3, "c"), (4, "d")]);
        let bp = compute_boilerplate_covers(&[1, 2, 3, 4], |id| cores[&id], &fps);
        assert!(bp.contains(&fp_base.cover_sha256));
        assert_eq!(
            compare_covers(Some(&fp_base), Some(&fp_base), &bp),
            CoverRelation::UnavailableOrInconclusive
        );
    }
}
