//! The Library's token search in the real window, on temp profiles seeded
//! through `biblio_core`: a tag picked from the autocomplete becomes a
//! chip and narrows the list, text left in the box searches, a typo still
//! finds a Latin title, and a saved filter outlives a restart of the app
//! on the same profile.

use biblio_core::{
    Library,
    commands::{
        category::category_create, file::create_replace::file_create, settings::settings_set,
        tag::tag_create,
    },
};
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
        let books = category_create(lib.clone(), "Books".into(), None, "novel".into(), None)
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
                source.to_str().unwrap().into(),
                name.into(),
                Some(books),
                Some(vec![tag]),
                None,
                None,
                None,
                Some(favorite),
                None,
                None,
                None,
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

/// The app on `profile`, with its storage (`nsh/storage`) in the
/// profile's `desktop` folder as the launcher keeps it.
fn start(profile: &Path) -> Headless {
    Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        data_dir: Some(profile.join("desktop")),
        ..EngineConfig::new(biblio_ui::root(profile).unwrap())
    })
    .unwrap()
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
