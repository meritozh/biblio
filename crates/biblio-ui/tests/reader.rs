//! The Text Reader in the real window, on temp profiles holding TXT files
//! the tests write: opening from the library and back, resuming, the
//! outline, find, chapter rules, encodings, and the Settings section.

use biblio_core::{
    Library,
    commands::{
        cache::CopyState,
        category::category_for_slug,
        file::create_replace::{file_create, file_get},
        settings::settings_set,
    },
    text_reader::{
        CancellationToken,
        book::{Encoding, ReadingPosition, TextBook},
        rules,
        store::{BookEdit, BookRule, DefaultRule, ReaderState, ReaderStore},
    },
};
use biblio_ui::reader::{FontFamilies, OpenServices, Scanner};
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use std::{
    fs::File,
    io::{BufWriter, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};
use tokio::sync::watch;

const WAIT: Duration = Duration::from_secs(10);

struct Books {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    /// Each book's id and its path in storage.
    paths: Vec<(i64, PathBuf)>,
}

impl Books {
    /// A profile with one "Novels" category holding `books` (name, bytes).
    fn new(books: &[(&str, &[u8])]) -> Self {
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
            let category = category_for_slug(db.clone(), "novel".into())
                .await
                .unwrap()
                .id;
            let mut out = Vec::new();
            for (name, content) in books {
                let p = sources.join(format!("{name}.txt"));
                std::fs::write(&p, content).unwrap();
                let id = file_create(
                    db.clone(),
                    p.display().to_string(),
                    name.to_string(),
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
                let p = file_get(db.clone(), id).await.unwrap().path;
                out.push((id, p.into()));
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

    fn window_with_text_engine<M, F>(&self, text_engine: F) -> Headless
    where
        M: nsh_core::TextEngine + 'static,
        F: FnOnce() -> M + Send + 'static,
    {
        let root = biblio_ui::root(&self.profile).unwrap();
        Headless::start_with_text_engine(
            EngineConfig {
                viewport: size(px(1100.), px(760.)),
                ..EngineConfig::new(root)
            },
            text_engine,
        )
        .unwrap()
    }

    fn state(&self, book: usize) -> ReaderState {
        with_db(&self.profile, async |db| {
            ReaderStore::new(db)
                .load(Some(self.paths[book].0))
                .await
                .unwrap()
        })
    }

    fn saved(&self, book: usize) -> Option<ReadingPosition> {
        self.state(book).book?.checkpoint.map(|c| c.at)
    }

    /// Waits for the store to hold what `done` accepts (writes land after
    /// the window that made them is gone).
    fn eventually(&self, what: &str, done: impl Fn(&ReaderState) -> bool) -> ReaderState {
        let deadline = std::time::Instant::now() + WAIT;
        loop {
            let state = self.state(0);
            if done(&state) {
                return state;
            }
            assert!(std::time::Instant::now() < deadline, "{what}: {state:?}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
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

fn click(w: &mut Headless, label: &str) -> Result<(), String> {
    let selector = format!("label:{label}");
    w.wait_for(&selector)?;
    w.press(&selector)
}

fn toc_item(title: &str) -> String {
    format!("label:Table of contents >> role:button[{title}]")
}

fn click_toc(w: &mut Headless, title: &str) -> Result<(), String> {
    let selector = toc_item(title);
    w.wait_for(&selector)?;
    w.press(&selector)
}

/// Presses the book's card in the library.
fn open(w: &mut Headless, name: &str) -> Result<(), String> {
    click(w, &format!("View {name}"))
}

/// Lets the window run a moment (a late result would show by then).
fn pause(w: &mut Headless) {
    let _ = w.wait_until("a moment passes", Duration::from_millis(400), |_| false);
}

fn back(w: &mut Headless) -> Result<(), String> {
    click(w, "Back to library")
}

#[test]
fn opens_from_the_library_and_returns_to_it() -> Result<(), String> {
    let books = Books::new(&[
        ("Night Train", b"The train departed."),
        ("Other", b"Another book."),
    ]);
    let mut w = books.window();
    open(&mut w, "Night Train")?;
    w.wait_for("id:reader-viewport >> label:The train departed.")?;
    w.wait_for("id:reader-toolbar >> text:Night Train")?;
    assert!(
        !w.screen().matches("label:Category navigation")?,
        "the reader covers the sidebar"
    );
    back(&mut w)?;
    w.wait_for("label:View Night Train")?;
    w.wait_for("label:Category navigation")?;
    assert!(!w.screen().matches("id:reader")?);
    // mod+[ goes back too.
    open(&mut w, "Other")?;
    w.wait_for("label:Another book.")?;
    w.press_key("mod+[")?;
    w.wait_for("label:View Other")?;
    Ok(())
}

#[test]
fn returning_keeps_the_library_scroll_and_selection_only_selects() -> Result<(), String> {
    let names: Vec<String> = (0..60).map(|i| format!("Book {i:02}")).collect();
    let books: Vec<(&str, &[u8])> = names
        .iter()
        .map(|n| (n.as_str(), b"Some text." as &[u8]))
        .collect();
    let books = Books::new(&books);
    let mut w = books.window();
    w.wait_for("label:View Book 00")?;
    w.scroll("label:View Book 00", px(2400.))?;
    w.wait_for_gone("label:View Book 00", WAIT)?;
    let shown = w
        .screen()
        .texts()
        .iter()
        .find_map(|t| t.strip_prefix("Book ").map(|n| format!("Book {n}")))
        .ok_or("no card on screen")?;
    open(&mut w, &shown)?;
    w.wait_for("label:Some text.")?;
    back(&mut w)?;
    // The grid shows the same rows again (give or take one).
    let index: usize = shown[5..].parse().unwrap();
    w.wait_until("the library where it was", WAIT, |s| {
        (index.saturating_sub(5)..index + 10).any(|i| {
            s.matches(&format!("label:View Book {i:02}"))
                .unwrap_or(false)
        })
    })?;
    assert!(!w.screen().matches("label:View Book 00")?, "still scrolled");

    // In selection mode a click only selects.
    w.press("role:button[Select]")?;
    w.wait_for("text:Select files")?;
    click(&mut w, &format!("Toggle selection of {shown}"))?;
    w.wait_for("text:1 file selected")?;
    pause(&mut w);
    assert!(!w.screen().matches("id:reader")?);
    Ok(())
}

#[test]
fn resumes_at_the_saved_paragraph_after_reopening_the_app() -> Result<(), String> {
    let content = (0..600)
        .map(|n| format!("Passage {n:04} with a sentence that can wrap across the window.\n"))
        .collect::<String>();
    let books = Books::new(&[("Book", content.as_bytes())]);
    let mut w = books.window();
    open(&mut w, "Book")?;
    w.wait_for("id:reader-viewport")?;
    w.wait_for("label:/^Passage 0000/")?;
    w.press("label:Book text")?;
    for _ in 0..5 {
        w.press_key("pagedown")?;
    }
    w.wait_for_gone("label:/^Passage 0000/", WAIT)?;
    drop(w);
    let at = books
        .eventually("a position past the first screens", |s| {
            s.book
                .as_ref()
                .and_then(|b| b.checkpoint.as_ref())
                .is_some_and(|c| c.at.paragraph > 1000)
        })
        .book
        .unwrap()
        .checkpoint
        .unwrap()
        .at;
    let line = content[at.paragraph as usize..].lines().next().unwrap();

    let mut w = books.window();
    open(&mut w, "Book")?;
    w.wait_for(&format!("id:reader-viewport >> label:{line}"))?;
    // A narrower window reflows the text around the same passage.
    w.set_viewport(size(px(680.), px(720.)))?;
    w.wait_for(&format!("id:reader-viewport >> label:{line}"))?;
    drop(w);
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(books.saved(0).map(|a| a.paragraph), Some(at.paragraph));
    Ok(())
}

fn journey() -> String {
    let mut source = String::from("序言\n");
    for (n, title) in [(1, "第一章 山行"), (2, "第二章 渡口"), (3, "第三章 归途")] {
        source.push_str(title);
        source.push('\n');
        for i in 0..400 {
            source.push_str(&format!(
                "段落{n}-{i:03}。清晨的雨落在石阶上，他收起书卷，向渡口走去。\n"
            ));
        }
    }
    source
}

#[test]
fn jumps_through_the_outline_of_chinese_chapters() -> Result<(), String> {
    let source = journey();
    let books = Books::new(&[("Journey", source.as_bytes())]);
    let mut w = books.window();
    open(&mut w, "Journey")?;
    w.wait_for("label:序言")?;
    w.wait_for("text:3 chapters")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("扉页"))?;
    click_toc(&mut w, "第三章 归途")?;
    w.wait_for("id:reader-viewport >> text:第三章 归途")?;
    w.wait_for("id:reader-viewport >> label:/^段落3-000/")?;
    w.wait_until("the heading is set larger and bolder", WAIT, |s| {
        let title = s.span_style("id:reader-viewport >> text:第三章 归途");
        let body = s.span_style("id:reader-viewport >> text:/段落3-000/");
        matches!((title, body), (Ok(t), Ok(b)) if t.font_size > b.font_size && t.font_weight > b.font_weight)
    })?;
    // Back to the text before the first chapter.
    click_toc(&mut w, "扉页")?;
    w.wait_for("id:reader-viewport >> label:序言")?;
    Ok(())
}

#[test]
fn finds_next_and_previous_across_windows() -> Result<(), String> {
    let mut contents = "ordinary line\n".repeat(2047);
    contents.push_str("left needle here\n");
    contents.push_str(&"ordinary line\n".repeat(30000));
    contents.push_str("right needle here\n");
    contents.push_str(&"last line\n".repeat(50));
    let books = Books::new(&[("Book", contents.as_bytes())]);
    let mut w = books.window();
    open(&mut w, "Book")?;
    w.wait_for("id:reader-viewport")?;
    w.press_key("mod+f")?;
    w.wait_for("label:Find text")?;
    w.type_text("label:Find text", "needle")?;
    for (action, line) in [
        (None, "left needle here"),
        (Some("Next match"), "right needle here"),
        (Some("Previous match"), "left needle here"),
        (Some("Previous match"), "right needle here"),
    ] {
        if let Some(name) = action {
            click(&mut w, name)?;
        }
        w.wait_until(&format!("{line} highlighted"), WAIT, |screen| {
            screen
                .span_style(&format!("label:{line} >> text:needle"))
                .is_ok_and(|s| s.background.is_some())
        })?;
    }
    w.clear("label:Find text")?;
    w.wait_until("no highlight", WAIT, |screen| {
        screen
            .span_style("label:right needle here >> text:needle")
            .map_or(true, |s| s.background.is_none())
    })?;
    click(&mut w, "Close find")?;
    w.wait_for_gone("label:Find text", WAIT)?;
    Ok(())
}

fn rules_dialog(w: &mut Headless) -> Result<(), String> {
    click(w, "Reading settings")?;
    w.wait_for("role:button[Chapter rules]")?;
    w.press("role:button[Chapter rules]")?;
    w.wait_for("label:New rule")
}

#[test]
fn previews_a_rule_then_applies_it_to_the_book() -> Result<(), String> {
    let books = Books::new(&[("Book", b"Intro\nChapter 1\nDogs\n1\nCat\n2\nB")]);
    let mut w = books.window();
    open(&mut w, "Book")?;
    w.wait_for("text:1 chapter")?;
    rules_dialog(&mut w)?;
    w.wait_for("text:Detected · English chapters")?;
    click(&mut w, "Numbers only")?;
    w.wait_for("text:Preview · 2 chapters")?;
    w.wait_for("label:Preview contents >> text:1")?;
    // Cancelling the preview keeps the outline.
    click(&mut w, "Cancel selection")?;
    click(&mut w, "Close chapter rules")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("Chapter 1"))?;
    rules_dialog(&mut w)?;
    click(&mut w, "Numbers only")?;
    w.wait_for("text:Preview · 2 chapters")?;
    click(&mut w, "Apply to this book")?;
    w.wait_for("text:Default · Auto-detect   This book · Numbers only")?;
    click(&mut w, "Close chapter rules")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("2"))?;
    drop(w);
    let saved = books.eventually("the book's rule", |s| {
        s.book.as_ref().is_some_and(|b| b.rule != BookRule::Inherit)
    });
    assert_eq!(saved.book.unwrap().rule, BookRule::Fixed("digits".into()));
    assert_eq!(saved.default_rule, DefaultRule::Auto);
    Ok(())
}

#[test]
fn creates_tests_applies_and_deletes_a_template_rule() -> Result<(), String> {
    let books = Books::new(&[("Book", b"Volume 1\nAct 1\nA\nAct 2\nB\nChapter 1\nC")]);
    let mut w = books.window();
    open(&mut w, "Book")?;
    w.wait_for("text:1 chapter")?;
    rules_dialog(&mut w)?;
    click(&mut w, "New rule")?;
    w.type_text("label:Rule name", "Acts")?;
    w.type_text("label:Chapter expression", "Act ")?;
    click(&mut w, "{序号}")?;
    assert_eq!(
        w.screen().input_text("label:Chapter expression")?,
        Some("Act {序号}")
    );
    w.type_text("label:Volume expression", "Volume ")?;
    click(&mut w, "{序号}")?;
    for (sample, result) in [
        ("Act 1", "Chapter"),
        ("Volume 9", "Volume"),
        ("Words", "No match"),
    ] {
        w.clear("label:Example heading")?;
        w.type_text("label:Example heading", sample)?;
        click(&mut w, "Test example")?;
        w.wait_for(&format!("text:Example · {result}"))?;
    }
    click(&mut w, "Save rule")?;
    w.wait_for("text:Preview · 2 chapters")?;
    click(&mut w, "Apply to this book")?;
    w.wait_for("text:Default · Auto-detect   This book · Acts")?;
    click(&mut w, "Close chapter rules")?;
    w.wait_for("text:2 chapters")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("Volume 1"))?;
    // The chapter runs to the next heading of this rule.
    w.wait_for(&toc_item("Act 2"))?;

    // Deleting it returns the book to the global default.
    rules_dialog(&mut w)?;
    click(&mut w, "Acts")?;
    click(&mut w, "Delete rule")?;
    w.wait_for("text:Default · Auto-detect   This book · Auto-detect")?;
    click(&mut w, "Close chapter rules")?;
    w.wait_for("text:1 chapter")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("Chapter 1"))?;
    drop(w);
    let state = books.eventually("the rule gone", |s| {
        s.book.as_ref().is_some_and(|b| b.rule == BookRule::Inherit)
            && s.rules.iter().all(|r| r.draft.name != "Acts")
    });
    assert_eq!(state.default_rule, DefaultRule::Auto);
    Ok(())
}

/// "第一章 山行\n清晨的雨落在石阶上。\n第二章 渡口\n他收起书卷，向渡口走去。\n" in GBK.
const GBK_BOOK: &[u8] = b"\xb5\xda\xd2\xbb\xd5\xc2 \xc9\xbd\xd0\xd0\n\xc7\xe5\xb3\xbf\xb5\xc4\xd3\xea\xc2\xe4\xd4\xda\xca\xaf\xbd\xd7\xc9\xcf\xa1\xa3\n\xb5\xda\xb6\xfe\xd5\xc2 \xb6\xc9\xbf\xda\n\xcb\xfb\xca\xd5\xc6\xf0\xca\xe9\xbe\xed\xa3\xac\xcf\xf2\xb6\xc9\xbf\xda\xd7\xdf\xc8\xa5\xa1\xa3\n";

#[test]
fn previews_and_applies_an_encoding_override() -> Result<(), String> {
    let books = Books::new(&[("GBK", GBK_BOOK)]);
    // A wrong saved override shows mojibake until it is corrected.
    with_db(&books.profile, async |db| {
        ReaderStore::new(db)
            .edit_book(books.paths[0].0, BookEdit::Encoding(Some(Encoding::Utf8)))
            .await
            .unwrap()
    });
    let mut w = books.window();
    open(&mut w, "GBK")?;
    w.wait_for("id:reader-viewport")?;
    assert!(!w.shows("清晨的雨落在石阶上。"));
    click(&mut w, "Reading settings")?;
    click(&mut w, "Book encoding")?;
    w.wait_for("text:Current encoding · UTF-8")?;
    click(&mut w, "GBK")?;
    w.wait_for("text:/清晨的雨落在石阶上/")?;
    // Cancel keeps the book as it was.
    click(&mut w, "Cancel encoding")?;
    w.wait_for_gone("label:Confirm encoding", WAIT)?;
    assert!(!w.shows("清晨的雨落在石阶上。"));
    click(&mut w, "Book encoding")?;
    click(&mut w, "GBK")?;
    w.wait_for("text:/清晨的雨落在石阶上/")?;
    click(&mut w, "Confirm encoding")?;
    w.wait_for("id:reader-viewport >> label:清晨的雨落在石阶上。")?;
    w.wait_for("text:2 chapters")?;
    drop(w);
    let state = books.eventually("the encoding saved", |s| {
        s.book
            .as_ref()
            .is_some_and(|b| b.encoding == Some(Encoding::Gbk))
    });
    assert!(state.book.is_some());
    assert_eq!(std::fs::read(&books.paths[0].1).unwrap(), GBK_BOOK);
    Ok(())
}

#[test]
fn opens_a_gbk_book_with_chinese_chapters_by_detection() -> Result<(), String> {
    let books = Books::new(&[("GBK", GBK_BOOK)]);
    let mut w = books.window();
    open(&mut w, "GBK")?;
    w.wait_for("id:reader-viewport >> label:清晨的雨落在石阶上。")?;
    w.wait_for("text:2 chapters")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("第二章 渡口"))?;
    Ok(())
}

fn settings_reader(w: &mut Headless) -> Result<(), String> {
    click(w, "Settings")?;
    w.wait_for("role:button[Reader]")?;
    w.press("role:button[Reader]")?;
    w.wait_for("label:Reset typography")
}

#[test]
fn settings_and_the_reader_share_the_reading_preferences() -> Result<(), String> {
    let books = Books::new(&[("Book", b"Start\n\n  \n\t\n  Line with indent\nMarker\n")]);
    let mut w = books
        .window_with(|| provide_context(FontFamilies(vec!["Test Reader Serif".into()].into())));
    settings_reader(&mut w)?;
    assert!(!w.screen().matches("label:External application")?);
    click(&mut w, "Font family")?;
    w.press("text:Test Reader Serif")?;
    click(&mut w, "Increase font size")?;
    w.wait_for("text:19 pt")?;
    click(&mut w, "Increase line height")?;
    w.wait_for("text:1.7×")?;
    click(&mut w, "Refine paragraphs")?;
    click(&mut w, "Close")?;
    open(&mut w, "Book")?;
    w.wait_for("text:  Line with indent")?;
    w.wait_until("the Settings typography reaches the reader", WAIT, |s| {
        s.span_style("text:/^Start$/").is_ok_and(|style| {
            style.font_size == px(19.)
                && style.line_height == px(19. * 1.7)
                && style
                    .font_family
                    .as_ref()
                    .is_some_and(|f| f.name().as_ref() == "Test Reader Serif")
        })
    })?;
    assert!(w.screen().texts().contains(&"\t"), "blank lines kept");
    // A change in the reader reaches Settings.
    click(&mut w, "Reading settings")?;
    click(&mut w, "Increase font size")?;
    w.wait_until("the book enlarges", WAIT, |s| {
        s.span_style("text:/^Start$/")
            .is_ok_and(|style| style.font_size == px(20.))
    })?;
    click(&mut w, "Refine paragraphs")?;
    w.wait_until("blank lines removed", WAIT, |s| {
        !s.texts().contains(&"\t") && !s.texts().contains(&" ")
    })?;
    back(&mut w)?;
    settings_reader(&mut w)?;
    w.wait_for("text:20 pt")?;
    click(&mut w, "Reset typography")?;
    w.wait_for("text:18 pt")?;
    click(&mut w, "Close")?;
    drop(w);
    let state = books.eventually("defaults restored", |s| {
        s.typography.size == 18. && s.typography.family.is_none()
    });
    assert!(state.collapse_blanks, "reset keeps Refine paragraphs");
    Ok(())
}

#[test]
fn a_remote_book_waits_for_its_download_retries_and_goes_back() -> Result<(), String> {
    let books = Books::new(&[("Book", b"Downloaded words")]);
    let path = books.paths[0].1.clone();
    let (tx, _) = watch::channel(CopyState::Queued);
    let source = tx.clone();
    let attempts = Arc::new(AtomicUsize::new(0));
    let requests = attempts.clone();
    let mut w = books.window_with(move || {
        let source = source.clone();
        let requests = requests.clone();
        provide_context(OpenServices {
            readable: Rc::new(move |_, _| {
                requests.fetch_add(1, Ordering::SeqCst);
                let rx = source.subscribe();
                Box::pin(async move { Ok(rx) })
            }),
        })
    });
    open(&mut w, "Book")?;
    w.wait_for("text:Download queued…")?;
    w.wait_for("id:reader-toolbar >> text:Book")?;
    tx.send_replace(CopyState::Failed("Provider unavailable".into()));
    w.wait_for("text:Provider unavailable")?;
    tx.send_replace(CopyState::Downloading);
    click(&mut w, "Retry")?;
    w.wait_for("text:Downloading file…")?;
    // Leaving abandons the open; a late copy does not bring it back.
    back(&mut w)?;
    w.wait_for("label:View Book")?;
    tx.send_replace(CopyState::Ready(path.clone()));
    pause(&mut w);
    assert!(!w.screen().matches("id:reader")?);
    open(&mut w, "Book")?;
    w.wait_for("label:Downloaded words")?;
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    Ok(())
}

/// Writes 50 MiB of numbered passages, with marks at the start and at
/// 32 MiB.
fn write_sample(path: &Path) -> std::io::Result<()> {
    const SIZE: u64 = 50 * 1024 * 1024;
    let mut file = BufWriter::new(File::create(path)?);
    for i in 0..SIZE / 128 {
        let line = format!(
            "Passage {i:06} | The ferry crosses the river. On the eastern bank, the keeper counts the lights."
        );
        writeln!(file, "{line:<127}")?;
    }
    for (at, text) in [
        (0, "First book begins\nChapter 1\n"),
        (MIDDLE, "Lower half begins\nChapter 2\n"),
    ] {
        file.seek(SeekFrom::Start(at))?;
        file.write_all(text.as_bytes())?;
    }
    file.flush()
}

const MIDDLE: u64 = 32 * 1024 * 1024;

#[test]
fn reads_scrolls_and_leaves_while_the_outline_of_50_mib_is_blocked() -> Result<(), String> {
    let books = Books::new(&[("Long", b""), ("Short", b"Chapter 1\nSecond book")]);
    let path = books.paths[0].1.clone();
    write_sample(&path).unwrap();
    let book = TextBook::open(File::open(&path).unwrap(), None, &CancellationToken::new()).unwrap();
    let checkpoint = book.checkpoint(ReadingPosition {
        paragraph: MIDDLE,
        restart: MIDDLE,
    });
    with_db(&books.profile, async |db| {
        ReaderStore::new(db)
            .edit_book(books.paths[0].0, BookEdit::Position(checkpoint))
            .await
            .unwrap()
    });
    // The first survey waits at the gate until the test releases it.
    let (started, started_rx) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    let (finished, finished_rx) = mpsc::channel();
    let gate = Arc::new(Mutex::new(gate));
    let first = Arc::new(AtomicUsize::new(0));
    let mut w = books.window_with(move || {
        let (first, started, gate, finished) = (
            first.clone(),
            started.clone(),
            gate.clone(),
            finished.clone(),
        );
        provide_context(Scanner(Arc::new(move |book, rules, stop| {
            if first.fetch_add(1, Ordering::SeqCst) == 0 {
                started.send(()).unwrap();
                let _ = gate.lock().unwrap().recv_timeout(Duration::from_secs(25));
                finished.send(stop.is_cancelled()).ok();
                Err("abandoned outline".into())
            } else {
                rules::survey(book, rules, stop).map_err(|e| e.to_string())
            }
        })));
    });
    open(&mut w, "Long")?;
    w.wait_for("label:Lower half begins")?;
    started_rx.recv_timeout(WAIT).unwrap();
    w.wait_for("text:Scanning chapters…")?;
    w.press("label:Book text")?;
    w.press_key("space")?;
    pause(&mut w);
    w.press_key("mod+[")?;
    w.wait_for("label:View Short")?;
    open(&mut w, "Short")?;
    w.wait_for("label:Second book")?;
    release.send(()).unwrap();
    assert!(
        finished_rx.recv_timeout(WAIT).unwrap(),
        "old scan cancelled"
    );
    w.wait_for("text:1 chapter")?;
    assert!(!w.shows("abandoned outline"));
    drop(w);
    std::thread::sleep(Duration::from_millis(600));
    let reached = books.saved(0).unwrap().paragraph;
    assert!(
        reached > MIDDLE && reached < MIDDLE + 8192,
        "a screen past the middle: {reached}"
    );
    Ok(())
}

#[test]
fn reading_keys_leave_an_open_dialog_alone() -> Result<(), String> {
    let content = (0..400)
        .map(|n| format!("Passage {n:04} of the book.\n"))
        .collect::<String>();
    let books = Books::new(&[("Book", content.as_bytes())]);
    let mut w = books.window();
    open(&mut w, "Book")?;
    w.wait_for("label:/^Passage 0000/")?;
    rules_dialog(&mut w)?;
    for _ in 0..5 {
        w.press_key("pagedown")?;
    }
    pause(&mut w);
    assert!(w.screen().matches("label:/^Passage 0000/")?);
    click(&mut w, "Close chapter rules")?;
    w.wait_for_gone("label:New rule", WAIT)?;
    for _ in 0..5 {
        w.press_key("pagedown")?;
    }
    w.wait_for_gone("label:/^Passage 0000/", WAIT)?;
    Ok(())
}

#[test]
fn draining_the_apps_writer_saves_the_last_position_at_once() -> Result<(), String> {
    let content = (0..600)
        .map(|n| format!("Passage {n:04} with a sentence that can wrap across the window.\n"))
        .collect::<String>();
    let books = Books::new(&[("Book", content.as_bytes())]);
    let (root, writes) = biblio_ui::root_with_reader_writes(&books.profile).unwrap();
    let mut w = Headless::start(EngineConfig {
        viewport: size(px(1100.), px(760.)),
        ..EngineConfig::new(root)
    })
    .unwrap();
    open(&mut w, "Book")?;
    w.wait_for("label:/^Passage 0000/")?;
    w.press("label:Book text")?;
    for _ in 0..5 {
        w.press_key("pagedown")?;
    }
    w.wait_for_gone("label:/^Passage 0000/", WAIT)?;
    // As `App` does as the app quits: no wait for the
    // periodic save.
    writes.drain()?;
    drop(w);
    let saved = books.saved(0).map(|a| a.paragraph).unwrap_or_default();
    assert!(saved > 1000, "saved at {saved}");
    Ok(())
}

#[test]
fn a_tags_file_list_opens_its_txt_in_the_reader() -> Result<(), String> {
    let books = Books::new(&[("Night Train", b"The train departed.")]);
    let file = books.paths[0].0;
    with_db(&books.profile, async |db| {
        let tag = biblio_core::commands::tag::tag_create(db.clone(), "trains".into(), None)
            .await
            .unwrap();
        biblio_core::commands::tag::tag_assign(db, file, vec![tag.id])
            .await
            .unwrap();
    });
    let mut w = books.window();
    w.wait_for("label:View Night Train")?;
    w.press("role:button[Tags]")?;
    w.wait_for("label:Filter Library by trains")?;
    w.press("label:Filter Library by trains")?;
    w.wait_for("text:Tag: trains")?;
    open(&mut w, "Night Train")?;
    w.wait_for("id:reader-viewport >> label:The train departed.")?;
    back(&mut w)?;
    w.wait_for("text:Tag: trains")?;
    Ok(())
}

#[test]
fn jumps_across_and_within_overlapping_windows_after_scrolling_deep() -> Result<(), String> {
    let mut source = String::new();
    for c in 1..=22 {
        source.push_str(&format!("第{c}章 卷中记事\n"));
        for i in 0..180 {
            source.push_str(&format!(
                "段落{c:02}-{i:03}。清晨的雾气漫过青石桥畔，岸边停着一叶扁舟，远处的钟声穿过薄雾回荡在山谷与长街之间，行人拾起行囊踏上漫长旅途。\n"
            ));
        }
    }
    let books = Books::new(&[("Long Journey", source.as_bytes())]);
    let mut w = books.window();
    open(&mut w, "Long Journey")?;
    w.wait_for("text:22 chapters")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("第12章 卷中记事"))?;

    // Scroll deep first so `vp.offset` is large before jumping.
    click_toc(&mut w, "第12章 卷中记事")?;
    w.wait_for("id:reader-viewport >> label:/^段落12-000/")?;
    w.press("label:Book text")?;
    for _ in 0..8 {
        w.press_key("pagedown")?;
    }
    w.wait_for_gone("id:reader-viewport >> label:/^段落12-000/", WAIT)?;

    // Jump to a distant later chapter across read windows, then verify it landed
    // near the top of the viewport and upward scrolling loads the previous window.
    click_toc(&mut w, "第21章 卷中记事")?;
    w.wait_for("id:reader-viewport >> label:/^段落21-000/")?;
    w.wait_until("chapter 21 heading is near viewport top", WAIT, |s| {
        let Ok(Some(vp)) = s.layout("id:reader-viewport") else {
            return false;
        };
        let Ok(Some(head)) = s.layout("id:reader-viewport >> text:第21章 卷中记事") else {
            return false;
        };
        (head.bounds.origin.y.0 - vp.bounds.origin.y.0).abs() < 60.0
    })?;
    w.press("label:Book text")?;
    w.press_key("pageup")?;
    w.wait_for("id:reader-viewport >> label:/^段落20-179/")?;

    // Jump backward to an earlier chapter that is ALREADY inside the loaded
    // overlapping window: reordering keys must not leave the old chapter pinned.
    click_toc(&mut w, "第19章 卷中记事")?;
    w.wait_for("id:reader-viewport >> label:/^段落19-000/")?;
    w.wait_until("chapter 19 heading is near viewport top", WAIT, |s| {
        let Ok(Some(vp)) = s.layout("id:reader-viewport") else {
            return false;
        };
        let Ok(Some(head)) = s.layout("id:reader-viewport >> text:第19章 卷中记事") else {
            return false;
        };
        (head.bounds.origin.y.0 - vp.bounds.origin.y.0).abs() < 60.0
    })?;

    // Scroll inside Chapter 19, then click Chapter 19 in Contents a second time.
    w.press("label:Book text")?;
    for _ in 0..4 {
        w.press_key("pagedown")?;
    }
    w.wait_for_gone("id:reader-viewport >> text:第19章 卷中记事", WAIT)?;
    click_toc(&mut w, "第19章 卷中记事")?;
    w.wait_until("chapter 19 returns to viewport top on second click", WAIT, |s| {
        let Ok(Some(vp)) = s.layout("id:reader-viewport") else {
            return false;
        };
        let Ok(Some(head)) = s.layout("id:reader-viewport >> text:第19章 卷中记事") else {
            return false;
        };
        (head.bounds.origin.y.0 - vp.bounds.origin.y.0).abs() < 60.0
    })?;
    Ok(())
}

struct MultiLinePrepared {
    inner: nsh_core::ApproxPrepared,
    unit_offsets: Vec<u32>,
    font: Points,
    line_height: Points,
    indent: Points,
    has_newline: bool,
    no_wrap: bool,
    max_lines: u32,
}

impl MultiLinePrepared {
    fn wrap_ranges(&self, max_width: f32) -> Vec<(usize, usize)> {
        let char_count = self.unit_offsets.len().saturating_sub(1);
        let advance = (self.font.0 * 0.55).max(1.0);
        let mut out = Vec::new();
        let mut pos = 0_usize;
        let mut row = 0_u32;
        while pos < char_count {
            if self.max_lines > 0 && row >= self.max_lines {
                break;
            }
            let avail = if row == 0 {
                (max_width - self.indent.0).max(advance)
            } else {
                max_width
            };
            let take = ((avail / advance).floor() as usize).max(1);
            let next = (pos + take).min(char_count);
            out.push((pos, next));
            pos = next;
            row += 1;
        }
        out
    }

    fn measure_size(&self, max_width: Option<Points>) -> Size<Points> {
        if self.has_newline {
            return nsh_core::TextEngine::measure(
                &nsh_core::ApproxTextEngine,
                &self.inner,
                max_width,
            );
        }
        let char_count = self.unit_offsets.len().saturating_sub(1);
        if char_count == 0 {
            return size(Points::ZERO, Points::ZERO);
        }
        let advance = (self.font.0 * 0.55).max(1.0);
        let natural_w = px(char_count as f32 * advance + self.indent.0);
        let Some(max) = max_width.filter(|w| w.0 > 0.0 && !self.no_wrap) else {
            return size(natural_w, self.line_height);
        };
        let rows = self.wrap_ranges(max.0).len() as u32;
        let width = if rows <= 1 { natural_w.min(max) } else { max };
        size(width, self.line_height * rows as f32)
    }
}

struct MultiLineLayout {
    base: nsh_core::TextLayout,
    lines: Vec<nsh_core::TextLine>,
}

/// Test engine mirroring macOS CoreText's multi-line `TextLayout` events and
/// `draws_colors_from_text` layout reuse when only search highlight colors change.
struct MultiLineTextEngine;

impl nsh_core::TextEngine for MultiLineTextEngine {
    type Prepared = MultiLinePrepared;

    fn prepare(&self, text: &nsh_core::AttributedText) -> Self::Prepared {
        self.prepare_with(
            text,
            &nsh_core::AttachmentAlignments::default(),
            &nsh_core::TextOptions::default(),
        )
    }

    fn prepare_aligned(
        &self,
        text: &nsh_core::AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
    ) -> Self::Prepared {
        self.prepare_with(text, alignments, &nsh_core::TextOptions::default())
    }

    fn prepare_with(
        &self,
        text: &nsh_core::AttributedText,
        alignments: &nsh_core::AttachmentAlignments,
        options: &nsh_core::TextOptions,
    ) -> Self::Prepared {
        let mut unit_offsets = Vec::new();
        let mut units = 0_u32;
        unit_offsets.push(0);
        for c in text.text.chars() {
            units += c.len_utf16() as u32;
            unit_offsets.push(units);
        }
        let font = text
            .paragraph_strut
            .map(|s| s.font_size)
            .or_else(|| text.spans.first().map(|s| s.style.font_size))
            .unwrap_or(px(14.0))
            .max(px(1.0));
        let line_height = text
            .paragraph_strut
            .map(|s| s.approx_line_height())
            .or_else(|| text.spans.first().map(|s| s.style.approx_line_height()))
            .unwrap_or(font * 1.2);
        MultiLinePrepared {
            inner: nsh_core::ApproxTextEngine.prepare_with(text, alignments, options),
            unit_offsets,
            font,
            line_height,
            indent: options.indent.unwrap_or(Points::ZERO),
            has_newline: text.text.contains('\n'),
            no_wrap: text.no_wrap,
            max_lines: text.max_lines,
        }
    }

    fn draws_colors_from_text(&self) -> bool {
        true
    }

    fn measure(&self, prepared: &Self::Prepared, max_width: Option<Points>) -> Size<Points> {
        prepared.measure_size(max_width)
    }

    fn first_baseline(&self, prepared: &Self::Prepared, width: Points) -> Option<Points> {
        nsh_core::ApproxTextEngine.first_baseline(&prepared.inner, width)
    }

    fn layout(&self, prepared: &Self::Prepared, size: Size<Points>) -> nsh_core::TextLayout {
        let base = nsh_core::ApproxTextEngine.layout(&prepared.inner, size);
        let char_count = prepared.unit_offsets.len().saturating_sub(1);
        let mut lines = Vec::new();
        if char_count == 0 {
            return nsh_core::TextLayout(Arc::new(MultiLineLayout { base, lines }));
        }
        if prepared.no_wrap || size.width.0 <= 0.0 {
            lines.push(nsh_core::TextLine {
                start: 0,
                end: *prepared.unit_offsets.last().unwrap_or(&0),
                x: px(0.0),
                y: px(0.0),
                width: size.width,
                height: prepared.line_height,
                ..nsh_core::TextLine::default()
            });
            return nsh_core::TextLayout(Arc::new(MultiLineLayout { base, lines }));
        }
        for (row, (pos, next)) in prepared.wrap_ranges(size.width.0).into_iter().enumerate() {
            lines.push(nsh_core::TextLine {
                start: prepared.unit_offsets[pos],
                end: prepared.unit_offsets[next],
                x: px(if row == 0 { prepared.indent.0 } else { 0.0 }),
                y: prepared.line_height * row as f32,
                width: size.width,
                height: prepared.line_height,
                ..nsh_core::TextLine::default()
            });
        }
        nsh_core::TextLayout(Arc::new(MultiLineLayout { base, lines }))
    }

    fn lines(&self, layout: &nsh_core::TextLayout) -> Vec<nsh_core::TextLine> {
        layout
            .downcast::<MultiLineLayout>()
            .map_or_else(Vec::new, |l| l.lines.clone())
    }

    fn attachments(&self, layout: &nsh_core::TextLayout) -> Vec<Option<Point<Points>>> {
        layout
            .downcast::<MultiLineLayout>()
            .map_or_else(Vec::new, |l| nsh_core::ApproxTextEngine.attachments(&l.base))
    }
}

#[test]
fn finds_mid_paragraph_matches_within_long_paragraphs_and_keeps_scrolling() -> Result<(), String> {
    let mut source = "序段。这一行用来将正文推过第一个读取窗口边界，以便验证回溯窗口拼接与跨窗口搜索跳转。\n".repeat(2200);
    source.push_str("第五章 长段检索\n");
    source.push_str(
        &"这是第一部分的长段正文，用来把段落推过很多屏幕高度，方便验证段内换行后的定位坐标是否准确。"
            .repeat(30),
    );
    source.push_str(" 第一处alpha_needle在长段中前段 ");
    source.push_str(
        &"中间隔着许多句子，持续换行确保两次命中之间相隔至少两整屏以上，这样才能清楚观测到段内二次跳转是否真正滚过去。"
            .repeat(40),
    );
    source.push_str(" 第二处alpha_needle在长段中后段。");
    source.push('\n');
    source.push_str(&"尾随普通段落用于跨窗口滚动验证。\n".repeat(6000));
    source.push_str("第三处alpha_needle在远端窗口。\n");
    source.push_str(&"终章之后还有若干段落以便继续翻页。\n".repeat(400));

    let books = Books::new(&[("Tall Para", source.as_bytes())]);
    let mut w = books.window_with_text_engine(|| MultiLineTextEngine);
    open(&mut w, "Tall Para")?;
    w.wait_for("id:reader-viewport")?;
    w.press_key("mod+f")?;
    w.wait_for("label:Find text")?;
    w.type_text("label:Find text", "alpha_needle")?;

    let long_para = "id:reader-viewport >> label:/这是第一部分的长段正文/";
    w.wait_until("first mid-paragraph match is scrolled into view", WAIT, |s| {
        let Ok(Some(vp)) = s.layout("id:reader-viewport") else {
            return false;
        };
        let Ok(Some(para)) = s.layout(long_para) else {
            return false;
        };
        let highlighted = s
            .span_style("label:/这是第一部分的长段正文/ >> text:alpha_needle >> nth=0")
            .is_ok_and(|st| st.background.is_some());
        highlighted && para.bounds.origin.y.0 < vp.bounds.origin.y.0 - 200.0
    })?;
    let first_y = w.screen().layout(long_para)?.unwrap().bounds.origin.y.0;

    // Next match inside the SAME paragraph must scroll much further down even
    // when text layout is reused.
    click(&mut w, "Next match")?;
    w.wait_until("second match in same paragraph scrolled further down", WAIT, |s| {
        let Ok(Some(para)) = s.layout(long_para) else {
            return false;
        };
        let highlighted = s
            .span_style("label:/这是第一部分的长段正文/ >> text:alpha_needle >> nth=1")
            .is_ok_and(|st| st.background.is_some());
        highlighted && para.bounds.origin.y.0 < first_y - 500.0
    })?;
    let second_y = w.screen().layout(long_para)?.unwrap().bounds.origin.y.0;

    // Previous match returns cleanly to the first match inside the same paragraph.
    click(&mut w, "Previous match")?;
    w.wait_until("previous match restores first match line position", WAIT, |s| {
        let Ok(Some(para)) = s.layout(long_para) else {
            return false;
        };
        (para.bounds.origin.y.0 - first_y).abs() < 40.0 && para.bounds.origin.y.0 > second_y + 500.0
    })?;

    // Advance to the distant third match, close Find, and confirm scrolling works.
    click(&mut w, "Next match")?;
    w.wait_until("at second match again", WAIT, |s| {
        let Ok(Some(para)) = s.layout(long_para) else {
            return false;
        };
        (para.bounds.origin.y.0 - second_y).abs() < 40.0
    })?;
    click(&mut w, "Next match")?;
    w.wait_for("id:reader-viewport >> label:/^第三处alpha_needle/")?;
    click(&mut w, "Close find")?;
    w.wait_for_gone("label:Find text", WAIT)?;
    w.press("label:Book text")?;
    for _ in 0..5 {
        w.press_key("pagedown")?;
    }
    w.wait_for_gone("id:reader-viewport >> label:/^第三处alpha_needle/", WAIT)?;
    Ok(())
}

#[test]
fn preserves_mid_paragraph_position_across_narrow_resize_and_multi_segment_scroll()
-> Result<(), String> {
    let mut source = String::new();
    source.push_str(
        &"甲段铺垫文字用于产生足够多的折行高度以便在缩窄窗口时重排显示行。".repeat(30),
    );
    source.push_str(" 段内首处resize_needle定位 ");
    source.push_str(
        &"乙段间隔文字继续拉长同一段落使得首尾两处命中相距超过一整屏。".repeat(40),
    );
    source.push_str(" 段内次处resize_needle定位。\n");

    source.push_str("长段首片标记。");
    source.push_str(
        &"丙段超长单段正文跨过三十二千字节分段边界以验证跨片锚点收敛。".repeat(540),
    );
    source.push_str(" 次片远端segment_needle命中 ");
    source.push_str(&"丁段收尾文字确保第二分段也有足够多行。".repeat(100));
    source.push('\n');
    source.push_str(&"尾随普通段落用于保证底部有充足滚动余量。\n".repeat(400));

    let books = Books::new(&[("Resize And Segments", source.as_bytes())]);
    let mut w = books.window_with_text_engine(|| MultiLineTextEngine);
    open(&mut w, "Resize And Segments")?;
    w.wait_for("id:reader-viewport")?;
    w.press_key("mod+f")?;
    w.wait_for("label:Find text")?;
    w.type_text("label:Find text", "resize_needle")?;

    let para_a = "id:reader-viewport >> label:/^甲段铺垫文字/";
    w.wait_until("first match scrolled into mounted paragraph", WAIT, |s| {
        let Ok(Some(vp)) = s.layout("id:reader-viewport") else {
            return false;
        };
        let Ok(Some(para)) = s.layout(para_a) else {
            return false;
        };
        let highlighted = s
            .span_style("label:/^甲段铺垫文字/ >> text:resize_needle >> nth=0")
            .is_ok_and(|st| st.background.is_some());
        highlighted && para.bounds.origin.y.0 < vp.bounds.origin.y.0 - 200.0
    })?;
    let wide_y = w.screen().layout(para_a)?.unwrap().bounds.origin.y.0;

    // Narrow the viewport below COLUMN_WIDTH + 2 * PAGE_MARGIN so mounted
    // cells reflow without Passage equality changing.
    w.set_viewport(size(px(520.), px(760.)))?;
    w.wait_until("mounted cell reflows deeper on narrow resize", WAIT, |s| {
        s.layout(para_a)
            .ok()
            .flatten()
            .is_some_and(|para| para.bounds.origin.y.0 < wide_y - 80.0)
    })?;
    let narrow_first_y = w.screen().layout(para_a)?.unwrap().bounds.origin.y.0;

    // Next match inside the same mounted cell must still jump to the second line.
    click(&mut w, "Next match")?;
    w.wait_until("second match in mounted narrowed cell scrolls down", WAIT, |s| {
        s.layout(para_a)
            .ok()
            .flatten()
            .is_some_and(|para| para.bounds.origin.y.0 < narrow_first_y - 400.0)
    })?;

    // Restore viewport width, jump to the second segment of the >32 KiB paragraph,
    // then scroll upward onto the last display line of the first segment.
    w.set_viewport(size(px(1100.), px(760.)))?;
    w.clear("label:Find text")?;
    w.type_text("label:Find text", "segment_needle")?;
    let seg0 = "id:reader-viewport >> label:/^长段首片标记/";
    w.wait_until(
        "second-segment match highlighted and scrolled past segment 0",
        WAIT,
        |s| {
            let Ok(Some(vp)) = s.layout("id:reader-viewport") else {
                return false;
            };
            let highlighted = s
                .span_style("text:segment_needle")
                .is_ok_and(|st| st.background.is_some());
            let past_seg0 = s.layout(seg0).ok().is_some_and(|opt| {
                opt.is_none_or(|s0| {
                    s0.bounds.origin.y.0 + s0.bounds.size.height.0 < vp.bounds.origin.y.0 - 500.0
                })
            });
            highlighted && past_seg0
        },
    )?;
    pause(&mut w);
    click(&mut w, "Close find")?;
    w.wait_for_gone("label:Find text", WAIT)?;

    w.press("label:Book text")?;
    for _ in 0..30 {
        let vp_top = w.screen().layout("id:reader-viewport")?.unwrap().bounds.origin.y.0;
        let ready = w.screen().layout(seg0)?.is_some_and(|s0| {
            s0.bounds.origin.y.0 + s0.bounds.size.height.0 > vp_top + 4.0
        });
        if ready {
            break;
        }
        w.press_key("pageup")?;
    }
    for _ in 0..40 {
        let vp_top = w.screen().layout("id:reader-viewport")?.unwrap().bounds.origin.y.0;
        let Some(s0) = w.screen().layout(seg0)? else {
            w.press_key("pageup")?;
            continue;
        };
        let delta = s0.bounds.origin.y.0 + s0.bounds.size.height.0 - vp_top;
        if (2.0..29.0).contains(&delta) {
            break;
        }
        if delta >= 40.0 {
            w.press_key("down")?;
        } else if delta >= 29.0 {
            w.scroll("id:reader-viewport", px(12.0))?;
        } else {
            w.press_key("up")?;
        }
    }
    let vp_top = w.screen().layout("id:reader-viewport")?.unwrap().bounds.origin.y.0;
    let s0 = w
        .screen()
        .layout(seg0)?
        .ok_or("first segment not mounted after scrolling up")?;
    let delta = s0.bounds.origin.y.0 + s0.bounds.size.height.0 - vp_top;
    assert!(
        (2.0..29.0).contains(&delta),
        "expected viewport top inside last line of segment 0, got delta {delta}"
    );
    pause(&mut w);

    // Narrow reflow must stay at the end of segment 0 rather than snapping down
    // to segment_needle inside segment 1.
    w.set_viewport(size(px(600.), px(760.)))?;
    pause(&mut w);
    let vp_top = w.screen().layout("id:reader-viewport")?.unwrap().bounds.origin.y.0;
    let s0 = w
        .screen()
        .layout(seg0)?
        .ok_or("first segment lost after narrow reflow (snapped back to segment 1)")?;
    let bottom = s0.bounds.origin.y.0 + s0.bounds.size.height.0;
    assert!(
        (bottom - vp_top).abs() < 250.0,
        "expected reflow to stay near segment 0 bottom ({vp_top}), got {bottom}"
    );
    Ok(())
}

#[test]
fn trims_toc_titles_and_edits_and_resets_builtin_volume_rules() -> Result<(), String> {
    let source = "\u{3000}第一卷 江湖初起\u{3000}\n\
                    \u{0020} 第一章 初入江湖  \n正文甲\n\
                    \t第二章\u{3000}风云再起\t\n正文乙\n\
                    部二 隐世风云\n\
                    \u{3000}\u{3000}第三章 归隐\n正文丙\n";
    let books = Books::new(&[("TrimAndEdit", source.as_bytes())]);
    let mut w = books.window();
    open(&mut w, "TrimAndEdit")?;
    w.wait_for("text:3 chapters")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("第一卷 江湖初起"))?;
    w.wait_for(&toc_item("第一章 初入江湖"))?;
    w.wait_for(&toc_item("第二章\u{3000}风云再起"))?;
    w.wait_for(&toc_item("第三章 归隐"))?;

    let screen = w.screen();
    assert!(!screen.matches("label:Table of contents >> text:0")?);
    assert!(!screen.matches("label:Table of contents >> text:3")?);
    assert!(!screen.matches("label:Table of contents >> text:9")?);
    let vol_x = screen
        .layout(&format!("{} >> text:第一卷 江湖初起", toc_item("第一卷 江湖初起")))?
        .ok_or("missing volume text")?
        .bounds
        .origin
        .x
        .0;
    let ch1_x = screen
        .layout(&format!("{} >> text:第一章 初入江湖", toc_item("第一章 初入江湖")))?
        .ok_or("missing chapter 1 text")?
        .bounds
        .origin
        .x
        .0;
    let ch2_x = screen
        .layout(&format!(
            "{} >> text:第二章\u{3000}风云再起",
            toc_item("第二章\u{3000}风云再起")
        ))?
        .ok_or("missing chapter 2 text")?
        .bounds
        .origin
        .x
        .0;
    let ch3_x = screen
        .layout(&format!("{} >> text:第三章 归隐", toc_item("第三章 归隐")))?
        .ok_or("missing chapter 3 text")?
        .bounds
        .origin
        .x
        .0;
    assert!(
        (ch1_x - ch2_x).abs() < 0.5 && (ch1_x - ch3_x).abs() < 0.5,
        "chapters aligned: {ch1_x}, {ch2_x}, {ch3_x}"
    );
    assert!(
        vol_x < ch1_x - 8.0,
        "volume ({vol_x}) sits left of indented chapters ({ch1_x})"
    );

    rules_dialog(&mut w)?;
    click(&mut w, "Chinese chapters")?;
    w.wait_for("text:Built-in")?;
    w.wait_for("text:REGEX")?;
    w.wait_for("text:Preview · 3 chapters")?;
    w.wait_for("text:· 1 volume")?;
    click(&mut w, "Edit rule")?;
    w.clear("label:Volume expression")?;
    w.type_text(
        "label:Volume expression",
        r"^\s*(?:第.+卷|部[一二三]).*$",
    )?;
    click(&mut w, "Save rule")?;
    w.wait_for("text:Built-in · Modified")?;
    w.wait_for("role:button[Reset to default]")?;
    w.wait_for("text:Preview · 3 chapters")?;
    w.wait_for("text:· 2 volumes")?;
    click(&mut w, "Close chapter rules")?;
    w.wait_for_gone("label:New rule", WAIT)?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("部二 隐世风云"))?;
    w.wait_for(&toc_item("第二章\u{3000}风云再起"))?;

    // Persist edited built-in rule across reopening the window.
    drop(w);
    let mut w = books.window();
    open(&mut w, "TrimAndEdit")?;
    w.wait_for("text:3 chapters")?;
    click(&mut w, "Contents")?;
    w.wait_for(&toc_item("部二 隐世风云"))?;

    // Reset built-in rule back to factory default.
    rules_dialog(&mut w)?;
    click(&mut w, "Chinese chapters")?;
    w.wait_for("text:Built-in · Modified")?;
    click(&mut w, "Reset to default")?;
    w.wait_for("text:Built-in")?;
    w.wait_for("text:· 1 volume")?;
    w.wait_for_gone("role:button[Reset to default]", WAIT)?;
    click(&mut w, "Close chapter rules")?;
    w.wait_for_gone("label:New rule", WAIT)?;
    click(&mut w, "Contents")?;
    w.wait_for_gone(&toc_item("部二 隐世风云"), WAIT)?;
    w.wait_for(&toc_item("第二章\u{3000}风云再起"))?;
    Ok(())
}

#[test]
fn reading_settings_and_chapter_rules_layout_alignment() -> Result<(), String> {
    let source = "\u{0020} 第一章 告别与重逢的漫长旅途标题超长截断左对齐检查\n正文一\n\
                    \u{3000}\u{3000}第一回 风起云涌山河万里长标题同样需要严格左对齐\n正文二\n";
    let books = Books::new(&[("LayoutBook", source.as_bytes())]);
    let mut w = books.window();
    open(&mut w, "LayoutBook")?;
    w.wait_for("text:1 chapter")?;

    click(&mut w, "Reading settings")?;
    w.wait_for("text:READING SETTINGS")?;
    w.wait_for("text:Typography")?;
    w.wait_for("label:Book encoding")?;
    let screen = w.screen();
    let rs_header = screen
        .layout("text:READING SETTINGS")?
        .ok_or("missing READING SETTINGS header")?;
    let typography = screen
        .layout("text:Typography")?
        .ok_or("missing Typography title")?;
    assert!(
        typography.bounds.origin.y.0 - (rs_header.bounds.origin.y.0 + rs_header.bounds.size.height.0)
            >= 20.0,
        "expected top breathing room below READING SETTINGS header"
    );
    let change_encoding = screen
        .layout("label:Book encoding")?
        .ok_or("missing Book encoding button")?;
    assert!(
        change_encoding.bounds.size.width.0 < 120.0,
        "expected compact Book encoding action button, got width {}",
        change_encoding.bounds.size.width.0
    );

    w.wait_for("role:button[Chapter rules]")?;
    w.press("role:button[Chapter rules]")?;
    w.wait_for("label:New rule")?;
    w.wait_for("label:Auto-detect")?;
    w.wait_for("label:Auto-detect >> text:/Detected/")?;
    w.wait_for("label:Chinese chapters")?;
    w.wait_for("label:Classic chapters")?;
    w.wait_for("label:English chapters")?;
    w.wait_for("label:Symbols & brackets")?;

    let screen = w.screen();
    let new_rule = screen
        .layout("label:New rule")?
        .ok_or("missing New rule button")?;
    let auto_card = screen
        .layout("label:Auto-detect")?
        .ok_or("missing Auto-detect card")?;
    let chinese_card = screen
        .layout("label:Chinese chapters")?
        .ok_or("missing Chinese chapters card")?;
    let classic_card = screen
        .layout("label:Classic chapters")?
        .ok_or("missing Classic chapters card")?;
    let english_card = screen
        .layout("label:English chapters")?
        .ok_or("missing English chapters card")?;
    let symbols_card = screen
        .layout("label:Symbols & brackets")?
        .ok_or("missing Symbols & brackets card")?;

    // No dead vertical gaps above the card grid.
    let top_gap = auto_card.bounds.origin.y.0 - (new_rule.bounds.origin.y.0 + new_rule.bounds.size.height.0);
    assert!(
        (8.0..32.0).contains(&top_gap),
        "expected tight vertical gap above grid, got {top_gap}"
    );

    // Equal-width, equal-height cards across all 3 rows spanning flush to the New rule right edge.
    let new_rule_right = new_rule.bounds.origin.x.0 + new_rule.bounds.size.width.0;
    let classic_right = classic_card.bounds.origin.x.0 + classic_card.bounds.size.width.0;
    assert!(
        (new_rule_right - classic_right).abs() < 2.0,
        "expected right edge alignment: new_rule={new_rule_right}, classic={classic_right}"
    );
    assert!(
        auto_card.bounds.size.height.0 > 96.0,
        "expected Auto-detect Detected line to expand row height past min_h=96, got {}",
        auto_card.bounds.size.height.0
    );
    for (name, card) in [
        ("Auto-detect", &auto_card),
        ("Chinese chapters", &chinese_card),
        ("Classic chapters", &classic_card),
        ("English chapters", &english_card),
        ("Symbols & brackets", &symbols_card),
    ] {
        assert!(
            (card.bounds.size.width.0 - auto_card.bounds.size.width.0).abs() < 2.0,
            "expected equal card widths: {name}={}, Auto-detect={}",
            card.bounds.size.width.0,
            auto_card.bounds.size.width.0
        );
        assert!(
            (card.bounds.size.height.0 - auto_card.bounds.size.height.0).abs() < 2.0,
            "expected equal card heights: {name}={}, Auto-detect={}",
            card.bounds.size.height.0,
            auto_card.bounds.size.height.0
        );
    }
    assert!(
        (symbols_card.bounds.origin.x.0 - auto_card.bounds.origin.x.0).abs() < 1.0,
        "expected column-1 left alignment: symbols_x={}, auto_x={}",
        symbols_card.bounds.origin.x.0,
        auto_card.bounds.origin.x.0
    );

    // Truncated example lines remain flush-left with card titles.
    let ch_title = screen
        .layout("label:Chinese chapters >> text:Chinese chapters")?
        .ok_or("missing Chinese card title")?;
    let ch_example = screen
        .layout("label:Chinese chapters >> text:/第一章/")?
        .ok_or("missing Chinese card example")?;
    assert!(
        (ch_title.bounds.origin.x.0 - ch_example.bounds.origin.x.0).abs() < 1.0,
        "expected flush-left truncated Chinese example: title_x={}, ex_x={}",
        ch_title.bounds.origin.x.0,
        ch_example.bounds.origin.x.0
    );

    let cl_title = screen
        .layout("label:Classic chapters >> text:Classic chapters")?
        .ok_or("missing Classic card title")?;
    let cl_example = screen
        .layout("label:Classic chapters >> text:/第一回/")?
        .ok_or("missing Classic card example")?;
    assert!(
        (cl_title.bounds.origin.x.0 - cl_example.bounds.origin.x.0).abs() < 1.0,
        "expected flush-left truncated Classic example: title_x={}, ex_x={}",
        cl_title.bounds.origin.x.0,
        cl_example.bounds.origin.x.0
    );
    Ok(())
}

#[test]
fn refine_paragraphs_removes_standalone_and_trailing_blank_lines() -> Result<(), String> {
    let source = "第一段\n\n第二段\n\n第三段\n\n\n";
    let books = Books::new(&[("BlankTest", source.as_bytes())]);
    let mut w = books.window();
    open(&mut w, "BlankTest")?;
    w.wait_for("id:reader-viewport >> text:/第一段/")?;
    w.wait_for("id:reader-viewport >> text:/第二段/")?;
    w.wait_for("id:reader-viewport >> text:/第三段/")?;

    let screen = w.screen();
    assert!(
        !screen.matches("id:reader-viewport >> text:/^ $/")?,
        "refined view should remove standalone and trailing blank lines"
    );
    let first = screen
        .layout("id:reader-viewport >> text:/第一段/")?
        .ok_or("missing first paragraph")?;
    let second = screen
        .layout("id:reader-viewport >> text:/第二段/")?
        .ok_or("missing second paragraph")?;
    let refined_gap = second.bounds.origin.y.0 - (first.bounds.origin.y.0 + first.bounds.size.height.0);
    assert!(
        refined_gap < 18.0,
        "expected tight paragraph gap without blank row, got {refined_gap}"
    );

    click(&mut w, "Reading settings")?;
    click(&mut w, "Refine paragraphs")?;
    w.wait_until("unrefined view restores blank rows", WAIT, |s| {
        s.matches("id:reader-viewport >> text:/^ $/").unwrap_or(false)
    })?;
    w.wait_until("unrefined gap expands with blank line", WAIT, |s| {
        let Ok(Some(p1)) = s.layout("id:reader-viewport >> text:/第一段/") else {
            return false;
        };
        let Ok(Some(p2)) = s.layout("id:reader-viewport >> text:/第二段/") else {
            return false;
        };
        let gap = p2.bounds.origin.y.0 - (p1.bounds.origin.y.0 + p1.bounds.size.height.0);
        gap > refined_gap + 20.0
    })?;

    click(&mut w, "Refine paragraphs")?;
    w.wait_until("re-enabling Refine paragraphs removes blank rows again", WAIT, |s| {
        !s.matches("id:reader-viewport >> text:/^ $/").unwrap_or(true)
            && s.matches("id:reader-viewport >> text:/第一段/").unwrap_or(false)
            && s.matches("id:reader-viewport >> text:/第二段/").unwrap_or(false)
            && s.matches("id:reader-viewport >> text:/第三段/").unwrap_or(false)
    })?;
    Ok(())
}
