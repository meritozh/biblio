//! The import flow on the real engine against a temp profile: files
//! picked through the Add menu are analyzed (the LLM is off) and land in
//! the catalog; a duplicate waits for a decision and Replace swaps the
//! row; the review list scrolling inside the dialog; Cancel, minimize
//! and expand; the unsupported-file alert; and OS file drops, including
//! an empty folder.

use biblio_core::{
    Library,
    commands::{
        category::category_for_slug,
        file::{create_replace::file_create, listing::file_list},
        settings::settings_set,
    },
};
use biblio_ui::{
    components::provide_file_actions,
    import::{ImportController, ImportProps},
    model::file_store::provide_file_store,
    runtime::{backend, with_library},
    store::AppState,
};
use nsh_core::{
    platform::{Idiom, Os},
    prelude::*,
};
use nsh_engine::{EngineConfig, Environment, Points, Size};
use nsh_testing::{DialogAnswer, Headless, windowed_root_with};
use std::{
    future::Future,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// What the harness seeded: the novel category imports go to.
#[derive(Clone, PartialEq, Debug)]
struct Seeded {
    novel: i64,
}

/// A storage folder and, when asked, the file `Dune.txt` already in the
/// novel category.
async fn seed(lib: Library, root: PathBuf, with_dune: bool) -> Result<Seeded, String> {
    let storage = root.join("storage");
    std::fs::create_dir_all(&storage).map_err(|e| e.to_string())?;
    settings_set(
        lib.clone(),
        "storage_path".into(),
        storage.to_string_lossy().into_owned(),
    )
    .await?;
    let novel = category_for_slug(lib.clone(), "novel".into()).await?.id;
    if with_dune {
        let old = root.join("old");
        std::fs::create_dir_all(&old).map_err(|e| e.to_string())?;
        let source = old.join("Dune.txt");
        std::fs::write(&source, "First edition.").map_err(|e| e.to_string())?;
        file_create(
            lib,
            source.to_string_lossy().into_owned(),
            "Dune.txt".into(),
            Some(novel),
            None,
            None,
            None,
            None,
            None,
            None,
            None,
            None,
        )
        .await?;
    }
    Ok(Seeded { novel })
}

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    directory: Prop<SharedString>,
    with_dune: Prop<bool>,
}

#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let directory = PathBuf::from(props.directory.get_untracked().as_ref());
    let with_dune = props.with_dune.get_untracked();
    let root = directory.clone();
    view().flex_1().child(with_library(
        directory.join("profile"),
        || text("Opening").into_element(),
        |error| text(error).into_element(),
        move || {
            let app = AppState::new();
            provide_context(app);
            app.load_categories();
            provide_file_store();
            let seeded = signal(None::<Seeded>);
            let root = root.clone();
            backend().run(
                move |lib| seed(lib, root, with_dune),
                move |s| {
                    // The seed may have changed categories and schemas.
                    app.load_categories();
                    seeded.set(Some(s));
                },
                |e| panic!("seeding failed: {e}"),
            );
            view()
                .flex_1()
                .child(dynamic(move || match seeded.get() {
                    None => text("Seeding").into_element(),
                    Some(s) => untracked(move || page(s).into_element()),
                }))
                .into_element()
        },
    ))
}

/// What the Library page will do: the Add button, the overlays and the
/// drop target, with the catalog of the novel category shown as text.
fn page(seeded: Seeded) -> View {
    let actions = provide_file_actions();
    let backend = backend();
    let novel = seeded.novel;
    let completions = signal(0_u32);
    let catalog = signal(String::from("loading"));
    let refresh = move || {
        backend.run(
            move |lib| {
                file_list(
                    lib,
                    Some(novel),
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                    None,
                )
            },
            move |r| {
                let mut names: Vec<String> = r
                    .files
                    .iter()
                    .map(|f| format!("{}#{}", f.display_name, f.id))
                    .collect();
                names.sort();
                catalog.set(names.join(", "));
            },
            |e| panic!("file_list failed: {e}"),
        );
    };
    refresh();
    let import = ImportController::new(ImportProps {
        category_id: Rc::new(move || Some(novel)),
        storage_ready: Rc::new(|| true),
        actions,
        on_import_complete: Rc::new(move || {
            completions.update(|n| *n += 1);
            refresh();
        }),
    });
    import.drop_target(
        view()
            .test_id("page")
            .flex_1()
            .p_4()
            .gap_2()
            .child(import.file_picker_button(|| false))
            .child(text(move || format!("completed: {}", completions.get())))
            .child(text(move || format!("catalog: [{}]", catalog.get())))
            .child(import.overlays()),
    )
}

fn start(with_dune: bool) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let directory: SharedString = dir.path().to_str().unwrap().to_owned().into();
    // A macOS window, as drops need a desktop.
    let root = windowed_root_with::<Harness>(move || HarnessProps {
        directory: directory.clone().into(),
        with_dune: with_dune.into(),
    })
    .tokens(nsh_base::tokens_of(Some(include_str!("../resources/theme.json"))).unwrap());
    let environment = Environment {
        os: Os::MacOs,
        idiom: Idiom::Desktop,
        ..Environment::default()
    };
    let app = Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(900.0)),
        environment,
        ..EngineConfig::new(root)
    })
    .unwrap();
    (app, dir)
}

/// Writes `name` with some text under `dir` (made if missing).
fn source(dir: &Path, name: &str) -> PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, format!("The text of {name}.")).unwrap();
    path
}

fn wait_shows(app: &mut Headless, content: &str) -> Result<(), String> {
    let content = content.to_owned();
    app.wait_until(&content.clone(), Duration::from_secs(20), move |screen| {
        screen.shows(&content)
    })
}

/// The `catalog: [..]` line.
fn catalog(app: &Headless) -> String {
    app.screen()
        .texts()
        .iter()
        .find(|t| t.starts_with("catalog: "))
        .map(|t| t.to_string())
        .unwrap_or_default()
}

/// Picks `paths` through the Add menu's "Choose files…".
fn pick_files(app: &mut Headless, paths: Vec<PathBuf>) -> Result<(), String> {
    app.on_pick_paths(paths)?;
    app.press("label:Add to library")?;
    app.press("label:Choose files…")
}

/// Records the title of every system alert and presses OK.
fn record_alerts(app: &mut Headless) -> Arc<Mutex<Vec<String>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    app.on_dialog(move |d| {
        sink.lock()
            .unwrap()
            .push(d.title.clone().unwrap_or_default());
        DialogAnswer::Press("OK".into())
    });
    seen
}

fn with_library_test<T, F>(dir: &Path, f: impl FnOnce(Library) -> F) -> T
where
    F: Future<Output = Result<T, String>>,
{
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let profile = dir.join("profile");
        let deadline = Instant::now() + Duration::from_secs(20);
        let library = loop {
            match Library::open(profile.clone(), |_, _| {}).await {
                Ok(library) => break library,
                Err(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => panic!("open profile: {e}"),
            }
        };
        f(library).await.unwrap()
    })
}

#[test]
fn picked_files_are_analyzed_and_imported_into_the_catalog() -> Result<(), String> {
    let (mut app, dir) = start(false);
    app.wait_for_within("text:catalog: []", Duration::from_secs(30))?;
    let sources = dir.path().join("sources");
    let paths = vec![source(&sources, "Dune.txt"), source(&sources, "Emma.txt")];
    pick_files(&mut app, paths)?;

    app.wait_for("text:- 2 files")?;
    // With the LLM off both have no author, so they land in Review with a
    // fallback notice, yet Import remains enabled and assigns `佚名`.
    wait_shows(&mut app, "No author — will default to 佚名")?;
    wait_shows(&mut app, "2 selected to import · 2 will use 佚名")?;
    wait_shows(&mut app, "Import 2")?;
    assert!(app.shows("2 of 2 selected"));

    app.press("text:Import 2")?;
    wait_shows(&mut app, "completed: 1")?;
    app.wait_until("the catalog lists both", Duration::from_secs(20), |s| {
        s.texts()
            .iter()
            .any(|t| t.starts_with("catalog: [Dune.txt#") && t.contains("Emma.txt#"))
    })?;
    assert!(!app.shows("- 2 files"), "the dialog closed");
    drop(app);

    let files = with_library_test(dir.path(), |lib| async move {
        file_list(lib, None, None, None, None, None, None, None, None, None).await
    });
    assert_eq!(files.files.len(), 2);
    for file in &files.files {
        assert_eq!(
            file.authors.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            ["佚名"]
        );
    }
    Ok(())
}

#[test]
fn assign_fallback_author_button_moves_missing_items_to_ready() -> Result<(), String> {
    let (mut app, dir) = start(false);
    app.wait_for_within("text:catalog: []", Duration::from_secs(30))?;
    let sources = dir.path().join("sources");
    let paths = vec![source(&sources, "Dune.txt"), source(&sources, "Emma.txt")];
    pick_files(&mut app, paths)?;

    wait_shows(&mut app, "Assign 佚名 (2)")?;
    app.press("label:Assign 佚名 to missing authors")?;
    app.wait_for_gone("label:Assign 佚名 to missing authors", Duration::from_secs(5))?;
    wait_shows(&mut app, "2 selected to import")?;
    assert!(!app.shows("will use 佚名"));

    app.press("text:Import 2")?;
    wait_shows(&mut app, "completed: 1")?;
    drop(app);

    let files = with_library_test(dir.path(), |lib| async move {
        file_list(lib, None, None, None, None, None, None, None, None, None).await
    });
    assert_eq!(files.files.len(), 2);
    for file in &files.files {
        assert_eq!(
            file.authors.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            ["佚名"]
        );
    }
    Ok(())
}

#[test]
fn a_duplicate_waits_for_a_decision_and_replace_swaps_the_row() -> Result<(), String> {
    let (mut app, dir) = start(true);
    app.wait_for_within(
        "text:/^catalog: \\[Dune\\.txt#\\d+\\]$/",
        Duration::from_secs(30),
    )?;
    let before = catalog(&app);

    pick_files(&mut app, vec![source(&dir.path().join("new"), "Dune.txt")])?;
    wait_shows(&mut app, "Duplicate of Dune.txt")?;
    // The duplicate opens in Review, expanded, with the comparison.
    wait_shows(&mut app, "Choose 1 duplicate action")?;
    assert!(app.shows("1 duplicate decision needed"));
    assert!(!app.screen().enabled("text:Choose 1 duplicate action")?);
    assert!(app.shows("Replace existing"));
    assert!(app.shows("Import anyway"));

    app.press("label:Replace existing")?;
    wait_shows(&mut app, "Import 1")?;
    app.press("text:Import 1")?;
    wait_shows(&mut app, "completed: 1")?;
    app.wait_until("the catalog changes", Duration::from_secs(20), move |s| {
        s.texts()
            .iter()
            .any(|t| t.starts_with("catalog: [Dune.txt#") && *t != before)
    })?;
    let catalog = catalog(&app);
    assert_eq!(catalog.matches("Dune.txt#").count(), 1, "{catalog}");
    Ok(())
}

#[test]
fn cancel_closes_the_dialog_without_importing() -> Result<(), String> {
    let (mut app, dir) = start(false);
    app.wait_for_within("text:catalog: []", Duration::from_secs(30))?;
    pick_files(&mut app, vec![source(&dir.path().join("s"), "Dune.txt")])?;
    wait_shows(&mut app, "Import 1")?;
    // Analysis is done, so the footer's button reads Close.
    app.press("text:Close")?;
    app.wait_for_gone("text:- 1 file", Duration::from_secs(5))?;
    assert!(app.shows("completed: 0"));
    assert!(app.shows("catalog: []"));

    // A new pick starts a fresh queue.
    pick_files(&mut app, vec![source(&dir.path().join("t"), "Emma.txt")])?;
    wait_shows(&mut app, "Import 1")?;
    assert!(app.shows("- 1 file"));
    assert!(!app.shows("Dune.txt"));
    Ok(())
}

#[test]
fn the_review_list_shows_its_rows_and_scrolls_inside_the_dialog() -> Result<(), String> {
    let (mut app, dir) = start(false);
    app.wait_for_within("text:catalog: []", Duration::from_secs(30))?;
    let sources = dir.path().join("s");
    let paths = (0..30)
        .map(|n| source(&sources, &format!("Book {n:02}.txt")))
        .collect();
    pick_files(&mut app, paths)?;
    wait_shows(&mut app, "Import 30")?;

    let screen = app.screen();
    let dialog = screen.layout("role:dialog")?.ok_or("no dialog")?.bounds;
    let first = screen
        .layout("label:Include Book 00.txt")?
        .ok_or("no first row")?;
    assert!(
        first.bounds.size.height.0 > 0.0 && !first.clipped,
        "the first row shows: {first:?}"
    );
    let last = screen
        .layout("label:Include Book 29.txt")?
        .ok_or("no last row")?;
    assert!(last.clipped, "the last row waits below the fold: {last:?}");
    // The list is capped at 90% of the window and the footer stays in it.
    assert!(dialog.size.height.0 <= 900.0 * 0.9 + 0.5, "{dialog:?}");
    let footer = screen.layout("text:Import 30")?.ok_or("no footer")?;
    assert!(!footer.clipped, "the footer stays visible: {footer:?}");
    Ok(())
}

#[test]
fn minimize_collapses_to_the_pill_and_expand_restores_the_queue() -> Result<(), String> {
    let (mut app, dir) = start(false);
    app.wait_for_within("text:catalog: []", Duration::from_secs(30))?;
    let sources = dir.path().join("s");
    pick_files(
        &mut app,
        vec![source(&sources, "Dune.txt"), source(&sources, "Emma.txt")],
    )?;
    wait_shows(&mut app, "Import 2")?;

    app.press("label:Minimize import dialog")?;
    app.wait_for("label:Expand import dialog")?;
    assert!(app.shows("Import 2/2"));
    assert!(!app.shows("- 2 files"));

    app.press("label:Expand import dialog")?;
    app.wait_for("text:- 2 files")?;
    assert!(app.shows("Import 2"));
    assert!(!app.screen().matches("label:Expand import dialog")?);
    Ok(())
}

#[test]
fn unsupported_files_are_skipped_with_an_alert() -> Result<(), String> {
    let (mut app, dir) = start(false);
    app.wait_for_within("text:catalog: []", Duration::from_secs(30))?;
    let alerts = record_alerts(&mut app);
    let sources = dir.path().join("s");
    pick_files(
        &mut app,
        vec![source(&sources, "notes.pdf"), source(&sources, "Dune.txt")],
    )?;
    wait_shows(&mut app, "Import 1")?;
    assert_eq!(
        alerts.lock().unwrap().as_slice(),
        [
            "Skipped 1 unsupported file. Only .txt / .cbz / .zip / .cbr / .rar / .cb7 / .cbt / .tar / .7z files and folders are supported."
        ]
    );
    assert!(app.shows("- 1 file"));

    // Only unsupported files: the alert, and no dialog.
    app.press("text:Close")?;
    app.wait_for_gone("text:- 1 file", Duration::from_secs(5))?;
    pick_files(
        &mut app,
        vec![source(&sources, "a.pdf"), source(&sources, "b.doc")],
    )?;
    app.wait_until("the second alert", Duration::from_secs(5), {
        let alerts = alerts.clone();
        move |_| alerts.lock().unwrap().len() == 2
    })?;
    assert!(alerts.lock().unwrap()[1].starts_with("Skipped 2 unsupported files. "));
    assert!(!app.shows("Import"));
    Ok(())
}

#[test]
fn dropped_files_join_the_queue_and_empty_folders_alert() -> Result<(), String> {
    let (mut app, dir) = start(false);
    app.wait_for_within("text:catalog: []", Duration::from_secs(30))?;
    let sources = dir.path().join("s");
    pick_files(&mut app, vec![source(&sources, "Dune.txt")])?;
    wait_shows(&mut app, "Import 1")?;

    // A drop while the dialog is open appends to the queue.
    let emma = source(&sources, "Emma.txt");
    app.drop_files("id:page", vec![format!("file://{}", emma.display())])?;
    wait_shows(&mut app, "- 2 files")?;
    wait_shows(&mut app, "Import 2")?;

    // An empty dropped folder says so (the alert comes after the drop's
    // scan, so it is read from the dialogs shown).
    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    app.drop_files("id:page", vec![format!("file://{}", empty.display())])?;
    app.wait_until("the empty-folder alert", Duration::from_secs(5), |s| {
        s.dialogs()
            .iter()
            .any(|d| d.title.as_deref() == Some("The dropped folder is empty."))
    })?;
    assert!(app.shows("- 2 files"));
    Ok(())
}

#[test]
fn picked_folders_are_scanned_and_empty_ones_alert() -> Result<(), String> {
    let (mut app, dir) = start(false);
    app.wait_for_within("text:catalog: []", Duration::from_secs(30))?;
    let alerts = record_alerts(&mut app);

    let empty = dir.path().join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    app.on_pick_paths(vec![empty])?;
    app.press("label:Add to library")?;
    app.press("label:Choose folders…")?;
    app.wait_until("the empty-folder alert", Duration::from_secs(5), {
        let alerts = alerts.clone();
        move |_| !alerts.lock().unwrap().is_empty()
    })?;
    assert_eq!(
        alerts.lock().unwrap().as_slice(),
        ["The selected folder is empty."]
    );
    assert!(!app.shows("Import"));

    let shelf = dir.path().join("shelf");
    source(&shelf, "Dune.txt");
    source(&shelf.join("more"), "Emma.txt");
    app.on_pick_paths(vec![shelf])?;
    app.press("label:Add to library")?;
    app.press("label:Choose folders…")?;
    wait_shows(&mut app, "- 2 files")?;
    wait_shows(&mut app, "Import 2")?;
    app.press("text:Import 2")?;
    wait_shows(&mut app, "completed: 1")?;
    Ok(())
}
