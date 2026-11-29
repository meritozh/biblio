use biblio_ui::{ImportOptions, root, root_with_import_options};
use nsh_core::prelude::{px, size};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

const WAIT: Duration = Duration::from_secs(5);

/// Writes to the profile at `config` straight through the catalogue, before
/// a window opens it.
fn seed<F>(config: &Path, write: impl FnOnce(biblio_core::Library) -> F)
where
    F: Future<Output = Result<(), String>>,
{
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(async {
            let db = biblio_core::Library::open(config.to_path_buf(), |_, _| {}).await?;
            write(db).await
        })
        .unwrap();
    runtime.shutdown_timeout(Duration::from_secs(1));
}

/// A profile under `dir` with a storage folder and the category "Shelf"
/// holding one file per name (TXT by default).
fn shelf(dir: &Path, names: Vec<String>) -> PathBuf {
    use biblio_core::commands::{category, file::create_replace::file_create, settings};
    let config = dir.join("config");
    let storage = dir.join("books");
    let sources = dir.join("sources");
    std::fs::create_dir(&storage).unwrap();
    std::fs::create_dir(&sources).unwrap();
    seed(&config, |db| async move {
        let path = storage.display().to_string();
        settings::settings_set(db.clone(), "storage_path".into(), path).await?;
        let shelf =
            category::category_create(db.clone(), "Shelf".into(), None, "novel".into(), None)
                .await?
                .id;
        for name in names {
            let mut source = sources.join(&name);
            if source.extension().is_none() {
                source.set_extension("txt");
            }
            std::fs::write(&source, format!("Text of {name}")).unwrap();
            let path = source.display().to_string();
            file_create(
                db.clone(),
                path,
                name,
                Some(shelf),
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
        Ok(())
    });
    config
}

fn window(config: &Path) -> Headless {
    let root = root(config).unwrap();
    headless(root)
}

fn headless(root: nsh_core::element::Root) -> Headless {
    Headless::start(EngineConfig {
        environment: nsh_core::platform::Environment {
            os: nsh_core::platform::Os::MacOs,
            ..Default::default()
        },
        viewport: size(px(1200.), px(800.)),
        ..EngineConfig::new(root)
    })
    .unwrap()
}

/// Closing the desktop engine drops the library handles. Service workers
/// finish asynchronously, so wait for the fixture's profile lock to close.
fn wait_for_profile_closed(config: &Path) -> Result<(), String> {
    use std::{
        fs::{OpenOptions, TryLockError},
        time::Instant,
    };

    let path = config.join("transfer-work/library.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("Open profile lock {}: {error}", path.display()))?;
    let deadline = Instant::now() + WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                return Err(format!(
                    "Profile did not close at {}: {error}",
                    path.display()
                ));
            }
        }
    }
}

fn grid_details(app: &mut Headless, card: &str) -> Result<(), String> {
    app.wait_for(card)?;
    app.right_click(card)?;
    app.wait_for("label:View details")?;
    app.press("label:View details")
}

#[test]
fn import_search_favorite_edit_and_reopen() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let storage = dir.path().join("books");
    std::fs::create_dir(&storage).unwrap();
    let source = dir.path().join("Autumn catalogue.txt");
    std::fs::write(&source, "Test import").unwrap();
    let mut app = window(&config);
    app.wait_for("Your library is empty")?;
    app.press("label:Settings")?;
    app.wait_for("label:Storage folder")?;
    app.type_text("label:Storage folder", storage.to_str().unwrap())?;
    app.press("label:Save storage folder")?;
    app.wait_for("Saved")?;
    app.wait_for("label:Copy")?;
    app.press("label:Copy")?;
    app.wait_for(
        "Copies imported files into the storage folder and leaves the originals in place.",
    )?;
    app.press("label:Categories")?;
    app.wait_for("No categories yet")?;
    app.press("label:New category")?;
    app.wait_for("label:Category name")?;
    app.type_text("label:Category name", "Books")?;
    app.press("label:Create category")?;
    app.wait_for("id:navigation >> label:Books")?;
    app.wait_for_gone("label:Category name", WAIT)?;
    app.wait_for("label:Edit Books")?;
    app.press("id:navigation >> label:Books")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    app.drop_files(
        "label:Choose files",
        vec![url::Url::from_file_path(&source).unwrap().to_string()],
    )?;
    app.wait_for("label:Import this file")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Autumn catalogue")?;
    app.wait_for("Autumn catalogue.txt · Ready for review")?;
    app.press("label:Import this file")?;
    app.wait_for("1 file into Books")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Autumn catalogue.txt · Imported")?;
    assert!(source.is_file(), "copy mode retains the source");
    app.press("label:All files")?;
    app.wait_for("label:Autumn catalogue")?;
    app.press("label:Favorite")?;
    app.wait_for("label:Unfavorite")?;
    app.type_text("label:Search library", "Autumn")?;
    app.submit("label:Search library")?;
    app.wait_for("label:Autumn catalogue")?;
    grid_details(&mut app, "label:Autumn catalogue")?;
    app.wait_for("label:Save file")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Autumn shelves")?;
    app.press("label:Save file")?;
    app.wait_for("Autumn shelves")?;
    drop(app);
    wait_for_profile_closed(&config)?;
    let mut reopened = window(&config);
    reopened.wait_for("label:Autumn shelves")?;
    reopened.wait_for("label:Unfavorite")?;
    for (page, expected) in [
        ("Tags", "label:New tag"),
        ("Authors", "label:New author"),
        ("Prompts", "label:New prompt"),
        ("Schemas", "label:Edit Novel"),
        ("Cleanup", "label:Find possible duplicates"),
    ] {
        reopened.press(&format!("label:{page}"))?;
        reopened.wait_for(expected)?;
    }
    Ok(())
}

#[test]
fn keyboard_filter_survives_navigation_and_preset_reopens() -> Result<(), String> {
    let profile = tempfile::tempdir().unwrap();
    let mut app = window(profile.path());
    app.wait_for("Your library is empty")?;
    app.type_text("label:Search library", "star")?;
    app.wait_for("label:Favorite…")?;
    app.press_key("down")?;
    app.press_key("enter")?;
    app.wait_for("label:Favorited")?;
    app.press_key("down")?;
    app.wait_until("the first suggestion highlighted", WAIT, |screen| {
        screen
            .accessibility_state("label:Favorited")
            .is_ok_and(|s| s.selected)
    })?;
    app.press_key("enter")?;
    app.wait_for("label:Favorited ×")
        .map_err(|e| format!("After selecting favorite: {e}"))?;
    assert_eq!(
        app.screen()
            .input_text("label:Search library")?
            .unwrap_or_default(),
        "",
        "the text that found the suggestion is not left behind as a search"
    );
    app.press_key("tab")?;
    app.wait_for_gone("label:Favorite…", std::time::Duration::from_secs(1))?;
    app.press("label:Filters")?;
    app.wait_for("label:Preset name")?;
    app.type_text("label:Preset name", "Reading list")?;
    app.press("label:Save current filter")?;
    app.wait_for("label:Reading list")?;
    app.press("label:Settings")?;
    app.press("label:All files")?;
    app.wait_for("label:Favorited ×")?;
    drop(app);
    let mut reopened = window(profile.path());
    reopened.wait_for("label:Filters")?;
    reopened.press("label:Filters")?;
    reopened.wait_for("label:Reading list")?;
    reopened.press("label:Reading list")?;
    reopened.wait_for("label:favorite is true ×")?;
    Ok(())
}

#[test]
fn compact_navigation_preserves_search_and_reaches_settings() -> Result<(), String> {
    let profile = tempfile::tempdir().unwrap();
    let mut app = window(profile.path());
    app.wait_for("Your library is empty")?;
    app.type_text("label:Search library", "absent title")?;
    app.submit("label:Search library")?;
    app.wait_for("No matching files")?;
    app.set_viewport(size(px(375.), px(680.)))?;
    app.press("label:Navigation")?;
    app.wait_for("label:Settings")?;
    app.press("label:Navigation")?;
    app.wait_for("No matching files")?;
    app.press("label:Clear")?;
    app.wait_for("Your library is empty")?;
    app.press("label:Navigation")?;
    app.press("label:Settings")?;
    app.wait_for("label:Storage folder")?;
    app.set_viewport(size(px(1200.), px(800.)))?;
    app.press("label:All files")?;
    app.wait_for("Your library is empty")
}

#[test]
fn file_menu_asks_before_deleting() -> Result<(), String> {
    use nsh_testing::DialogAnswer;
    let dir = tempfile::tempdir().unwrap();
    let storage = dir.path().join("books");
    std::fs::create_dir(&storage).unwrap();
    let source = dir.path().join("Winter ledger.txt");
    std::fs::write(&source, "Test import").unwrap();
    let mut app = window(&dir.path().join("config"));
    app.wait_for("Your library is empty")?;
    app.press("label:Settings")?;
    app.wait_for("label:Storage folder")?;
    app.type_text("label:Storage folder", storage.to_str().unwrap())?;
    app.press("label:Save storage folder")?;
    app.wait_for("Saved")?;
    app.press("label:Categories")?;
    app.press("label:New category")?;
    app.wait_for("label:Category name")?;
    app.type_text("label:Category name", "Ledgers")?;
    app.press("label:Create category")?;
    app.wait_for("id:navigation >> label:Ledgers")?;
    app.press("id:navigation >> label:Ledgers")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    app.drop_files(
        "label:Choose files",
        vec![url::Url::from_file_path(&source).unwrap().to_string()],
    )?;
    app.wait_for("label:Import this file")?;
    app.press("label:Import this file")?;
    app.wait_for("1 file into Ledgers")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Winter ledger.txt · Imported")?;
    app.press("id:navigation >> label:Ledgers")?;
    grid_details(&mut app, "label:Winter ledger.txt")?;
    app.wait_for("label:Save file")?;
    // Cancel keeps the file.
    app.on_dialog(|_| DialogAnswer::Press("Cancel".into()));
    app.press("label:More actions")?;
    app.press("label:Delete file and library record")?;
    app.wait_for("label:Save file")?;
    // Confirming deletes it and returns to the (now empty) category.
    app.on_dialog(|d| {
        assert!(
            d.title
                .as_deref()
                .unwrap_or_default()
                .contains("Winter ledger"),
            "the alert names the file"
        );
        DialogAnswer::Press("Delete".into())
    });
    app.press("label:More actions")?;
    app.press("label:Delete file and library record")?;
    app.wait_for("This category is empty")
}

#[test]
fn command_k_focuses_search_from_another_page() -> Result<(), String> {
    use nsh_core::Command;
    let profile = tempfile::tempdir().unwrap();
    let mut app = window(profile.path());
    app.wait_for("Your library is empty")?;
    app.press("label:Settings")?;
    app.wait_for("label:Storage folder")?;
    let focused = |s: &nsh_testing::Screen| {
        s.commands()
            .iter()
            .filter(|(_, c)| *c == Command::Focus)
            .count()
    };
    let before = focused(app.screen());
    app.press_key("mod+k")?;
    app.wait_for("Your library is empty")?;
    app.wait_until("the search field focused", WAIT, |s| focused(s) > before)?;
    for key in ["t", "e", "a"] {
        app.press_key(key)?;
    }
    app.wait_until("typing goes to the search field", WAIT, |s| {
        s.input_text("label:Search library") == Ok(Some("tea"))
    })
}

/// Scrolls `scroller` down until `target` shows (rows load as a list
/// nears its end) or it can scroll no further.
fn scroll_until(app: &mut Headless, scroller: &str, target: &str) -> Result<(), String> {
    for _ in 0..60 {
        if app.screen().count(target)? > 0 {
            return Ok(());
        }
        if app.scroll(scroller, px(400.)).is_err() {
            break;
        }
        app.wait(Duration::from_millis(50))?;
    }
    app.wait_for(target)
}

/// True if the scroller moved. Reaching an edge is the expected alternative.
fn scroll_forward(app: &mut Headless, scroller: &str, points: f32) -> Result<bool, String> {
    match app.scroll(scroller, px(points)) {
        Ok(()) => Ok(true),
        Err(e) if e.contains("cannot scroll by") => Ok(false),
        Err(e) => Err(e),
    }
}

#[test]
fn new_txt_opens_from_target_shelf_after_reopen() -> Result<(), String> {
    use biblio_core::commands::{category::category_create, settings};
    use std::fs;

    fn import(
        app: &mut Headless,
        root: &Path,
        title: &str,
        body: &str,
        author: Option<&str>,
    ) -> Result<(), String> {
        let source = root.join(format!("{title}.txt"));
        fs::write(&source, body).unwrap();
        app.press_key("mod+i")?;
        app.wait_for("label:Choose files")?;
        drop_path(app, "label:Choose files", &source)?;
        app.wait_for(&format!("{title}.txt · Ready for review"))?;
        app.clear("label:Title")?;
        app.type_text("label:Title", title)?;
        if let Some(author) = author {
            app.type_text("label:Additional authors", author)?;
        }
        app.press("label:Import 1 file")?;
        app.wait_for("1 file into Shelf")?;
        app.press("label:Confirm import")?;
        app.wait_for_gone("label:Choose files", WAIT)?;
        assert_eq!(fs::read_to_string(&source).unwrap(), body);
        Ok(())
    }

    fn read_focused(app: &mut Headless, title: &str, body: &str) -> Result<(), String> {
        app.wait_for(title)?;
        app.idle(Duration::from_millis(100))?;
        app.press_key("enter")?;
        app.wait_for(body)?;
        app.press("label:Back to library")?;
        app.wait_for(title)
    }

    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec![]);
    let fixture = dir.path().join("fixture");
    fs::create_dir(&fixture).unwrap();
    let database = config.join("biblio.db");
    seed(&config, |db| async move {
        use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

        settings::settings_set(db.clone(), "import_mode".into(), "copy".into()).await?;
        category_create(db, "Other shelf".into(), None, "novel".into(), None).await?;
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().filename(database))
            .await
            .map_err(|e| e.to_string())?;
        let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
        for n in (0..400).chain(410..422).rev() {
            let title = format!("Saga {n:03}");
            let path = fixture.join(format!("{title}.txt"));
            fs::write(&path, format!("Preexisting body of {title}")).unwrap();
            sqlx::query(
                "INSERT INTO files (display_name, path, category_id)
                 VALUES (?, ?, (SELECT id FROM categories WHERE name = 'Shelf'))",
            )
            .bind(title)
            .bind(path.to_str().unwrap())
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        }
        sqlx::query("INSERT INTO authors (name) VALUES ('Novelist')")
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
        sqlx::query(
            "INSERT INTO file_authors (file_id, author_id)
             SELECT id, (SELECT id FROM authors WHERE name = 'Novelist') FROM files",
        )
        .execute(&mut *tx)
        .await
        .map_err(|e| e.to_string())?;
        tx.commit().await.map_err(|e| e.to_string())?;
        pool.close().await;
        Ok(())
    });
    let mut app = window(&config);
    // 1,140 points leaves room for four shelf columns beside the sidebar.
    app.set_viewport(size(px(1140.), px(800.)))?;
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("label:Saga 000")?;
    app.type_text("label:Search library", "Saga")?;
    app.submit("label:Search library")?;
    app.wait_for("412 files")?;
    let first = "Four-column imported body with a distinct ending";
    import(&mut app, dir.path(), "Saga 400", first, None)?;
    app.wait_for("label:Search library")?;
    assert_eq!(
        app.screen().input_text("label:Search library")?,
        Some("Saga")
    );
    assert!(!app.shows("Restore previous view"));
    read_focused(&mut app, "id:shelf >> label:Saga 400", first)?;

    app.set_viewport(size(px(925.), px(800.)))?;
    app.press("label:Clear")?;
    app.press("label:View")?;
    app.press("label:By title")?;
    app.wait_for("label:Saga")?;
    app.press("label:Saga")?;
    app.wait_for("label:All groups")?;
    let second = "Three-column group import from the same series";
    import(&mut app, dir.path(), "Saga 401", second, None)?;
    app.wait_for("label:All groups")?;
    read_focused(&mut app, "id:shelf >> label:Saga 401", second)?;
    app.press("label:List")?;
    let third = "Table row opens the exact imported TXT";
    import(&mut app, dir.path(), "Saga 402", third, None)?;
    app.wait_for("label:All groups")?;
    read_focused(&mut app, "id:table:Files >> Saga 402", third)?;

    app.type_text("label:Search library", "Saga 010")?;
    app.submit("label:Search library")?;
    app.wait_for("id:table:Files >> Saga 010")?;
    app.press("label:Favorites only")?;
    app.wait_for("No matching files")?;
    let fourth = "The filter excluded this imported TXT";
    import(&mut app, dir.path(), "An isolated title", fourth, None)?;
    app.wait_for("label:Restore previous view")?;
    read_focused(&mut app, "id:table:Files >> An isolated title", fourth)?;
    app.press("label:Restore previous view")?;
    app.wait_for("No matching files")?;
    assert_eq!(
        app.screen().input_text("label:Search library")?,
        Some("Saga 010")
    );
    assert!(app.shows("Favorited"));
    app.press("label:Favorites only")?;
    app.press("label:Clear")?;
    app.wait_for("label:All groups")?;

    app.press("id:navigation >> label:Other shelf")?;
    app.wait_for("This category is empty")?;
    app.type_text("label:Search library", "Other scoped query")?;
    app.submit("label:Search library")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("label:All groups")?;
    app.wait_for("id:table:Files >> Saga 000")?;
    app.press("id:navigation >> label:Other shelf")?;
    app.wait_for("No matching files")?;
    assert_eq!(
        app.screen().input_text("label:Search library")?,
        Some("Other scoped query")
    );

    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("label:All groups")?;
    app.press("label:View")?;
    app.press("label:By author")?;
    app.wait_for("id:table:Groups >> Novelist")?;
    app.press("id:table:Groups >> Novelist")?;
    app.wait_for("label:All groups")?;
    let author_member = "The author's newly added book";
    import(
        &mut app,
        dir.path(),
        "Saga 403",
        author_member,
        Some("Novelist"),
    )?;
    app.wait_for("label:All groups")?;
    read_focused(&mut app, "id:table:Files >> Saga 403", author_member)?;
    let outside_group = "This book belongs to a different author";
    import(
        &mut app,
        dir.path(),
        "Saga 404",
        outside_group,
        Some("Someone Else"),
    )?;
    app.wait_for("label:Restore previous view")?;
    read_focused(&mut app, "id:table:Files >> Saga 404", outside_group)?;

    app.press("id:navigation >> label:Authors")?;
    app.wait_for("label:Edit Novelist")?;
    app.press("label:Edit Novelist")?;
    app.clear("label:Name")?;
    app.type_text("label:Name", "Renamed Novelist")?;
    app.press("label:Save")?;
    app.wait_for("label:Edit Renamed Novelist")?;
    app.press("id:navigation >> label:Shelf")?;
    app.press("label:Restore previous view")?;
    app.wait_for("label:All groups")?;
    app.wait_for("Renamed Novelist")?;
    app.wait_for("id:table:Files >> Saga 403")?;
    assert!(!app.shows("id:table:Files >> Saga 404"));

    drop(app);
    wait_for_profile_closed(&config)?;
    let mut reopened = window(&config);
    reopened.wait_for("id:navigation >> label:Shelf")?;
    reopened.press("id:navigation >> label:Shelf")?;
    reopened.wait_for("label:Saga 000")?;
    reopened.type_text("label:Search library", "An isolated title")?;
    reopened.submit("label:Search library")?;
    reopened.wait_for("id:shelf >> label:An isolated title")?;
    reopened.press("id:shelf >> label:An isolated title")?;
    reopened.wait_for(fourth)
}

#[test]
fn the_shelf_loads_more_files_as_it_scrolls() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let names: Vec<String> = (1..=75).map(|n| format!("File {n:02}")).collect();
    let config = shelf(dir.path(), names);
    let mut app = window(&config);
    app.wait_for("75 files")?;
    app.wait_for("label:File 01")?;
    // The first chunk holds 60 files; the rest come as the grid nears its
    // end.
    scroll_until(&mut app, "id:shelf", "label:File 75")?;
    // Headless matches pre-rendered cells as well. Move to the end so the
    // last cover is in the actual viewport before opening it.
    scroll_forward(&mut app, "id:shelf", 1200.)?;
    app.press("label:File 75")?;
    app.wait_for("Text of File 75")?;
    app.press("label:Back to library")?;
    app.wait_for("id:shelf >> label:File 75")?;
    // The list is a table that loads the same way.
    app.press("label:List")?;
    app.wait_for("id:table:Files")?;
    app.wait_for("local · available")?;
    scroll_until(&mut app, "id:table:Files", "File 75")?;
    scroll_forward(&mut app, "id:table:Files", 1200.)?;
    // Return to the same loaded table row without scrolling again.
    app.press("File 75")?;
    app.wait_for("Text of File 75")?;
    app.press_key("mod+[")?;
    app.wait_for("id:table:Files >> File 75")?;
    // The saved first row may have been partly clipped. The end must still
    // be within one 44-point row of the restored offset.
    scroll_forward(&mut app, "id:table:Files", 44.)?;
    assert!(!scroll_forward(&mut app, "id:table:Files", 1.)?);
    Ok(())
}

#[test]
fn opens_from_grid_table_group_and_detail_and_restores_shelf() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut names: Vec<_> = (1..=75).map(|n| format!("Saga {n:02}")).collect();
    names[2] = "Saga 03 Lantern".into();
    names.reverse(); // Database IDs run in the opposite order to this group.
    names.push("Map.pdf".into());
    let config = shelf(dir.path(), names);
    let mut app = window(&config);
    app.wait_for("label:Map.pdf")?;
    app.press("label:Map.pdf")?;
    app.wait_for("label:Save file")?;
    assert_eq!(app.screen().input_text("label:Title")?, Some("Map.pdf"));
    app.press("label:Back to library")?;

    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("label:View")?;
    app.press("label:View")?;
    app.press("label:By title")?;
    app.wait_for("label:Saga")?;
    app.press("label:List")?;
    app.wait_for("id:table:Groups >> Saga")?;
    app.press("id:table:Groups >> Saga")?;
    let last = "id:table:Files >> Saga 75";
    app.wait_for("id:table:Files >> Saga 01")?;
    scroll_until(&mut app, "id:table:Files", last)?;
    scroll_forward(&mut app, "id:table:Files", 1200.)?;
    app.press(last)?;
    app.wait_for("Text of Saga 75")?;
    app.press("label:Back to library")?;
    app.wait_for("label:All groups")?;
    app.wait_for(last)?;

    // Right-click a different row after a primary press opened the book.
    let previous = "id:table:Files >> Saga 74";
    app.right_click(previous)?;
    app.choose_menu_item("View details")?;
    app.wait_for("label:Open file")?;
    assert_eq!(app.screen().input_text("label:Title")?, Some("Saga 74"));
    app.press("label:Open file")?;
    app.wait_for("Text of Saga 74")?;
    app.press_key("mod+[")?;
    app.wait_for(previous)?;

    app.type_text("label:Search library", "Lantern")?;
    app.submit("label:Search library")?;
    app.wait_for("id:table:Files >> Saga 03 Lantern")?;
    app.wait_for_gone("label:All groups", WAIT)?;
    app.press("label:Lucky")?;
    let pick = "label:Lucky picks >> label:Saga 03 Lantern";
    app.wait_for(pick)?;
    app.press(pick)?;
    app.wait_for("Text of Saga 03 Lantern")?;
    app.press_key("mod+[")?;
    app.wait_for("id:table:Files >> Saga 03 Lantern")?;
    assert_eq!(
        app.screen().input_text("label:Search library")?,
        Some("Lantern")
    );
    app.press("label:Clear")?;
    app.wait_for("id:table:Files >> Saga 01")?;
    app.wait_for("label:All groups")?;
    app.press("id:navigation >> label:All files")?;
    app.wait_for_gone("label:All groups", WAIT)?;
    app.wait_for("id:shelf >> label:Map.pdf")?;
    app.press("id:shelf >> label:Map.pdf")?;
    app.wait_for("label:Save file")
}

#[test]
fn selecting_and_favoriting_never_open_a_book() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec!["Alpha".into(), "Beta".into()]);
    let mut app = window(&config);
    app.wait_for("label:Alpha")?;
    app.press("label:Select files")?;
    app.press("label:Alpha")?;
    app.wait_for("1 selected")?;
    app.press("label:Select Alpha")?;
    app.wait_for("0 selected")?;
    app.press("label:Favorite >> nth=0")?;
    app.wait_for("label:Unfavorite")?;
    app.wait_for("0 selected")?;
    app.press("label:List")?;
    app.wait_for("id:table:Files >> Beta")?;
    app.press("id:table:Files >> Alpha")?;
    app.wait_for("1 selected")?;
    app.press("id:table:Files >> label:Unfavorite")?;
    app.wait_for_gone("label:Unfavorite", WAIT)?;
    app.wait_for("1 selected")?;
    app.press("label:Lucky")?;
    app.wait_for("label:Lucky picks >> label:Beta")?;
    app.press("label:Lucky picks >> label:Beta")?;
    app.wait_for("2 selected")?;

    // The row named by the hit owns its menu even with other rows selected.
    app.right_click("id:table:Files >> Title")?;
    assert!(app.menu().is_none());
    app.right_click("id:table:Files")?;
    assert!(app.menu().is_none());
    app.right_click("id:table:Files >> Beta")?;
    app.choose_menu_item("View details")?;
    app.wait_for("label:Save file")?;
    assert_eq!(app.screen().input_text("label:Title")?, Some("Beta"));
    Ok(())
}

#[test]
fn tags_load_more_and_edit_in_a_dialog() -> Result<(), String> {
    use biblio_core::commands::tag;
    use nsh_testing::DialogAnswer;
    let profile = tempfile::tempdir().unwrap();
    seed(profile.path(), |db| async move {
        for n in 1..=130 {
            tag::tag_create(db.clone(), format!("Tag {n:03}"), None).await?;
        }
        Ok(())
    });
    let mut app = window(profile.path());
    app.wait_for("Your library is empty")?;
    app.press("label:Tags")?;
    app.wait_for("100 of 130 tags")?;
    scroll_until(&mut app, "id:table:Tags", "Tag 130")?;
    app.wait_for("130 tags")?;
    // The pencil opens the record in a dialog.
    app.press("label:Edit Tag 130")?;
    app.wait_for("label:Name")?;
    app.clear("label:Name")?;
    app.type_text("label:Name", "Tag 999")?;
    app.press("label:Save")?;
    app.wait_for("Tag 999")?;
    app.wait_for_gone("label:Name", WAIT)?;
    // The bin asks first.
    app.on_dialog(|d| {
        assert!(d.title.as_deref().unwrap_or_default().contains("Tag 999"));
        DialogAnswer::Press("Delete".into())
    });
    app.press("label:Delete Tag 999")?;
    app.wait_for("129 tags")?;
    // A new one comes from the header.
    app.press("label:New tag")?;
    app.wait_for("label:Name")?;
    app.type_text("label:Name", "Tag 000")?;
    app.press("label:Create")?;
    app.wait_for("130 tags")?;
    app.wait_for("Tag 000")
}

#[test]
fn grouped_view_opens_a_group_and_selects_what_is_shown() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut names: Vec<_> = (1..=31).map(|n| format!("Saga {n:02}")).collect();
    names.extend(["Pair 1".into(), "Pair 2".into(), "Solo".into()]);
    let config = shelf(dir.path(), names);
    seed(&config, |db| async move {
        biblio_core::commands::category::category_create(
            db,
            "Empty".into(),
            None,
            "novel".into(),
            None,
        )
        .await?;
        Ok(())
    });
    let mut app = window(&config);
    app.wait_for("34 files")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("label:View")?;
    app.press("label:View")?;
    app.press("label:By title")?;
    app.wait_for("label:Saga")?;
    app.press("label:Select files")?;
    // The groups themselves are not files.
    app.press("label:Select all shown")?;
    app.wait_for("0 selected")?;
    app.press("label:Saga")?;
    app.wait_for("label:Saga 01")?;
    app.wait_for("label:All groups")?;
    app.press("label:Select all shown")?;
    app.wait_for("31 selected")?;
    app.press("label:All groups")?;
    app.wait_for("label:Pair")?;
    app.press("label:Pair")?;
    app.wait_for("label:Pair 2")?;
    app.press("label:Select all shown")?;
    app.wait_for("2 selected")?;
    app.press("id:navigation >> label:Empty")?;
    app.wait_for("This category is empty")?;
    assert!(!app.shows("Select all shown"));
    app.press("label:Select files")?;
    app.press("label:Select all shown")?;
    app.wait_for("0 selected")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("2 selected")
}

fn drop_path(app: &mut Headless, onto: &str, source: &Path) -> Result<(), String> {
    app.drop_files(
        onto,
        vec![url::Url::from_file_path(source).unwrap().to_string()],
    )
}

fn wait_for_add(app: &mut Headless) -> Result<(), String> {
    app.wait_until("the shelf's Add button is ready", WAIT, |screen| {
        screen
            .press_target("label:Add files")
            .is_ok_and(|target| target.is_some())
    })
}

fn add_menu(app: &mut Headless, choice: &str) -> Result<(), String> {
    wait_for_add(app)?;
    app.press("label:Add files")?;
    let choice = format!("label:{choice}");
    app.wait_for(&choice)?;
    app.press(&choice)
}

fn native_import_menu(app: &mut Headless) -> Result<(), String> {
    use nsh_core::{
        Command, EventKind, EventPayload, PayloadValue, ROOT_ID,
        desktop::{DesktopCommand, MenuItem},
    };
    let id = app
        .screen()
        .commands()
        .iter()
        .rev()
        .find_map(|(_, command)| {
            let Command::Desktop(command) = command else {
                return None;
            };
            let DesktopCommand::SetMenu(Some(items)) = command.as_ref() else {
                return None;
            };
            items.iter().find_map(|item| match item {
                MenuItem::Submenu { label, items, .. } if label == "File" => {
                    items.iter().find_map(|item| match item {
                        MenuItem::Action(item) if item.label == "Import Files…" => Some(item.id),
                        _ => None,
                    })
                }
                _ => None,
            })
        })
        .ok_or("The File menu has no Import Files command")?;
    app.engine().control().dispatch_event(
        ROOT_ID,
        EventKind::Menu,
        EventPayload::Map(vec![("id", PayloadValue::Number(f64::from(id)))]),
    );
    Ok(())
}

#[test]
fn existing_item_actions_remain_reachable() -> Result<(), String> {
    use nsh_testing::DialogAnswer;
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec!["Existing".into()]);
    let source = dir.path().join("Existing.txt");
    fs::write(&source, "Distinct incoming book").unwrap();
    let mut app = window(&config);
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("label:Existing")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    drop_path(&mut app, "label:Choose files", &source)?;
    app.wait_for("label:Title")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Existing")?;
    app.wait_for("label:Existing.txt · Possible duplicate")?;
    assert!(!app.shows("Import 1 file"));
    app.press("label:Replace existing file")?;
    app.wait_for("The new book inherits the existing book's metadata. The previous book is removed after the new one is recorded.")?;
    app.press_key("escape")?;
    app.wait_for_gone("label:Confirm import", WAIT)?;
    app.press_key("enter")?;
    app.wait_for("label:Confirm import")?;
    app.press("label:Cancel")?;

    app.on_dialog(|dialog| {
        assert_eq!(
            dialog.title.as_deref(),
            Some("Move the incoming file to the Trash?")
        );
        DialogAnswer::Press("Cancel".into())
    });
    app.press("label:Move incoming source to Trash")?;
    app.wait_for("label:Existing.txt · Possible duplicate")?;
    assert_eq!(
        fs::read_to_string(&source).unwrap(),
        "Distinct incoming book"
    );

    app.clear("label:Progress")?;
    app.type_text("label:Progress", "Fixture progress")?;
    app.press("label:Import this file")?;
    app.wait_for("1 file into Shelf")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Existing.txt · Imported")?;
    app.wait_for("label:Choose files")?;

    let skip = dir.path().join("Skip this.txt");
    fs::write(&skip, "Skipped source contents").unwrap();
    drop_path(&mut app, "label:Choose files", &skip)?;
    app.wait_for("label:Skip this.txt · Ready for review")?;
    app.press("label:Skip this.txt · Ready for review")?;
    app.press("label:Skip")?;
    app.wait_for("label:Skip this.txt · Skipped")?;
    assert_eq!(
        fs::read_to_string(&skip).unwrap(),
        "Skipped source contents"
    );

    drop(app);
    wait_for_profile_closed(&config)?;
    seed(&config, |db| async move {
        let records = biblio_core::commands::file::listing::file_list(
            db, None, None, None, None, None, None, None, None, None,
        )
        .await?;
        assert!(
            records
                .files
                .iter()
                .any(|item| { item.progress.as_deref() == Some("Fixture progress") })
        );
        let mut bodies = records
            .files
            .iter()
            .map(|item| fs::read_to_string(&item.path).unwrap())
            .collect::<Vec<_>>();
        bodies.sort();
        assert_eq!(bodies, ["Distinct incoming book", "Text of Existing"]);
        Ok(())
    });
    Ok(())
}

#[test]
fn mixed_and_background_results_keep_current_page() -> Result<(), String> {
    use biblio_core::commands::category::category_create;
    use nsh_testing::DialogAnswer;
    use std::{fs, sync::mpsc};

    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec!["Existing".into()]);
    seed(&config, |db| async move {
        category_create(db, "Other shelf".into(), None, "novel".into(), None).await?;
        Ok(())
    });
    let first = dir.path().join("Accepted.txt");
    let duplicate = dir.path().join("Existing.txt");
    let second = dir.path().join("Held for writing.txt");
    let third = dir.path().join("Stopped.txt");
    let draft = dir.path().join("Other draft.txt");
    for path in [&first, &duplicate, &second, &third, &draft] {
        fs::write(
            path,
            format!(
                "Independent source text in {}",
                path.file_name().unwrap().to_string_lossy()
            ),
        )
        .unwrap();
    }
    let (started, wrote) = mpsc::channel();
    let (release, hold) = mpsc::channel();
    let mut image = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(2, 2)
        .write_to(&mut image, image::ImageFormat::Png)
        .unwrap();
    let http = ImportResponses::start(move |request, _| {
        assert!(request.starts_with("GET /held.png "));
        started.send(()).unwrap();
        hold.recv_timeout(Duration::from_secs(20)).unwrap();
        (200, "image/png", image.get_ref().clone())
    });
    let mut app = window(&config);
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("label:Existing")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    app.drop_files(
        "label:Choose files",
        [&first, &duplicate]
            .into_iter()
            .map(|path| url::Url::from_file_path(path).unwrap().to_string())
            .collect(),
    )?;
    app.wait_for("label:Existing.txt · Ready for review")?;
    app.press("label:Existing.txt · Ready for review")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Existing")?;
    app.wait_for("label:Existing.txt · Possible duplicate")?;
    app.wait_for("label:Import 1 file")?;
    app.press("label:Import 1 file")?;
    app.wait_for("1 file into Shelf")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Accepted.txt · Imported")?;
    assert!(app.shows("Existing.txt · Possible duplicate"));
    assert!(app.shows("Choose files"));
    assert!(duplicate.is_file());

    app.press("label:Import category")?;
    app.press("label:Other shelf · 0 pending")?;
    app.wait_for_gone("label:Existing.txt · Possible duplicate", WAIT)?;
    drop_path(&mut app, "label:Choose files", &draft)?;
    app.wait_for("label:Other draft.txt · Ready for review")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Other shelf draft title")?;

    app.press("label:Import category")?;
    app.press("label:Shelf · 1 pending")?;
    app.wait_for("label:Existing.txt · Possible duplicate")?;
    // Register separately so the held write precedes the remaining source.
    drop_path(&mut app, "label:Choose files", &second)?;
    app.wait_for("label:Held for writing.txt · Ready for review")?;
    app.press("label:Held for writing.txt · Ready for review")?;
    app.press("label:Use cover URL…")?;
    app.type_text("label:Cover URL", &http.endpoint("/held.png"))?;
    app.press("label:Use URL")?;
    drop_path(&mut app, "label:Choose files", &third)?;
    app.wait_for("label:Stopped.txt · Ready for review")?;
    app.press("label:Import 2 files")?;
    app.wait_for("2 files into Shelf")?;
    app.press("label:Confirm import")?;
    wrote.recv_timeout(WAIT).unwrap();

    app.on_dialog(|dialog| {
        let description = dialog.message.as_deref().unwrap_or_default();
        assert!(
            description.contains("2 files can still be stopped."),
            "{description}"
        );
        assert!(
            description.contains("1 file already writing will finish"),
            "{description}"
        );
        assert!(
            description.contains("Held for writing.txt"),
            "{description}"
        );
        DialogAnswer::Press("Discard batch".into())
    });
    app.press("label:Discard batch…")?;
    app.wait_for("Batch discarded · 1 still writing")?;
    app.wait_for("label:Stopped.txt · Cancelled")?;

    app.press("label:Import category")?;
    app.press("label:Other shelf · 1 pending")?;
    app.wait_for("label:Other draft.txt · Ready for review")?;
    assert_eq!(
        app.screen().input_text("label:Title")?,
        Some("Other shelf draft title")
    );
    app.press("id:navigation >> label:Settings")?;
    app.wait_for("label:Storage folder")?;
    app.type_text("label:Storage folder", "/keyboard-focus-check")?;
    release.send(()).unwrap();
    app.wait_for("2 files imported into Shelf")?;
    app.press_key("a")?;
    assert!(
        app.screen()
            .input_text("label:Storage folder")?
            .is_some_and(|text| text.ends_with("/keyboard-focus-checka"))
    );
    app.press("label:View batch · Shelf")?;
    app.wait_for("label:Held for writing.txt · Imported")?;
    app.wait_for("label:Stopped.txt · Cancelled")?;
    app.press("label:View shelf")?;
    app.wait_for("label:Accepted.txt")?;
    app.idle(Duration::from_millis(100))?;
    app.press_key("enter")?;
    app.wait_for("Independent source text in Accepted.txt")?;
    app.press("label:Back to library")?;
    app.wait_for("label:Held for writing.txt")?;
    app.press("label:Held for writing.txt")?;
    app.wait_for("Independent source text in Held for writing.txt")?;
    assert!(third.is_file());
    assert!(duplicate.is_file());
    assert!(draft.is_file());
    Ok(())
}

#[test]
fn reopened_import_recovery_checks_only_the_selected_source() -> Result<(), String> {
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec!["Existing".into()]);
    let fixture_root = dir.path().canonicalize().unwrap();
    let volume = fixture_root.join("Selection volume");
    let first = volume.join("First isolated source.txt");
    let other = volume.join("Other isolated source.txt");
    let artifacts = dir.path().join("isolation");
    fs::create_dir(&artifacts).unwrap();
    // A copied library can contain receipts without the original profile's
    // authority to restore a file. Recovery in this fixture is read-only.
    let prepare = tokio::runtime::Runtime::new().unwrap();
    prepare.block_on(async {
        let pool = SqlitePoolOptions::new()
            .connect_with(SqliteConnectOptions::new().filename(config.join("biblio.db")))
            .await
            .unwrap();
        for (id, name, source) in [(1, "Shelf", &first), (2, "Other shelf", &other)] {
            let isolated = artifacts.join(source.file_name().unwrap());
            fs::write(&isolated, name).unwrap();
            sqlx::query(
                "INSERT INTO duplicate_source_disposals (
                operation, category_id, category_name, storage_root, target_directory,
                target_volume_identity, target_directory_identity, source_path,
                source_identity, source_parent_identity, source_volume_identity,
                isolation_path, old_file_id, old_edit_digest, authorization_id, phase
            ) VALUES (?, ?, ?, ?, ?, '\"fixture-volume\"', '{}', ?, '{}', '{}', '\"source-volume\"',
                      ?, 1, 'fixture', 'missing-authority', 'isolated')",
            )
            .bind(uuid::Uuid::new_v4().to_string())
            .bind(id)
            .bind(name)
            .bind(dir.path().join("books").to_str().unwrap())
            .bind(dir.path().join("books").join(name).to_str().unwrap())
            .bind(source.to_str().unwrap())
            .bind(isolated.to_str().unwrap())
            .execute(&pool)
            .await
            .unwrap();
        }
        pool.close().await;
    });

    let mut app = window(&config);
    app.set_viewport(size(px(550.), px(780.)))?;
    app.wait_for("label:Import recovery")?;
    app.press("label:Import recovery")?;
    app.wait_for("Shelf · First isolated source.txt")?;
    app.wait_for("Other shelf · Other isolated source.txt")?;
    app.wait_for("Duplicate source disposition")?;
    app.wait_for(&format!(
        "Target folder · {}",
        dir.path().join("books/Shelf").display()
    ))?;
    let waiting_first = format!(
        "Reconnect the volume at {} and check again.",
        first.display()
    );
    let waiting_other = format!(
        "Reconnect the volume at {} and check again.",
        other.display()
    );
    app.wait_for(&waiting_first)?;
    app.wait_for(&waiting_other)?;
    fs::create_dir(&volume).unwrap();
    app.press("label:Check again · First isolated source.txt")?;
    app.wait_for(
        "Needs inspection · This profile has no authority to restore the isolated source",
    )?;
    app.wait_for_gone(&waiting_first, WAIT)?;
    assert!(app.shows(&waiting_other));
    assert!(!first.exists() && !other.exists());
    assert_eq!(
        fs::read_to_string(artifacts.join(first.file_name().unwrap())).unwrap(),
        "Shelf"
    );
    assert_eq!(
        fs::read_to_string(artifacts.join(other.file_name().unwrap())).unwrap(),
        "Other shelf"
    );
    app.press_key("mod+[")?;
    app.wait_for("label:Import recovery")?;
    app.press_key("enter")?;
    app.wait_for("label:Check again · First isolated source.txt")?;
    Ok(())
}

#[test]
fn transfer_results_stay_with_the_batch_that_owns_the_source() -> Result<(), String> {
    use biblio_core::commands::{category::category_create, llm};
    use serde_json::json;
    use std::{fs, sync::mpsc};

    let (calls, model_calls) = mpsc::channel();
    let mut request_count = 0;
    let model = ImportResponses::start(move |request, body| {
        assert!(request.starts_with("POST /v1/chat/completions "));
        assert!(String::from_utf8_lossy(body).contains("Transferred.txt"));
        request_count += 1;
        calls.send(request_count).unwrap();
        if request_count > 1 {
            return (503, "application/json", Vec::new());
        }
        let fixture = json!({
            "id": "fixture-transfer", "object": "chat.completion", "created": 0,
            "model": "fixture", "choices": [{
                "index": 0, "finish_reason": "tool_calls",
                "message": {"role": "assistant", "content": "", "tool_calls": [{
                    "id": "fixture-submit", "type": "function", "function": {
                        "name": "submit", "arguments": "{\"display_name\":\"Original inferred title\"}"
                    }
                }]}
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        });
        (200, "application/json", fixture.to_string().into_bytes())
    });
    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec![]);
    let endpoint = model.endpoint("/v1");
    seed(&config, |db| async move {
        category_create(db.clone(), "Comics".into(), None, "comic".into(), None).await?;
        category_create(
            db.clone(),
            "Target shelf".into(),
            None,
            "novel".into(),
            None,
        )
        .await?;
        llm::llm_config_set(
            db,
            llm::LlmConfig {
                enabled: true,
                analyze_content: false,
                base_url: endpoint,
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    });
    let source = dir.path().join("Transferred.txt");
    fs::write(&source, "Text from the same unique source").unwrap();
    let mut app = window(&config);
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    drop_path(&mut app, "label:Choose files", &source)?;
    app.wait_for("label:Transferred.txt · Ready for review")?;
    assert_eq!(model_calls.recv_timeout(WAIT).unwrap(), 1);
    app.clear("label:Title")?;
    app.type_text("label:Title", "Origin correction")?;

    app.set_viewport(size(px(550.), px(980.)))?;
    app.wait_for("label:Navigation")?;
    app.wait_for("label:Move to another category")?;
    app.press("label:Move to another category")?;
    app.wait_for("label:Comics")?;
    app.press("label:Comics")?;
    app.wait_for("The source is no longer accepted by the target schema")?;
    assert_eq!(
        app.screen().input_text("label:Title")?,
        Some("Origin correction")
    );

    app.press("label:Move to another category")?;
    app.press("label:Target shelf")?;
    assert_eq!(model_calls.recv_timeout(WAIT).unwrap(), 2);
    app.wait_for("Target shelf · 1 pending")?;
    app.wait_for("label:Transferred.txt · Needs review")?;
    app.wait_for("label:Title")?;
    assert_ne!(
        app.screen().input_text("label:Title")?,
        Some("Origin correction")
    );
    assert!(!app.shows("Import 1 file"));
    assert!(source.is_file());
    app.press("label:Import category")?;
    app.press("label:Shelf · 0 pending")?;
    app.wait_for_gone("label:Transferred.txt · Needs review", WAIT)?;
    Ok(())
}

#[test]
fn setup_and_source_entry_points() -> Result<(), String> {
    use std::{
        collections::VecDeque,
        fs,
        sync::{Arc, Mutex},
    };

    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let storage = dir.path().join("books");
    let sources = dir.path().join("sources");
    let folder = sources.join("Folder");
    fs::create_dir_all(&folder).unwrap();
    fs::create_dir(&storage).unwrap();
    let probe = storage.join(".biblio_test");
    fs::write(&probe, "Keep this pre-existing file").unwrap();
    let solo = sources.join("Picked.txt");
    fs::write(&solo, "The picker source has an independent body.").unwrap();
    let folder_book = folder.join("Folder member.txt");
    fs::write(&folder_book, "The folder source has an independent body.").unwrap();
    let dropped = sources.join("Dropped.txt");
    fs::write(&dropped, "FIRST LIBRARY DROP BODY").unwrap();
    let refused = sources.join("Unavailable.txt");
    fs::write(&refused, "This selection should not be queued").unwrap();

    let picks = Arc::new(Mutex::new(VecDeque::from([
        (false, None),
        (false, Some(vec![solo.clone()])),
        (true, Some(vec![folder.clone()])),
        (false, Some(vec![refused.clone()])),
    ])));
    let selected = picks.clone();
    let replace_storage = storage.clone();
    let original = dir.path().join("original-books");
    let older = original.clone();
    let mut app = headless(
        root_with_import_options(
            &config,
            ImportOptions {
                pick_sources: Some(Arc::new(move |folders| {
                    let (expected, paths) = selected
                        .lock()
                        .unwrap()
                        .pop_front()
                        .expect("expected source chooser");
                    assert_eq!(folders, expected);
                    if paths
                        .as_ref()
                        .is_some_and(|paths| paths[0].ends_with("Unavailable.txt"))
                    {
                        fs::rename(&replace_storage, &older).unwrap();
                        fs::create_dir(&replace_storage).unwrap();
                    }
                    paths
                })),
                ..Default::default()
            },
        )
        .unwrap(),
    );

    app.wait_for("Your library is empty")?;
    app.wait_for("label:Choose storage folder…")?;
    drop_path(&mut app, "Your library is empty", &dropped)?;
    app.wait_for("Choose a target category, then add the sources again.")?;
    app.press("label:Choose storage folder…")?;
    app.wait_for("label:Storage folder")?;
    app.type_text("label:Storage folder", storage.to_str().unwrap())?;
    app.press("label:Save storage folder")?;
    app.wait_for("Saved")?;
    app.press("label:Copy")?;
    app.wait_for(
        "Copies imported files into the storage folder and leaves the originals in place.",
    )?;
    app.press("label:Back to import setup")?;
    app.wait_for(storage.to_str().unwrap())?;
    app.press("label:New category")?;
    app.wait_for("label:Category name")?;
    app.type_text("label:Category name", "Novels")?;
    app.press("label:Create category")?;
    app.wait_for("This category is empty")?;
    assert!(dropped.is_file(), "setup never consumes a rejected drop");
    assert_eq!(
        fs::read_to_string(&probe).unwrap(),
        "Keep this pre-existing file"
    );

    add_menu(&mut app, "Choose files…")?;
    app.wait_for("This category is empty")?;
    native_import_menu(&mut app)?;
    app.wait_for("label:Choose files")?;
    assert!(!app.shows("Ready for review"));
    app.press("id:navigation >> label:Novels")?;
    app.wait_for("This category is empty")?;
    add_menu(&mut app, "Choose files…")?;
    app.wait_for("Picked.txt · Ready for review")?;
    app.press("label:Choose folders")?;
    app.wait_for("Folder member.txt · Ready for review")?;

    app.press("id:navigation >> label:Novels")?;
    app.wait_for("This category is empty")?;
    wait_for_add(&mut app)?;
    drop_path(&mut app, "This category is empty", &dropped)?;
    app.wait_for("Dropped.txt · Ready for review")?;
    app.press("label:Choose files")?;
    app.wait_for("The storage folder or its volume changed. Check the storage folder in Settings. Add the sources again.")?;
    assert!(refused.is_file());
    assert!(!app.shows("Unavailable.txt · Ready for review"));
    assert!(picks.lock().unwrap().is_empty());
    fs::remove_dir(&storage).unwrap();
    fs::rename(original, &storage).unwrap();

    for source in [&solo, &folder_book, &dropped] {
        assert!(source.is_file(), "analysis retains each source");
    }
    assert!(
        fs::read_dir(storage.join("Novels"))
            .unwrap()
            .next()
            .is_none()
    );
    app.press("label:Dropped.txt · Ready for review")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Retitled from review")?;
    app.wait_for("Dropped.txt · Ready for review")?;
    app.press("label:Import 3 files")?;
    app.wait_for("3 files into Novels")?;
    app.wait_for("Retitled from review")?;
    app.wait_for("Copy · Keep the source files")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Retitled from review")?;
    app.press("label:Retitled from review")?;
    app.wait_for("FIRST LIBRARY DROP BODY")?;
    assert!(dropped.is_file(), "confirmed Copy retains the source");
    assert!(
        refused.is_file(),
        "the stale picker selection was never accepted"
    );
    assert_eq!(fs::read_dir(storage.join("Novels")).unwrap().count(), 3);
    Ok(())
}

/// A local, read-only fixture server for the model and VNDB boundaries.
struct ImportResponses {
    address: std::net::SocketAddr,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl ImportResponses {
    fn start(
        mut response: impl FnMut(&str, &[u8]) -> (u16, &'static str, Vec<u8>) + Send + 'static,
    ) -> Self {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
        };

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let worker = std::thread::spawn(move || {
            while !quit.load(Ordering::Relaxed) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(e) => panic!("import fixture listener: {e}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(WAIT)).unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                if !reader.read_line(&mut line).is_ok_and(|len| len > 0) {
                    continue;
                }
                let request = line.trim().to_owned();
                let mut length = 0;
                loop {
                    line.clear();
                    if !reader.read_line(&mut line).is_ok_and(|len| len > 0) || line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let (status, mime, body) = response(&request, &body);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len(),
                );
                let _ = stream.write_all(&body);
            }
        });
        Self {
            address,
            stop,
            worker: Some(worker),
        }
    }

    fn endpoint(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }
}

impl Drop for ImportResponses {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}

#[test]
fn late_sources_keep_the_active_editor_and_page() -> Result<(), String> {
    use biblio_core::commands::{category, llm, settings};
    use serde_json::json;
    use std::{
        fs,
        sync::{Arc, Mutex, mpsc},
    };
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let storage = dir.path().join("books");
    fs::create_dir(&storage).unwrap();
    let earlier = dir.path().join("Earlier.txt");
    let later = dir.path().join("Later.txt");
    let background = dir.path().join("Background.txt");
    for source in [&earlier, &later, &background] {
        fs::write(source, "Independent source").unwrap();
    }
    let (sent, received) = mpsc::channel();
    let model = ImportResponses::start(move |request, body| {
        assert!(request.starts_with("POST /v1/chat/completions "));
        let request = std::str::from_utf8(body).unwrap();
        let title = ["Earlier", "Later", "Background"]
            .into_iter()
            .find(|title| request.contains(&format!("{title}.txt")))
            .expect("filename in model request");
        sent.send(title).unwrap();
        let body = json!({
            "id": "fixture", "object": "chat.completion", "created": 0,
            "model": "fixture", "choices": [{
                "index": 0, "finish_reason": "tool_calls",
                "message": {"role": "assistant", "content": "", "tool_calls": [{
                    "id": "fixture-submit", "type": "function", "function": {
                        "name": "submit", "arguments": json!({"display_name": title}).to_string()
                    }
                }]}
            }],
            "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
        });
        (200, "application/json", body.to_string().into_bytes())
    });
    seed(&config, |db| async {
        settings::settings_set(
            db.clone(),
            "storage_path".into(),
            storage.display().to_string(),
        )
        .await?;
        for name in ["First shelf", "Second shelf"] {
            category::category_create(db.clone(), name.into(), None, "novel".into(), None).await?;
        }
        llm::llm_config_set(
            db,
            llm::LlmConfig {
                enabled: true,
                analyze_content: false,
                base_url: model.endpoint("/v1"),
                ..Default::default()
            },
        )
        .await?;
        Ok(())
    });
    let (began, wait_began) = mpsc::channel();
    let (release, pending) = mpsc::channel();
    let pending = Mutex::new(pending);
    let mut app = headless(
        root_with_import_options(
            &config,
            ImportOptions {
                before_completion: Some(Arc::new(move |paths| {
                    let source = paths[0].file_stem().unwrap().to_string_lossy();
                    if source != "Later" {
                        began.send(source.into_owned()).unwrap();
                        pending
                            .lock()
                            .unwrap()
                            .recv_timeout(Duration::from_secs(20))
                            .unwrap();
                    }
                })),
                ..Default::default()
            },
        )
        .unwrap(),
    );

    app.wait_for("id:navigation >> label:First shelf")?;
    app.press("id:navigation >> label:First shelf")?;
    app.wait_for("This category is empty")?;
    wait_for_add(&mut app)?;
    app.press("label:Add files")?;
    app.wait_for("label:Choose files…")?;
    app.press_key("escape")?;
    drop_path(&mut app, "This category is empty", &earlier)?;
    assert_eq!(wait_began.recv_timeout(WAIT).unwrap(), "Earlier");

    app.press("id:navigation >> label:Second shelf")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    drop_path(&mut app, "label:Choose files", &later)?;
    app.wait_for("Later.txt · Ready for review")?;
    assert_eq!(received.recv_timeout(WAIT).unwrap(), "Later");
    app.clear("label:Title")?;
    app.type_text("label:Title", "Alph")?;

    release.send(()).unwrap();
    assert_eq!(received.recv_timeout(WAIT).unwrap(), "Earlier");
    app.idle(Duration::from_millis(100))?;
    app.press_key("a")?;
    assert_eq!(app.screen().input_text("label:Title")?, Some("Alpha"));
    assert!(app.shows("Later.txt · Ready for review"));
    assert!(!app.shows("Earlier.txt · Ready for review"));

    app.press("id:navigation >> label:First shelf")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("Earlier.txt · Ready for review")?;
    drop_path(&mut app, "label:Choose files", &background)?;
    assert_eq!(wait_began.recv_timeout(WAIT).unwrap(), "Background");
    app.press("id:navigation >> label:Settings")?;
    app.wait_for("label:Save storage folder")?;
    release.send(()).unwrap();
    assert_eq!(received.recv_timeout(WAIT).unwrap(), "Background");
    app.idle(Duration::from_millis(100))?;
    assert!(app.screen().matches("label:Save storage folder")?);
    app.press_key("mod+i")?;
    app.wait_for("Background.txt · Ready for review")?;
    assert!(app.shows("Earlier.txt · Ready for review"));
    Ok(())
}

#[test]
fn vndb_review_obeys_the_bound_rules_and_retries_cover() -> Result<(), String> {
    use base64::Engine;
    use biblio_core::commands::{
        category, cover,
        file::listing::file_list,
        schema_admin::{SchemaStepInput, SchemaUpsertPayload, save_definition},
        settings,
    };
    use serde_json::{Value, json};
    use std::{
        fs,
        io::Cursor,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
    };

    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let storage = dir.path().join("books");
    fs::create_dir(&storage).unwrap();
    let without = dir.path().join("Without query");
    let stale = dir.path().join("Stale candidate");
    let selected = dir.path().join("Selected source");
    for source in [&without, &stale, &selected] {
        fs::create_dir(source).unwrap();
        fs::write(source.join("fixture.txt"), "A distinct game member").unwrap();
    }
    seed(&config, |db| async move {
        settings::settings_set(
            db.clone(),
            "storage_path".into(),
            storage.display().to_string(),
        )
        .await?;
        settings::settings_set(db.clone(), "import_mode".into(), "copy".into()).await?;
        for (id, name, category, enabled) in [
            ("with_lookup", "Search games", "With VNDB", true),
            ("without_lookup", "Manual games", "Without VNDB", false),
        ] {
            save_definition(
                db.clone(),
                id.into(),
                SchemaUpsertPayload {
                    name: name.into(),
                    icon: None,
                    description: None,
                    accepted_extensions: vec!["zip".into()],
                    pipeline_template: "galgame".into(),
                    fields: vec![],
                },
                false,
                Some(vec![SchemaStepInput {
                    step_key: "vndb".into(),
                    label: "Use VNDB".into(),
                    enabled,
                    order_index: 0,
                }]),
            )
            .await?;
            category::category_create(db.clone(), category.into(), None, id.into(), None).await?;
        }
        Ok(())
    });

    let mut cover_png = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(32, 24, |x, _| {
        if x < 16 {
            image::Rgb([224, 40, 28])
        } else {
            image::Rgb([26, 177, 205])
        }
    }))
    .write_to(&mut cover_png, image::ImageFormat::Png)
    .unwrap();
    let cover_png = cover_png.into_inner();
    let searches = Arc::new(AtomicUsize::new(0));
    let covers = Arc::new(AtomicUsize::new(0));
    let count_searches = searches.clone();
    let count_covers = covers.clone();
    let cover_url = Arc::new(std::sync::OnceLock::new());
    let fixture_url = cover_url.clone();
    let http = ImportResponses::start(move |request, body| {
        if request.starts_with("POST /kana/vn ") {
            let body: Value = serde_json::from_slice(body).unwrap();
            let term = body["filters"][2].as_str().unwrap();
            let count = count_searches.fetch_add(1, Ordering::SeqCst);
            assert!(matches!(term, "Retry this title" | "Final title"), "{term}");
            if count == 0 {
                return (503, "application/json", Vec::new());
            }
            let title = if term == "Final title" {
                "Curated Game"
            } else {
                "Edited while enabled"
            };
            let body = json!({"results": [{
                "id": "v13", "title": "Fixture candidate", "alttitle": title,
                "developers": [{"name": "Studio romanized", "original": "Fixture Studio"}],
                "image": {"url": fixture_url.get().unwrap(), "thumbnail": null}
            }]});
            return (200, "application/json", body.to_string().into_bytes());
        }
        assert!(request.starts_with("GET /cover.png "), "{request}");
        match count_covers.fetch_add(1, Ordering::SeqCst) {
            0 => (503, "image/png", Vec::new()),
            _ => (200, "image/png", cover_png.clone()),
        }
    });
    cover_url.set(http.endpoint("/cover.png")).unwrap();
    let mut app = headless(
        root_with_import_options(
            &config,
            ImportOptions {
                vndb_endpoint: Some(http.endpoint("/kana/vn")),
                ..Default::default()
            },
        )
        .unwrap(),
    );

    app.wait_for("id:navigation >> label:Without VNDB")?;
    app.press("id:navigation >> label:Without VNDB")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose folders")?;
    drop_path(&mut app, "label:Choose folders", &without)?;
    app.wait_for("Without query · Ready for review")?;
    assert!(!app.screen().matches("label:Search VNDB")?);
    assert!(!app.screen().matches("label:VNDB search")?);
    app.submit("label:Title")?;
    assert_eq!(searches.load(Ordering::SeqCst), 0);

    app.press("id:navigation >> label:With VNDB")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose folders")?;
    drop_path(&mut app, "label:Choose folders", &stale)?;
    app.wait_for("label:Search VNDB")?;
    app.clear("label:VNDB search")?;
    app.type_text("label:VNDB search", "Retry this title")?;
    app.submit("label:VNDB search")?;
    app.wait_for("label:Retry VNDB search")?;
    assert_eq!(
        app.screen().input_text("label:VNDB search")?,
        Some("Retry this title")
    );
    assert_eq!(
        app.screen().input_text("label:Title")?,
        Some("Stale candidate")
    );
    app.press("label:Retry VNDB search")?;
    app.wait_for("label:Fixture candidate")?;
    app.press("label:Fixture candidate")?;
    app.wait_for("Selected VNDB cover")?;
    assert_eq!(
        app.screen().input_text("label:Title")?,
        Some("Edited while enabled")
    );
    assert_eq!(
        app.screen().input_text("label:Additional authors")?,
        Some("Fixture Studio")
    );

    let toggle_lookup = |app: &mut Headless| -> Result<(), String> {
        app.press("id:navigation >> label:Schemas")?;
        app.wait_for("label:Edit Search games")?;
        app.press("label:Edit Search games")?;
        app.wait_for("label:Use VNDB")?;
        app.press("label:Use VNDB")?;
        app.press("label:Save schema")?;
        app.wait_for_gone("label:Use VNDB", WAIT)
    };
    toggle_lookup(&mut app)?;
    app.press_key("mod+i")?;
    app.wait_for("Stale candidate · Re-analyze")?;
    assert!(!app.screen().matches("label:Search VNDB")?);
    app.press("label:Re-analyze")?;
    app.wait_for("Stale candidate · Ready for review")?;
    assert_eq!(
        app.screen().input_text("label:Title")?,
        Some("Edited while enabled")
    );
    assert_eq!(
        app.screen().input_text("label:Additional authors")?,
        Some("Fixture Studio")
    );
    assert!(!app.shows("Selected VNDB cover"));
    assert!(!app.screen().matches("label:Search VNDB")?);
    app.press("label:Import 1 file")?;
    app.wait_for("1 file into With VNDB")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Edited while enabled")?;
    assert_eq!(searches.load(Ordering::SeqCst), 2);
    assert_eq!(covers.load(Ordering::SeqCst), 0);

    toggle_lookup(&mut app)?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose folders")?;
    drop_path(&mut app, "label:Choose folders", &selected)?;
    app.wait_for("label:Search VNDB")?;
    app.clear("label:VNDB search")?;
    app.type_text("label:VNDB search", "Final title")?;
    app.press("label:Search VNDB")?;
    app.wait_for("label:Fixture candidate")?;
    app.press("label:Fixture candidate")?;
    app.wait_for("Selected VNDB cover")?;
    app.wait_for("Selected source · Ready for review")?;
    app.press("label:Import this file")?;
    app.wait_for("1 file into With VNDB")?;
    app.press("label:Confirm import")?;
    app.wait_for("Selected source · Needs review")?;
    app.wait_for("Selected VNDB cover")?;
    assert_eq!(covers.load(Ordering::SeqCst), 1);
    assert!(selected.is_dir());
    app.press("id:navigation >> label:With VNDB")?;
    app.wait_for("label:Edited while enabled")?;
    assert!(
        !app.screen().matches("label:Curated Game")?,
        "failed cover fetch did not create a record"
    );
    app.press_key("mod+i")?;
    app.wait_for("Selected VNDB cover")?;
    app.press("label:Import this file")?;
    app.wait_for("1 file into With VNDB")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Selected source · Imported")?;
    drop(app);
    wait_for_profile_closed(&config)?;

    let mut reopened = window(&config);
    reopened.wait_for("label:Curated Game")?;
    drop(reopened);
    wait_for_profile_closed(&config)?;
    assert_eq!(searches.load(Ordering::SeqCst), 3);
    assert_eq!(covers.load(Ordering::SeqCst), 2);
    seed(&config, |db| async move {
        let listed = file_list(
            db.clone(),
            None,
            None,
            None,
            None,
            None,
            None,
            Some("Curated Game".into()),
            None,
            None,
        )
        .await?;
        assert_eq!(listed.total, 1);
        let game = &listed.files[0];
        assert_eq!(game.display_name, "Curated Game");
        assert_eq!(
            game.authors
                .iter()
                .map(|author| author.name.as_str())
                .collect::<Vec<_>>(),
            ["Fixture Studio"]
        );
        let cover = cover::cover_get(db, game.id).await?;
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(cover.data)
            .unwrap();
        let pixels = image::load_from_memory(&bytes).unwrap().to_rgb8();
        assert_eq!(pixels.dimensions(), (32, 24));
        let red = pixels.get_pixel(4, 8).0;
        let blue = pixels.get_pixel(28, 8).0;
        assert!(red[0] > 200 && red[2] < 50, "{red:?}");
        assert!(blue[0] < 50 && blue[2] > 175, "{blue:?}");
        Ok(())
    });
    Ok(())
}
