//! Format-agnostic, thread-safe manga book reader over ZIP/CBZ, RAR/CBR,
//! 7z/CB7, TAR/CBT, and loose image directories.

use super::{
    CancellationToken, MangaError,
    archive::{
        ArchiveFormat, MangaSection, build_sections, decode_zip_entry_name, detect_format,
        guess_mime, image_dimensions_from_bytes, image_dimensions_from_file, is_manga_image_path,
        natural_cmp_path, normalize_archive_path, validate_safe_archive_path,
    },
};
use image::{ImageReader, codecs::jpeg::JpegEncoder};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    ffi::OsString,
    fs::{self, File},
    io::{BufReader, Cursor, ErrorKind, Read, Write},
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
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
const MAX_META_BYTES: u64 = 1024 * 1024;
const MAX_STDERR_BYTES: usize = 64 * 1024;
const MAX_CMD_OUTPUT_BYTES: usize = 16 * 1024 * 1024;
const RAR_WAIT_SLICE: Duration = Duration::from_millis(50);
const CMD_CANCEL_POLL: Duration = Duration::from_millis(25);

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
            ArchiveFormat::Tar => Self::open_tar_archive(path, stamp, cancel),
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

    fn finalize_dir_book(
        temp_dir: Arc<TempDir>,
        mut collected: Vec<(String, PathBuf)>,
        stamp: MangaSourceStamp,
    ) -> Result<Self, MangaError> {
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

    fn open_tar_archive(
        path: &Path,
        stamp: MangaSourceStamp,
        cancel: &CancellationToken,
    ) -> Result<Self, MangaError> {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        let temp_dir = Arc::new(tempfile::Builder::new().prefix("biblio-tar-").tempdir()?);
        let file = File::open(path)?;
        let mut reader = BufReader::new(file);
        let collected = extract_tar_stream(&mut reader, temp_dir.path(), cancel)?;
        Self::finalize_dir_book(temp_dir, collected, stamp)
    }

    fn open_external_archive(
        path: &Path,
        stamp: MangaSourceStamp,
        cancel: &CancellationToken,
    ) -> Result<Self, MangaError> {
        let temp_dir = Arc::new(tempfile::Builder::new().prefix("biblio-arc-").tempdir()?);
        let collected = extract_external_archive(path, temp_dir.path(), cancel)?;
        Self::finalize_dir_book(temp_dir, collected, stamp)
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

#[derive(Default)]
struct PaxMeta {
    path: Option<String>,
    size: Option<u64>,
    has_linkpath: bool,
}

fn read_exact_or_eof(
    reader: &mut dyn Read,
    buf: &mut [u8],
    cancel: &CancellationToken,
) -> Result<bool, MangaError> {
    let mut filled = 0;
    while filled < buf.len() {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        match reader.read(&mut buf[filled..]) {
            Ok(0) => {
                return if filled == 0 {
                    Ok(false)
                } else {
                    Err(MangaError::Archive("Unexpected EOF in tar stream".to_owned()))
                };
            }
            Ok(n) => filled += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(MangaError::Io(e)),
        }
    }
    Ok(true)
}

fn read_bytes_limited(
    reader: &mut dyn Read,
    len: u64,
    limit: u64,
    cancel: &CancellationToken,
) -> Result<Vec<u8>, MangaError> {
    if len > limit {
        return Err(MangaError::Archive(format!(
            "Archive metadata block exceeds limit ({len} > {limit} bytes)"
        )));
    }
    let mut out = vec![0u8; len as usize];
    let mut offset = 0;
    while offset < out.len() {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        match reader.read(&mut out[offset..]) {
            Ok(0) => {
                return Err(MangaError::Archive(
                    "Unexpected EOF reading tar entry".to_owned(),
                ));
            }
            Ok(n) => offset += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(MangaError::Io(e)),
        }
    }
    Ok(out)
}

fn discard_bytes(
    reader: &mut dyn Read,
    mut remaining: u64,
    cancel: &CancellationToken,
) -> Result<(), MangaError> {
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        let want = (remaining as usize).min(buf.len());
        match reader.read(&mut buf[..want]) {
            Ok(0) => {
                return Err(MangaError::Archive(
                    "Unexpected EOF skipping tar entry".to_owned(),
                ));
            }
            Ok(n) => remaining -= n as u64,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(MangaError::Io(e)),
        }
    }
    Ok(())
}

fn copy_to_file_cancellable(
    reader: &mut dyn Read,
    dest: &Path,
    mut remaining: u64,
    cancel: &CancellationToken,
) -> Result<(), MangaError> {
    let mut out = File::create(dest)?;
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        if cancel.is_cancelled() {
            return Err(MangaError::Cancelled);
        }
        let want = (remaining as usize).min(buf.len());
        match reader.read(&mut buf[..want]) {
            Ok(0) => {
                return Err(MangaError::Archive(
                    "Unexpected EOF extracting image entry".to_owned(),
                ));
            }
            Ok(n) => {
                out.write_all(&buf[..n])?;
                remaining -= n as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(MangaError::Io(e)),
        }
    }
    out.flush()?;
    Ok(())
}

fn pad_for(size: u64) -> u64 {
    (512 - (size % 512)) % 512
}

fn parse_octal(field: &[u8]) -> Result<u64, MangaError> {
    let end = field
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(field.len());
    let s = std::str::from_utf8(&field[..end])
        .map_err(|_| MangaError::Archive("Invalid octal field in tar header".to_owned()))?
        .trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8)
        .map_err(|_| MangaError::Archive(format!("Invalid tar octal number: {s}")))
}

fn parse_tar_size(field: &[u8]) -> Result<u64, MangaError> {
    if !field.is_empty() && (field[0] & 0x80) != 0 {
        if (field[0] & 0x40) != 0 {
            return Err(MangaError::Archive(
                "Negative base-256 size in tar header".to_owned(),
            ));
        }
        let mut val: u128 = u128::from(field[0] & 0x3f);
        for &b in &field[1..] {
            val = (val << 8) | u128::from(b);
        }
        return u64::try_from(val)
            .map_err(|_| MangaError::Archive("Tar entry size overflows u64".to_owned()));
    }
    parse_octal(field)
}

fn verify_tar_checksum(hdr: &[u8; 512]) -> Result<(), MangaError> {
    let stored = parse_octal(&hdr[148..156])?;
    let mut unsigned: u32 = 0;
    let mut signed: i32 = 0;
    for (idx, &b) in hdr.iter().enumerate() {
        let byte = if (148..156).contains(&idx) { b' ' } else { b };
        unsigned += u32::from(byte);
        signed += i32::from(byte as i8);
    }
    if u64::from(unsigned) == stored || i64::from(signed) == stored as i64 {
        Ok(())
    } else {
        Err(MangaError::Archive(
            "Invalid tar header checksum".to_owned(),
        ))
    }
}

fn slice_until_nul(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}

fn header_entry_name(hdr: &[u8; 512]) -> String {
    let name = String::from_utf8_lossy(slice_until_nul(&hdr[0..100]));
    if &hdr[257..263] == b"ustar\0" {
        let prefix = String::from_utf8_lossy(slice_until_nul(&hdr[345..500]));
        if !prefix.is_empty() {
            return format!("{prefix}/{name}");
        }
    }
    name.into_owned()
}

fn parse_pax_records(data: &[u8], out: &mut PaxMeta) -> Result<(), MangaError> {
    let mut i = 0;
    while i < data.len() {
        let Some(sp_rel) = data[i..].iter().position(|&b| b == b' ') else {
            return Err(MangaError::Archive("Malformed PAX extended header".to_owned()));
        };
        let sp = i + sp_rel;
        let len_str = std::str::from_utf8(&data[i..sp])
            .map_err(|_| MangaError::Archive("Invalid PAX record length".to_owned()))?;
        let rec_len: usize = len_str
            .parse()
            .map_err(|_| MangaError::Archive("Invalid PAX record length".to_owned()))?;
        if rec_len <= (sp - i) + 1 || i + rec_len > data.len() || data[i + rec_len - 1] != b'\n' {
            return Err(MangaError::Archive("Truncated PAX record".to_owned()));
        }
        let body = &data[sp + 1..i + rec_len - 1];
        if let Some(eq) = body.iter().position(|&b| b == b'=') {
            let key = &body[..eq];
            let val = &body[eq + 1..];
            if key == b"path" {
                out.path = Some(String::from_utf8_lossy(val).into_owned());
            } else if key == b"linkpath" {
                out.has_linkpath = true;
            } else if key == b"size"
                && let Ok(s) = std::str::from_utf8(val)
                && let Ok(sz) = s.parse::<u64>()
            {
                out.size = Some(sz);
            }
        }
        i += rec_len;
    }
    Ok(())
}

fn safe_image_ext(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "png"
    } else if lower.ends_with(".webp") {
        "webp"
    } else if lower.ends_with(".gif") {
        "gif"
    } else if lower.ends_with(".avif") {
        "avif"
    } else if lower.ends_with(".bmp") {
        "bmp"
    } else if lower.ends_with(".jpeg") {
        "jpeg"
    } else if lower.ends_with(".jpg") {
        "jpg"
    } else {
        "img"
    }
}

/// Reads a PAX/USTAR/GNU-tar byte stream, validating entry paths and rejecting
/// symlinks/hardlinks before writing allowed image payloads only to flat
/// generated filenames inside `temp_dir`.
fn extract_tar_stream(
    reader: &mut dyn Read,
    temp_dir: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<(String, PathBuf)>, MangaError> {
    let mut collected = Vec::new();
    let mut pax_global = PaxMeta::default();
    let mut pax_next = PaxMeta::default();
    let mut gnu_long_name: Option<String> = None;
    let mut seq = 0usize;

    while let Some(hdr) = {
        let mut block = [0u8; 512];
        if read_exact_or_eof(reader, &mut block, cancel)? {
            Some(block)
        } else {
            None
        }
    } {
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        verify_tar_checksum(&hdr)?;

        let typeflag = hdr[156];
        let hdr_size = parse_tar_size(&hdr[124..136])?;

        match typeflag {
            b'x' | b'X' => {
                let data = read_bytes_limited(reader, hdr_size, MAX_META_BYTES, cancel)?;
                discard_bytes(reader, pad_for(hdr_size), cancel)?;
                parse_pax_records(&data, &mut pax_next)?;
                continue;
            }
            b'g' => {
                let data = read_bytes_limited(reader, hdr_size, MAX_META_BYTES, cancel)?;
                discard_bytes(reader, pad_for(hdr_size), cancel)?;
                parse_pax_records(&data, &mut pax_global)?;
                continue;
            }
            b'L' => {
                let data = read_bytes_limited(reader, hdr_size, MAX_META_BYTES, cancel)?;
                discard_bytes(reader, pad_for(hdr_size), cancel)?;
                gnu_long_name = Some(String::from_utf8_lossy(slice_until_nul(&data)).into_owned());
                continue;
            }
            b'K' => {
                discard_bytes(reader, hdr_size + pad_for(hdr_size), cancel)?;
                continue;
            }
            _ => {}
        }

        let next_pax = std::mem::take(&mut pax_next);
        let next_gnu_name = gnu_long_name.take();
        let raw_path = next_pax
            .path
            .or_else(|| pax_global.path.clone())
            .or(next_gnu_name)
            .unwrap_or_else(|| header_entry_name(&hdr));
        let effective_size = next_pax.size.or(pax_global.size).unwrap_or(hdr_size);
        let has_linkpath = next_pax.has_linkpath || pax_global.has_linkpath;

        if matches!(typeflag, b'1' | b'2') || has_linkpath {
            return Err(MangaError::Archive(
                "Archive contains unsupported symlink or hardlink entry".to_owned(),
            ));
        }
        if matches!(typeflag, b'3' | b'4' | b'6') {
            return Err(MangaError::Archive(
                "Archive contains unsupported special entry".to_owned(),
            ));
        }

        if typeflag == b'5' {
            let _ = validate_safe_archive_path(&raw_path)?;
            discard_bytes(reader, effective_size + pad_for(effective_size), cancel)?;
            continue;
        }

        if matches!(typeflag, b'0' | 0 | b'7') {
            let normalized = validate_safe_archive_path(&raw_path)?;
            if !is_manga_image_path(&normalized) {
                discard_bytes(reader, effective_size + pad_for(effective_size), cancel)?;
                continue;
            }
            if effective_size > MAX_PAGE_BYTES {
                return Err(MangaError::Archive(format!(
                    "Page '{normalized}' exceeds size limit ({effective_size} bytes)"
                )));
            }
            seq += 1;
            let ext = safe_image_ext(&normalized);
            let dest = temp_dir.join(format!("p_{seq:06}.{ext}"));
            copy_to_file_cancellable(reader, &dest, effective_size, cancel)?;
            discard_bytes(reader, pad_for(effective_size), cancel)?;
            collected.push((normalized, dest));
        } else {
            discard_bytes(reader, effective_size + pad_for(effective_size), cancel)?;
        }
    }

    Ok(collected)
}

fn read_pipe_bounded(pipe: impl Read, limit: usize) -> Vec<u8> {
    let mut reader = BufReader::new(pipe);
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len() < limit {
                    let take = (limit - out.len()).min(n);
                    out.extend_from_slice(&buf[..take]);
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    out
}

enum CommandRunError {
    NotFound,
    Cancelled,
    Io(String),
}

fn run_cancellable_command(
    bin: &str,
    args: &[OsString],
    cancel: &CancellationToken,
) -> Result<Output, CommandRunError> {
    if cancel.is_cancelled() {
        return Err(CommandRunError::Cancelled);
    }
    let mut child = match Command::new(bin)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(CommandRunError::NotFound),
        Err(e) => return Err(CommandRunError::Io(format!("{bin}: {e}"))),
    };

    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();
    let out_thread =
        std::thread::spawn(move || stdout_pipe.map(|p| read_pipe_bounded(p, MAX_CMD_OUTPUT_BYTES)).unwrap_or_default());
    let err_thread =
        std::thread::spawn(move || stderr_pipe.map(|p| read_pipe_bounded(p, MAX_STDERR_BYTES)).unwrap_or_default());

    let status = loop {
        if cancel.is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            let _ = out_thread.join();
            let _ = err_thread.join();
            return Err(CommandRunError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(CMD_CANCEL_POLL),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = out_thread.join();
                let _ = err_thread.join();
                return Err(CommandRunError::Io(format!("{bin}: {e}")));
            }
        }
    };

    let stdout = out_thread.join().unwrap_or_default();
    let stderr = err_thread.join().unwrap_or_default();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

fn is_encrypted_output(stdout: &[u8], stderr: &[u8]) -> bool {
    let out_l = String::from_utf8_lossy(stdout).to_ascii_lowercase();
    let err_l = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    for text in [&out_l, &err_l] {
        if text.contains("passphrase")
            || text.contains("wrong password")
            || text.contains("can not open encrypted archive")
            || text.contains("encrypted")
        {
            return true;
        }
    }
    false
}

/// Validates every member in `7z l -slt` output before any disk extraction runs.
fn validate_7z_slt_listing(listing: &str) -> Result<usize, MangaError> {
    let mut saw_separator = false;
    let mut image_count = 0usize;
    let mut block: Vec<(&str, &str)> = Vec::new();

    let flush_block = |fields: &mut Vec<(&str, &str)>, images: &mut usize| -> Result<(), MangaError> {
        if fields.is_empty() {
            return Ok(());
        }
        let entries = std::mem::take(fields);
        let mut path: Option<&str> = None;
        let mut folder: Option<&str> = None;
        let mut size: Option<u64> = None;
        let mut attrs: Option<&str> = None;
        let mut mode: Option<&str> = None;
        let mut sym_link: Option<&str> = None;
        let mut hard_link: Option<&str> = None;
        let mut encrypted: Option<&str> = None;

        for (k, v) in entries {
            match k {
                "Path" => path = Some(v),
                "Folder" => folder = Some(v),
                "Size" => size = v.parse::<u64>().ok(),
                "Attributes" => attrs = Some(v),
                "Mode" => mode = Some(v),
                "Symbolic Link" => sym_link = Some(v),
                "Hard Link" => hard_link = Some(v),
                "Encrypted" => encrypted = Some(v),
                _ => {}
            }
        }

        let Some(raw_path) = path else {
            return Err(MangaError::Archive(
                "Malformed 7z listing entry without Path".to_owned(),
            ));
        };
        if sym_link.is_some_and(|s| !s.trim().is_empty())
            || hard_link.is_some_and(|s| !s.trim().is_empty())
            || attrs.is_some_and(|a| {
                a.contains('L') || a.split_whitespace().any(|t| t.len() >= 10 && t.starts_with('l'))
            })
            || mode.is_some_and(|m| m.trim_start().starts_with('l'))
        {
            return Err(MangaError::Archive(format!(
                "Archive contains unsupported link entry: {raw_path}"
            )));
        }

        let normalized = validate_safe_archive_path(raw_path)?;
        let is_dir = folder == Some("+")
            || attrs.is_some_and(|a| {
                a.split_whitespace()
                    .next()
                    .is_some_and(|first| first.starts_with('D'))
            });

        if !is_dir && is_manga_image_path(&normalized) {
            if encrypted == Some("+") {
                return Err(MangaError::Encrypted);
            }
            if let Some(sz) = size
                && sz > MAX_PAGE_BYTES
            {
                return Err(MangaError::Archive(format!(
                    "Page '{normalized}' exceeds size limit ({sz} bytes)"
                )));
            }
            *images += 1;
        }
        Ok(())
    };

    for line in listing.lines() {
        let trimmed = line.trim();
        if !saw_separator {
            if trimmed == "----------" {
                saw_separator = true;
            }
            continue;
        }
        if trimmed.is_empty() {
            flush_block(&mut block, &mut image_count)?;
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let key = k.trim();
            let val = v.strip_prefix(' ').unwrap_or(v);
            block.push((key, val));
        }
    }
    if saw_separator {
        flush_block(&mut block, &mut image_count)?;
    }

    if !saw_separator {
        return Err(MangaError::Archive(
            "Unexpected 7z archive listing output".to_owned(),
        ));
    }
    if image_count == 0 {
        return Err(MangaError::Empty);
    }
    Ok(image_count)
}

fn try_bsdtar_pax_stream(
    abs_archive: &Path,
    dest_dir: &Path,
    cancel: &CancellationToken,
) -> Option<Result<Vec<(String, PathBuf)>, MangaError>> {
    let bin = if Path::new("/usr/bin/bsdtar").exists() {
        "/usr/bin/bsdtar"
    } else {
        "bsdtar"
    };
    let mut at_arg = OsString::from("@");
    at_arg.push(abs_archive.as_os_str());
    let mut child = match Command::new(bin)
        .args([OsString::from("--format"), OsString::from("pax"), OsString::from("-cf"), OsString::from("-"), at_arg])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    {
        Ok(c) => c,
        Err(e) if e.kind() == ErrorKind::NotFound => return None,
        Err(e) => return Some(Err(MangaError::Archive(format!("{bin}: {e}")))),
    };

    let mut stdout = match child.stdout.take() {
        Some(s) => s,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return Some(Err(MangaError::Archive(
                "Missing bsdtar stdout stream".to_owned(),
            )));
        }
    };
    let stderr_pipe = child.stderr.take();
    let stderr_thread =
        std::thread::spawn(move || stderr_pipe.map(|p| read_pipe_bounded(p, MAX_STDERR_BYTES)).unwrap_or_default());

    let shared_child = Arc::new(Mutex::new(Some(child)));
    let watcher_child = Arc::clone(&shared_child);
    let done = Arc::new(AtomicBool::new(false));
    let watcher_done = Arc::clone(&done);
    let watcher_cancel = cancel.clone();
    let cancel_thread = std::thread::spawn(move || {
        while !watcher_done.load(Ordering::Acquire) {
            if watcher_cancel.is_cancelled() {
                if let Some(c) = watcher_child.lock().unwrap().as_mut() {
                    let _ = c.kill();
                }
                break;
            }
            std::thread::sleep(CMD_CANCEL_POLL);
        }
    });

    let extract_res = extract_tar_stream(&mut stdout, dest_dir, cancel);
    if extract_res.is_ok() {
        let mut drain = [0u8; 8192];
        while !cancel.is_cancelled() {
            match stdout.read(&mut drain) {
                Ok(0) => break,
                Ok(_) => continue,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    }
    drop(stdout);
    if (extract_res.is_err() || cancel.is_cancelled())
        && let Some(c) = shared_child.lock().unwrap().as_mut()
    {
        let _ = c.kill();
    }

    done.store(true, Ordering::Release);
    let _ = cancel_thread.join();

    let wait_res = shared_child
        .lock()
        .unwrap()
        .take()
        .expect("child present before wait")
        .wait();
    let stderr = stderr_thread.join().unwrap_or_default();

    if cancel.is_cancelled() {
        return Some(Err(MangaError::Cancelled));
    }
    if extract_res.is_err() && is_encrypted_output(&[], &stderr) {
        return Some(Err(MangaError::Encrypted));
    }
    match extract_res {
        Err(e) => return Some(Err(e)),
        Ok(collected) => match wait_res {
            Ok(status) if status.success() => Some(Ok(collected)),
            Ok(status) => {
                if is_encrypted_output(&[], &stderr) {
                    Some(Err(MangaError::Encrypted))
                } else {
                    Some(Err(MangaError::Archive(format!(
                        "{bin} exited with {status}: {}",
                        String::from_utf8_lossy(&stderr).trim()
                    ))))
                }
            }
            Err(e) => Some(Err(MangaError::Io(e))),
        },
    }
}

fn extract_external_archive(
    archive_path: &Path,
    dest_dir: &Path,
    cancel: &CancellationToken,
) -> Result<Vec<(String, PathBuf)>, MangaError> {
    if cancel.is_cancelled() {
        return Err(MangaError::Cancelled);
    }
    let abs_archive = archive_path.canonicalize()?;

    if let Some(res) = try_bsdtar_pax_stream(&abs_archive, dest_dir, cancel) {
        return res;
    }

    // `bsdtar` was unavailable; fall back to `7zz`/`7z` only after strict `-slt`
    // preflight validation (no symlinks/hardlinks/traversal), and never fall
    // through on a non-zero exit from a chosen binary.
    for bin in ["7zz", "7z"] {
        let list_args = vec![
            OsString::from("l"),
            OsString::from("-slt"),
            OsString::from("-p"),
            OsString::from("--"),
            abs_archive.as_os_str().to_os_string(),
        ];
        let listed = match run_cancellable_command(bin, &list_args, cancel) {
            Ok(out) => out,
            Err(CommandRunError::NotFound) => continue,
            Err(CommandRunError::Cancelled) => return Err(MangaError::Cancelled),
            Err(CommandRunError::Io(msg)) => return Err(MangaError::Archive(msg)),
        };

        if !listed.status.success() {
            if is_encrypted_output(&listed.stdout, &listed.stderr) {
                return Err(MangaError::Encrypted);
            }
            return Err(MangaError::Archive(format!(
                "{bin} exited with {}: {}",
                listed.status,
                String::from_utf8_lossy(&listed.stderr).trim()
            )));
        }

        if listed.stdout.len() >= MAX_CMD_OUTPUT_BYTES {
            return Err(MangaError::Archive(
                "Archive listing exceeded safety limit".to_owned(),
            ));
        }

        let listing_str = String::from_utf8_lossy(&listed.stdout);
        validate_7z_slt_listing(&listing_str)?;

        let mut out_arg = OsString::from("-o");
        out_arg.push(dest_dir.as_os_str());
        let extract_args = vec![
            OsString::from("x"),
            OsString::from("-p"),
            OsString::from("-aos"),
            OsString::from("-bd"),
            out_arg,
            OsString::from("--"),
            abs_archive.as_os_str().to_os_string(),
        ];
        let extracted = match run_cancellable_command(bin, &extract_args, cancel) {
            Ok(out) => out,
            Err(CommandRunError::NotFound) => {
                return Err(MangaError::Archive(format!("{bin} disappeared during extract")));
            }
            Err(CommandRunError::Cancelled) => return Err(MangaError::Cancelled),
            Err(CommandRunError::Io(msg)) => return Err(MangaError::Archive(msg)),
        };

        if !extracted.status.success() {
            if is_encrypted_output(&extracted.stdout, &extracted.stderr) {
                return Err(MangaError::Encrypted);
            }
            return Err(MangaError::Archive(format!(
                "{bin} exited with {}: {}",
                extracted.status,
                String::from_utf8_lossy(&extracted.stderr).trim()
            )));
        }

        let mut collected = Vec::new();
        collect_dir_images(dest_dir, dest_dir, &mut collected, cancel)?;
        return Ok(collected);
    }

    Err(MangaError::Archive(
        "No archive extractor (bsdtar / 7zz / 7z) found".to_owned(),
    ))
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

    enum TarTestKind<'a> {
        File(&'a [u8]),
        Symlink(&'a str),
        Hardlink(&'a str),
    }

    fn build_tar_archive(entries: &[(&str, TarTestKind<'_>)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (name, kind) in entries {
            let mut hdr = [0u8; 512];
            let name_bytes = name.as_bytes();
            let copy_len = name_bytes.len().min(100);
            hdr[..copy_len].copy_from_slice(&name_bytes[..copy_len]);
            hdr[100..108].copy_from_slice(b"0000644\0");
            hdr[108..116].copy_from_slice(b"0000000\0");
            hdr[116..124].copy_from_slice(b"0000000\0");
            let data: &[u8] = match kind {
                TarTestKind::File(d) => {
                    hdr[156] = b'0';
                    d
                }
                TarTestKind::Symlink(target) => {
                    hdr[156] = b'2';
                    let tb = target.as_bytes();
                    let l = tb.len().min(100);
                    hdr[157..157 + l].copy_from_slice(&tb[..l]);
                    &[]
                }
                TarTestKind::Hardlink(target) => {
                    hdr[156] = b'1';
                    let tb = target.as_bytes();
                    let l = tb.len().min(100);
                    hdr[157..157 + l].copy_from_slice(&tb[..l]);
                    &[]
                }
            };
            let size_str = format!("{:011o}\0", data.len());
            hdr[124..136].copy_from_slice(size_str.as_bytes());
            hdr[136..148].copy_from_slice(b"00000000000\0");
            hdr[148..156].copy_from_slice(b"        ");
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            let sum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
            let cksum = format!("{sum:06o}\0 ");
            hdr[148..156].copy_from_slice(cksum.as_bytes());
            out.extend_from_slice(&hdr);
            if !data.is_empty() {
                out.extend_from_slice(data);
                let rem = data.len() % 512;
                if rem != 0 {
                    out.resize(out.len() + (512 - rem), 0);
                }
            }
        }
        out.resize(out.len() + 1024, 0);
        out
    }

    #[test]
    fn opens_tar_and_7z_archives_safely_with_japanese_paths() {
        let dir = tempfile::tempdir().unwrap();
        let p1 = png_bytes(60, 90);
        let p2 = png_bytes(160, 90);
        let p3 = png_bytes(60, 90);

        let tar_path = dir.path().join("jp_manga.cbt");
        let tar_bytes = build_tar_archive(&[
            ("Vol1/第１話/001.png", TarTestKind::File(&p1)),
            ("Vol1/第１話/002.png", TarTestKind::File(&p2)),
            ("Vol1/第２話/001.png", TarTestKind::File(&p3)),
        ]);
        std::fs::write(&tar_path, tar_bytes).unwrap();

        let cancel = CancellationToken::new();
        let tar_book = MangaBook::open(&tar_path, &cancel).unwrap();
        assert_eq!(tar_book.page_count(), 3);
        assert_eq!(tar_book.sections().len(), 2);
        assert_eq!(tar_book.sections()[0].title, "第１話");
        assert_eq!(tar_book.sections()[1].title, "第２話");
        let loaded = tar_book.read_page(1, &cancel).unwrap();
        assert_eq!(loaded.dimensions, Some((160, 90)));

        if Path::new("/usr/bin/bsdtar").exists() {
            let src_dir = dir.path().join("src7z");
            std::fs::create_dir_all(src_dir.join("第１話")).unwrap();
            std::fs::create_dir_all(src_dir.join("第２話")).unwrap();
            std::fs::write(src_dir.join("第１話/001.png"), &p1).unwrap();
            std::fs::write(src_dir.join("第２話/001.png"), &p3).unwrap();
            let cb7_path = dir.path().join("vol.cb7");
            let status = Command::new("/usr/bin/bsdtar")
                .args([
                    "--format",
                    "7zip",
                    "-cf",
                    cb7_path.to_str().unwrap(),
                    "-C",
                    src_dir.to_str().unwrap(),
                    "第１話",
                    "第２話",
                ])
                .status()
                .unwrap();
            assert!(status.success());
            let book7z = MangaBook::open(&cb7_path, &cancel).unwrap();
            assert_eq!(book7z.page_count(), 2);
            assert_eq!(book7z.sections().len(), 2);
            assert_eq!(book7z.read_page(0, &cancel).unwrap().dimensions, Some((60, 90)));
        }
    }

    #[test]
    fn rejects_unsafe_tar_and_7z_entries() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("pwned.png");
        let img = png_bytes(40, 60);
        let cancel = CancellationToken::new();

        for (filename, entries) in [
            (
                "traversal.cbt",
                build_tar_archive(&[("../pwned.png", TarTestKind::File(&img))]),
            ),
            (
                "absolute.cbt",
                build_tar_archive(&[(outside.to_str().unwrap(), TarTestKind::File(&img))]),
            ),
            (
                "symlink.cbt",
                build_tar_archive(&[("link.png", TarTestKind::Symlink("/etc/passwd"))]),
            ),
            (
                "hardlink.cbt",
                build_tar_archive(&[("hlink.png", TarTestKind::Hardlink("../pwned.png"))]),
            ),
        ] {
            let p = dir.path().join(filename);
            std::fs::write(&p, entries).unwrap();
            assert!(
                matches!(MangaBook::open(&p, &cancel), Err(MangaError::Archive(_))),
                "{filename} must be rejected"
            );
            assert!(!outside.exists(), "{filename} wrote outside archive dir");
        }

        let p = dir.path().join("corrupt.cb7");
        std::fs::write(&p, b"7z\xBC\xAF\x27\x1Cnot-a-valid-7z").unwrap();
        assert!(
            matches!(MangaBook::open(&p, &cancel), Err(MangaError::Archive(_))),
            "corrupt .cb7 must fail cleanly"
        );

        let safe_slt = "\
----------
Path = ch1
Folder = +

Path = ch1/001.png
Size = 1024
Folder = -
Attributes = A -rw-r--r--
";
        assert_eq!(validate_7z_slt_listing(safe_slt).unwrap(), 1);

        for bad_slt in [
            "----------\nPath = ../evil.png\nSize = 10\n",
            "----------\nPath = /etc/passwd.png\nSize = 10\n",
            "----------\nPath = sym.png\nSymbolic Link = /etc/passwd\nSize = 10\n",
            "----------\nPath = hard.png\nHard Link = ../a\nSize = 10\n",
            "----------\nPath = link.png\nAttributes = L _ lrwxrwxrwx\nSize = 10\n",
        ] {
            assert!(
                matches!(
                    validate_7z_slt_listing(bad_slt),
                    Err(MangaError::Archive(_))
                ),
                "malicious -slt listing must be rejected:\n{bad_slt}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancels_external_command_and_terminates_child() {
        let cancel = CancellationToken::new();
        let bg = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            bg.cancel();
        });
        let started = std::time::Instant::now();
        let res = run_cancellable_command("/bin/sleep", &[OsString::from("30")], &cancel);
        assert!(matches!(res, Err(CommandRunError::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(3));
    }
}
