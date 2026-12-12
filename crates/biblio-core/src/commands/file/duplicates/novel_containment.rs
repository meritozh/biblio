use std::io::Read;
use std::path::Path;
use unicode_normalization::UnicodeNormalization;

pub(crate) const TEXT_FP_VERSION: i64 = 2;
const MIN_NOVEL_BYTES: u64 = 512;
const MAX_PREFIX_READ_BYTES: u64 = 256 * 1024;
const MAX_NORM_CHARS: usize = 32_000;
const SHINGLE_LEN: usize = 12;
const SAMPLE_MASK: u64 = 0x3F;
const MIN_SHINGLES: usize = 12;
pub(crate) const CONTAINMENT_THRESHOLD: f64 = 0.70;

fn try_utf8_prefix(bytes: &[u8]) -> Option<String> {
    let trimmed = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    match std::str::from_utf8(trimmed) {
        Ok(s) => Some(s.to_owned()),
        Err(e) if e.error_len().is_none() && trimmed.len().saturating_sub(e.valid_up_to()) <= 3 => {
            std::str::from_utf8(&trimmed[..e.valid_up_to()])
                .ok()
                .map(str::to_owned)
        }
        Err(_) => None,
    }
}

fn decode_bounded_novel_bytes(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() {
        return None;
    }
    if bytes.starts_with(&[0xFF, 0xFE]) {
        let aligned = &bytes[..(bytes.len() & !1)];
        let (cow, _, _) = encoding_rs::UTF_16LE.decode(aligned);
        return Some(cow.into_owned());
    }
    if bytes.starts_with(&[0xFE, 0xFF]) {
        let aligned = &bytes[..(bytes.len() & !1)];
        let (cow, _, _) = encoding_rs::UTF_16BE.decode(aligned);
        return Some(cow.into_owned());
    }
    if let Some(s) = try_utf8_prefix(bytes) {
        return Some(s);
    }

    let probe = &bytes[..bytes.len().min(65_536)];
    let matches = charset_normalizer_rs::from_bytes(probe, None).ok()?;
    let best = matches.get_best()?;
    let label = best.encoding();
    let enc = encoding_rs::Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::GB18030);
    let (cow, _, _) = enc.decode(bytes);
    Some(cow.into_owned())
}

fn is_boilerplate_header_line(trimmed: &str) -> bool {
    if trimmed.is_empty() {
        return true;
    }
    let char_count = trimmed.chars().count();
    if char_count <= 200 {
        let lower = trimmed.to_lowercase();
        const PREFIXES: [&str; 17] = [
            "书名",
            "書名",
            "作者",
            "简介",
            "簡介",
            "内容简介",
            "內容簡介",
            "来源",
            "來源",
            "下载",
            "下載",
            "声明",
            "聲明",
            "免责声明",
            "免責聲明",
            "title:",
            "author:",
        ];
        if PREFIXES.iter().any(|p| lower.starts_with(p)) {
            return true;
        }
        if lower.contains("http://") || lower.contains("https://") || lower.contains("www.") {
            return true;
        }
        if char_count >= 3
            && trimmed
                .chars()
                .all(|c| matches!(c, '=' | '-' | '*' | '~' | '_' | '—' | '－'))
        {
            return true;
        }
    }
    false
}

fn strip_boilerplate_header(text: &str) -> &str {
    let mut byte_offset = 0usize;
    for (idx, line) in text.split_inclusive('\n').enumerate() {
        if idx >= 25 {
            break;
        }
        if is_boilerplate_header_line(line.trim()) {
            byte_offset += line.len();
        } else {
            break;
        }
    }
    &text[byte_offset..]
}

fn compute_shingles_from_text(text: &str) -> (i64, Vec<u64>) {
    let body = strip_boilerplate_header(text);
    let norm_chars: Vec<char> = body
        .nfkc()
        .flat_map(char::to_lowercase)
        .filter(|c| c.is_alphanumeric())
        .take(MAX_NORM_CHARS)
        .collect();
    let norm_len = norm_chars.len() as i64;
    if norm_chars.len() < SHINGLE_LEN {
        return (norm_len, Vec::new());
    }

    let mut shingles: Vec<u64> = Vec::new();
    let mut utf8_buf = [0u8; 4];
    for window in norm_chars.windows(SHINGLE_LEN) {
        let mut h: u64 = 0xcbf29ce484222325;
        for &ch in window {
            let bytes = ch.encode_utf8(&mut utf8_buf).as_bytes();
            for &b in bytes {
                h ^= u64::from(b);
                h = h.wrapping_mul(0x100000001b3);
            }
        }
        if (h & SAMPLE_MASK) == 0 {
            shingles.push(h);
        }
    }
    shingles.sort_unstable();
    shingles.dedup();
    (norm_len, shingles)
}

pub(crate) fn compute_novel_shingles_from_path(path: &Path) -> Option<(i64, Vec<u64>)> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() < MIN_NOVEL_BYTES {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::with_capacity((meta.len().min(MAX_PREFIX_READ_BYTES)) as usize);
    file.take(MAX_PREFIX_READ_BYTES).read_to_end(&mut buf).ok()?;
    let decoded = decode_bounded_novel_bytes(&buf)?;
    let (norm_len, shingles) = compute_shingles_from_text(&decoded);
    if norm_len == 0 {
        return None;
    }
    Some((norm_len, shingles))
}

pub(crate) fn encode_shingles(shingles: &[u64]) -> Vec<u8> {
    let mut out = Vec::with_capacity(shingles.len() * 8);
    for &s in shingles {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

pub(crate) fn decode_shingles(bytes: &[u8]) -> Vec<u64> {
    if bytes.len() % 8 != 0 {
        return Vec::new();
    }
    bytes
        .chunks_exact(8)
        .map(|chunk| {
            let mut arr = [0u8; 8];
            arr.copy_from_slice(chunk);
            u64::from_le_bytes(arr)
        })
        .collect()
}

pub(crate) fn containment_ratio(a: &[u64], b: &[u64]) -> Option<f64> {
    let min_len = a.len().min(b.len());
    if min_len < MIN_SHINGLES {
        return None;
    }
    let mut i = 0usize;
    let mut j = 0usize;
    let mut inter = 0usize;
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                inter += 1;
                i += 1;
                j += 1;
            }
        }
    }
    Some(inter as f64 / min_len as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_chapters(start: usize, count: usize, salt: &str) -> String {
        let mut out = String::new();
        for ch in start..(start + count) {
            out.push_str(&format!(
                "第{ch}章 {salt}风云际会少年踏入古刹只见苍穹之上星河倒悬剑气纵横千里不绝\n"
            ));
        }
        out
    }

    #[test]
    fn detects_short_contained_in_long_across_boilerplate_and_gb18030_and_over_300kb() {
        let dir = tempfile::tempdir().unwrap();

        let short_text = format!(
            "书名：星辰传说\n作者：测试作者\n==================\n\n{}",
            synthetic_chapters(1, 140, "天元")
        );
        let long_text = format!(
            "{}{}",
            synthetic_chapters(1, 140, "天元"),
            // Pad well past 300 KB total so bounded 256 KB reading is exercised.
            synthetic_chapters(141, 4_500, "天元")
        );
        assert!(long_text.len() > 300 * 1024);

        let unrelated_text: String = (1..=200)
            .map(|ch| {
                format!("第{ch}回 银河深处星舰巡航量子护盾闪烁寒光指挥官凝视未知星云轨迹\n")
            })
            .collect();

        let p_short = dir.path().join("short.txt");
        let p_long = dir.path().join("long.txt");
        let p_gb = dir.path().join("gb18030.txt");
        let p_unrelated = dir.path().join("unrelated.txt");

        std::fs::write(&p_short, short_text.as_bytes()).unwrap();
        std::fs::write(&p_long, long_text.as_bytes()).unwrap();
        let (gb_bytes, _, _) = encoding_rs::GB18030.encode(&short_text);
        std::fs::write(&p_gb, &gb_bytes).unwrap();
        std::fs::write(&p_unrelated, unrelated_text.as_bytes()).unwrap();

        let (len_s, sh_s) = compute_novel_shingles_from_path(&p_short).unwrap();
        let (len_l, sh_l) = compute_novel_shingles_from_path(&p_long).unwrap();
        let (len_g, sh_g) = compute_novel_shingles_from_path(&p_gb).unwrap();
        let (_len_u, sh_u) = compute_novel_shingles_from_path(&p_unrelated).unwrap();

        assert!(len_l > len_s);
        assert_eq!(len_g, len_s);
        assert!(sh_s.len() >= MIN_SHINGLES);

        let roundtrip = decode_shingles(&encode_shingles(&sh_s));
        assert_eq!(roundtrip, sh_s);

        let ratio_sl = containment_ratio(&sh_s, &sh_l).unwrap();
        assert!(
            ratio_sl >= 0.85,
            "expected short contained in long >= 0.85, got {ratio_sl}"
        );
        let ratio_sg = containment_ratio(&sh_s, &sh_g).unwrap();
        assert_eq!(ratio_sg, 1.0);

        let ratio_su = containment_ratio(&sh_s, &sh_u).unwrap();
        assert!(
            ratio_su < 0.10,
            "expected unrelated < 0.10, got {ratio_su}"
        );
    }
}
