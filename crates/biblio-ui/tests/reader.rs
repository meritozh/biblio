//! The Text Reader in the real window, on temp profiles holding TXT files
//! the tests write: opening from the library and back, resuming, the
//! outline, find, chapter rules, encodings, the Settings section and the
//! external application.

#![allow(dead_code)]

use biblio_core::{
    Library,
    commands::{
        category::category_create,
        file::create_replace::{file_create, file_get},
        settings::settings_set,
    },
    text_reader::{
        book::ReadingPosition,
        store::{ReaderState, ReaderStore},
    },
};
use nsh_core::prelude::*;
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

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
            let category = category_create(db.clone(), "Novels".into(), None, "novel".into(), None)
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

/// Presses the book's card in the library.
fn open(w: &mut Headless, name: &str) -> Result<(), String> {
    click(w, &format!("View {name}"))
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
