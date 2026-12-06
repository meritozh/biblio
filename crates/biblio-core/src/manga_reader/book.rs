//! Format-agnostic, thread-safe manga book reader over ZIP/CBZ, RAR/CBR,
//! 7z/CB7, TAR/CBT, and loose image directories.

use super::{
    CancellationToken, MangaError,
    archive::{
        ArchiveFormat, MangaSection, build_sections, decode_zip_entry_name, detect_format,
        guess_mime, image_dimensions_from_bytes, image_dimensions_from_file, is_manga_image_path,
        natural_cmp_path, normalize_archive_path,
    },
};
use image::{ImageReader, codecs::jpeg::JpegEncoder};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{Cursor, Read},
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};
use tempfile::TempDir;
use zip::{ZipArchive, result::ZipError};

/// Safety limit on a single decoded manga page (64 MiB).
const MAX_PAGE_BYTES: u64 = 64 * 1024 * 1024;
const RAR_WAIT_SLICE: Duration = Duration::from_millis(50);

/// One ordered image page inside a manga volume.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageEntry {
    pub index: usize,
    pub archive_index: usize,
    pub path: String,
    pub basename: String,
    pub mime_type: String,
}

/// Source-file identity stamp stored alongside reading progress.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MangaSourceStamp {
    pub len: u64,
    pub modified_secs: Option<i64>,
    pub modified_nanos: Option<u32>,
}

impl MangaSourceStamp {
    pub fn from_path(path: &Path) -> Result<Self, MangaError> {
        let meta = fs::metadata(path)?;
        let (modified_secs, modified_nanos) = match meta.modified() {
            Ok(t) => match t.duration_since(UNIX_EPOCH) {
                Ok(d) => (Some(d.as_secs() as i64), Some(d.subsec_nanos())),
                Err(err) => {
                    let d = err.duration();
                    (Some(-(d.as_secs() as i64)), Some(d.subsec_nanos()))
                }
            },
            Err(_) => (None, None),
        };
        Ok(Self {
            len: meta.len(),
            modified_secs,
            modified_nanos,
        })
    }
}

/// Where a loaded page's image payload lives.
#[derive(Clone, Debug)]
pub enum PageSource {
    File(PathBuf),
    Bytes { data: Vec<u8>, mime: String },
}

/// Result of reading a single manga page.
#[derive(Clone, Debug)]
pub struct LoadedPage {
    pub index: usize,
    pub source: PageSource,
    pub dimensions: Option<(u32, u32)>,
}

/// Result of generating a thumbnail for the Pages drawer.
#[derive(Clone, Debug)]
pub struct ThumbnailData {
    pub index: usize,
    pub data: Vec<u8>,
    pub mime: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

#[derive(Clone)]
enum RarSlot {
    Pending,
    Ready {
        path: PathBuf,
        dimensions: Option<(u32, u32)>,
    },
    Failed(String),
}

struct RarExtractState {
    slots: Vec<RarSlot>,
    finished: bool,
    fatal_error: Option<String>,
    encrypted: bool,
}

enum Backend {
    Zip {
        archive: Mutex<ZipArchive<File>>,
    },
    Rar {
        state: Arc<(Mutex<RarExtractState>, Condvar)>,
        stop: Arc<AtomicBool>,
        _temp_dir: Arc<TempDir>,
    },
    ExtractedDir {
        _temp_dir: Arc<TempDir>,
        paths: Vec<PathBuf>,
    },
    ImageDir {
        paths: Vec<PathBuf>,
    },
}

/// An open manga archive or image directory with thread-safe page access.
pub struct MangaBook {
    pages: Vec<PageEntry>,
    sections: Vec<MangaSection>,
    stamp: MangaSourceStamp,
    dimensions: Arc<Mutex<Vec<Option<(u32, u32)>>>>,
    backend: Backend,
}

impl Drop for MangaBook {
    fn drop(&mut self) {
        if let Backend::Rar { stop, .. } = &self.backend {
            stop.store(true, Ordering::Relaxed);
        }
    }
}

impl MangaBook {
    /// Opens a manga archive or loose image directory, enumerates and naturally
    /// sorts all image pages, and starts streaming extraction if needed (RAR).
    pub fn open(path: &Path, cancel: &CancellationToken) -> Result<Self, MangaError> {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        let stamp = MangaSourceStamp::from_path(path)?;
        match detect_format(path)? {
            ArchiveFormat::Zip => Self::open_zip(path, stamp, cancel),
            ArchiveFormat::Rar => Self::open_rar(path, stamp, cancel),
            ArchiveFormat::ExternalTar7z => Self::open_external_archive(path, stamp, cancel),
            ArchiveFormat::ImageDir => Self::open_image_dir(path, stamp, cancel),
        }
    }

    /// All ordered pages in this manga volume.
    pub fn pages(&self) -> &[PageEntry] {
        &self.pages
    }

    /// Total page count.
    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    /// Detected chapter/folder sections (empty if single-folder or flat).
    pub fn sections(&self) -> &[MangaSection] {
        &self.sections
    }

    /// Source file identity stamp at open time.
    pub fn source_stamp(&self) -> &MangaSourceStamp {
        &self.stamp
    }

    /// Snapshot of currently known `(width, height)` per page.
    pub fn known_dimensions(&self) -> Vec<Option<(u32, u32)>> {
        self.dimensions.lock().unwrap().clone()
    }

    /// Reads one page's image source and updates its cached dimensions.
    pub fn read_page(
        &self,
        page_index: usize,
        cancel: &CancellationToken,
    ) -> Result<LoadedPage, MangaError> {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        let entry = self
            .pages
            .get(page_index)
            .ok_or(MangaError::PageOutOfRange {
                index: page_index,
                count: self.pages.len(),
            })?;

        let (source, dims) = match &self.backend {
            Backend::Zip { archive } => {
                let bytes = read_zip_entry(archive, entry.archive_index)?;
                let dims = image_dimensions_from_bytes(&bytes);
                (
                    PageSource::Bytes {
                        data: bytes,
                        mime: entry.mime_type.clone(),
                    },
                    dims,
                )
            }
            Backend::Rar { state, .. } => {
                let (lock, cvar) = &**state;
                let mut guard = lock.lock().unwrap();
                loop {
                    if cancel.is_cancelled() {
                        return Err(MangaError::Cancelled);
                    }
                    match &guard.slots[page_index] {
                        RarSlot::Ready { path, dimensions } => {
                            let path = path.clone();
                            let dims = *dimensions;
                            break (PageSource::File(path), dims);
                        }
                        RarSlot::Failed(err) => {
                            return Err(if guard.encrypted {
                                MangaError::Encrypted
                            } else {
                                MangaError::Archive(err.clone())
                            });
                        }
                        RarSlot::Pending => {
                            if let Some(err) = &guard.fatal_error {
                                return Err(if guard.encrypted {
                                    MangaError::Encrypted
                                } else {
                                    MangaError::Archive(err.clone())
                                });
                            }
                            if guard.finished {
                                return Err(MangaError::Archive(format!(
                                    "RAR page {} missing after extraction completed",
                                    page_index + 1
                                )));
                            }
                            let (next_guard, _) =
                                cvar.wait_timeout(guard, RAR_WAIT_SLICE).unwrap();
                            guard = next_guard;
                        }
                    }
                }
            }
            Backend::ExtractedDir { paths, .. } | Backend::ImageDir { paths } => {
                let path = paths
                    .get(page_index)
                    .ok_or(MangaError::PageOutOfRange {
                        index: page_index,
                        count: paths.len(),
                    })?
                    .clone();
                let dims = self.dimensions.lock().unwrap()[page_index]
                    .or_else(|| image_dimensions_from_file(&path));
                (PageSource::File(path), dims)
            }
        };

        if let Some(d) = dims {
            self.dimensions.lock().unwrap()[page_index] = Some(d);
        }

        Ok(LoadedPage {
            index: page_index,
            source,
            dimensions: dims,
        })
    }

    /// Probes dimensions for `page_index` if not already known.
    pub fn probe_dimensions(
        &self,
        page_index: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<(u32, u32)>, MangaError> {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        if page_index >= self.pages.len() {
            return Err(MangaError::PageOutOfRange {
                index: page_index,
                count: self.pages.len(),
            });
        }
        if let Some(existing) = self.dimensions.lock().unwrap()[page_index] {
            return Ok(Some(existing));
        }

        let dims = match &self.backend {
            Backend::ExtractedDir { paths, .. } | Backend::ImageDir { paths } => {
                image_dimensions_from_file(&paths[page_index])
            }
            Backend::Zip { archive } => {
                let bytes = read_zip_entry(archive, self.pages[page_index].archive_index)?;
                image_dimensions_from_bytes(&bytes)
            }
            Backend::Rar { .. } => self.read_page(page_index, cancel)?.dimensions,
        };

        if let Some(d) = dims {
            self.dimensions.lock().unwrap()[page_index] = Some(d);
        }
        Ok(dims)
    }

    /// Produces a compressed JPEG thumbnail (or original bytes when tiny/unsupported)
    /// for the Pages drawer.
    pub fn read_thumbnail(
        &self,
        page_index: usize,
        max_width: u32,
        cancel: &CancellationToken,
    ) -> Result<ThumbnailData, MangaError> {
        let loaded = self.read_page(page_index, cancel)?;
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        let (raw_bytes, orig_mime) = match loaded.source {
            PageSource::File(p) => (
                fs::read(&p)?,
                guess_mime(&p.to_string_lossy()).to_owned(),
            ),
            PageSource::Bytes { data, mime } => (data, mime),
        };
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }

        if let Some((w, h)) = loaded.dimensions
            && w <= max_width
        {
            return Ok(ThumbnailData {
                index: page_index,
                data: raw_bytes,
                mime: orig_mime,
                width: Some(w),
                height: Some(h),
            });
        }

        let decoded = ImageReader::new(Cursor::new(&raw_bytes))
            .with_guessed_format()
            .ok()
            .and_then(|r| r.decode().ok());

        let Some(img) = decoded else {
            return Ok(ThumbnailData {
                index: page_index,
                data: raw_bytes,
                mime: orig_mime,
                width: loaded.dimensions.map(|d| d.0),
                height: loaded.dimensions.map(|d| d.1),
            });
        };

        let thumb = img.thumbnail(max_width.max(32), max_width.max(32).saturating_mul(2));
        let (tw, th) = (thumb.width(), thumb.height());
        let mut out = Cursor::new(Vec::new());
        let encoder = JpegEncoder::new_with_quality(&mut out, 68);
        if thumb.to_rgb8().write_with_encoder(encoder).is_err() {
            return Ok(ThumbnailData {
                index: page_index,
                data: raw_bytes,
                mime: orig_mime,
                width: loaded.dimensions.map(|d| d.0),
                height: loaded.dimensions.map(|d| d.1),
            });
        }

        Ok(ThumbnailData {
            index: page_index,
            data: out.into_inner(),
            mime: "image/jpeg".to_owned(),
            width: Some(tw),
            height: Some(th),
        })
    }

    fn open_zip(
        path: &Path,
        stamp: MangaSourceStamp,
        cancel: &CancellationToken,
    ) -> Result<Self, MangaError> {
        let file = File::open(path)?;
        let mut archive = ZipArchive::new(file).map_err(|e| map_zip_error(e))?;

        let mut raw_entries: Vec<(usize, String)> = Vec::new();
        for i in 0..archive.len() {
            if cancel.is_cancelled() {
                return Err(MangaError::Cancelled);
            }
            let entry = archive.by_index_raw(i).map_err(map_zip_error)?;
            if entry.is_dir() {
                continue;
            }
            let decoded = decode_zip_entry_name(entry.name_raw());
            if !is_manga_image_path(&decoded) {
                continue;
            }
            if entry.encrypted() {
                return Err(MangaError::Encrypted);
            }
            raw_entries.push((i, decoded));
        }

        if raw_entries.is_empty() {
            return Err(MangaError::Empty);
        }

        raw_entries.sort_by(|a, b| natural_cmp_path(&a.1, &b.1));
        let (pages, sections) = build_pages_and_sections(raw_entries);
        let dimensions = Arc::new(Mutex::new(vec![None; pages.len()]));

        Ok(Self {
            pages,
            sections,
            stamp,
            dimensions,
            backend: Backend::Zip {
                archive: Mutex::new(archive),
            },
        })
    }

    fn open_rar(
        path: &Path,
        stamp: MangaSourceStamp,
        cancel: &CancellationToken,
    ) -> Result<Self, MangaError> {
        let listing = unrar::Archive::new(path)
            .open_for_listing()
            .map_err(map_unrar_error)?;
        if listing.has_encrypted_headers() {
            return Err(MangaError::Encrypted);
        }

        let mut raw_entries: Vec<(usize, String)> = Vec::new();
        for (i, item) in listing.enumerate() {
            if cancel.is_cancelled() {
                return Err(MangaError::Cancelled);
            }
            let entry = item.map_err(map_unrar_error)?;
            if entry.is_directory() {
                continue;
            }
            let raw_name = entry.filename.to_string_lossy();
            let normalized = normalize_archive_path(&raw_name);
            if !is_manga_image_path(&normalized) {
                continue;
            }
            if entry.is_encrypted() {
                return Err(MangaError::Encrypted);
            }
            raw_entries.push((i, normalized));
        }

        if raw_entries.is_empty() {
            return Err(MangaError::Empty);
        }

        raw_entries.sort_by(|a, b| natural_cmp_path(&a.1, &b.1));
        let (pages, sections) = build_pages_and_sections(raw_entries);
        let page_count = pages.len();
        let dimensions = Arc::new(Mutex::new(vec![None; page_count]));

        let mut index_map = HashMap::with_capacity(page_count);
        let mut exts = Vec::with_capacity(page_count);
        for p in &pages {
            index_map.insert(p.archive_index, p.index);
            let ext = Path::new(&p.basename)
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty() && e.chars().all(|c| c.is_ascii_alphanumeric()))
                .unwrap_or("img")
                .to_ascii_lowercase();
            exts.push(ext);
        }

        let temp_dir = Arc::new(tempfile::Builder::new().prefix("biblio-rar-").tempdir()?);
        let state = Arc::new((
            Mutex::new(RarExtractState {
                slots: vec![RarSlot::Pending; page_count],
                finished: false,
                fatal_error: None,
                encrypted: false,
            }),
            Condvar::new(),
        ));
        let stop = Arc::new(AtomicBool::new(false));

        let bg_path = path.to_path_buf();
        let bg_state = Arc::clone(&state);
        let bg_stop = Arc::clone(&stop);
        let bg_dir = Arc::clone(&temp_dir);
        let bg_dims = Arc::clone(&dimensions);

        std::thread::Builder::new()
            .name("manga-rar-extract".to_owned())
            .spawn(move || {
                stream_rar_entries(
                    &bg_path,
                    index_map,
                    exts,
                    bg_dir,
                    bg_state,
                    bg_stop,
                    bg_dims,
                );
            })
            .map_err(|e| MangaError::Archive(format!("Failed to start RAR worker: {e}")))?;

        Ok(Self {
            pages,
            sections,
            stamp,
            dimensions,
            backend: Backend::Rar {
                state,
                stop,
                _temp_dir: temp_dir,
            },
        })
    }

    fn open_external_archive(
        path: &Path,
        stamp: MangaSourceStamp,
        cancel: &CancellationToken,
    ) -> Result<Self, MangaError> {
        let temp_dir = Arc::new(tempfile::Builder::new().prefix("biblio-arc-").tempdir()?);
        extract_external_archive(path, temp_dir.path(), cancel)?;

        let mut collected = Vec::new();
        collect_dir_images(temp_dir.path(), temp_dir.path(), &mut collected, cancel)?;
        if collected.is_empty() {
            return Err(MangaError::Empty);
        }
        collected.sort_by(|a, b| natural_cmp_path(&a.0, &b.0));

        let paths: Vec<PathBuf> = collected.iter().map(|(_, p)| p.clone()).collect();
        let raw_entries: Vec<(usize, String)> = collected
            .into_iter()
            .enumerate()
            .map(|(i, (rel, _))| (i, rel))
            .collect();
        let (pages, sections) = build_pages_and_sections(raw_entries);
        let dimensions = Arc::new(Mutex::new(vec![None; pages.len()]));

        Ok(Self {
            pages,
            sections,
            stamp,
            dimensions,
            backend: Backend::ExtractedDir {
                _temp_dir: temp_dir,
                paths,
            },
        })
    }

    fn open_image_dir(
        path: &Path,
        stamp: MangaSourceStamp,
        cancel: &CancellationToken,
    ) -> Result<Self, MangaError> {
        let mut collected = Vec::new();
        collect_dir_images(path, path, &mut collected, cancel)?;
        if collected.is_empty() {
            return Err(MangaError::Empty);
        }
        collected.sort_by(|a, b| natural_cmp_path(&a.0, &b.0));

        let paths: Vec<PathBuf> = collected.iter().map(|(_, p)| p.clone()).collect();
        let raw_entries: Vec<(usize, String)> = collected
            .into_iter()
            .enumerate()
            .map(|(i, (rel, _))| (i, rel))
            .collect();
        let (pages, sections) = build_pages_and_sections(raw_entries);
        let dimensions = Arc::new(Mutex::new(vec![None; pages.len()]));

        Ok(Self {
            pages,
            sections,
            stamp,
            dimensions,
            backend: Backend::ImageDir { paths },
        })
    }
}

fn build_pages_and_sections(raw: Vec<(usize, String)>) -> (Vec<PageEntry>, Vec<MangaSection>) {
    let mut paths = Vec::with_capacity(raw.len());
    let mut pages = Vec::with_capacity(raw.len());
    for (idx, (archive_index, path)) in raw.into_iter().enumerate() {
        let basename = Path::new(&path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.clone());
        let mime_type = guess_mime(&basename).to_owned();
        paths.push(path.clone());
        pages.push(PageEntry {
            index: idx,
            archive_index,
            path,
            basename,
            mime_type,
        });
    }
    let sections = build_sections(&paths);
    (pages, sections)
}

fn read_zip_entry(archive: &Mutex<ZipArchive<File>>, index: usize) -> Result<Vec<u8>, MangaError> {
    let mut guard = archive.lock().unwrap();
    let entry = guard.by_index(index).map_err(map_zip_error)?;
    let declared = entry.size();
    if declared > MAX_PAGE_BYTES {
        return Err(MangaError::Archive(format!(
            "Page exceeds {MAX_PAGE_BYTES} byte limit"
        )));
    }
    let mut out = Vec::with_capacity(declared.min(4 * 1024 * 1024) as usize);
    entry
        .take(MAX_PAGE_BYTES + 1)
        .read_to_end(&mut out)
        .map_err(MangaError::Io)?;
    if out.len() as u64 > MAX_PAGE_BYTES {
        return Err(MangaError::Archive(format!(
            "Page exceeds {MAX_PAGE_BYTES} byte limit"
        )));
    }
    Ok(out)
}

fn map_zip_error(err: ZipError) -> MangaError {
    match err {
        ZipError::Io(e) => MangaError::Io(e),
        ZipError::InvalidPassword => MangaError::Encrypted,
        ZipError::UnsupportedArchive(msg) if msg == ZipError::PASSWORD_REQUIRED => {
            MangaError::Encrypted
        }
        other => MangaError::Archive(other.to_string()),
    }
}

fn is_unrar_encrypted(err: &unrar::error::UnrarError) -> bool {
    use unrar::error::{Code, When};
    matches!(
        (err.code, err.when),
        (Code::MissingPassword | Code::BadPassword, _) | (Code::UnknownFormat, When::Open)
    )
}

fn map_unrar_error(err: unrar::error::UnrarError) -> MangaError {
    if is_unrar_encrypted(&err) {
        MangaError::Encrypted
    } else {
        MangaError::Archive(err.to_string())
    }
}

fn stream_rar_entries(
    path: &Path,
    index_map: HashMap<usize, usize>,
    exts: Vec<String>,
    temp_dir: Arc<TempDir>,
    state: Arc<(Mutex<RarExtractState>, Condvar)>,
    stop: Arc<AtomicBool>,
    dimensions: Arc<Mutex<Vec<Option<(u32, u32)>>>>,
) {
    let (lock, cvar) = &*state;
    let mut archive = match unrar::Archive::new(path).open_for_processing() {
        Ok(a) => a,
        Err(err) => {
            let mut guard = lock.lock().unwrap();
            guard.encrypted = is_unrar_encrypted(&err);
            guard.fatal_error = Some(err.to_string());
            guard.finished = true;
            cvar.notify_all();
            return;
        }
    };

    let mut current = 0usize;
    loop {
        if stop.load(Ordering::Relaxed) {
            break;
        }
        let header = match archive.read_header() {
            Ok(Some(h)) => h,
            Ok(None) => break,
            Err(err) => {
                let mut guard = lock.lock().unwrap();
                guard.encrypted = is_unrar_encrypted(&err);
                guard.fatal_error = Some(err.to_string());
                guard.finished = true;
                cvar.notify_all();
                return;
            }
        };

        if let Some(&page_idx) = index_map.get(&current)
            && !header.entry().is_directory()
        {
            let dest = temp_dir
                .path()
                .join(format!("p_{page_idx:06}.{}", exts[page_idx]));
            match header.extract_to(&dest) {
                Ok(next) => {
                    archive = next;
                    let dims = image_dimensions_from_file(&dest);
                    if let Some(d) = dims {
                        dimensions.lock().unwrap()[page_idx] = Some(d);
                    }
                    let mut guard = lock.lock().unwrap();
                    guard.slots[page_idx] = RarSlot::Ready {
                        path: dest,
                        dimensions: dims,
                    };
                    cvar.notify_all();
                }
                Err(err) => {
                    let encrypted = is_unrar_encrypted(&err);
                    let msg = err.to_string();
                    let mut guard = lock.lock().unwrap();
                    guard.encrypted = encrypted;
                    guard.slots[page_idx] = RarSlot::Failed(msg.clone());
                    guard.fatal_error = Some(msg);
                    guard.finished = true;
                    cvar.notify_all();
                    return;
                }
            }
        } else {
            match header.skip() {
                Ok(next) => archive = next,
                Err(err) => {
                    let mut guard = lock.lock().unwrap();
                    guard.encrypted = is_unrar_encrypted(&err);
                    guard.fatal_error = Some(err.to_string());
                    guard.finished = true;
                    cvar.notify_all();
                    return;
                }
            }
        }
        current += 1;
    }

    let mut guard = lock.lock().unwrap();
    guard.finished = true;
    cvar.notify_all();
}

fn extract_external_archive(
    archive_path: &Path,
    dest_dir: &Path,
    cancel: &CancellationToken,
) -> Result<(), MangaError> {
    if cancel.is_cancelled() {
        return Err(MangaError::Cancelled);
    }

    let candidates: [(&str, Vec<String>); 3] = [
        (
            if Path::new("/usr/bin/bsdtar").exists() {
                "/usr/bin/bsdtar"
            } else {
                "bsdtar"
            },
            vec![
                "-xf".into(),
                archive_path.to_string_lossy().into_owned(),
                "-C".into(),
                dest_dir.to_string_lossy().into_owned(),
            ],
        ),
        (
            "7zz",
            vec![
                "x".into(),
                "-y".into(),
                "-p".into(),
                format!("-o{}", dest_dir.display()),
                archive_path.to_string_lossy().into_owned(),
            ],
        ),
        (
            "7z",
            vec![
                "x".into(),
                "-y".into(),
                "-p".into(),
                format!("-o{}", dest_dir.display()),
                archive_path.to_string_lossy().into_owned(),
            ],
        ),
    ];

    let mut last_err = None;
    for (bin, args) in candidates {
        match Command::new(bin).args(&args).output() {
            Ok(out) if out.status.success() => return Ok(()),
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let lower = stderr.to_ascii_lowercase();
                if lower.contains("passphrase") || lower.contains("wrong password") {
                    return Err(MangaError::Encrypted);
                }
                last_err = Some(format!("{bin} exited with {}: {}", out.status, stderr.trim()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                last_err = Some(format!("{bin}: {e}"));
            }
        }
    }

    Err(MangaError::Archive(last_err.unwrap_or_else(|| {
        "No archive extractor (bsdtar / 7zz / 7z) found".to_owned()
    })))
}

fn collect_dir_images(
    root: &Path,
    dir: &Path,
    out: &mut Vec<(String, PathBuf)>,
    cancel: &CancellationToken,
) -> Result<(), MangaError> {
    if cancel.is_cancelled() {
        return Err(MangaError::Cancelled);
    }
    let root_canon = root.canonicalize()?;
    for entry in fs::read_dir(dir)? {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let p = entry.path();
        if file_type.is_dir() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.starts_with('.') || s == "__MACOSX" {
                continue;
            }
            collect_dir_images(root, &p, out, cancel)?;
        } else if file_type.is_file() {
            let Ok(rel) = p.strip_prefix(root) else {
                continue;
            };
            let rel_str = normalize_archive_path(&rel.to_string_lossy());
            if !is_manga_image_path(&rel_str) {
                continue;
            }
            let canon = p.canonicalize()?;
            if canon.starts_with(&root_canon) {
                out.push((rel_str, canon));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageFormat, RgbImage};
    use zip::{CompressionMethod, write::SimpleFileOptions};

    fn png_bytes(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        RgbImage::new(w, h)
            .write_to(&mut Cursor::new(&mut out), ImageFormat::Png)
            .unwrap();
        out
    }

    fn crc32_ieee(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    /// Builds a valid minimal RAR4 archive using stored (uncompressed) entries.
    fn build_rar4_stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"Rar!\x1a\x07\x00");

        // Main archive header (13 bytes)
        let mut main_hdr = Vec::new();
        main_hdr.push(0x73);
        main_hdr.extend_from_slice(&0u16.to_le_bytes()); // flags
        main_hdr.extend_from_slice(&13u16.to_le_bytes()); // size
        main_hdr.extend_from_slice(&0u16.to_le_bytes()); // reserved1
        main_hdr.extend_from_slice(&0u32.to_le_bytes()); // reserved2
        let main_crc = (crc32_ieee(&main_hdr) & 0xFFFF) as u16;
        out.extend_from_slice(&main_crc.to_le_bytes());
        out.extend_from_slice(&main_hdr);

        for (name, data) in entries {
            let name_bytes = name.as_bytes();
            let head_size = (32 + name_bytes.len()) as u16;
            let data_len = data.len() as u32;
            let file_crc = crc32_ieee(data);

            let mut hdr = Vec::new();
            hdr.push(0x74); // HEAD_TYPE = file header
            hdr.extend_from_slice(&0x8000u16.to_le_bytes()); // LHD_LONG_BLOCK
            hdr.extend_from_slice(&head_size.to_le_bytes());
            hdr.extend_from_slice(&data_len.to_le_bytes()); // PACK_SIZE
            hdr.extend_from_slice(&data_len.to_le_bytes()); // UNP_SIZE
            hdr.push(2); // HOST_OS = Windows
            hdr.extend_from_slice(&file_crc.to_le_bytes());
            hdr.extend_from_slice(&0x5421_0000u32.to_le_bytes()); // FTIME
            hdr.push(20); // UNP_VER = 2.0
            hdr.push(0x30); // METHOD = stored
            hdr.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            hdr.extend_from_slice(&0x20u32.to_le_bytes()); // ATTR
            hdr.extend_from_slice(name_bytes);

            let hdr_crc = (crc32_ieee(&hdr) & 0xFFFF) as u16;
            out.extend_from_slice(&hdr_crc.to_le_bytes());
            out.extend_from_slice(&hdr);
            out.extend_from_slice(data);
        }

        // End of archive block
        let end_hdr = [0x7B, 0x00, 0x40, 0x07, 0x00];
        let end_crc = (crc32_ieee(&end_hdr) & 0xFFFF) as u16;
        out.extend_from_slice(&end_crc.to_le_bytes());
        out.extend_from_slice(&end_hdr);
        out
    }

    #[test]
    fn opens_zip_with_chapters_and_wide_spread() {
        let dir = tempfile::tempdir().unwrap();
        let zip_path = dir.path().join("manga.cbz");
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
        let file = File::create(&zip_path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        for (name, w, h) in [
            ("第１０話/001.png", 600, 900),
            ("__MACOSX/._cover.png", 10, 10),
            ("第１話/002.png", 1600, 900),
            ("第１話/001.png", 600, 900),
            ("第２話/001.png", 600, 900),
        ] {
            writer.start_file(name, opts).unwrap();
            std::io::Write::write_all(&mut writer, &png_bytes(w, h)).unwrap();
        }
        writer.finish().unwrap();

        let cancel = CancellationToken::new();
        let book = MangaBook::open(&zip_path, &cancel).unwrap();
        assert_eq!(book.page_count(), 4);
        assert_eq!(
            book.pages().iter().map(|p| p.path.as_str()).collect::<Vec<_>>(),
            vec![
                "第１話/001.png",
                "第１話/002.png",
                "第２話/001.png",
                "第１０話/001.png",
            ]
        );
        assert_eq!(
            book.sections(),
            vec![
                MangaSection {
                    title: "第１話".into(),
                    start_page: 0,
                    page_count: 2
                },
                MangaSection {
                    title: "第２話".into(),
                    start_page: 2,
                    page_count: 1
                },
                MangaSection {
                    title: "第１０話".into(),
                    start_page: 3,
                    page_count: 1
                },
            ]
        );

        let p1 = book.read_page(1, &cancel).unwrap();
        assert_eq!(p1.dimensions, Some((1600, 900)));
        let thumb = book.read_thumbnail(1, 200, &cancel).unwrap();
        assert_eq!(thumb.mime, "image/jpeg");
        assert_eq!(thumb.width, Some(200));
    }

    #[test]
    fn opens_rar4_and_sniffed_renamed_rar() {
        let dir = tempfile::tempdir().unwrap();
        let rar_path = dir.path().join("renamed.zip");
        let p1 = png_bytes(60, 90);
        let p2 = png_bytes(160, 90);
        let p3 = png_bytes(60, 90);
        let rar_bytes = build_rar4_stored(&[
            ("002.png", &p2),
            ("._junk.png", b"junk"),
            ("001.png", &p1),
            ("003.png", &p3),
        ]);
        std::fs::write(&rar_path, rar_bytes).unwrap();

        let cancel = CancellationToken::new();
        let book = MangaBook::open(&rar_path, &cancel).unwrap();
        assert_eq!(book.page_count(), 3);
        assert_eq!(
            book.pages().iter().map(|p| p.basename.as_str()).collect::<Vec<_>>(),
            vec!["001.png", "002.png", "003.png"]
        );

        // Read out of order (page 2 before page 0) to verify streaming readiness.
        let loaded2 = book.read_page(2, &cancel).unwrap();
        assert_eq!(loaded2.dimensions, Some((60, 90)));
        let loaded1 = book.read_page(1, &cancel).unwrap();
        assert_eq!(loaded1.dimensions, Some((160, 90)));
        assert!(matches!(loaded1.source, PageSource::File(_)));
    }

    #[test]
    fn opens_image_dir_and_tar_via_bsdtar() {
        let dir = tempfile::tempdir().unwrap();
        let img_dir = dir.path().join("pages");
        std::fs::create_dir(&img_dir).unwrap();
        std::fs::write(img_dir.join("002.png"), png_bytes(80, 120)).unwrap();
        std::fs::write(img_dir.join("001.png"), png_bytes(80, 120)).unwrap();
        std::fs::write(img_dir.join(".DS_Store"), b"junk").unwrap();

        let cancel = CancellationToken::new();
        let dir_book = MangaBook::open(&img_dir, &cancel).unwrap();
        assert_eq!(dir_book.page_count(), 2);
        assert_eq!(dir_book.read_page(0, &cancel).unwrap().dimensions, Some((80, 120)));

        if Path::new("/usr/bin/bsdtar").exists() {
            let tar_path = dir.path().join("vol.cbt");
            let status = Command::new("/usr/bin/bsdtar")
                .args([
                    "-cf",
                    tar_path.to_str().unwrap(),
                    "-C",
                    img_dir.to_str().unwrap(),
                    "001.png",
                    "002.png",
                ])
                .status()
                .unwrap();
            assert!(status.success());
            let tar_book = MangaBook::open(&tar_path, &cancel).unwrap();
            assert_eq!(tar_book.page_count(), 2);
        }
    }

    #[test]
    fn rejects_empty_and_corrupt_archives() {
        let dir = tempfile::tempdir().unwrap();
        let empty_zip = dir.path().join("empty.cbz");
        let file = File::create(&empty_zip).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        writer
            .start_file("readme.txt", SimpleFileOptions::default())
            .unwrap();
        writer.finish().unwrap();

        let cancel = CancellationToken::new();
        assert!(matches!(
            MangaBook::open(&empty_zip, &cancel),
            Err(MangaError::Empty)
        ));

        let corrupt = dir.path().join("corrupt.cbz");
        std::fs::write(&corrupt, b"not an archive at all").unwrap();
        assert!(matches!(
            MangaBook::open(&corrupt, &cancel),
            Err(MangaError::Archive(_))
        ));
    }
}
