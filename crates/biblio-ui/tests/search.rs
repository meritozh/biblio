//! The Library's token search in the real window, on temp profiles seeded
//! through `biblio_core`: a tag picked from the autocomplete becomes a
//! chip and narrows the list, text left in the box searches, a typo still
//! finds a Latin title, and a saved filter outlives a restart of the app
//! on the same profile.

use biblio_core::{
    Library,
    commands::{
        author::author_create,
        category::category_for_slug,
        file::create_replace::{FileCreateParams, file_create},
        settings::settings_set,
        tag::tag_create,
    },
};
use nsh_core::prelude::px;
use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::{path::Path, time::Duration};

const WAIT: Duration = Duration::from_secs(10);

struct Profile {
    profile: tempfile::TempDir,
    _storage: tempfile::TempDir,
    _sources: tempfile::TempDir,
}

/// "Books" with Dune and Foundation (tagged sci-fi, Foundation a
/// favorite) and Emma (tagged romance).
fn seed() -> Profile {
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
        let books = category_for_slug(lib.clone(), "novel".into())
            .await
            .unwrap()
            .id;
        let sci_fi = tag_create(lib.clone(), "sci-fi".into(), None)
            .await
            .unwrap()
            .id;
        let romance = tag_create(lib.clone(), "romance".into(), None)
            .await
            .unwrap()
            .id;
        let files = [
            ("Dune", sci_fi, false),
            ("Foundation", sci_fi, true),
            ("Emma", romance, false),
        ];
        for (name, tag, favorite) in files {
            let source = sources.path().join(format!("{name}.txt"));
            std::fs::write(&source, name).unwrap();
            file_create(
                lib.clone(),
                FileCreateParams {
                    path: source.to_str().unwrap().into(),
                    display_name: name.into(),
                    category_id: Some(books),
                    tag_ids: Some(vec![tag]),
                    is_favorite: Some(favorite),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        }
    });
    drop(runtime);
    Profile {
        profile,
        _storage: storage,
        _sources: sources,
    }
}

fn start_with_viewport(profile: &Path, viewport: Size<Points>) -> Headless {
    Headless::start(EngineConfig {
        viewport,
        data_dir: Some(profile.join("desktop")),
        ..EngineConfig::new(biblio_ui::root(profile).unwrap())
    })
    .unwrap()
}

/// The app on `profile`, with its storage (`nsh/storage`) in the
/// profile's `desktop` folder as the launcher keeps it.
fn start(profile: &Path) -> Headless {
    start_with_viewport(profile, Size::new(Points(1280.0), Points(800.0)))
}

fn opened(profile: &Path) -> Result<Headless, String> {
    let mut app = start(profile);
    app.wait_for_within("text:— 3 volumes", Duration::from_secs(30))?;
    app.wait_for("label:View Emma")?;
    Ok(app)
}

const SEARCH: &str = "label:Search files and filters";

/// Waits until the list shows exactly `names` of the seeded files.
fn wait_listed(app: &mut Headless, names: &[&str]) -> Result<(), String> {
    let want: Vec<String> = names.iter().map(|n| (*n).to_owned()).collect();
    app.wait_until(&format!("the list shows {names:?}"), WAIT, move |screen| {
        ["Dune", "Foundation", "Emma"].iter().all(|name| {
            let shown = screen
                .matches(&format!("label:View {name}"))
                .unwrap_or(false);
            shown == want.iter().any(|w| w == name)
        })
    })
}

#[test]
fn a_tag_picked_from_the_autocomplete_becomes_a_chip_and_narrows_the_list() -> Result<(), String> {
    let profile = seed();
    let mut app = opened(profile.profile.path())?;

    // The keyword alone opens the Tags field with Arrow+Enter; only what
    // is typed after it narrows the values; Arrow+Enter picks one.
    app.type_text(SEARCH, "tag")?;
    app.wait_for("label:Tags")?;
    app.press_key("down")?;
    app.press_key("enter")?;
    app.wait_for("label:romance")?;
    app.wait_for("label:sci-fi")?;
    assert!(app.screen().shows("Tags"), "the pending field chip shows");
    app.type_text(SEARCH, " sci")?;
    app.wait_for_gone("label:romance", WAIT)?;
    app.press_key("down")?;
    app.press_key("enter")?;
    app.wait_for("label:Remove Tags includes sci-fi")?;
    // The typed text stays and searches alongside the chip.
    assert_eq!(app.screen().input_text(SEARCH)?, Some("tag sci"));
    wait_listed(&mut app, &[])?;

    // Deleting the text leaves the chip alone.
    for _ in 0.."tag sci".len() {
        app.press_key("backspace")?;
    }
    wait_listed(&mut app, &["Dune", "Foundation"])?;
    app.wait_for("text:— 2 volumes")?;

    // Backspace in the empty box removes the chip.
    app.press_key("backspace")?;
    app.wait_for_gone("label:Remove Tags includes sci-fi", WAIT)?;
    wait_listed(&mut app, &["Dune", "Foundation", "Emma"])?;

    // A value row pressed with the pointer works the same.
    app.type_text(SEARCH, "rom")?;
    app.press("label:romance")?;
    app.wait_for("label:Remove Tags includes romance")?;
    app.press("label:Clear search")?;
    app.wait_for_gone("label:Remove Tags includes romance", WAIT)?;
    wait_listed(&mut app, &["Dune", "Foundation", "Emma"])?;
    Ok(())
}

#[test]
fn text_left_in_the_box_searches_with_the_chips() -> Result<(), String> {
    let profile = seed();
    let mut app = opened(profile.profile.path())?;

    // A keyword alias stays a phrase: Enter searches it at once.
    app.type_text(SEARCH, "Dune")?;
    app.press_key("enter")?;
    wait_listed(&mut app, &["Dune"])?;
    assert_eq!(app.screen().input_text(SEARCH)?, Some("Dune"));
    assert!(!app.screen().matches("label:Remove Favorites only")?);

    // Text and a chip narrow together.
    app.press("label:Clear search")?;
    wait_listed(&mut app, &["Dune", "Foundation", "Emma"])?;
    app.type_text(SEARCH, "fav")?;
    app.press("label:Favorited")?;
    app.wait_for("label:Remove Favorites only")?;
    for _ in 0..3 {
        app.press_key("backspace")?;
    }
    wait_listed(&mut app, &["Foundation"])?;
    app.type_text(SEARCH, "Dune")?;
    wait_listed(&mut app, &[])?;
    Ok(())
}

#[test]
fn a_typo_still_finds_a_latin_title() -> Result<(), String> {
    let profile = seed();
    let mut app = opened(profile.profile.path())?;
    app.type_text(SEARCH, "Foundaiton")?;
    wait_listed(&mut app, &["Foundation"])?;
    app.wait_for("text:— 1 volume")?;
    Ok(())
}

#[test]
fn a_saved_filter_outlives_a_restart_on_the_same_profile() -> Result<(), String> {
    let profile = seed();
    let mut app = opened(profile.profile.path())?;

    // Build "favorite is true" in the Filter popover and save it by name.
    app.press("text:Filter")?;
    app.wait_for("text:Save the current conditions to reuse them later.")?;
    assert!(!app.screen().enabled("role:button[Save]")?);
    app.press("role:button[Add condition]")?;
    app.press("label:Condition field")?;
    app.press("text:Favorite")?;
    app.type_text("label:Saved filter name", "Starred")?;
    app.press("role:button[Save]")?;
    app.wait_for("label:Apply saved filter Starred")?;
    app.wait_for("text:Favorites only")?;
    assert_eq!(
        app.screen().input_text("label:Saved filter name")?,
        Some("")
    );
    // Leave without applying: the list is unfiltered.
    app.press("role:button[Cancel]")?;
    wait_listed(&mut app, &["Dune", "Foundation", "Emma"])?;
    drop(app);
    // Stopping the app wrote the preset to the profile's storage file.
    let stored =
        std::fs::read_to_string(profile.profile.path().join("desktop/storage.json")).unwrap();
    assert!(stored.contains("biblio.saved-filters") && stored.contains("Starred"));

    let mut app = opened(profile.profile.path())?;
    app.press("text:Filter")?;
    app.wait_for("label:Apply saved filter Starred")?;
    app.press("label:Apply saved filter Starred")?;
    app.wait_for("label:Remove condition")?;
    app.press("role:button[Apply]")?;
    wait_listed(&mut app, &["Foundation"])?;
    app.wait_for("label:Remove Favorites only")?;
    // The category remembers its view: clear the filter so the next
    // session opens unfiltered.
    app.press("label:Remove Favorites only")?;
    wait_listed(&mut app, &["Dune", "Foundation", "Emma"])?;

    // Deleting it empties the list of presets, and it stays deleted.
    app.press("text:Filter")?;
    app.press("label:Delete saved filter Starred")?;
    app.wait_for("text:Save the current conditions to reuse them later.")?;
    app.press("role:button[Cancel]")?;
    drop(app);
    let mut app = opened(profile.profile.path())?;
    app.press("text:Filter")?;
    app.wait_for("text:Save the current conditions to reuse them later.")?;
    assert!(!app.screen().matches("label:Apply saved filter Starred")?);
    Ok(())
}

fn bar_height(app: &Headless) -> Result<f32, String> {
    let node = app
        .screen()
        .layout("id:token-search-bar")?
        .ok_or("no token-search-bar")?;
    assert!(!node.clipped, "token-search-bar clipped: {node:?}");
    Ok(node.bounds.size.height.0)
}

#[test]
fn search_bar_keeps_constant_height_with_and_without_input() -> Result<(), String> {
    let profile = seed();
    let mut app = opened(profile.profile.path())?;

    app.wait_for("text:⌘K")?;
    let kbd = app.screen().layout("text:⌘K")?.ok_or("no ⌘K")?;
    assert!(!kbd.clipped, "⌘K badge clipped: {kbd:?}");
    let h0 = bar_height(&app)?;
    assert!((h0 - 36.0).abs() <= 0.5, "unexpected empty height: {h0}");

    app.type_text(SEARCH, "Dune")?;
    app.wait_for("label:Clear search")?;
    let h_ascii = bar_height(&app)?;
    assert!(
        (h_ascii - h0).abs() <= 0.5,
        "height changed on ASCII input: empty={h0}, ascii={h_ascii}"
    );
    let clear = app
        .screen()
        .layout("label:Clear search")?
        .ok_or("no Clear search")?;
    assert!(!clear.clipped, "Clear search clipped: {clear:?}");
    let field = app.screen().layout(SEARCH)?.ok_or("no search input")?;
    assert!(!field.clipped, "search input clipped: {field:?}");

    app.press("label:Clear search")?;
    app.wait_for("text:⌘K")?;
    app.type_text(SEARCH, "村上春树")?;
    app.wait_for("label:Clear search")?;
    let h_cjk = bar_height(&app)?;
    assert!(
        (h_cjk - h0).abs() <= 0.5,
        "height changed on CJK input: empty={h0}, cjk={h_cjk}"
    );

    app.press("label:Clear search")?;
    app.wait_for("text:⌘K")?;
    app.type_text(SEARCH, "tag")?;
    app.wait_for("label:Tags")?;
    app.press_key("down")?;
    app.press_key("enter")?;
    app.wait_for("label:sci-fi")?;
    let h_pending = bar_height(&app)?;
    assert!(
        (h_pending - h0).abs() <= 0.5,
        "height changed with pending chip: empty={h0}, pending={h_pending}"
    );

    app.press("label:sci-fi")?;
    app.wait_for("label:Remove Tags includes sci-fi")?;
    for _ in 0..3 {
        app.press_key("backspace")?;
    }
    app.wait_until("search input cleared", WAIT, |screen| {
        screen.input_text(SEARCH).ok().flatten().as_deref() == Some("")
    })?;
    let h_chip = bar_height(&app)?;
    assert!(
        (h_chip - h0).abs() <= 0.5,
        "height changed with condition chip: empty={h0}, chip={h_chip}"
    );

    app.press("label:Clear search")?;
    app.wait_for("text:⌘K")?;
    let h_cleared = bar_height(&app)?;
    assert!(
        (h_cleared - h0).abs() <= 0.5,
        "height changed after clear: empty={h0}, cleared={h_cleared}"
    );
    Ok(())
}

fn seed_many_tokens() -> Profile {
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
        let books = category_for_slug(lib.clone(), "novel".into())
            .await
            .unwrap()
            .id;

        let mut first_tag = 0;
        let mut last_tag = 0;
        for n in 1..=120 {
            let id = tag_create(lib.clone(), format!("Tag {n:03}"), None)
                .await
                .unwrap()
                .id;
            if n == 1 {
                first_tag = id;
            }
            if n == 120 {
                last_tag = id;
            }
        }

        let mut first_author = 0;
        let mut last_author = 0;
        for n in 1..=120 {
            let id = author_create(lib.clone(), format!("Author {n:03}"))
                .await
                .unwrap()
                .id;
            if n == 1 {
                first_author = id;
            }
            if n == 120 {
                last_author = id;
            }
        }

        for (name, tag_id, author_id) in [
            ("First Book", first_tag, first_author),
            ("Tail Book", last_tag, last_author),
        ] {
            let source = sources.path().join(format!("{name}.txt"));
            std::fs::write(&source, name).unwrap();
            file_create(
                lib.clone(),
                FileCreateParams {
                    path: source.to_str().unwrap().into(),
                    display_name: name.into(),
                    category_id: Some(books),
                    tag_ids: Some(vec![tag_id]),
                    author_ids: Some(vec![author_id]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        }
    });
    drop(runtime);
    Profile {
        profile,
        _storage: storage,
        _sources: sources,
    }
}

#[test]
fn token_list_auto_loads_more_tags_and_authors_on_scroll() -> Result<(), String> {
    let profile = seed_many_tokens();
    let mut app = start(profile.profile.path());
    app.wait_for_within("text:— 2 volumes", Duration::from_secs(30))?;
    app.wait_for("label:View First Book")?;

    // Tags: page 1 stops before Tag 120, scrolling loads the rest.
    app.press_key("mod+k")?;
    app.wait_for("label:Tags")?;
    app.press("label:Tags")?;
    app.wait_for("label:Tag 001")?;
    assert!(
        !app.screen().matches("label:Tag 120")?,
        "Tag 120 should not render on page 1"
    );

    for _ in 0..20 {
        if app.screen().matches("label:Tag 120")? {
            break;
        }
        app.scroll("id:token-search-scroll", px(4000.0))?;
        app.wait(Duration::from_millis(100))?;
    }
    app.wait_for("label:Tag 120")?;
    app.press("label:Tag 120")?;
    app.wait_for("label:Remove Tags includes Tag 120")?;
    app.wait_for_gone("label:View First Book", WAIT)?;
    app.wait_for("label:View Tail Book")?;

    // Authors: clearing and drilling into Authors also pages on scroll.
    app.press("label:Clear search")?;
    app.wait_for("label:View First Book")?;
    app.press_key("mod+k")?;
    app.wait_for("label:Authors")?;
    app.press("label:Authors")?;
    app.wait_for("label:Author 001")?;
    assert!(
        !app.screen().matches("label:Author 120")?,
        "Author 120 should not render on page 1"
    );

    for _ in 0..20 {
        if app.screen().matches("label:Author 120")? {
            break;
        }
        app.scroll("id:token-search-scroll", px(4000.0))?;
        app.wait(Duration::from_millis(100))?;
    }
    app.wait_for("label:Author 120")?;
    app.press("label:Author 120")?;
    app.wait_for("label:Remove Authors includes Author 120")?;
    app.wait_for_gone("label:View First Book", WAIT)?;
    app.wait_for("label:View Tail Book")?;
    Ok(())
}

fn seed_long_chip() -> Profile {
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
        let books = category_for_slug(lib.clone(), "novel".into())
            .await
            .unwrap()
            .id;
        let sci_fi = tag_create(lib.clone(), "sci-fi".into(), None)
            .await
            .unwrap()
            .id;
        let author = author_create(lib.clone(), "少女騎士団 (大槍葦人)".into())
            .await
            .unwrap()
            .id;
        let source = sources.path().join("Sample Novel.txt");
        std::fs::write(&source, "Sample Novel").unwrap();
        file_create(
            lib.clone(),
            FileCreateParams {
                path: source.to_str().unwrap().into(),
                display_name: "Sample Novel".into(),
                category_id: Some(books),
                tag_ids: Some(vec![sci_fi]),
                author_ids: Some(vec![author]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    });
    drop(runtime);
    Profile {
        profile,
        _storage: storage,
        _sources: sources,
    }
}

fn assert_chip_containment(app: &Headless, cond_text: &str) -> Result<(), String> {
    let remove_sel = format!("label:Remove {cond_text}");
    let label_sel = format!("text:{cond_text}");
    let bar = app
        .screen()
        .layout("id:token-search-bar")?
        .ok_or("no token-search-bar")?;
    let chip = app
        .screen()
        .layout("id:token-search-chip")?
        .ok_or("no token-search-chip")?;
    let label = app
        .screen()
        .layout(&label_sel)?
        .ok_or_else(|| format!("no {label_sel}"))?;
    let remove = app
        .screen()
        .layout(&remove_sel)?
        .ok_or_else(|| format!("no {remove_sel}"))?;

    assert!(!bar.clipped, "token-search-bar clipped: {bar:?}");
    assert!(!chip.clipped, "token-search-chip clipped: {chip:?}");
    assert!(!remove.clipped, "remove button clipped: {remove:?}");

    let chip_left = chip.bounds.origin.x.0;
    let chip_right = chip_left + chip.bounds.size.width.0;
    let bar_right = bar.bounds.origin.x.0 + bar.bounds.size.width.0;
    let label_left = label.bounds.origin.x.0;
    let label_right = label_left + label.bounds.size.width.0;
    let remove_left = remove.bounds.origin.x.0;
    let remove_right = remove_left + remove.bounds.size.width.0;

    assert!(
        chip.bounds.size.width.0 <= 240.5,
        "chip exceeded max width 240: {:?}",
        chip.bounds
    );
    assert!(
        chip_right <= bar_right + 0.5,
        "chip ({chip_right}) overflowed bar ({bar_right})"
    );
    assert!(
        label_left >= chip_left - 0.5,
        "label ({label_left}) escaped left of chip ({chip_left})"
    );
    assert!(
        label_right <= remove_left + 0.5,
        "label ({label_right}) overlapped remove button ({remove_left})"
    );
    assert!(
        remove_right <= chip_right + 0.5,
        "remove button ({remove_right}) escaped chip ({chip_right})"
    );
    Ok(())
}

#[test]
fn long_condition_chip_truncates_inside_chip_without_overlapping_input() -> Result<(), String> {
    let profile = seed_long_chip();
    let author_name = "少女騎士団 (大槍葦人)";
    let author_cond = format!("Authors includes {author_name}");
    let author_remove = format!("label:Remove {author_cond}");

    let mut app = start(profile.profile.path());
    app.wait_for_within("text:— 1 volume", Duration::from_secs(30))?;
    app.wait_for("label:View Sample Novel")?;

    // Standard 1280×800 viewport: long CJK author chip truncates cleanly and
    // stays clear of the remaining search input text.
    app.type_text(SEARCH, "少女")?;
    app.wait_for(&format!("label:{author_name}"))?;
    app.press(&format!("label:{author_name}"))?;
    app.wait_for(&author_remove)?;

    assert_chip_containment(&app, &author_cond)?;
    let bar = app.screen().layout("id:token-search-bar")?.unwrap();
    let chip = app.screen().layout("id:token-search-chip")?.unwrap();
    let label = app
        .screen()
        .layout(&format!("text:{author_cond}"))?
        .unwrap();
    let field = app.screen().layout(SEARCH)?.ok_or("no search input")?;
    let clear = app
        .screen()
        .layout("label:Clear search")?
        .ok_or("no Clear search")?;
    assert!(!field.clipped, "search input clipped: {field:?}");
    assert!(!clear.clipped, "clear button clipped: {clear:?}");

    let chip_right = chip.bounds.origin.x.0 + chip.bounds.size.width.0;
    let label_right = label.bounds.origin.x.0 + label.bounds.size.width.0;
    let field_left = field.bounds.origin.x.0;
    assert!(
        chip_right <= field_left + 0.5,
        "chip ({chip_right}) overlapped input ({field_left})"
    );
    assert!(
        label_right <= field_left + 0.5,
        "chip label ({label_right}) overlapped input ({field_left})"
    );
    assert!(
        (bar.bounds.size.height.0 - 36.0).abs() <= 0.5,
        "expected single-line bar height ~36, got {}",
        bar.bounds.size.height.0
    );

    // Removing the long chip and adding a short tag chip keeps the chip compact.
    app.press(&author_remove)?;
    app.wait_for_gone(&author_remove, WAIT)?;
    app.press("label:Clear search")?;
    app.wait_for("text:⌘K")?;

    app.type_text(SEARCH, "sci")?;
    app.wait_for("label:sci-fi")?;
    app.press("label:sci-fi")?;
    app.wait_for("label:Remove Tags includes sci-fi")?;
    assert_chip_containment(&app, "Tags includes sci-fi")?;
    let short_chip = app.screen().layout("id:token-search-chip")?.unwrap();
    assert!(
        short_chip.bounds.size.width.0 < 230.0,
        "short chip stretched unexpectedly: {:?}",
        short_chip.bounds
    );

    app.press("label:Clear search")?;
    app.wait_for_gone("label:Remove Tags includes sci-fi", WAIT)?;
    drop(app);

    // Narrow 720×800 viewport: the chip shrinks below CHIP_MAX_WIDTH inside
    // the bar without pushing out its remove button.
    let mut narrow = start_with_viewport(
        profile.profile.path(),
        Size::new(Points(720.0), Points(800.0)),
    );
    narrow.wait_for_within("text:— 1 volume", Duration::from_secs(30))?;
    narrow.wait_for("label:View Sample Novel")?;
    narrow.type_text(SEARCH, "少女")?;
    narrow.wait_for(&format!("label:{author_name}"))?;
    narrow.press(&format!("label:{author_name}"))?;
    narrow.wait_for(&author_remove)?;
    assert_chip_containment(&narrow, &author_cond)?;
    Ok(())
}
