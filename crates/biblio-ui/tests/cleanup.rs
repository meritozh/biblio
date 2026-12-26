//! The Cleanup page against a temp profile seeded through `biblio_core`:
//! structured duplicate groups, tier filtering, safety confirmation,
//! persistent pair dismissals, undo/reset, and Maintenance runs.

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
use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::{
    future::Future,
    path::Path,
    time::{Duration, Instant},
};

/// Seed 7 comics:
/// - "Alpha Part 1", "Alpha Part 2", "Zulu" (distinct content, must NOT group)
/// - "Exact Copy A", "Exact Copy B" (identical bytes -> Identical files)
/// - "Bravo", "Bravo [DL版]" with author "Artist A" (different content -> Different editions)
/// plus an orphan tag and unused author.
fn seed() -> (tempfile::TempDir, tempfile::TempDir) {
    let profile = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let storage_path = storage.path().to_str().unwrap().to_owned();
    let sources_path = sources.path().to_owned();
    with_library(profile.path(), move |lib| async move {
        settings_set(lib.clone(), "storage_path".into(), storage_path).await?;
        let category = category_for_slug(lib.clone(), "comic".into()).await?;
        let artist = author_create(lib.clone(), "Artist A".into()).await?;

        let items: [(&str, &[u8], Option<Vec<i64>>); 7] = [
            ("Alpha Part 1", b"alpha-part-1-bytes", None),
            ("Alpha Part 2", b"alpha-part-2-bytes", None),
            ("Zulu", b"zulu-unique-bytes", None),
            ("Exact Copy A", b"IDENTICAL-COMIC-BYTES", None),
            ("Exact Copy B", b"IDENTICAL-COMIC-BYTES", None),
            ("Bravo", b"bravo-base-bytes", Some(vec![artist.id])),
            ("Bravo [DL版]", b"bravo-dl-bytes", Some(vec![artist.id])),
        ];

        for (i, (name, bytes, authors)) in items.into_iter().enumerate() {
            let source = sources_path.join(format!("item_{i}_{name}.cbz"));
            std::fs::write(&source, bytes).unwrap();
            file_create(
                lib.clone(),
                FileCreateParams {
                    path: source.to_str().unwrap().into(),
                    display_name: name.into(),
                    category_id: Some(category.id),
                    author_ids: authors,
                    ..Default::default()
                },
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
    app.wait_for("label:Maintenance")?;
    Ok(app)
}

#[test]
fn shows_structured_duplicate_groups_with_persistent_dismissals() -> Result<(), String> {
    let (profile, _storage) = seed();
    let mut app = open_cleanup(profile.path())?;
    app.wait_for_within("text:Exact Copy A", Duration::from_secs(10))?;
    app.wait_for("text:Exact Copy B")?;
    app.wait_for("text:Bravo")?;
    app.wait_for("text:Bravo [DL版]")?;
    app.wait_for("text:/· 2 groups$/")?;
    app.wait_for("text:Identical files")?;
    app.wait_for("text:Different editions")?;
    app.wait_for("text:/Artist A/")?;

    // Series installments and distinct titles must NOT group as duplicates.
    assert!(!app.screen().matches("text:Alpha Part 1")?);
    assert!(!app.screen().matches("text:Alpha Part 2")?);
    assert!(!app.screen().matches("text:Zulu")?);

    // Header collapses and re-expands the Bravo card.
    app.press("role:button >> text:Bravo")?;
    app.wait_for_gone("text:Bravo [DL版]", Duration::from_secs(5))?;
    app.press("role:button >> text:Bravo")?;
    app.wait_for("text:Bravo [DL版]")?;

    // Delete asks explicitly with full safety metadata.
    app.press("label:Delete Bravo [DL版]")?;
    app.wait_for("text:Delete this file?")?;
    app.wait_for("role:alertdialog >> text:/Artist A/")?;
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Delete this file?", Duration::from_secs(5))?;

    // Match tier filter narrows down to Identical files, then back to All tiers.
    app.press("id:duplicate-tier")?;
    app.wait_for("text:All tiers")?;
    app.press("role:option >> text:Identical files")?;
    app.wait_for_gone("text:Bravo [DL版]", Duration::from_secs(5))?;
    app.wait_for("text:/· 1 group$/")?;

    // Dismissing the lone visible Identical files group persists and surfaces Undo.
    app.press("role:button[Keep all]")?;
    app.wait_for("role:button[Undo]")?;
    app.wait_for("text:No groups match this match-tier filter.")?;

    // Switch back to All tiers: Bravo reappears (1 group), Exact Copy stays dismissed.
    app.press("id:duplicate-tier")?;
    app.wait_for("text:All tiers")?;
    app.press("role:option >> text:All tiers")?;
    app.wait_for_within("text:Bravo", Duration::from_secs(5))?;
    app.wait_for("text:/· 1 group$/")?;
    assert!(!app.screen().matches("text:Exact Copy A")?);

    // Reopen the profile: dismissal persisted in SQLite across restart.
    drop(app);
    let mut app = open_cleanup(profile.path())?;
    app.wait_for_within("text:Bravo", Duration::from_secs(10))?;
    app.wait_for("text:/· 1 group$/")?;
    app.wait_for("id:reset-dismissals")?;
    assert!(!app.screen().matches("text:Exact Copy A")?);

    // Reset dismissals restores the dismissed pair.
    app.press("id:reset-dismissals")?;
    app.wait_for_within("text:Exact Copy A", Duration::from_secs(10))?;
    app.wait_for("text:/· 2 groups$/")?;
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
    app.wait_for_within(&format!("{card} >> text:/· 7$/"), Duration::from_secs(10))?;
    app.press(&format!("{card} >> role:button[Run]"))?;
    app.wait_for("text:Regenerate covers for 7 files?")?;
    app.press("role:alertdialog >> role:button[Run]")?;
    app.wait_for_within(
        &format!("{card} >> text:/^0 regenerated, \\d+ skipped, \\d+ failed \\(out of 7\\)\\.$/"),
        Duration::from_secs(30),
    )?;
    app.wait_for(&format!("{card} >> text:/^7 issues$/"))?;
    app.press(&format!("{card} >> text:7 issues"))?;
    app.wait_for(&format!(
        "{card} >> text:/^Alpha Part 1  ·  no cover extracted/"
    ))?;
    Ok(())
}

fn seed_with_omnibus() -> (tempfile::TempDir, tempfile::TempDir) {
    let profile = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let storage_path = storage.path().to_str().unwrap().to_owned();
    let sources_path = sources.path().to_owned();
    with_library(profile.path(), move |lib| async move {
        settings_set(lib.clone(), "storage_path".into(), storage_path).await?;
        let category = category_for_slug(lib.clone(), "comic".into()).await?;
        let artist = author_create(lib.clone(), "Gamma Artist".into()).await?;

        for (i, (name, bytes)) in [
            ("Gamma 第01話", b"gamma-ch1-bytes".as_slice()),
            ("Gamma 総集編", b"gamma-omni-bytes".as_slice()),
        ]
        .into_iter()
        .enumerate()
        {
            let source = sources_path.join(format!("omni_{i}.cbz"));
            std::fs::write(&source, bytes).unwrap();
            file_create(
                lib.clone(),
                FileCreateParams {
                    path: source.to_str().unwrap().into(),
                    display_name: name.into(),
                    category_id: Some(category.id),
                    author_ids: Some(vec![artist.id]),
                    ..Default::default()
                },
            )
            .await?;
        }
        Ok(())
    });
    (profile, storage)
}

#[test]
fn omnibus_toggle_reveals_and_hides_single_vs_omnibus_groups() -> Result<(), String> {
    let (profile, _storage) = seed_with_omnibus();
    let mut app = open_cleanup(profile.path())?;
    app.wait_for("text:/No potential duplicates found/")?;
    assert!(!app.screen().matches("text:Gamma 第01話")?);

    // Enable omnibus coverage -> reveals Gamma 第01話 + Gamma 総集編.
    app.press("id:duplicate-include-omnibus")?;
    app.wait_for_within("text:Gamma 第01話", Duration::from_secs(10))?;
    app.wait_for("text:Gamma 総集編")?;
    app.wait_for("text:/· 1 group$/")?;

    // Toggle off again -> hides the omnibus comparison.
    app.press("id:duplicate-include-omnibus")?;
    app.wait_for_gone("text:Gamma 第01話", Duration::from_secs(5))?;
    app.wait_for("text:/No potential duplicates found/")?;
    Ok(())
}
