//! Format detection, Shift-JIS/GB18030 filename decoding, natural path sorting
//! (including Japanese full-width digits), chapter section grouping, and header-only
//! image dimension probing.

use super::MangaError;
use crate::pipeline::archive::is_ignorable_metadata;
use image::ImageReader;
use std::{
    cmp::Ordering,
    fs::File,
    io::{BufReader, Cursor, Read},
    path::Path,
};

/// Logical chapter / folder section inside a multi-folder manga archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MangaSection {
    pub title: String,
    pub start_page: usize,
    pub page_count: usize,
}

/// Supported storage backends for a manga book.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Rar,
    Tar,
    ExternalTar7z,
    ImageDir,
}

/// Detects the archive format from directory check, leading magic bytes, and
/// extension fallback so renamed `.cbz`/`.cbr`/`.zip`/`.rar` files work seamlessly.
pub fn detect_format(path: &Path) -> Result<ArchiveFormat, MangaError> {
    if path.is_dir() {
        return Ok(ArchiveFormat::ImageDir);
    }
    if !path.exists() {
        return Err(MangaError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!("File not found: {}", path.display()),
        )));
    }

    if let Ok(mut file) = File::open(path) {
        let mut buf = [0u8; 264];
        let n = file.read(&mut buf).unwrap_or(0);
        let head = &buf[..n];
        if head.starts_with(b"PK\x03\x04")
            || head.starts_with(b"PK\x05\x06")
            || head.starts_with(b"PK\x07\x08")
        {
            return Ok(ArchiveFormat::Zip);
        }
        if head.starts_with(b"Rar!\x1a\x07") {
            return Ok(ArchiveFormat::Rar);
        }
        if head.starts_with(b"7z\xBC\xAF\x27\x1C") {
            return Ok(ArchiveFormat::ExternalTar7z);
        }
        if head.len() >= 262 && &head[257..262] == b"ustar" {
            return Ok(ArchiveFormat::Tar);
        }
    }

    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    match ext.as_str() {
        "zip" | "cbz" => Ok(ArchiveFormat::Zip),
        "rar" | "cbr" => Ok(ArchiveFormat::Rar),
        "7z" | "cb7" | "tar" | "cbt" => Ok(ArchiveFormat::ExternalTar7z),
        other => Err(MangaError::UnsupportedFormat(other.to_owned())),
    }
}

/// Rejects NUL bytes, absolute/UNC paths, Windows drive prefixes, and `..`
/// traversal components before normalizing separators and relative prefixes.
pub fn validate_safe_archive_path(raw: &str) -> Result<String, MangaError> {
    if raw.contains('\0') {
        return Err(MangaError::Archive(
            "Archive entry path contains NUL byte".to_owned(),
        ));
    }
    let slash = raw.replace('\\', "/");
    if slash.starts_with('/') {
        return Err(MangaError::Archive(format!(
            "Archive entry uses an absolute path: {raw}"
        )));
    }
    let bytes = slash.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return Err(MangaError::Archive(format!(
            "Archive entry uses a drive-prefixed path: {raw}"
        )));
    }
    if slash.split('/').any(|seg| seg == "..") {
        return Err(MangaError::Archive(format!(
            "Archive entry attempts path traversal: {raw}"
        )));
    }
    Ok(normalize_archive_path(&slash))
}

/// Normalizes archive-internal path separators (`\` → `/`) and trims leading `./`
/// and `/`.
pub fn normalize_archive_path(raw: &str) -> String {
    let mut normalized = raw.replace('\\', "/");
    while let Some(rest) = normalized.strip_prefix("./") {
        normalized = rest.to_owned();
    }
    while let Some(rest) = normalized.strip_prefix('/') {
        normalized = rest.to_owned();
    }
    while normalized.contains("//") {
        normalized = normalized.replace("//", "/");
    }
    normalized
}

/// Decodes raw ZIP entry names produced on Windows/macOS Japanese/CJK systems:
/// UTF-8 → strict Shift-JIS (no replacement errors) → GB18030 → UTF-8 lossy.
pub fn decode_zip_entry_name(raw: &[u8]) -> String {
    let decoded = if let Ok(utf8) = std::str::from_utf8(raw) {
        utf8.to_owned()
    } else {
        let (sjis, _, sjis_err) = encoding_rs::SHIFT_JIS.decode(raw);
        if !sjis_err {
            sjis.into_owned()
        } else {
            let (gb, _, gb_err) = encoding_rs::GB18030.decode(raw);
            if !gb_err {
                gb.into_owned()
            } else {
                String::from_utf8_lossy(raw).into_owned()
            }
        }
    };
    normalize_archive_path(&decoded)
}

/// Returns `true` when `path` points to a real manga image page (skipping
/// `__MACOSX/`, AppleDouble `._*`, hidden dotfiles, OS junk, and `..` traversal).
pub fn is_manga_image_path(path: &str) -> bool {
    let normalized = normalize_archive_path(path);
    if normalized.is_empty() || normalized.ends_with('/') {
        return false;
    }
    let segments: Vec<&str> = normalized.split('/').collect();
    for seg in &segments {
        if seg.is_empty() || *seg == "." || *seg == ".." || *seg == "__MACOSX" {
            return false;
        }
        if is_ignorable_metadata(seg) {
            return false;
        }
    }
    let Some(basename) = segments.last() else {
        return false;
    };
    let lower = basename.to_ascii_lowercase();
    lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".png")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
        || lower.ends_with(".avif")
        || lower.ends_with(".bmp")
}

/// Guesses the image MIME type from a filename or path.
pub fn guess_mime(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".avif") {
        "image/avif"
    } else if lower.ends_with(".bmp") {
        "image/bmp"
    } else {
        "image/jpeg"
    }
}

fn digit_value(ch: char) -> Option<u8> {
    match ch {
        '0'..='9' => Some(ch as u8 - b'0'),
        '\u{FF10}'..='\u{FF19}' => Some((ch as u32 - 0xFF10) as u8),
        _ => None,
    }
}

fn natural_cmp_segment(a: &str, b: &str) -> Ordering {
    let mut ia = a.chars().peekable();
    let mut ib = b.chars().peekable();

    while let (Some(&ca), Some(&cb)) = (ia.peek(), ib.peek()) {
        match (digit_value(ca), digit_value(cb)) {
            (Some(_), Some(_)) => {
                let mut da = Vec::new();
                while let Some(&c) = ia.peek() {
                    if let Some(d) = digit_value(c) {
                        da.push(d);
                        ia.next();
                    } else {
                        break;
                    }
                }
                let mut db = Vec::new();
                while let Some(&c) = ib.peek() {
                    if let Some(d) = digit_value(c) {
                        db.push(d);
                        ib.next();
                    } else {
                        break;
                    }
                }
                let ta = &da[da.iter().position(|&d| d != 0).unwrap_or(da.len())..];
                let tb = &db[db.iter().position(|&d| d != 0).unwrap_or(db.len())..];
                let ord = ta
                    .len()
                    .cmp(&tb.len())
                    .then_with(|| ta.cmp(tb))
                    .then_with(|| da.len().cmp(&db.len()));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(_), None) | (None, Some(_)) | (None, None) => {
                let la = ca.to_ascii_lowercase();
                let lb = cb.to_ascii_lowercase();
                let ord = la.cmp(&lb).then_with(|| ca.cmp(&cb));
                if ord != Ordering::Equal {
                    return ord;
                }
                ia.next();
                ib.next();
            }
        }
    }

    ia.peek()
        .is_some()
        .cmp(&ib.peek().is_some())
        .then_with(|| a.cmp(b))
}

/// Compares two normalized archive paths segment-by-segment using natural numeric
/// ordering (with Japanese full-width digits `０`–`９` normalized to `0`–`9`).
pub fn natural_cmp_path(a: &str, b: &str) -> Ordering {
    let mut sa = a.split('/');
    let mut sb = b.split('/');
    loop {
        match (sa.next(), sb.next()) {
            (Some(pa), Some(pb)) => {
                let ord = natural_cmp_segment(pa, pb);
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (None, None) => return Ordering::Equal,
        }
    }
}

/// Groups sorted page paths into logical chapter sections when at least 2 distinct
/// folders exist after stripping any common root folder shared by all pages.
pub fn build_sections(paths: &[String]) -> Vec<MangaSection> {
    if paths.is_empty() {
        return Vec::new();
    }

    let dir_parts: Vec<Vec<&str>> = paths
        .iter()
        .map(|p| {
            let parts: Vec<&str> = p.split('/').collect();
            if parts.len() > 1 {
                parts[..parts.len() - 1].to_vec()
            } else {
                Vec::new()
            }
        })
        .collect();

    let mut common_len = dir_parts[0].len();
    for parts in &dir_parts[1..] {
        common_len = common_len.min(parts.len());
        for i in 0..common_len {
            if dir_parts[0][i] != parts[i] {
                common_len = i;
                break;
            }
        }
    }

    let labels: Vec<String> = dir_parts
        .iter()
        .map(|parts| {
            let tail = &parts[common_len..];
            if tail.is_empty() {
                "Root".to_owned()
            } else {
                tail.join(" / ")
            }
        })
        .collect();

    let mut sections: Vec<MangaSection> = Vec::new();
    for (idx, label) in labels.into_iter().enumerate() {
        if let Some(last) = sections.last_mut()
            && last.title == label
        {
            last.page_count += 1;
        } else {
            sections.push(MangaSection {
                title: label,
                start_page: idx,
                page_count: 1,
            });
        }
    }

    if sections.len() < 2 {
        Vec::new()
    } else {
        sections
    }
}

/// Probes image `(width, height)` from encoded bytes without full pixel decoding.
pub fn image_dimensions_from_bytes(bytes: &[u8]) -> Option<(u32, u32)> {
    if (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) && bytes.len() >= 10 {
        let w = u16::from_le_bytes([bytes[6], bytes[7]]) as u32;
        let h = u16::from_le_bytes([bytes[8], bytes[9]]) as u32;
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    if bytes.starts_with(b"BM") && bytes.len() >= 26 {
        let w = i32::from_le_bytes([bytes[18], bytes[19], bytes[20], bytes[21]]).unsigned_abs();
        let h = i32::from_le_bytes([bytes[22], bytes[23], bytes[24], bytes[25]]).unsigned_abs();
        if w > 0 && h > 0 {
            return Some((w, h));
        }
    }
    ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

/// Probes image `(width, height)` from a file path without full pixel decoding.
pub fn image_dimensions_from_file(path: &Path) -> Option<(u32, u32)> {
    let mut file = File::open(path).ok()?;
    let mut head = [0u8; 32];
    let n = file.read(&mut head).unwrap_or(0);
    if n >= 10 && (head[..n].starts_with(b"GIF87a") || head[..n].starts_with(b"GIF89a")) {
        return image_dimensions_from_bytes(&head[..n]);
    }
    if n >= 26 && head[..n].starts_with(b"BM") {
        return image_dimensions_from_bytes(&head[..n]);
    }
    drop(file);
    let file = File::open(path).ok()?;
    ImageReader::new(BufReader::new(file))
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbImage};

    #[test]
    fn decodes_shift_jis_and_gb18030_zip_names() {
        let (sjis_bytes, _, _) = encoding_rs::SHIFT_JIS.encode("第1巻\\表紙_001.jpg");
        assert_eq!(decode_zip_entry_name(&sjis_bytes), "第1巻/表紙_001.jpg");

        let (gb_bytes, _, _) = encoding_rs::GB18030.encode("./漫画/第01话.png");
        assert_eq!(decode_zip_entry_name(&gb_bytes), "漫画/第01话.png");

        assert_eq!(
            decode_zip_entry_name("第1話/001.webp".as_bytes()),
            "第1話/001.webp"
        );
    }

    #[test]
    fn filters_metadata_and_non_image_paths() {
        assert!(is_manga_image_path("vol1/001.jpg"));
        assert!(is_manga_image_path("002.AVIF"));
        assert!(!is_manga_image_path("__MACOSX/vol1/._001.jpg"));
        assert!(!is_manga_image_path("vol1/._001.jpg"));
        assert!(!is_manga_image_path("vol1/.DS_Store"));
        assert!(!is_manga_image_path("vol1/Thumbs.db"));
        assert!(!is_manga_image_path("vol1/"));
        assert!(!is_manga_image_path("../escape.jpg"));
        assert!(!is_manga_image_path("notes.txt"));
    }

    #[test]
    fn natural_sort_handles_ascii_and_japanese_fullwidth_digits() {
        let mut paths = vec![
            "第１０話/10.jpg".to_owned(),
            "第２話/2.jpg".to_owned(),
            "第１話/10.jpg".to_owned(),
            "第１話/2.jpg".to_owned(),
            "第１話/1.jpg".to_owned(),
        ];
        paths.sort_by(|a, b| natural_cmp_path(a, b));
        assert_eq!(
            paths,
            vec![
                "第１話/1.jpg",
                "第１話/2.jpg",
                "第１話/10.jpg",
                "第２話/2.jpg",
                "第１０話/10.jpg",
            ]
        );
    }

    #[test]
    fn builds_sections_after_stripping_common_root() {
        let single_folder = vec!["MangaTitle/001.jpg".into(), "MangaTitle/002.jpg".into()];
        assert!(build_sections(&single_folder).is_empty());

        let multi = vec![
            "Series/Vol1/Ch01/001.jpg".into(),
            "Series/Vol1/Ch01/002.jpg".into(),
            "Series/Vol1/Ch02/001.jpg".into(),
        ];
        assert_eq!(
            build_sections(&multi),
            vec![
                MangaSection {
                    title: "Ch01".into(),
                    start_page: 0,
                    page_count: 2
                },
                MangaSection {
                    title: "Ch02".into(),
                    start_page: 2,
                    page_count: 1
                },
            ]
        );
    }

    #[test]
    fn detects_magic_bytes_regardless_of_extension() {
        let dir = tempfile::tempdir().unwrap();
        let fake_zip = dir.path().join("renamed.rar");
        std::fs::write(&fake_zip, b"PK\x03\x04rest").unwrap();
        assert_eq!(detect_format(&fake_zip).unwrap(), ArchiveFormat::Zip);

        let fake_rar = dir.path().join("renamed.zip");
        std::fs::write(&fake_rar, b"Rar!\x1a\x07\x00rest").unwrap();
        assert_eq!(detect_format(&fake_rar).unwrap(), ArchiveFormat::Rar);

        let fake_7z = dir.path().join("renamed.cbz");
        std::fs::write(&fake_7z, b"7z\xBC\xAF\x27\x1Crest").unwrap();
        assert_eq!(
            detect_format(&fake_7z).unwrap(),
            ArchiveFormat::ExternalTar7z
        );

        let mut tar_header = [0u8; 512];
        tar_header[257..262].copy_from_slice(b"ustar");
        let fake_tar = dir.path().join("renamed.cbz");
        std::fs::write(&fake_tar, tar_header).unwrap();
        assert_eq!(detect_format(&fake_tar).unwrap(), ArchiveFormat::Tar);
    }

    #[test]
    fn validate_safe_archive_path_rejects_traversal_and_absolute_paths() {
        for bad in [
            "../a.png",
            "a/../../b.png",
            "/etc/passwd",
            r"\\server\a.png",
            r"C:\evil.png",
            "a\0b.png",
        ] {
            assert!(
                validate_safe_archive_path(bad).is_err(),
                "{bad:?} must be rejected"
            );
        }
        assert_eq!(
            validate_safe_archive_path("./ch1/001.png").unwrap(),
            "ch1/001.png"
        );
        assert_eq!(
            validate_safe_archive_path(r"ch1\001.png").unwrap(),
            "ch1/001.png"
        );
    }

    #[test]
    fn probes_png_and_gif_dimensions() {
        let mut png = Vec::new();
        RgbImage::new(32, 48)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        assert_eq!(image_dimensions_from_bytes(&png), Some((32, 48)));

        let gif = b"GIF89a\x40\x01\xf0\x00\x00\x00\x00";
        assert_eq!(image_dimensions_from_bytes(gif), Some((320, 240)));
    }
}
