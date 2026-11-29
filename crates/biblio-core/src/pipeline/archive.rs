//! Format-agnostic archive helpers shared by the comic-pipeline nodes.
//!
//! Comics arrive as ZIP/CBZ, RAR/CBR, or as a directory of loose images
//! that the import flow auto-zips on commit. The three backends expose
//! very different APIs (random-access central directory vs sequential
//! header walk vs filesystem walk), so callers go through this module
//! instead of branching at every call site. Helpers return:
//!
//! - `list_image_entries` — enumerate image entries paired with an
//!   archive-internal index.
//! - `read_entry_bytes` — read the bytes of one entry, given its index.
//! - `pick_first_cover` — Phase-1 baseline cover pick (first/alphabetical
//!   image with cover-name preference).
//!
//! Index semantics: the index is the entry's position in a fresh
//! sequential walk of the archive (0-based, counting *all* entries
//! including non-images and directories). For ZIP that maps to the
//! central-directory index, so reads are O(1). For RAR it's the position
//! in `open_for_listing` order, so reads walk forward from the start —
//! still cheap because the comic pipeline only reads ≤5 candidates. For
//! `ImageDir` it's the position in the sorted recursive walk of the
//! directory (image files only).

use std::fs::File;
use std::io::Read;
use std::path::Path;

use crate::commands::file::folder_import::{DirectoryInventory, DirectoryMemberKind};
use crate::pipeline::{Cover, FileContext};

/// One image entry inside an archive, format-agnostic.
#[derive(Debug, Clone)]
pub struct ArchiveImageEntry {
    pub basename: String,
    pub archive_index: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Zip,
    Rar,
    /// A directory of loose images on disk. Used by the folder-import
    /// flow when the user picks a folder whose recursive contents are
    /// all images — the pipeline runs against the directory directly,
    /// and `file_create` zips it on commit.
    ImageDir,
}

fn format_for_path(path: &Path, is_directory: bool) -> Result<Format, String> {
    if is_directory {
        return Ok(Format::ImageDir);
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "zip" | "cbz" => Ok(Format::Zip),
        "rar" | "cbr" => Ok(Format::Rar),
        other => Err(format!("Unsupported archive extension: {other}")),
    }
}

/// Public predicate so callers outside this module (e.g. the folder-import
/// scanner) share the exact same image-extension definition.
pub fn is_image_filename(name: &str) -> bool {
    is_image_basename(name)
}

fn is_image_basename(name: &str) -> bool {
    let lower = name.to_lowercase();
    lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".png")
        || lower.ends_with(".webp")
        || lower.ends_with(".gif")
}

/// OS-metadata cruft that should be transparent to folder-import scanning:
/// it must neither block comic-folder detection (a folder of pages plus a
/// stray `Thumbs.db` is still a comic) nor count as content that keeps a
/// source folder alive during move-mode cleanup. Covers dotfiles
/// (`.DS_Store`, `._*`, `.localized`, …) and the Windows Explorer junk
/// (`Thumbs.db`, `ehthumbs.db`, `desktop.ini`) that, unlike dotfiles,
/// doesn't start with `.`. `name` is a single path component (basename).
///
/// Detection only — these names are already excluded from the produced
/// archive by the `is_image_filename` gate in `zip_image_dir`, so this
/// never causes junk to be stored; it only stops junk from hiding a comic.
pub fn is_ignorable_metadata(name: &str) -> bool {
    if name.starts_with('.') {
        return true;
    }
    matches!(
        name.to_lowercase().as_str(),
        "thumbs.db" | "ehthumbs.db" | "desktop.ini"
    )
}

fn basename_of(raw_name: &str) -> String {
    Path::new(raw_name)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| raw_name.to_string())
}

/// Reject macOS AppleDouble cruft that lives inside ZIP/RAR archives
/// produced on macOS. `__MACOSX/._cover.jpg` and stray `._foo.jpg`
/// sidecars carry an image extension but are resource-fork metadata,
/// not real pages — treating them as the cover yields a corrupt
/// thumbnail. Mirrors the dotfile skip the directory backend already
/// does in `collect_dir_image_paths`. `raw_name` is the full
/// archive-internal path; `basename` its last component.
fn is_apple_double(raw_name: &str, basename: &str) -> bool {
    raw_name.split('/').any(|seg| seg == "__MACOSX")
        || basename.starts_with("._")
        || basename.starts_with('.')
}

/// MIME type to attach when uploading one of the listed image entries to
/// a vision LLM. Defaults to JPEG when the extension is unknown because
/// most comic dumps use JPEG.
pub fn guess_image_mime(basename: &str) -> String {
    let lower = basename.to_lowercase();
    if lower.ends_with(".png") {
        "image/png".into()
    } else if lower.ends_with(".webp") {
        "image/webp".into()
    } else if lower.ends_with(".gif") {
        "image/gif".into()
    } else {
        "image/jpeg".into()
    }
}

pub fn list_image_entries(ctx: &FileContext) -> Result<Vec<ArchiveImageEntry>, String> {
    match format_for_path(&ctx.file_path, ctx.is_directory())? {
        Format::Zip => list_image_entries_zip(open_archive(ctx)?),
        Format::Rar => with_rar_path(ctx, list_image_entries_rar),
        Format::ImageDir => Ok(directory_images(inventory(ctx)?)
            .enumerate()
            .map(|(archive_index, path)| ArchiveImageEntry {
                basename: path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
                archive_index,
            })
            .collect()),
    }
}

pub fn read_entry_bytes(ctx: &FileContext, archive_index: usize) -> Result<Vec<u8>, String> {
    match format_for_path(&ctx.file_path, ctx.is_directory())? {
        Format::Zip => read_entry_bytes_zip(open_archive(ctx)?, archive_index),
        Format::Rar => with_rar_path(ctx, |path| read_entry_bytes_rar(path, archive_index)),
        Format::ImageDir => {
            let inventory = inventory(ctx)?;
            let path = directory_images(inventory)
                .nth(archive_index)
                .ok_or_else(|| format!("Directory image {archive_index} was not scanned"))?;
            let mut bytes = Vec::new();
            inventory
                .open_file(path)
                .and_then(|mut file| file.read_to_end(&mut bytes))
                .map_err(|error| format!("Read {}: {error}", path.display()))?;
            Ok(bytes)
        }
    }
}

fn open_archive(ctx: &FileContext) -> Result<File, String> {
    ctx.open_file()
        .map_err(|e| format!("Failed to open archive: {e}"))
}

fn with_rar_path<T>(
    ctx: &FileContext,
    read: impl FnOnce(&Path) -> Result<T, String>,
) -> Result<T, String> {
    if ctx.source.is_none() {
        return read(&ctx.file_path);
    }
    let file = open_archive(ctx)?;
    // The RAR library only accepts a pathname. Keep the checked handle
    // alive while it opens the descriptor instead of reopening the source.
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        read(&Path::new("/dev/fd").join(file.as_raw_fd().to_string()))
    }
    #[cfg(not(unix))]
    {
        let mut file = file;
        let mut temp = tempfile::Builder::new()
            .suffix(".rar")
            .tempfile()
            .map_err(|e| e.to_string())?;
        std::io::copy(&mut file, temp.as_file_mut()).map_err(|e| e.to_string())?;
        read(temp.path())
    }
}

fn inventory(ctx: &FileContext) -> Result<&DirectoryInventory, String> {
    ctx.source
        .as_ref()
        .and_then(|source| source.directory())
        .ok_or_else(|| "Directory was not scanned".into())
}

fn directory_images(inventory: &DirectoryInventory) -> impl Iterator<Item = &Path> {
    inventory
        .members()
        .iter()
        .filter(|member| member.kind == DirectoryMemberKind::File)
        .map(|member| member.path.as_path())
        .filter(|path| is_image_filename(&path.to_string_lossy()))
}

/// Pick the preferred cover, falling through to another scanned page if
/// a preferred image can no longer be read. Return the read failure along
/// with the fallback so the caller can surface both outcomes.
pub fn pick_first_cover(ctx: &FileContext) -> (Option<Cover>, Result<(), String>) {
    let mut entries: Vec<_> = ctx.archive_entries.iter().collect();
    entries.sort_by_key(|entry| {
        let lower = entry.basename.to_ascii_lowercase();
        let preferred =
            lower.contains("cover") || lower.starts_with("000") || lower.starts_with("001");
        (!preferred, entry.basename.as_str())
    });
    let mut result = Ok(());
    for entry in entries {
        match read_entry_bytes(ctx, entry.archive_index) {
            Ok(data) => {
                return (
                    Some(Cover {
                        data,
                        mime_type: guess_image_mime(&entry.basename),
                    }),
                    result,
                );
            }
            Err(error) => result = Err(error),
        }
    }
    (None, result)
}

// ── ZIP backend ──────────────────────────────────────────────────────────

fn list_image_entries_zip(file: File) -> Result<Vec<ArchiveImageEntry>, String> {
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Failed to read ZIP archive: {e}"))?;

    let mut entries: Vec<ArchiveImageEntry> = Vec::new();
    for i in 0..archive.len() {
        let entry = archive
            .by_index_raw(i)
            .map_err(|e| format!("ZIP entry error: {e}"))?;
        let raw_name = entry.name().to_string();
        let basename = basename_of(&raw_name);
        if is_apple_double(&raw_name, &basename) || !is_image_basename(&basename) {
            continue;
        }
        entries.push(ArchiveImageEntry {
            basename,
            archive_index: i,
        });
    }
    Ok(entries)
}

fn read_entry_bytes_zip(file: File, archive_index: usize) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("read archive: {e}"))?;
    let mut entry = archive
        .by_index(archive_index)
        .map_err(|e| format!("zip entry {archive_index}: {e}"))?;
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry
        .read_to_end(&mut bytes)
        .map_err(|e| format!("read entry: {e}"))?;
    Ok(bytes)
}

// ── RAR backend ──────────────────────────────────────────────────────────

fn list_image_entries_rar(path: &Path) -> Result<Vec<ArchiveImageEntry>, String> {
    let archive = unrar::Archive::new(path)
        .open_for_listing()
        .map_err(|e| format!("Failed to open RAR archive: {e}"))?;

    let mut entries: Vec<ArchiveImageEntry> = Vec::new();
    for (i, item) in archive.enumerate() {
        let entry = item.map_err(|e| format!("RAR entry error: {e}"))?;
        if entry.is_directory() {
            continue;
        }
        let raw_name = entry.filename.to_string_lossy().to_string();
        let basename = basename_of(&raw_name);
        if is_apple_double(&raw_name, &basename) || !is_image_basename(&basename) {
            continue;
        }
        entries.push(ArchiveImageEntry {
            basename,
            archive_index: i,
        });
    }
    Ok(entries)
}

fn read_entry_bytes_rar(path: &Path, archive_index: usize) -> Result<Vec<u8>, String> {
    let mut archive = unrar::Archive::new(path)
        .open_for_processing()
        .map_err(|e| format!("open archive: {e}"))?;

    let mut current = 0usize;
    while let Some(header) = archive
        .read_header()
        .map_err(|e| format!("read header: {e}"))?
    {
        if current == archive_index {
            let (data, _rest) = header.read().map_err(|e| format!("read entry: {e}"))?;
            return Ok(data);
        }
        archive = header.skip().map_err(|e| format!("skip entry: {e}"))?;
        current += 1;
    }
    Err(format!("rar entry {archive_index} not found"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_image_basename_accepts_common_formats() {
        for ext in ["jpg", "JPG", "jpeg", "png", "PNG", "webp", "gif"] {
            assert!(is_image_basename(&format!("001.{ext}")));
        }
    }

    #[test]
    fn is_image_basename_rejects_non_images() {
        for name in ["README.txt", "meta.json", "001", "folder/", "001.bmp"] {
            assert!(!is_image_basename(name), "{name} should not be image");
        }
    }

    #[test]
    fn is_ignorable_metadata_matches_dotfiles_and_os_junk() {
        for name in [
            ".DS_Store",
            "._cover.jpg",
            ".localized",
            "Thumbs.db",
            "thumbs.db",
            "THUMBS.DB",
            "ehthumbs.db",
            "desktop.ini",
            "Desktop.ini",
        ] {
            assert!(is_ignorable_metadata(name), "{name} should be ignorable");
        }
    }

    #[test]
    fn is_ignorable_metadata_keeps_real_pages() {
        for name in [
            "001.jpg",
            "cover.png",
            "page 1.webp",
            "notes.txt",
            "info.db",
        ] {
            assert!(
                !is_ignorable_metadata(name),
                "{name} should not be ignorable"
            );
        }
    }

    #[test]
    fn format_for_path_recognizes_zip_and_rar() {
        assert_eq!(
            format_for_path(Path::new("foo.zip"), false).unwrap(),
            Format::Zip
        );
        assert_eq!(
            format_for_path(Path::new("foo.cbz"), false).unwrap(),
            Format::Zip
        );
        assert_eq!(
            format_for_path(Path::new("foo.rar"), false).unwrap(),
            Format::Rar
        );
        assert_eq!(
            format_for_path(Path::new("foo.cbr"), false).unwrap(),
            Format::Rar
        );
        assert_eq!(
            format_for_path(Path::new("FOO.RAR"), false).unwrap(),
            Format::Rar
        );
        assert!(format_for_path(Path::new("foo.txt"), false).is_err());
    }

    #[test]
    fn format_for_path_recognizes_directory() {
        let tmp =
            std::env::temp_dir().join(format!("biblio_archive_dirfmt_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        assert_eq!(format_for_path(&tmp, true).unwrap(), Format::ImageDir);
        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn imagedir_backend_lists_and_reads_in_sorted_order() {
        let tmp = std::env::temp_dir().join(format!("biblio_archive_dir_{}", std::process::id()));
        let nested = tmp.join("chapter-2");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(tmp.join("002.jpg"), b"002bytes").unwrap();
        std::fs::write(tmp.join("001.png"), b"001bytes").unwrap();
        std::fs::write(tmp.join("readme.txt"), b"ignored").unwrap();
        std::fs::write(nested.join("003.webp"), b"003bytes").unwrap();

        let mut ctx = FileContext::new(tmp.clone(), 0, 1, Vec::new());
        ctx.source = Some(crate::commands::file::folder_import::directory_inventory(&tmp).unwrap());
        let entries = list_image_entries(&ctx).unwrap();
        assert_eq!(
            entries
                .iter()
                .map(|e| e.basename.as_str())
                .collect::<Vec<_>>(),
            vec!["001.png", "002.jpg", "003.webp"]
        );

        let bytes = read_entry_bytes(&ctx, 1).unwrap();
        assert_eq!(bytes, b"002bytes".to_vec());

        std::fs::remove_dir_all(&tmp).ok();
    }

    #[test]
    fn guess_image_mime_uses_extension() {
        assert_eq!(guess_image_mime("foo.png"), "image/png");
        assert_eq!(guess_image_mime("FOO.WEBP"), "image/webp");
        assert_eq!(guess_image_mime("foo.gif"), "image/gif");
        assert_eq!(guess_image_mime("foo.jpg"), "image/jpeg");
        assert_eq!(guess_image_mime("foo"), "image/jpeg");
    }
}
