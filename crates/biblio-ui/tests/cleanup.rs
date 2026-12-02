//! The Cleanup page against a temp profile seeded through `biblio_core`:
//! similar-name groups, deleting unused tags, assigning an author to
//! authorless files, merging two authors, and a Maintenance action's
//! result panel.

use biblio_core::{
    Library,
    commands::{
        author::{author_assign, author_create, author_list},
        category::category_create,
        file::{
            create_replace::file_create, listing::file_list,
            reanalyze::file_count_authorless_in_category,
        },
        settings::settings_set,
        tag::{tag_create, tag_list},
    },
};
use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::{
    future::Future,
    path::Path,
    time::{Duration, Instant},
};

const NAMES: [&str; 3] = ["Alpha Part 1", "Alpha Part 2", "Zulu"];

/// A profile with a storage folder, a comic category, three comic files
/// (two with similar names), an unused tag and an author nobody has.
fn seed() -> (tempfile::TempDir, tempfile::TempDir) {
    let profile = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let storage_path = storage.path().to_str().unwrap().to_owned();
    let sources_path = sources.path().to_owned();
    with_library(profile.path(), move |lib| async move {
        settings_set(lib.clone(), "storage_path".into(), storage_path).await?;
        let category =
            category_create(lib.clone(), "Comics".into(), None, "comic".into(), None).await?;
        for name in NAMES {
            let source = sources_path.join(format!("{name}.cbz"));
            std::fs::write(&source, b"PK").unwrap();
            file_create(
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
            .await?;
        }
        tag_create(lib.clone(), "Orphan".into(), None).await?;
        author_create(lib, "Jane Doe".into()).await?;
        Ok(())
    });
    (profile, storage)
}

/// Runs `f` on the profile's library once no one else holds it.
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
                Err(e) => panic!("open the profile: {e}"),
            }
        };
        f(library).await.unwrap()
    })
}

/// Starts the app on `dir` and opens Cleanup.
fn open_cleanup(dir: &Path) -> Result<Headless, String> {
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(1600.0)),
        ..EngineConfig::new(biblio_ui::root(dir).unwrap())
    })
    .unwrap();
    app.wait_for_within("text:Library", Duration::from_secs(20))?;
    app.press("role:button[Cleanup]")?;
    app.wait_for("text:/^Unused metadata$/i")?;
    Ok(app)
}

#[test]
fn shows_a_group_of_similar_names() -> Result<(), String> {
    let (profile, _storage) = seed();
    let mut app = open_cleanup(profile.path())?;
    app.wait_for_within("text:Alpha Part ", Duration::from_secs(10))?;
    app.wait_for("text:· 2 files")?;
    app.wait_for("text:/· 1 group$/")?;
    // One group: the cards start open and list both rows.
    app.wait_for("text:Alpha Part 1")?;
    app.wait_for("text:Alpha Part 2")?;
    assert!(!app.screen().matches("text:Zulu")?);
    assert!(app.screen().matches("label:Open Alpha Part 1")?);
    assert!(app.screen().matches("label:Delete Alpha Part 2")?);

    // The header collapses the card; "Keep all" hides the group.
    app.press("role:button >> text:Alpha Part ")?;
    app.wait_for_gone("text:Alpha Part 1", Duration::from_secs(5))?;
    app.press("role:button >> text:Alpha Part ")?;
    app.wait_for("text:Alpha Part 1")?;
    app.press("role:button[Keep all]")?;
    app.wait_for("text:All groups dismissed for this session.")?;

    // Delete asks first.
    drop(app);
    let mut app = open_cleanup(profile.path())?;
    app.wait_for_within("label:Delete Alpha Part 2", Duration::from_secs(10))?;
    app.press("label:Delete Alpha Part 2")?;
    app.wait_for("text:Delete this file?")?;
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Delete this file?", Duration::from_secs(5))?;

    // A stricter prefix length rescans and finds nothing.
    app.press("role:button[Sensitivity]")?;
    app.wait_for("label:Min shared prefix (chars)")?;
    assert_eq!(
        app.screen().input_text("label:Min shared prefix (chars)")?,
        Some("3")
    );
    assert_eq!(
        app.screen().input_text("label:Prefix ratio (0–1)")?,
        Some("0.5")
    );
    app.clear("label:Min shared prefix (chars)")?;
    app.type_text("label:Min shared prefix (chars)", "20")?;
    app.press("role:button[Apply]")?;
    app.wait_for_within("text:/^No groups found\\./", Duration::from_secs(10))?;
    Ok(())
}

#[test]
fn deletes_unused_tags_after_confirming() -> Result<(), String> {
    let (profile, _storage) = seed();
    let mut app = open_cleanup(profile.path())?;
    app.wait_for_within("text:#Orphan", Duration::from_secs(10))?;
    app.wait_for("text:Jane Doe")?;
    app.wait_for("text:/— 2 unused/")?;

    app.press("role:button[Delete all 1] >> nth=0")?;
    app.wait_for("text:Delete 1 unused tags?")?;
    app.press("role:alertdialog >> role:button[Delete all]")?;
    app.wait_for_gone("text:#Orphan", Duration::from_secs(10))?;
    app.wait_for_gone("text:Delete 1 unused tags?", Duration::from_secs(5))?;
    // The unused author stays.
    app.wait_for("text:Jane Doe")?;
    drop(app);

    let tags = with_library(profile.path(), |lib| tag_list(lib, None, None, None, None));
    assert!(tags.tags.iter().all(|t| t.name != "Orphan"));
    Ok(())
}

#[test]
fn assigns_an_author_to_authorless_files() -> Result<(), String> {
    let (profile, _storage) = seed();
    let mut app = open_cleanup(profile.path())?;
    let card = "id:assign-author-card";
    app.wait_for_within(&format!("{card} >> text:/· 3$/"), Duration::from_secs(10))?;
    // No author picked yet.
    assert!(
        !app.screen()
            .enabled(&format!("{card} >> role:button[Run]"))?
    );

    app.press(&format!("{card} >> label:Author"))?;
    app.wait_for("text:Search authors…")?;
    app.wait_for("role:button >> text:Jane Doe")?;
    app.press("role:button >> text:Jane Doe")?;
    app.wait_for_gone("text:Search authors…", Duration::from_secs(5))?;
    assert!(
        app.screen()
            .enabled(&format!("{card} >> role:button[Run]"))?
    );

    app.press(&format!("{card} >> role:button[Run]"))?;
    app.wait_for("text:Assign \u{201c}Jane Doe\u{201d} to 3 files?")?;
    app.press("role:alertdialog >> role:button[Assign]")?;
    app.wait_for_within(
        "text:Assigned Jane Doe to 3 files.",
        Duration::from_secs(10),
    )?;
    app.wait_for(&format!("{card} >> text:/· 0$/"))?;
    drop(app);

    let left = with_library(profile.path(), |lib| {
        file_count_authorless_in_category(lib, None)
    });
    assert_eq!(left, 0);
    Ok(())
}

#[test]
fn merges_one_author_into_another() -> Result<(), String> {
    let (profile, _storage) = seed();
    // "J. Doe" credits Alpha Part 1 and Alpha Part 2; "Jane Doe" credits
    // Alpha Part 2 too.
    with_library(profile.path(), |lib| async move {
        let files = file_list(
            lib.clone(),
            None,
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
        let id = |name: &str| {
            files
                .files
                .iter()
                .find(|f| f.display_name == name)
                .map(|f| f.id)
                .unwrap()
        };
        let jane = author_list(lib.clone(), None, None, None, Some("Jane Doe".into()))
            .await?
            .authors[0]
            .id;
        let typo = author_create(lib.clone(), "J. Doe".into()).await?.id;
        author_assign(lib.clone(), id(NAMES[0]), vec![typo]).await?;
        author_assign(lib.clone(), id(NAMES[1]), vec![typo, jane]).await?;
        Ok(())
    });

    let mut app = open_cleanup(profile.path())?;
    let card = "id:merge-author-card";
    app.wait_for(&format!("{card} >> text:/^Merge one author into another/"))?;
    assert!(
        !app.screen()
            .enabled(&format!("{card} >> role:button[Merge]"))?
    );

    // The same author on both sides is refused.
    app.press(&format!("{card} >> label:From"))?;
    app.wait_for("role:button >> text:J. Doe")?;
    app.press("role:button >> text:J. Doe")?;
    app.wait_for_gone("text:Search authors…", Duration::from_secs(5))?;
    app.wait_for(&format!("{card} >> text:J. Doe (2)"))?;
    app.press(&format!("{card} >> label:To"))?;
    app.wait_for("role:button >> text:J. Doe")?;
    app.press("role:button >> text:J. Doe")?;
    app.wait_for_gone("text:Search authors…", Duration::from_secs(5))?;
    app.wait_for(&format!(
        "{card} >> text:Source and target are the same author."
    ))?;
    assert!(
        !app.screen()
            .enabled(&format!("{card} >> role:button[Merge]"))?
    );

    app.press(&format!("{card} >> label:To"))?;
    app.wait_for("role:button >> text:Jane Doe")?;
    app.press("role:button >> text:Jane Doe")?;
    app.wait_for_gone("text:Search authors…", Duration::from_secs(5))?;
    app.wait_for(&format!("{card} >> text:Jane Doe (1)"))?;
    assert!(
        app.screen()
            .enabled(&format!("{card} >> role:button[Merge]"))?
    );

    app.press(&format!("{card} >> role:button[Merge]"))?;
    app.wait_for("text:Merge \u{201c}J. Doe\u{201d} into \u{201c}Jane Doe\u{201d}?")?;
    app.press("role:alertdialog >> role:button[Merge]")?;
    app.wait_for_within(
        "text:Relinked 1 file to Jane Doe and deleted the source.",
        Duration::from_secs(10),
    )?;
    // The source is cleared; the target stays with its new count.
    app.wait_for(&format!("{card} >> text:Jane Doe (2)"))?;
    assert!(!app.screen().shows("J. Doe (2)"));
    drop(app);

    let authors = with_library(profile.path(), |lib| {
        author_list(lib, Some(true), None, None, None)
    });
    let names: Vec<(&str, i64)> = authors
        .authors
        .iter()
        .map(|a| (a.name.as_str(), a.usage_count))
        .collect();
    assert_eq!(names, [("Jane Doe", 2)]);
    Ok(())
}

#[test]
fn a_maintenance_action_reports_its_result() -> Result<(), String> {
    let (profile, _storage) = seed();
    let mut app = open_cleanup(profile.path())?;
    let card = "id:regenerate-covers-card";
    // Maintenance starts collapsed.
    app.wait_for("label:Maintenance")?;
    assert!(!app.screen().matches(card)?);
    assert!(!app.screen().matches("id:reanalyze-card")?);
    app.press("label:Maintenance")?;
    // The seeded archives are not real, so every cover fails.
    app.wait_for_within(&format!("{card} >> text:/· 3$/"), Duration::from_secs(10))?;
    app.press(&format!("{card} >> role:button[Run]"))?;
    app.wait_for("text:Regenerate covers for 3 files?")?;
    app.press("role:alertdialog >> role:button[Run]")?;
    app.wait_for_within(
        &format!("{card} >> text:/^0 regenerated, \\d+ skipped, \\d+ failed \\(out of 3\\)\\.$/"),
        Duration::from_secs(30),
    )?;
    app.wait_for(&format!("{card} >> text:/^3 issues$/"))?;
    app.press(&format!("{card} >> text:3 issues"))?;
    app.wait_for(&format!(
        "{card} >> text:/^Alpha Part 1  ·  no cover extracted/"
    ))?;
    Ok(())
}
