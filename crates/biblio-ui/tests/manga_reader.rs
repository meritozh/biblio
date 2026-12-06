//! The Manga Reader in the real window against temp profiles holding real
//! comic ZIP/CBZ archives: Japanese RTL double-page spreads, automatic wide
//! spread (見開き) isolation, cover offset (`o`), direction flip (`r`), mode
//! switching (`1`/`2`/`3`), position & override resume, Pages/Chapters panel,
//! Settings › Reader › Manga, remote downloads, external comic opener,
//! galgame `.zip` isolation, and corrupt archive error recovery.

use biblio_core::{
    Library,
    commands::{
        cache::{CopyState, ExternalOpener},
        category::category_create,
        file::create_replace::{file_create, file_get},
        schemas::schema_list,
        settings::settings_set,
    },
    manga_reader::store::{MangaOpener, MangaReaderState, MangaStore},
};
use biblio_ui::{import::state::filter_importable, reader::OpenServices};
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::watch;

const WAIT: Duration = Duration::from_secs(10);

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

fn adler32(data: &[u8]) -> u32 {
    let mut s1 = 1u32;
    let mut s2 = 0u32;
    for &b in data {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn png_chunk(tag: &[u8; 4], data: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let mut crc_input = Vec::with_capacity(4 + data.len());
    crc_input.extend_from_slice(tag);
    crc_input.extend_from_slice(data);
    out.extend_from_slice(&crc32_ieee(&crc_input).to_be_bytes());
}

/// Builds a valid uncompressed RGB PNG with exact `(width, height)` dimensions.
fn solid_png(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");

    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(b"IHDR", &ihdr, &mut out);

    let row_bytes = 1 + (width as usize) * 3;
    let mut raw = Vec::with_capacity(row_bytes * (height as usize));
    for _ in 0..height {
        raw.push(0);
        for _ in 0..width {
            raw.extend_from_slice(&rgb);
        }
    }

    let mut zlib = Vec::new();
    zlib.extend_from_slice(&[0x78, 0x01]);
    let mut offset = 0usize;
    while offset < raw.len() {
        let end = (offset + 65535).min(raw.len());
        let is_last = u8::from(end == raw.len());
        let block_len = (end - offset) as u16;
        zlib.push(is_last);
        zlib.extend_from_slice(&block_len.to_le_bytes());
        zlib.extend_from_slice(&(!block_len).to_le_bytes());
        zlib.extend_from_slice(&raw[offset..end]);
        offset = end;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());
    png_chunk(b"IDAT", &zlib, &mut out);
    png_chunk(b"IEND", &[], &mut out);
    out
}

/// Builds a valid stored ZIP archive from `(entry_name, bytes)` pairs.
fn stored_zip(entries: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let local_offset = out.len() as u32;
        let crc = crc32_ieee(data);
        let len = data.len() as u32;
        let name_len = name_bytes.len() as u16;

        // Local file header
        out.extend_from_slice(&0x0403_4B50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        out.extend_from_slice(&0u16.to_le_bytes()); // method = stored
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&name_len.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_bytes);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes()); // version made by
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed
        central.extend_from_slice(&0x0800u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x5421u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&len.to_le_bytes());
        central.extend_from_slice(&name_len.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&0u32.to_le_bytes()); // external attrs
        central.extend_from_slice(&local_offset.to_le_bytes());
        central.extend_from_slice(name_bytes);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    let count = entries.len() as u16;
    out.extend_from_slice(&central);

    // End of central directory
    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

fn with_db<T>(path: &Path, action: impl AsyncFnOnce(Library) -> T) -> T {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let out = runtime.block_on(async {
        let db = Library::open(path.to_owned(), |_, _| {}).await.unwrap();
        action(db).await
    });
    runtime.shutdown_timeout(Duration::from_secs(1));
    out
}

struct Comics {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    paths: Vec<(i64, PathBuf)>,
}

impl Comics {
    fn new(items: &[(&str, &str, Vec<u8>)]) -> Self {
        Self::with_schema("Comics", "comic", items)
    }

    fn with_schema(
        cat_name: &str,
        schema_slug: &str,
        items: &[(&str, &str, Vec<u8>)],
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let profile = dir.path().join("config");
        let storage = dir.path().join("storage");
        let sources = dir.path().join("sources");
        std::fs::create_dir(&storage).unwrap();
        std::fs::create_dir(&sources).unwrap();
        let paths = with_db(&profile, async |db| {
            settings_set(
                db.clone(),
                "storage_path".into(),
                storage.display().to_string(),
            )
            .await
            .unwrap();
            let category = category_create(
                db.clone(),
                cat_name.into(),
                None,
                schema_slug.into(),
                None,
            )
            .await
            .unwrap()
            .id;
            let mut out = Vec::new();
            for (title, filename, bytes) in items {
                let p = sources.join(filename);
                std::fs::write(&p, bytes).unwrap();
                let id = file_create(
                    db.clone(),
                    p.display().to_string(),
                    (*title).to_string(),
                    Some(category),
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
                .id;
                let stored_path = file_get(db.clone(), id).await.unwrap().path;
                out.push((id, stored_path.into()));
            }
            out
        });
        Self {
            _dir: dir,
            profile,
            paths,
        }
    }

    fn window(&self) -> Headless {
        self.window_with(|| {})
    }

    fn window_with(&self, setup: impl Fn() + Send + Sync + 'static) -> Headless {
        let root = biblio_ui::root_with(&self.profile, setup).unwrap();
        Headless::start(EngineConfig {
            viewport: size(px(1100.), px(760.)),
            ..EngineConfig::new(root)
        })
        .unwrap()
    }

    fn state(&self, index: usize) -> MangaReaderState {
        with_db(&self.profile, async |db| {
            MangaStore::new(db)
                .load(Some(self.paths[index].0))
                .await
                .unwrap()
        })
    }
}

fn click(w: &mut Headless, label: &str) -> Result<(), String> {
    let selector = format!("label:{label}");
    w.wait_for(&selector)?;
    w.press(&selector)
}

fn open(w: &mut Headless, title: &str) -> Result<(), String> {
    click(w, &format!("View {title}"))
}

fn back(w: &mut Headless) -> Result<(), String> {
    click(w, "Back to library")
}

fn until(w: &mut Headless, what: &str, done: impl Fn() -> bool) -> Result<(), String> {
    let deadline = std::time::Instant::now() + WAIT;
    while !done() {
        if std::time::Instant::now() > deadline {
            return Err(format!("{what} never happened"));
        }
        let _ = w.wait_until(what, Duration::from_millis(50), |_| false);
    }
    Ok(())
}

fn pause(w: &mut Headless) {
    let _ = w.wait_until("a moment passes", Duration::from_millis(350), |_| false);
}

#[test]
fn opens_comic_zip_from_library_and_returns_preserving_state() -> Result<(), String> {
    let zip = stored_zip(&[
        ("001.png", solid_png(60, 90, [200, 100, 80])),
        ("002.png", solid_png(60, 90, [80, 200, 100])),
    ]);
    let comics = Comics::new(&[("Yotsuba Vol 1", "yotsuba.cbz", zip)]);
    let mut w = comics.window();
    open(&mut w, "Yotsuba Vol 1")?;
    w.wait_for("id:manga-stage")?;
    w.wait_for("id:manga-page-1")?;
    w.wait_for("id:reader-toolbar >> text:Yotsuba Vol 1")?;
    assert!(
        !w.screen().matches("label:Category navigation")?,
        "the reader covers the sidebar"
    );

    back(&mut w)?;
    w.wait_for("label:View Yotsuba Vol 1")?;
    w.wait_for("label:Category navigation")?;
    assert!(!w.screen().matches("id:reader")?);

    open(&mut w, "Yotsuba Vol 1")?;
    w.wait_for("id:manga-page-1")?;
    w.press_key("mod+[")?;
    w.wait_for("label:View Yotsuba Vol 1")?;
    Ok(())
}

#[test]
fn japanese_rtl_double_page_spread_navigation_and_wide_spreads() -> Result<(), String> {
    // Pages 1..3 portrait (60x90), Page 4 wide spread (160x100), Pages 5..6 portrait (60x90).
    let zip = stored_zip(&[
        ("001.png", solid_png(60, 90, [220, 40, 40])),
        ("002.png", solid_png(60, 90, [40, 220, 40])),
        ("003.png", solid_png(60, 90, [40, 40, 220])),
        ("004.png", solid_png(160, 100, [220, 220, 40])),
        ("005.png", solid_png(60, 90, [220, 40, 220])),
        ("006.png", solid_png(60, 90, [40, 220, 220])),
    ]);
    let comics = Comics::new(&[("Doraemon 01", "doraemon.zip", zip)]);
    let mut w = comics.window();
    open(&mut w, "Doraemon 01")?;
    w.wait_for("id:manga-page-1")?;
    w.wait_for("id:manga-scrubber >> text:1 / 6")?;
    assert!(!w.screen().matches("id:manga-page-2")?, "cover shown solo");

    // In RTL mode, Left arrow turns forward to pages 2-3 (page 3 on left, page 2 on right).
    w.press_key("left")?;
    w.wait_for("id:manga-page-2")?;
    w.wait_for("id:manga-page-3")?;
    w.wait_for("id:manga-scrubber >> text:2–3 / 6")?;
    let track = w
        .screen()
        .layout("id:manga-scrubber-track")?
        .expect("scrubber track layout");
    let fill = w
        .screen()
        .layout("id:manga-scrubber-fill")?
        .expect("scrubber fill layout");
    assert!(
        fill.bounds.size.width.0 > 0.0
            && fill.bounds.size.width.0 < track.bounds.size.width.0 * 0.5,
        "scrubber fill width ({}) should be ~1/3 of track width ({})",
        fill.bounds.size.width.0,
        track.bounds.size.width.0
    );
    let p2_layout = w.screen().layout("id:manga-page-2")?.expect("page 2 layout");
    let p3_layout = w.screen().layout("id:manga-page-3")?.expect("page 3 layout");
    assert!(
        p3_layout.bounds.origin.x < p2_layout.bounds.origin.x,
        "in RTL mode, page 3 ({:?}) must appear to the left of page 2 ({:?})",
        p3_layout.bounds.origin.x,
        p2_layout.bounds.origin.x
    );

    // Next turn shows wide spread page 4 solo.
    w.press_key("left")?;
    w.wait_for("id:manga-page-4")?;
    w.wait_for("id:manga-scrubber >> text:4 / 6")?;
    assert!(!w.screen().matches("id:manga-page-3")?);
    assert!(!w.screen().matches("id:manga-page-5")?);

    // Next turn shows pages 5-6.
    w.press_key("left")?;
    w.wait_for("id:manga-page-5")?;
    w.wait_for("id:manga-page-6")?;
    w.wait_for("id:manga-scrubber >> text:5–6 / 6")?;

    // Right arrow goes back in RTL.
    w.press_key("right")?;
    w.wait_for("id:manga-page-4")?;
    w.press_key("right")?;
    w.wait_for("id:manga-page-2")?;
    w.wait_for("id:manga-page-3")?;

    // Toggle direction with 'r' -> switches to LTR; now page 2 is left of page 3.
    w.press_key("r")?;
    w.wait_for("id:reader-toolbar >> text:LTR")?;
    let p2_ltr = w.screen().layout("id:manga-page-2")?.expect("page 2 ltr");
    let p3_ltr = w.screen().layout("id:manga-page-3")?.expect("page 3 ltr");
    assert!(
        p2_ltr.bounds.origin.x < p3_ltr.bounds.origin.x,
        "in LTR mode, page 2 must appear to the left of page 3"
    );

    // In LTR, Left arrow goes back to page 1.
    w.press_key("left")?;
    w.wait_for("id:manga-page-1")?;

    // Toggle cover offset with 'o' -> page 1 pairs with page 2 as [1-2].
    w.press_key("o")?;
    w.wait_for("id:manga-page-2")?;
    w.wait_for("id:manga-scrubber >> text:1–2 / 6")?;
    Ok(())
}

#[test]
fn switches_between_single_double_and_vertical_modes() -> Result<(), String> {
    let zip = stored_zip(&[
        ("001.png", solid_png(60, 90, [100, 100, 100])),
        ("002.png", solid_png(60, 90, [120, 120, 120])),
        ("003.png", solid_png(60, 90, [140, 140, 140])),
    ]);
    let comics = Comics::new(&[("Modes", "modes.cbz", zip)]);
    let mut w = comics.window();
    open(&mut w, "Modes")?;
    w.wait_for("id:manga-page-1")?;

    // Move to spread 2-3, then press '1' for Single mode -> shows only page 2.
    w.press_key("left")?;
    w.wait_for("id:manga-page-2")?;
    w.wait_for("id:manga-page-3")?;
    w.press_key("1")?;
    w.wait_for("id:manga-scrubber >> text:2 / 3")?;
    assert!(!w.screen().matches("id:manga-page-3")?);

    // Press '3' for Vertical mode -> stays on page 2.
    w.press_key("3")?;
    w.wait_for("id:manga-page-2")?;

    // Press '2' to return to Double mode -> pages 2-3 paired again.
    w.press_key("2")?;
    w.wait_for("id:manga-page-2")?;
    w.wait_for("id:manga-page-3")?;
    Ok(())
}

#[test]
fn resumes_manga_page_and_book_overrides_across_reopen() -> Result<(), String> {
    let zip = stored_zip(&[
        ("001.png", solid_png(60, 90, [50, 50, 50])),
        ("002.png", solid_png(60, 90, [80, 80, 80])),
        ("003.png", solid_png(60, 90, [110, 110, 110])),
        ("004.png", solid_png(60, 90, [140, 140, 140])),
    ]);
    let comics = Comics::new(&[("Resume Manga", "resume.cbz", zip)]);
    {
        let (root, writes) = biblio_ui::root_with_reader_writes(&comics.profile).unwrap();
        let mut w = Headless::start(EngineConfig {
            viewport: size(px(1100.), px(760.)),
            ..EngineConfig::new(root)
        })
        .unwrap();
        open(&mut w, "Resume Manga")?;
        w.wait_for("id:manga-page-1")?;
        // Advance to 2-3, then toggle cover offset ('o') so spreads become [1-2], [3-4]
        w.press_key("left")?;
        w.wait_for("id:manga-page-2")?;
        w.press_key("o")?;
        w.wait_for("id:manga-scrubber >> text:1–2 / 4")?;
        // Advance to [3-4] via left arrow (RTL)
        w.press_key("left")?;
        w.wait_for("id:manga-page-3")?;
        w.wait_for("id:manga-page-4")?;
        back(&mut w)?;
        w.wait_for("label:View Resume Manga")?;
        drop(w);
        writes.drain().unwrap();
    }

    let saved = comics.state(0);
    assert_eq!(saved.effective_first_page_single(), false);
    assert_eq!(saved.book.as_ref().unwrap().page_index, 2);

    let mut w = comics.window();
    open(&mut w, "Resume Manga")?;
    w.wait_for("id:manga-page-3")?;
    w.wait_for("id:manga-page-4")?;
    w.wait_for("id:manga-scrubber >> text:3–4 / 4")?;
    Ok(())
}

#[test]
fn pages_panel_chapters_and_thumbnails_jump_to_page() -> Result<(), String> {
    let zip = stored_zip(&[
        ("Series/第1話/001.png", solid_png(60, 90, [200, 60, 60])),
        ("Series/第1話/002.png", solid_png(60, 90, [200, 90, 60])),
        ("Series/第2話/001.png", solid_png(60, 90, [60, 200, 60])),
        ("Series/第2話/002.png", solid_png(60, 90, [60, 200, 120])),
    ]);
    let comics = Comics::new(&[("Chapters Manga", "chapters.cbz", zip)]);
    let mut w = comics.window();
    open(&mut w, "Chapters Manga")?;
    w.wait_for("id:manga-page-1")?;

    click(&mut w, "Pages")?;
    w.wait_for("label:Thumbnails")?;
    w.wait_for("label:Chapters")?;
    click(&mut w, "Chapters")?;
    w.wait_for("label:第1話")?;
    w.wait_for("label:第2話")?;
    click(&mut w, "第2話")?;

    // 第2話 starts at page 3 (index 2). With cover solo, spread is [2-3] (page 2 & 3).
    w.wait_for("id:manga-page-3")?;

    // Switch back to Thumbnails and jump to page 1.
    click(&mut w, "Thumbnails")?;
    click(&mut w, "Go to page 1")?;
    w.wait_for("id:manga-page-1")?;
    w.wait_for("id:manga-scrubber >> text:1 / 4")?;

    // Toggle immersive HUD via 'h' and restore via Show controls button.
    w.press_key("h")?;
    w.wait_for("label:Show controls")?;
    assert!(!w.screen().matches("id:reader-toolbar")?);
    click(&mut w, "Show controls")?;
    w.wait_for("id:reader-toolbar")?;
    Ok(())
}

/// Builds a minimal valid RAR4 archive using stored (uncompressed) entries.
fn stored_rar4(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"Rar!\x1a\x07\x00");

    let mut main_hdr = Vec::new();
    main_hdr.push(0x73);
    main_hdr.extend_from_slice(&0u16.to_le_bytes());
    main_hdr.extend_from_slice(&13u16.to_le_bytes());
    main_hdr.extend_from_slice(&0u16.to_le_bytes());
    main_hdr.extend_from_slice(&0u32.to_le_bytes());
    let main_crc = (crc32_ieee(&main_hdr) & 0xFFFF) as u16;
    out.extend_from_slice(&main_crc.to_le_bytes());
    out.extend_from_slice(&main_hdr);

    for (name, data) in entries {
        let name_bytes = name.as_bytes();
        let head_size = (32 + name_bytes.len()) as u16;
        let data_len = data.len() as u32;
        let file_crc = crc32_ieee(data);

        let mut hdr = Vec::new();
        hdr.push(0x74);
        hdr.extend_from_slice(&0x8000u16.to_le_bytes());
        hdr.extend_from_slice(&head_size.to_le_bytes());
        hdr.extend_from_slice(&data_len.to_le_bytes());
        hdr.extend_from_slice(&data_len.to_le_bytes());
        hdr.push(2);
        hdr.extend_from_slice(&file_crc.to_le_bytes());
        hdr.extend_from_slice(&0x5421_0000u32.to_le_bytes());
        hdr.push(20);
        hdr.push(0x30);
        hdr.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        hdr.extend_from_slice(&0x20u32.to_le_bytes());
        hdr.extend_from_slice(name_bytes);

        let hdr_crc = (crc32_ieee(&hdr) & 0xFFFF) as u16;
        out.extend_from_slice(&hdr_crc.to_le_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(data);
    }

    let end_hdr = [0x7B, 0x00, 0x40, 0x07, 0x00];
    let end_crc = (crc32_ieee(&end_hdr) & 0xFFFF) as u16;
    out.extend_from_slice(&end_crc.to_le_bytes());
    out.extend_from_slice(&end_hdr);
    out
}

#[test]
fn opens_rar_cbr_archive_and_navigates_rtl_spreads() -> Result<(), String> {
    let p1 = solid_png(60, 90, [200, 120, 60]);
    let p2 = solid_png(60, 90, [60, 200, 120]);
    let p3 = solid_png(60, 90, [120, 60, 200]);
    let rar = stored_rar4(&[("002.png", &p2), ("001.png", &p1), ("003.png", &p3)]);
    let comics = Comics::new(&[("RAR Manga", "volume.cbr", rar)]);
    let mut w = comics.window();
    open(&mut w, "RAR Manga")?;
    w.wait_for("id:manga-page-1")?;
    w.press_key("left")?;
    w.wait_for("id:manga-page-2")?;
    w.wait_for("id:manga-page-3")?;
    w.wait_for("id:manga-scrubber >> text:2–3 / 3")?;
    Ok(())
}

fn stored_tar(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, data) in entries {
        let mut hdr = [0u8; 512];
        let nb = name.as_bytes();
        hdr[..nb.len()].copy_from_slice(nb);
        hdr[100..108].copy_from_slice(b"0000644\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        hdr[124..136].copy_from_slice(format!("{:011o}\0", data.len()).as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].copy_from_slice(b"        ");
        hdr[156] = b'0';
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let sum: u32 = hdr.iter().map(|&b| u32::from(b)).sum();
        hdr[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        out.extend_from_slice(&hdr);
        out.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            out.resize(out.len() + (512 - rem), 0);
        }
    }
    out.resize(out.len() + 1024, 0);
    out
}

#[test]
fn imports_and_opens_cbt_cb7_tar_comic_formats() -> Result<(), String> {
    let p1 = solid_png(60, 90, [200, 120, 60]);
    let p2 = solid_png(60, 90, [60, 200, 120]);
    let p3 = solid_png(60, 90, [120, 60, 200]);
    let tar = stored_tar(&[("002.png", &p2), ("001.png", &p1), ("003.png", &p3)]);
    let comics = Comics::new(&[("TAR Manga", "volume.cbt", tar)]);

    let schemas = with_db(&comics.profile, async |db| schema_list(db).await.unwrap());
    let (kept, _, skipped) = filter_importable(
        &schemas,
        vec![
            "/tmp/a.cb7".into(),
            "/tmp/b.cbt".into(),
            "/tmp/c.tar".into(),
        ],
        &Default::default(),
    );
    assert_eq!(skipped, 0);
    assert_eq!(kept.len(), 3);

    let mut w = comics.window();
    open(&mut w, "TAR Manga")?;
    w.wait_for("id:manga-page-1")?;
    w.press_key("left")?;
    w.wait_for("id:manga-page-2")?;
    w.wait_for("id:manga-page-3")?;
    w.wait_for("id:manga-scrubber >> text:2–3 / 3")?;
    Ok(())
}

struct Launcher(Arc<Mutex<Vec<(PathBuf, String)>>>);

impl ExternalOpener for Launcher {
    fn launch(&self, path: &Path, program: Option<&str>) -> Result<(), String> {
        self.0
            .lock()
            .unwrap()
            .push((path.to_owned(), program.unwrap_or_default().into()));
        Ok(())
    }
}

#[test]
fn settings_manga_tab_external_opener_remote_download_galgame_isolation_and_error_retry()
-> Result<(), String> {
    // 1. Corrupt archive error recovery + retry
    let corrupt_comics = Comics::new(&[("Broken", "broken.cbz", b"not a zip".to_vec())]);
    let mut w = corrupt_comics.window();
    open(&mut w, "Broken")?;
    w.wait_for("text:Could not open this manga")?;
    click(&mut w, "Retry")?;
    w.wait_for("text:Could not open this manga")?;
    w.press("id:reader-toolbar >> label:Back to library")?;
    w.wait_for("label:View Broken")?;
    drop(w);

    // 2. Galgame .zip isolation (never opens Manga Reader)
    let galgame_zip = stored_zip(&[("001.png", solid_png(60, 90, [10, 20, 30]))]);
    let games = Comics::with_schema("Games", "galgame", &[("MyGame", "game.zip", galgame_zip)]);
    let mut w = games.window();
    open(&mut w, "MyGame")?;
    pause(&mut w);
    assert!(!w.screen().matches("id:reader")?, "galgame zip must not open reader");
    drop(w);

    // 3. Remote download waiting + Settings > Reader > Manga external opener
    let zip = stored_zip(&[("001.png", solid_png(60, 90, [90, 140, 210]))]);
    let comics = Comics::new(&[("Remote Vol", "remote.cbz", zip)]);
    let path = comics.paths[0].1.clone();
    let (tx, _) = watch::channel(CopyState::Queued);
    let source = tx.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let requests = attempts.clone();
    let mut w = comics.window_with(move || {
        let source = source.clone();
        let requests = requests.clone();
        provide_context(OpenServices {
            readable: Rc::new(move |_, _| {
                requests.fetch_add(1, Ordering::SeqCst);
                let rx = source.subscribe();
                Box::pin(async move { Ok(rx) })
            }),
            ..Default::default()
        })
    });
    open(&mut w, "Remote Vol")?;
    w.wait_for("text:Download queued…")?;
    w.wait_for("id:reader-toolbar >> text:Remote Vol")?;
    tx.send_replace(CopyState::Downloading);
    w.wait_for("text:Downloading file…")?;
    tx.send_replace(CopyState::Ready(path.clone()));
    w.wait_for("id:manga-page-1")?;
    back(&mut w)?;
    w.wait_for("label:View Remote Vol")?;
    drop(w);
    assert_eq!(attempts.load(Ordering::SeqCst), 1);

    // Configure external comic app in Settings > Reader > Manga
    let calls = Arc::new(Mutex::new(Vec::new()));
    let launched = calls.clone();
    let mut w = comics.window_with(move || {
        provide_context(OpenServices {
            launcher: Rc::new(Launcher(launched.clone())),
            ..Default::default()
        })
    });
    click(&mut w, "Settings")?;
    w.wait_for("role:button[Reader]")?;
    w.press("role:button[Reader]")?;
    w.wait_for("label:Manga")?;
    click(&mut w, "Manga")?;
    w.wait_for("label:External comic app")?;
    click(&mut w, "External comic app")?;
    w.type_text("label:Comic application name or path", "YACReader")?;
    click(&mut w, "Save external comic application")?;
    click(&mut w, "Close")?;

    open(&mut w, "Remote Vol")?;
    until(&mut w, "external comic app launches", || {
        calls.lock().unwrap().len() == 1
    })?;
    assert!(!w.screen().matches("id:reader")?);
    assert_eq!(
        *calls.lock().unwrap(),
        vec![(path, "YACReader".into())]
    );
    drop(w);
    assert_eq!(
        comics.state(0).prefs.opener,
        MangaOpener::External("YACReader".into())
    );
    Ok(())
}
