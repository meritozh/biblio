//! The Tags and Authors pages against a temp profile seeded through
//! `biblio_core`: create, rename and delete with their dialogs, and the
//! drill-down into a tag's or an author's files.

use biblio_core::{
    Library,
    commands::{
        author::{author_assign, author_create, author_list},
        category::category_for_slug,
        file::create_replace::file_create,
        settings::settings_set,
        tag::{tag_assign, tag_create, tag_list},
    },
};
use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::{
    future::Future,
    path::Path,
    time::{Duration, Instant},
};

/// A seeded profile: a storage folder, the comic category with the
/// files Alpha and Bravo, tags `sci-fi` (Alpha), `space` (Bravo) and
/// `unused`, and authors "Jane Doe" (Alpha) and "Nobody".
struct Seeded {
    profile: tempfile::TempDir,
    _storage: tempfile::TempDir,
}

fn seed() -> Seeded {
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
        let category = category_for_slug(lib.clone(), "comic".into())
            .await
            .unwrap();
        let mut ids = Vec::new();
        for name in ["Alpha", "Bravo"] {
            let source = sources.path().join(format!("{name}.cbz"));
            std::fs::write(&source, b"PK").unwrap();
            let file = file_create(
                lib.clone(),
                source.to_str().unwrap().into(),
                name.into(),
                Some(category.id),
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
            .unwrap();
            ids.push(file.id);
        }
        let tag = |name: &str| tag_create(lib.clone(), name.into(), None);
        let sci_fi = tag("sci-fi").await.unwrap().id;
        let space = tag("space").await.unwrap().id;
        tag("unused").await.unwrap();
        tag_assign(lib.clone(), ids[0], vec![sci_fi]).await.unwrap();
        tag_assign(lib.clone(), ids[1], vec![space]).await.unwrap();
        let jane = author_create(lib.clone(), "Jane Doe".into())
            .await
            .unwrap()
            .id;
        author_create(lib.clone(), "Nobody".into()).await.unwrap();
        author_assign(lib.clone(), ids[0], vec![jane])
            .await
            .unwrap();
    });
    // Dropping the runtime stops the workers and frees the profile lock.
    drop(runtime);
    Seeded {
        profile,
        _storage: storage,
    }
}

/// Starts the app and opens `page` from the sidebar.
fn open_page(dir: &Path, page: &str) -> Result<Headless, String> {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        ..EngineConfig::new(biblio_ui::root(dir).unwrap())
    })
    .unwrap();
    app.wait_for_within("text:Library", Duration::from_secs(20))?;
    app.press(&format!("role:button[{page}]"))?;
    Ok(app)
}

/// Waits until `content` shows (for texts a `text:` selector would read as
/// a regex).
fn wait_shows(app: &mut Headless, content: &str) -> Result<(), String> {
    let content = content.to_owned();
    app.wait_until(&content.clone(), Duration::from_secs(10), move |screen| {
        screen.shows(&content)
    })
}

/// Runs `f` on the profile's library once the app has let it go.
fn with_library<T, F>(dir: &Path, f: impl FnOnce(Library) -> F) -> T
where
    F: Future<Output = Result<T, String>>,
{
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let deadline = Instant::now() + Duration::from_secs(20);
        let library = loop {
            match Library::open(dir.to_owned(), |_, _| {}).await {
                Ok(library) => break library,
                Err(_) if Instant::now() < deadline => {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => panic!("reopen the profile: {e}"),
            }
        };
        f(library).await.unwrap()
    })
}

#[test]
fn tags_create_rename_delete_and_drill_down() -> Result<(), String> {
    let seeded = seed();
    let dir = seeded.profile.path();
    let mut app = open_page(dir, "Tags")?;
    app.wait_for_within("label:Filter Library by sci-fi", Duration::from_secs(10))?;
    wait_shows(&mut app, "— 3 tags")?;
    wait_shows(&mut app, "— 1")?;

    // Create: Create stays off until the name has text.
    app.press("role:button[Add Tag]")?;
    app.wait_for("text:Create Tag")?;
    assert!(!app.screen().enabled("role:button[Create]")?);
    app.type_text("label:Name", "  zeta ")?;
    app.press("role:button[Create]")?;
    app.wait_for_gone("text:Create Tag", Duration::from_secs(5))?;
    app.wait_for("label:Filter Library by zeta")?;
    wait_shows(&mut app, "— 4 tags")?;

    // Rename in place.
    app.press("label:Edit zeta")?;
    app.wait_for("role:button[Save]")?;
    assert_eq!(app.screen().input_text("label:Name")?, Some("zeta"));
    app.clear("label:Name")?;
    app.type_text("label:Name", "omega")?;
    app.press("role:button[Save]")?;
    app.wait_for("label:Filter Library by omega")?;
    assert!(!app.screen().matches("label:Filter Library by zeta")?);

    // Delete asks first.
    app.press("label:Delete omega")?;
    app.wait_for("text:Delete Tag")?;
    wait_shows(
        &mut app,
        "Are you sure you want to delete \"omega\"? It will be removed from any files currently \
         using it.",
    )?;
    app.press("role:button[Delete]")?;
    app.wait_for_gone("label:Filter Library by omega", Duration::from_secs(5))?;
    app.wait_for_gone("text:Delete Tag", Duration::from_secs(5))?;
    wait_shows(&mut app, "— 3 tags")?;

    // A row opens its files in place; the chip goes back.
    app.press("label:Filter Library by sci-fi")?;
    app.wait_for("text:Tag: sci-fi")?;
    app.wait_for_within("text:Alpha", Duration::from_secs(10))?;
    wait_shows(&mut app, "— 1 volume")?;
    assert!(!app.screen().shows("Bravo"));
    app.press("label:Back to Tags")?;
    app.wait_for("label:Filter Library by space")?;

    // Multi-select filters by any of the picked tags.
    app.press("role:button[Select]")?;
    app.wait_for("role:button[Done]")?;
    assert!(!app.screen().enabled("role:button[Filter Library (0)]")?);
    app.press("label:Select sci-fi")?;
    app.press("label:Select space")?;
    app.press("role:button[Filter Library (2)]")?;
    app.wait_for("text:Tags: sci-fi, space")?;
    app.wait_for_within("text:Alpha", Duration::from_secs(10))?;
    app.wait_for("text:Bravo")?;
    wait_shows(&mut app, "— 2 volumes")?;
    drop(app);

    let names: Vec<String> = with_library(dir, |lib| tag_list(lib, None, None, None, None))
        .tags
        .into_iter()
        .map(|t| t.name)
        .collect();
    assert_eq!(names, ["sci-fi", "space", "unused"]);
    Ok(())
}

#[test]
fn authors_create_rename_delete_and_drill_down() -> Result<(), String> {
    let seeded = seed();
    let dir = seeded.profile.path();
    let mut app = open_page(dir, "Authors")?;
    app.wait_for_within("label:Filter Library by Jane Doe", Duration::from_secs(10))?;
    wait_shows(&mut app, "— 2 authors")?;
    assert!(!app.screen().matches("role:button[Select]")?);

    app.press("role:button[Add Author]")?;
    app.wait_for("text:Create Author")?;
    app.type_text("label:Name", "Zed")?;
    app.press("role:button[Create]")?;
    app.wait_for_gone("text:Create Author", Duration::from_secs(5))?;
    app.wait_for("label:Filter Library by Zed")?;
    wait_shows(&mut app, "— 3 authors")?;

    // Cancel leaves the name alone.
    app.press("label:Edit Zed")?;
    app.wait_for("role:button[Cancel]")?;
    app.clear("label:Name")?;
    app.type_text("label:Name", "Nope")?;
    app.press("role:button[Cancel]")?;
    app.wait_for("label:Filter Library by Zed")?;

    app.press("label:Edit Zed")?;
    app.wait_for("role:button[Save]")?;
    app.clear("label:Name")?;
    app.type_text("label:Name", "Zack")?;
    app.press("role:button[Save]")?;
    app.wait_for("label:Filter Library by Zack")?;

    app.press("label:Delete Zack")?;
    wait_shows(
        &mut app,
        "Are you sure you want to delete \"Zack\"? They will be removed from any files \
         currently crediting them.",
    )?;
    app.press("role:button[Delete]")?;
    app.wait_for_gone("label:Filter Library by Zack", Duration::from_secs(5))?;
    wait_shows(&mut app, "— 2 authors")?;

    app.press("label:Filter Library by Jane Doe")?;
    app.wait_for("text:Author: Jane Doe")?;
    app.wait_for_within("text:Alpha", Duration::from_secs(10))?;
    assert!(!app.screen().shows("Bravo"));
    // The card menu reaches the page's edit and delete dialogs.
    app.press("label:Actions for Alpha")?;
    app.press("text:Edit")?;
    app.wait_for("text:Edit File")?;
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Edit File", Duration::from_secs(5))?;
    app.press("label:Actions for Alpha")?;
    app.press("text:Delete")?;
    app.wait_for("text:Delete file?")?;
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Delete file?", Duration::from_secs(5))?;
    app.press("label:Back to Authors")?;
    app.wait_for("label:Filter Library by Nobody")?;
    drop(app);

    let names: Vec<String> = with_library(dir, |lib| author_list(lib, None, None, None, None))
        .authors
        .into_iter()
        .map(|a| a.name)
        .collect();
    assert_eq!(names, ["Jane Doe", "Nobody"]);
    Ok(())
}

#[test]
fn the_sidebar_link_returns_from_a_drill_down_to_its_list() -> Result<(), String> {
    let seeded = seed();
    let mut app = open_page(seeded.profile.path(), "Tags")?;
    app.wait_for_within("label:Filter Library by sci-fi", Duration::from_secs(10))?;
    app.press("label:Filter Library by sci-fi")?;
    app.wait_for("text:Tag: sci-fi")?;
    // Following the Tags link again opens the list, as a router link did.
    app.press("role:button[Tags]")?;
    app.wait_for_within("label:Filter Library by sci-fi", Duration::from_secs(10))?;
    assert!(!app.screen().shows("Tag: sci-fi"));
    Ok(())
}

#[test]
fn tags_search_narrows_the_table_and_refetches_after_edits() -> Result<(), String> {
    let seeded = seed();
    let dir = seeded.profile.path();
    let mut app = open_page(dir, "Tags")?;
    app.wait_for_within("label:Filter Library by sci-fi", Duration::from_secs(10))?;
    wait_shows(&mut app, "— 3 tags")?;

    // Typing commits after a pause; list and count follow the query.
    app.type_text("label:Search tags", "sp")?;
    app.wait_for_gone("label:Filter Library by sci-fi", Duration::from_secs(5))?;
    app.wait_for("label:Filter Library by space")?;
    wait_shows(&mut app, "— 1 tag")?;
    assert!(!app.screen().matches("label:Filter Library by unused")?);

    // While a query is active, a created row shows only if it matches.
    app.press("role:button[Add Tag]")?;
    app.wait_for("text:Create Tag")?;
    app.type_text("label:Name", "spark")?;
    app.press("role:button[Create]")?;
    app.wait_for_gone("text:Create Tag", Duration::from_secs(5))?;
    app.wait_for("label:Filter Library by spark")?;
    wait_shows(&mut app, "— 2 tags")?;
    app.press("role:button[Add Tag]")?;
    app.wait_for("text:Create Tag")?;
    app.type_text("label:Name", "drama")?;
    app.press("role:button[Create]")?;
    app.wait_for_gone("text:Create Tag", Duration::from_secs(5))?;
    wait_shows(&mut app, "— 2 tags")?;
    assert!(!app.screen().matches("label:Filter Library by drama")?);

    // A rename out of the query drops the row.
    app.press("label:Edit spark")?;
    app.wait_for("role:button[Save]")?;
    app.clear("label:Name")?;
    app.type_text("label:Name", "comedy")?;
    app.press("role:button[Save]")?;
    app.wait_for_gone("label:Filter Library by spark", Duration::from_secs(5))?;
    wait_shows(&mut app, "— 1 tag")?;

    // No matches reads differently from no tags at all.
    app.clear("label:Search tags")?;
    app.type_text("label:Search tags", "zzz")?;
    wait_shows(&mut app, "No tags match \"zzz\".")?;
    assert!(!app.screen().shows("No tags yet."));
    // Only the header's Add Tag: the "no matches" state offers none.
    assert_eq!(app.screen().count("role:button[Add Tag]")?, 1);

    // Clearing restores the whole table from the top.
    app.press("label:Clear search")?;
    app.wait_for("label:Filter Library by unused")?;
    wait_shows(&mut app, "— 5 tags")?;
    app.wait_for("label:Filter Library by drama")?;
    app.wait_for("label:Filter Library by comedy")?;
    Ok(())
}

#[test]
fn authors_search_narrows_the_table() -> Result<(), String> {
    let seeded = seed();
    let dir = seeded.profile.path();
    let mut app = open_page(dir, "Authors")?;
    app.wait_for_within("label:Filter Library by Jane Doe", Duration::from_secs(10))?;
    wait_shows(&mut app, "— 2 authors")?;

    app.type_text("label:Search authors", "nob")?;
    app.wait_for_gone("label:Filter Library by Jane Doe", Duration::from_secs(5))?;
    app.wait_for("label:Filter Library by Nobody")?;
    wait_shows(&mut app, "— 1 author")?;

    app.clear("label:Search authors")?;
    app.type_text("label:Search authors", "Tolkien")?;
    wait_shows(&mut app, "No authors match \"Tolkien\".")?;
    assert!(!app.screen().shows("No authors yet."));

    app.press("label:Clear search")?;
    app.wait_for("label:Filter Library by Jane Doe")?;
    wait_shows(&mut app, "— 2 authors")?;
    Ok(())
}
