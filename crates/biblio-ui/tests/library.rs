//! The Library page in the real window, on temp profiles seeded through
//! `biblio_core`: the empty and storage notices, the listed files and
//! their count, search, sort, the grouped view and its drill-down, the
//! view_config seed, Lucky, the edit and delete dialogs, and a bulk
//! upload reaching the transfer panel.

use biblio_core::{
    Library,
    commands::{
        author::author_create,
        category::{category_for_slug, category_view_config_set},
        file::create_replace::{FileCreateParams, file_create},
        settings::settings_set,
    },
};
use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::{path::Path, time::Duration};

/// What a profile holds.
#[derive(Default)]
struct Seed {
    /// Sets `storage_path` to a fresh folder.
    storage: bool,
    /// Turns remote storage on (no account, so uploads fail).
    remote: bool,
    /// "Comic" with Alpha, Bravo (both by Kurosawa) and Charlie, then
    /// "Novel", grouped by author and filtered to non-favorites by its
    /// view_config, with Delta and Echo by Tolstoy.
    categories: bool,
}

struct Profile {
    profile: tempfile::TempDir,
    storage: tempfile::TempDir,
    _sources: tempfile::TempDir,
}

fn seed(seed: Seed) -> Profile {
    let profile = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let lib = Library::open(profile.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        // Files import into the storage folder, so it is set while seeding.
        settings_set(
            lib.clone(),
            "storage_path".into(),
            storage.path().to_str().unwrap().into(),
        )
        .await
        .unwrap();
        if seed.remote {
            settings_set(lib.clone(), "remote_enabled".into(), "true".into())
                .await
                .unwrap();
        }
        if seed.categories {
            seed_categories(&lib, sources.path()).await;
        }
        if !seed.storage {
            settings_set(lib.clone(), "storage_path".into(), String::new())
                .await
                .unwrap();
        }
    });
    // Dropping the runtime stops the workers and frees the profile.
    drop(runtime);
    Profile {
        profile,
        storage,
        _sources: sources,
    }
}

/// The two categories and their files of [`Seed::categories`].
async fn seed_categories(lib: &Library, sources: &Path) {
    let comics = category_for_slug(lib.clone(), "comic".into())
        .await
        .unwrap()
        .id;
    let novels = category_for_slug(lib.clone(), "novel".into())
        .await
        .unwrap()
        .id;
    category_view_config_set(
        lib.clone(),
        novels,
        Some(
            r#"{"view_mode":"author","conditions":[{"id":"seed","field":"favorite","op":"is","value":false}]}"#
                .into(),
        ),
    )
    .await
    .unwrap();
    let kurosawa = author_create(lib.clone(), "Kurosawa".into())
        .await
        .unwrap()
        .id;
    let tolstoy = author_create(lib.clone(), "Tolstoy".into())
        .await
        .unwrap()
        .id;
    let files = [
        ("Alpha", "cbz", comics, Some(kurosawa)),
        ("Bravo", "cbz", comics, Some(kurosawa)),
        ("Charlie", "cbz", comics, None),
        ("Delta", "txt", novels, Some(tolstoy)),
        ("Echo", "txt", novels, Some(tolstoy)),
    ];
    for (name, ext, category, author) in files {
        let source = sources.join(format!("{name}.{ext}"));
        std::fs::write(&source, b"PK").unwrap();
        file_create(
            lib.clone(),
            FileCreateParams {
                path: source.to_str().unwrap().into(),
                display_name: name.into(),
                category_id: Some(category),
                author_ids: author.map(|a| vec![a]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    }
}

fn start(profile: &Path) -> Headless {
    Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        ..EngineConfig::new(biblio_ui::root(profile).unwrap())
    })
    .unwrap()
}

/// The app on a seeded profile, once the comic category's files show.
fn opened(s: Seed) -> Result<(Headless, Profile), String> {
    let profile = seed(s);
    let mut app = start(profile.profile.path());
    app.wait_for_within("text:Comic", Duration::from_secs(30))?;
    app.press("text:Comic")?;
    app.wait_for_within("text:— 3 volumes", Duration::from_secs(30))?;
    app.wait_for("label:View Alpha")?;
    Ok((app, profile))
}

fn listed() -> Seed {
    Seed {
        storage: true,
        categories: true,
        ..Seed::default()
    }
}

#[test]
fn an_empty_library_lists_the_three_categories() -> Result<(), String> {
    let profile = seed(Seed {
        storage: true,
        ..Seed::default()
    });
    let mut app = start(profile.profile.path());
    app.wait_for_within("text:— 0 volumes", Duration::from_secs(30))?;
    for name in ["Novel", "Comic", "Galgame"] {
        app.wait_for(&format!("text:{name}"))?;
    }
    assert!(!app.screen().shows("Storage path not configured"));
    assert!(!app.screen().matches("role:button[Categories]")?);
    assert!(!app.screen().matches("role:button[Schemas]")?);
    Ok(())
}

#[test]
fn lists_the_selected_categorys_files_with_their_count() -> Result<(), String> {
    let (mut app, _profile) = opened(listed())?;
    for name in ["Alpha", "Bravo", "Charlie"] {
        app.wait_for(&format!("label:View {name}"))?;
    }
    assert!(!app.screen().matches("label:View Delta")?);
    assert!(!app.screen().shows("Storage path not configured"));
    assert!(!app.screen().shows("Storage path inaccessible"));
    Ok(())
}

#[test]
fn each_category_remembers_its_last_view() -> Result<(), String> {
    let (mut app, profile) = opened(listed())?;
    let comic_descending = |screen: &nsh_testing::Screen| {
        let texts = screen.texts();
        let at = |n: &str| texts.iter().position(|t| *t == n);
        matches!((at("Charlie"), at("Alpha")), (Some(c), Some(a)) if c < a)
    };
    app.press("label:Sort ascending")?;
    app.wait_until(
        "descending order",
        Duration::from_secs(10),
        comic_descending,
    )?;

    // Another category keeps its own view; coming back restores this one.
    app.press("text:Novel")?;
    app.wait_for_within("label:Open Tolstoy (2 items)", Duration::from_secs(10))?;
    app.press("text:Comic")?;
    app.wait_for_within("label:View Alpha", Duration::from_secs(10))?;
    app.wait_until(
        "descending again",
        Duration::from_secs(10),
        comic_descending,
    )?;
    drop(app);

    // The library remembers it: a new session opens it the same way.
    let stored = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let lib = Library::open(profile.profile.path().to_owned(), |_, _| {})
                .await
                .unwrap();
            let comic = category_for_slug(lib.clone(), "comic".into())
                .await
                .unwrap();
            let novel = category_for_slug(lib, "novel".into()).await.unwrap();
            (comic.view_config, novel.view_config)
        });
    assert_eq!(
        stored.0.as_deref(),
        Some(r#"{"view_mode":"flat","sort":{"by":"name","desc":true},"conditions":[]}"#)
    );
    // Visiting a category leaves its own view as it was.
    let novel = stored.1.unwrap();
    assert!(novel.contains(r#""view_mode":"author""#), "{novel}");
    assert!(novel.contains(r#""field":"favorite""#), "{novel}");
    let mut app = start(profile.profile.path());
    app.wait_for_within("text:Comic", Duration::from_secs(30))?;
    app.press("text:Comic")?;
    app.wait_for_within("label:View Alpha", Duration::from_secs(30))?;
    app.wait_until(
        "descending after restart",
        Duration::from_secs(10),
        comic_descending,
    )?;
    Ok(())
}

#[test]
fn a_search_narrows_the_list_and_clearing_it_restores_it() -> Result<(), String> {
    let (mut app, _profile) = opened(listed())?;
    app.type_text("label:Search files and filters", "Bravo")?;
    app.wait_for_gone("label:View Alpha", Duration::from_secs(5))?;
    app.wait_for("text:— 1 volume")?;
    assert!(app.screen().matches("label:View Bravo")?);
    app.press("label:Clear search")?;
    app.wait_for("text:— 3 volumes")?;
    app.wait_for("label:View Alpha")?;
    Ok(())
}

#[test]
fn sorting_reorders_and_the_view_mode_groups_into_collections() -> Result<(), String> {
    let (mut app, _profile) = opened(listed())?;
    let position =
        |app: &mut Headless, name: &str| app.screen().texts().iter().position(|t| *t == name);
    assert!(position(&mut app, "Alpha") < position(&mut app, "Charlie"));
    app.press("label:Sort ascending")?;
    app.wait_until("descending order", Duration::from_secs(10), |screen| {
        let texts = screen.texts();
        let at = |n: &str| texts.iter().position(|t| *t == n);
        matches!((at("Charlie"), at("Alpha")), (Some(c), Some(a)) if c < a)
    })?;

    app.press("label:View")?;
    app.press("text:By author")?;
    app.wait_for_within("label:Open Kurosawa (2 items)", Duration::from_secs(10))?;
    assert!(!app.screen().matches("label:View Charlie")?);
    app.press("label:Open Kurosawa (2 items)")?;
    app.wait_for("label:Back to collections")?;
    app.wait_for("label:View Alpha")?;
    app.wait_for("label:View Bravo")?;
    assert!(!app.screen().matches("label:View Charlie")?);
    app.press("label:Back to collections")?;
    app.wait_for("label:Open Kurosawa (2 items)")?;
    Ok(())
}

#[test]
fn switching_categories_seeds_the_view_from_its_config() -> Result<(), String> {
    let (mut app, _profile) = opened(listed())?;
    app.press("text:Novel")?;
    app.wait_for_within("label:Open Tolstoy (2 items)", Duration::from_secs(10))?;
    app.wait_for("text:— 2 volumes")?;
    app.press("label:Open Tolstoy (2 items)")?;
    app.wait_for("label:View Delta")?;
    // The seeded condition outlives the list's reset on the new filter key;
    // the token search shows it as a chip.
    assert_eq!(app.screen().count("label:Remove Not favorited")?, 1);
    // Back to a category without a config: the flat view.
    app.press("text:Comic")?;
    app.wait_for_within("label:View Alpha", Duration::from_secs(10))?;
    app.wait_for("text:— 3 volumes")?;
    assert!(!app.screen().matches("label:Back to collections")?);
    assert_eq!(app.screen().count("label:Remove Not favorited")?, 0);
    Ok(())
}

#[test]
fn lucky_shows_three_picks_and_shuffles() -> Result<(), String> {
    let (mut app, _profile) = opened(listed())?;
    app.press("role:button[Lucky]")?;
    app.wait_for("text:Three random picks from the current category and active filters.")?;
    for name in ["Alpha", "Bravo", "Charlie"] {
        app.wait_for(&format!("id:lucky-file-cards >> label:View {name}"))?;
    }
    app.press("role:button[Shuffle again]")?;
    app.wait_for("role:button[Shuffle again]")?;
    app.wait_until("shuffle done", Duration::from_secs(10), |screen| {
        screen
            .enabled("role:button[Shuffle again]")
            .unwrap_or(false)
    })?;
    assert_eq!(
        app.screen()
            .count("id:lucky-file-cards >> label:View Alpha")?,
        1
    );
    app.press("label:Close")?;
    app.wait_for_gone("text:Shuffle again", Duration::from_secs(5))?;
    Ok(())
}

#[test]
fn the_storage_notice_opens_settings_and_rechecks_when_it_closes() -> Result<(), String> {
    let profile = seed(Seed {
        categories: true,
        ..Seed::default()
    });
    let mut app = start(profile.profile.path());
    app.wait_for_within("text:Storage path not configured", Duration::from_secs(30))?;
    app.wait_for("text:Select a storage folder to start adding files.")?;
    app.press("role:button[Configure]")?;
    app.wait_for("text:Appearance")?;
    app.press("label:Close")?;
    app.wait_for_gone("text:Appearance", Duration::from_secs(5))?;
    assert!(app.screen().shows("Storage path not configured"));
    Ok(())
}

#[test]
fn an_unreachable_storage_folder_asks_to_reconfigure() -> Result<(), String> {
    let profile = seed(listed());
    let folder = profile.storage.path().to_owned();
    std::fs::remove_dir_all(&folder).unwrap();
    let mut app = start(profile.profile.path());
    app.wait_for_within("text:Storage path inaccessible", Duration::from_secs(30))?;
    app.wait_for("text:The storage folder cannot be accessed.")?;
    // The folder comes back while Settings is open; closing it rechecks.
    app.press("role:button[Reconfigure]")?;
    app.wait_for("text:Appearance")?;
    std::fs::create_dir(&folder).unwrap();
    app.press("label:Close")?;
    app.wait_for_gone("text:Storage path inaccessible", Duration::from_secs(5))?;
    Ok(())
}

#[test]
fn editing_a_file_renames_its_card() -> Result<(), String> {
    let (mut app, _profile) = opened(listed())?;
    app.press("label:Actions for Alpha")?;
    app.press("text:Edit")?;
    app.wait_for("text:Edit File")?;
    app.wait_for("label:Display Name")?;
    // The form refills from `file_get` once; edit after that.
    app.wait(Duration::from_millis(500))?;
    app.clear("label:Display Name")?;
    app.type_text("label:Display Name", "Alpha Prime")?;
    app.press("role:button[Save]")?;
    app.wait_for_gone("text:Edit File", Duration::from_secs(10))?;
    app.wait_for("label:View Alpha Prime")?;
    Ok(())
}

#[test]
fn deleting_a_file_removes_its_card() -> Result<(), String> {
    let (mut app, _profile) = opened(listed())?;
    app.press("label:Actions for Bravo")?;
    app.press("text:Delete")?;
    app.wait_for("text:Delete file?")?;
    app.press("role:button[Delete]")?;
    app.wait_for_gone("text:Delete file?", Duration::from_secs(10))?;
    app.wait_for_gone("label:View Bravo", Duration::from_secs(5))?;
    app.wait_for("text:— 2 volumes")?;
    assert!(app.screen().matches("label:View Alpha")?);
    Ok(())
}

#[test]
fn a_bulk_upload_shows_in_the_transfer_panel() -> Result<(), String> {
    let (mut app, _profile) = opened(Seed {
        remote: true,
        ..listed()
    })?;
    app.press("role:button[Select]")?;
    app.press("label:Select Alpha")?;
    app.wait_for("text:1 file selected")?;
    app.wait_until("upload enabled", Duration::from_secs(5), |screen| {
        screen.enabled("role:button[Upload]").unwrap_or(false)
    })?;
    app.press("role:button[Upload]")?;
    app.wait_for("text:Uploading to Baidu Pan")?;
    // No Baidu account: the worker fails the row.
    app.wait_for_within("text:Failed", Duration::from_secs(10))?;
    Ok(())
}

#[test]
fn files_picked_with_add_import_into_the_selected_category() -> Result<(), String> {
    let profile = seed(Seed {
        storage: true,
        ..Seed::default()
    });
    let source = profile._sources.path().join("Foxtrot.txt");
    std::fs::write(&source, "A short novel.").unwrap();

    let mut app = start(profile.profile.path());
    app.wait_for_within("text:— 0 volumes", Duration::from_secs(30))?;
    app.wait_for("text:Novel")?;
    app.press("text:Novel")?;
    app.on_pick_paths(vec![source])?;
    app.press("label:Add to library")?;
    app.press("label:Choose files…")?;
    app.wait_until("the review offers the file", Duration::from_secs(20), |s| {
        s.shows("Import 1")
    })?;
    app.press("text:Import 1")?;
    // The import reloads the page's list when it completes.
    app.wait_for_within("text:— 1 volume", Duration::from_secs(20))?;
    app.wait_for("label:View Foxtrot.txt")?;
    Ok(())
}

#[test]
fn privacy_mode_replaces_grid_items_with_placeholders() -> Result<(), String> {
    let (mut app, profile) = opened(listed())?;
    app.wait_for("text:Alpha")?;
    assert!(app.screen().matches("label:View Alpha")?);
    app.wait_for("text:Kurosawa")?;

    // Enter selection mode, then enable Privacy Mode in Settings.
    app.press("role:button[Select]")?;
    app.wait_for("text:Select files")?;
    app.press("label:Settings")?;
    app.wait_for("text:Privacy Mode")?;
    app.press("label:Privacy Mode")?;
    app.wait_for("text:Enabled")?;
    app.press("label:Close")?;
    app.wait_for_gone("text:Privacy Mode", Duration::from_secs(5))?;

    // Selection mode exits, Select is disabled, and only placeholder cards show.
    app.wait_for("role:button[Select]")?;
    assert!(!app.screen().enabled("role:button[Select]")?);
    app.wait_until("3 file placeholders", Duration::from_secs(5), |screen| {
        screen.count("id:file-card-placeholder").unwrap_or(0) == 3
    })?;
    for hidden_text in ["Alpha", "Bravo", "Charlie", "Kurosawa"] {
        assert!(!app.screen().shows(hidden_text), "still shows {hidden_text}");
    }
    for hidden_label in [
        "label:View Alpha",
        "label:Actions for Alpha",
        "label:Local only",
    ] {
        assert!(
            !app.screen().matches(hidden_label)?,
            "still matches {hidden_label}"
        );
    }

    // Grouped collection view also shows collection placeholders with no real data.
    app.press("text:Novel")?;
    app.wait_for("text:— 2 volumes")?;
    app.wait_until(
        "1 collection placeholder",
        Duration::from_secs(10),
        |screen| screen.count("id:collection-card-placeholder").unwrap_or(0) == 1,
    )?;
    for hidden_text in ["Tolstoy", "2 volumes"] {
        assert!(!app.screen().shows(hidden_text), "still shows {hidden_text}");
    }
    assert!(!app.screen().matches("label:Open Tolstoy (2 items)")?);
    drop(app);

    // Restarting on the same profile opens directly into placeholder cards without real data.
    let mut app = start(profile.profile.path());
    app.wait_for_within("text:Comic", Duration::from_secs(30))?;
    app.press("text:Comic")?;
    app.wait_for_within("text:— 3 volumes", Duration::from_secs(30))?;
    app.wait_until(
        "3 file placeholders on restart",
        Duration::from_secs(10),
        |screen| screen.count("id:file-card-placeholder").unwrap_or(0) == 3,
    )?;
    for hidden_text in ["Alpha", "Bravo", "Charlie", "Kurosawa"] {
        assert!(!app.screen().shows(hidden_text), "still shows {hidden_text}");
    }

    // Disabling Privacy Mode restores the real cards immediately.
    app.press("label:Settings")?;
    app.wait_for("text:Privacy Mode")?;
    app.press("label:Privacy Mode")?;
    app.wait_for("text:Disabled")?;
    app.press("label:Close")?;
    app.wait_for_gone("text:Privacy Mode", Duration::from_secs(5))?;

    app.wait_for("label:View Alpha")?;
    assert_eq!(app.screen().count("id:file-card-placeholder")?, 0);
    assert!(app.screen().enabled("role:button[Select]")?);
    Ok(())
}

#[test]
fn library_toolbar_privacy_toggle_syncs_with_settings() -> Result<(), String> {
    let (mut app, _profile) = opened(listed())?;
    app.wait_for("label:View Alpha")?;
    app.wait_for("text:Privacy: Off")?;

    app.press("label:Toggle privacy mode")?;
    app.wait_for("text:Privacy: On")?;
    app.wait_until("3 file placeholders", Duration::from_secs(5), |screen| {
        screen.count("id:file-card-placeholder").unwrap_or(0) == 3
    })?;
    assert!(!app.screen().matches("label:View Alpha")?);
    assert!(!app.screen().enabled("role:button[Select]")?);

    app.press("label:Settings")?;
    app.wait_for("text:Privacy Mode")?;
    app.wait_for("text:Enabled")?;
    app.press("label:Close")?;
    app.wait_for_gone("text:Privacy Mode", Duration::from_secs(5))?;

    app.press("label:Toggle privacy mode")?;
    app.wait_for("text:Privacy: Off")?;
    app.wait_for("label:View Alpha")?;
    assert_eq!(app.screen().count("id:file-card-placeholder")?, 0);
    assert!(app.screen().enabled("role:button[Select]")?);
    Ok(())
}

#[test]
fn library_command_bar_grid_alignment_and_shortcut_keycap() -> Result<(), String> {
    let profile = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let lib = Library::open(profile.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        settings_set(
            lib.clone(),
            "storage_path".into(),
            storage.path().to_str().unwrap().into(),
        )
        .await
        .unwrap();
        let comics = category_for_slug(lib.clone(), "comic".into())
            .await
            .unwrap()
            .id;
        for i in 0..8 {
            let name = format!("Book {i:02}");
            let source = sources.path().join(format!("{name}.cbz"));
            std::fs::write(&source, b"PK").unwrap();
            file_create(
                lib.clone(),
                FileCreateParams {
                    path: source.to_str().unwrap().into(),
                    display_name: name,
                    category_id: Some(comics),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        }
    });
    drop(runtime);

    let mut app = start(profile.path());
    app.wait_for_within("text:Comic", Duration::from_secs(30))?;
    app.press("text:Comic")?;
    app.wait_for_within("text:— 8 volumes", Duration::from_secs(30))?;
    app.wait_for("label:View Book 00")?;

    // 1. Top-right Add button keeps balanced top vs right edge margins.
    let screen = app.screen();
    let add = screen
        .layout("label:Add to library")?
        .ok_or("no Add button")?
        .bounds;
    let add_top = add.origin.y.0;
    let add_right = 1280.0 - (add.origin.x.0 + add.size.width.0);
    assert!(
        (add_top - 8.0).abs() <= 1.0 && (add_right - 10.0).abs() <= 1.0,
        "unexpected Add margins top={add_top}, right={add_right}, bounds={add:?}"
    );
    assert!(
        (add_right - add_top).abs() <= 4.0,
        "unbalanced Add margins top={add_top}, right={add_right}"
    );

    // 2. Sidebar bottom-left ⌘, shortcut hint is legible and unclipped.
    let badge = screen
        .layout("id:settings-shortcut")?
        .ok_or("no settings-shortcut badge")?;
    assert!(!badge.clipped, "settings-shortcut badge clipped: {badge:?}");
    assert!(
        badge.bounds.size.width.0 >= 26.0 && badge.bounds.size.height.0 >= 20.0,
        "settings-shortcut badge too small: {badge:?}"
    );
    let shortcut = screen.layout("text:⌘,")?.ok_or("no ⌘, shortcut")?;
    assert!(!shortcut.clipped, "⌘, shortcut is clipped: {shortcut:?}");
    assert!(
        shortcut.bounds.size.height.0 >= 15.0 && shortcut.bounds.size.width.0 >= 14.0,
        "⌘, shortcut too small: {shortcut:?}"
    );

    // 3. Across widths and column counts, the grid's left/right cover edges align with
    // `Library` and `Select` and cards stay non-overlapping.
    for width in [1280.0_f32, 1400.0, 1180.0] {
        app.set_viewport(Size::new(Points(width), Points(800.0)))?;
        app.wait_until(
            &format!("grid aligned at {width}pt"),
            Duration::from_secs(2),
            |screen| {
                let Some(header) = screen.layout("role:header[Library]").ok().flatten() else {
                    return false;
                };
                let Some(select) = screen.layout("role:button[Select]").ok().flatten() else {
                    return false;
                };
                let mut boxes = Vec::new();
                for i in 0..8 {
                    if let Some(node) = screen
                        .layout(&format!("label:View Book {i:02}"))
                        .ok()
                        .flatten()
                        && !node.hidden
                    {
                        boxes.push(node.bounds);
                    }
                }
                if boxes.len() < 2 {
                    return false;
                }
                // Verify no overlapping cards.
                for (i, ab) in boxes.iter().enumerate() {
                    for bb in &boxes[i + 1..] {
                        let apart = ab.origin.x.0 + ab.size.width.0 <= bb.origin.x.0 + 0.5
                            || bb.origin.x.0 + bb.size.width.0 <= ab.origin.x.0 + 0.5
                            || ab.origin.y.0 + ab.size.height.0 <= bb.origin.y.0 + 0.5
                            || bb.origin.y.0 + bb.size.height.0 <= ab.origin.y.0 + 0.5;
                        if !apart {
                            return false;
                        }
                    }
                }
                let min_y = boxes.iter().map(|b| b.origin.y.0).fold(f32::INFINITY, f32::min);
                let first_row: Vec<_> = boxes
                    .iter()
                    .copied()
                    .filter(|b| (b.origin.y.0 - min_y).abs() <= 2.0)
                    .collect();
                if first_row.len() < 2 {
                    return false;
                }
                let left_card = first_row
                    .iter()
                    .copied()
                    .min_by(|a, b| a.origin.x.0.total_cmp(&b.origin.x.0))
                    .unwrap();
                let right_card = first_row
                    .iter()
                    .copied()
                    .max_by(|a, b| a.origin.x.0.total_cmp(&b.origin.x.0))
                    .unwrap();
                // Each card has CARD_PAD = 8.0 internal padding around the cover.
                let left_cover = left_card.origin.x.0 + 8.0;
                let right_cover = right_card.origin.x.0 + right_card.size.width.0 - 8.0;
                let header_left = header.bounds.origin.x.0;
                let select_right = select.bounds.origin.x.0 + select.bounds.size.width.0;
                (left_cover - header_left).abs() <= 1.0 && (right_cover - select_right).abs() <= 1.0
            },
        )?;
    }

    Ok(())
}
