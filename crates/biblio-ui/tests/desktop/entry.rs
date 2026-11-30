use super::*;

#[path = "entry_pending.rs"]
mod pending;
use biblio_ui::{ImportOptions, root_with_import_options};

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
    app.wait_for("0 files")?;
    app.wait_for("No folder selected")?;
    app.wait_for("No categories yet")?;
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
    app.wait_for("label:Novel (.txt)")?;
    app.wait_for("label:Comic (.cbz, .zip, .cbr, .rar)")?;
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
    app.press("label:Import only Retitled from review")?;
    app.wait_for("1 file into Novels")?;
    app.wait_for("Retitled from review")?;
    app.press("label:Cancel")?;
    app.wait_for_gone("label:Confirm import", WAIT)?;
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
    app.wait_for("Checking sources…")?;
    app.wait_for("1 source scanning")?;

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
    app.press("label:Cover and metadata")?;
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
    app.press("label:Cover and metadata")?;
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
    app.press("label:Cover and metadata")?;
    app.wait_for("label:Search VNDB")?;
    app.clear("label:VNDB search")?;
    app.type_text("label:VNDB search", "Final title")?;
    app.press("label:Search VNDB")?;
    app.wait_for("label:Fixture candidate")?;
    app.press("label:Fixture candidate")?;
    app.wait_for("Selected VNDB cover")?;
    app.wait_for("Selected source · Ready for review")?;
    app.press("label:Import 1 file")?;
    app.wait_for("1 file into With VNDB")?;
    app.press("label:Confirm import")?;
    app.wait_for("Selected source · Needs review")?;
    app.press("label:Cover and metadata")?;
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
    app.press("label:Cover and metadata")?;
    app.wait_for("Selected VNDB cover")?;
    app.press("label:Import only Curated Game")?;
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

#[test]
fn shelf_picker_rejects_a_changed_storage_root_on_the_shelf() -> Result<(), String> {
    use biblio_core::commands::file::create_replace::file_get;
    use std::{
        fs,
        sync::{Arc, Mutex, mpsc},
    };

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let config = shelf(&root, Vec::new());
    let storage = root.join("books");
    let removed = root.join("offline-books");
    let refused = root.join("Refused.txt");
    let accepted = root.join("Accepted.txt");
    fs::write(&refused, b"Incoming before the root changed").unwrap();
    fs::write(&accepted, b"Incoming after reconnecting").unwrap();
    let (picked, fixture_storage, fixture_removed, rejected, valid) = (
        Mutex::new(false),
        storage.clone(),
        removed.clone(),
        refused.clone(),
        accepted.clone(),
    );
    let (checking, started) = mpsc::channel();
    let (release, hold) = mpsc::channel();
    let hold = Mutex::new(hold);
    let held = accepted.clone();
    let mut app = headless(
        root_with_import_options(
            &config,
            ImportOptions {
                pick_sources: Some(Arc::new(move |folders| {
                    assert!(!folders);
                    let mut picked = picked.lock().unwrap();
                    if *picked {
                        return Some(vec![valid.clone()]);
                    }
                    *picked = true;
                    fs::rename(&fixture_storage, &fixture_removed).unwrap();
                    fs::create_dir(&fixture_storage).unwrap();
                    Some(vec![rejected.clone()])
                })),
                before_completion: Some(Arc::new(move |paths| {
                    if paths == [held.as_path()] {
                        checking.send(()).unwrap();
                        hold.lock().unwrap().recv_timeout(WAIT).unwrap();
                    }
                })),
                ..Default::default()
            },
        )
        .unwrap(),
    );
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("This category is empty")?;
    add_menu(&mut app, "Choose files…")?;
    app.wait_for("The storage folder or its volume changed. Check the storage folder in Settings. Add the sources again.")?;
    assert!(app.shows("This category is empty"), "{:?}", app.screen().texts());
    assert!(!app.shows("Choose files"));
    assert_eq!(fs::read(&refused).unwrap(), b"Incoming before the root changed");
    assert!(fs::read_dir(&storage).unwrap().next().is_none());

    fs::remove_dir(&storage).unwrap();
    fs::rename(removed, storage).unwrap();
    add_menu(&mut app, "Choose files…")?;
    started.recv_timeout(WAIT).unwrap();
    app.wait_for("label:Choose files")?;
    app.press("id:navigation >> label:Settings")?;
    app.wait_for("label:Save storage folder")?;
    release.send(()).unwrap();
    app.idle(Duration::from_millis(100))?;
    assert!(app.shows("Save storage folder"));
    assert!(!app.shows("Choose files"));

    app.press("id:navigation >> label:Shelf")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Accepted.txt · Ready for review")?;
    assert!(!app.shows("Refused.txt"));
    app.press("label:Import 1 file")?;
    app.wait_for("1 file into Shelf")?;
    app.press("label:Confirm import")?;
    app.wait_for("1 file imported into Shelf")?;
    app.wait_for("label:Accepted.txt")?;
    drop(app);
    wait_for_profile_closed(&config)?;
    seed(&config, |db| async move {
        let book = file_get(db.clone(), 1).await?;
        assert_eq!(fs::read(book.path).unwrap(), b"Incoming after reconnecting");
        assert!(file_get(db, 2).await.is_err());
        Ok(())
    });
    assert_eq!(fs::read(refused).unwrap(), b"Incoming before the root changed");
    assert!(!accepted.exists());
    Ok(())
}
