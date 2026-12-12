//! The Prompts page against a temp profile: its list and the create,
//! edit and delete dialogs.

use biblio_core::{Library, commands};
use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::{
    future::Future,
    path::Path,
    time::{Duration, Instant},
};

fn start(dir: &Path) -> Headless {
    Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        ..EngineConfig::new(biblio_ui::root(dir).unwrap())
    })
    .unwrap()
}

/// Starts the app and opens `page` from the sidebar.
fn open_page(dir: &Path, page: &str) -> Result<Headless, String> {
    let mut app = start(dir);
    app.wait_for_within("text:Library", Duration::from_secs(20))?;
    app.press(&format!("role:button[{page}]"))?;
    Ok(app)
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
                Err(e) if Instant::now() < deadline => {
                    let _ = e;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => panic!("reopen the profile: {e}"),
            }
        };
        f(library).await.unwrap()
    })
}

#[test]
fn creates_edits_activates_and_deletes_a_prompt() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_page(dir.path(), "Prompts")?;
    app.wait_for("text:/^Prompts are grouped by mime type/")?;
    app.wait_for("label:Edit Comic Cover Detection")?;
    // The seeded active prompts have no star.
    assert!(
        !app.screen()
            .matches("label:Set Comic Cover Detection as active prompt")?
    );

    // Create: Comic resets the step to its first, then Cover detection.
    app.press("role:button[Add Prompt]")?;
    app.wait_for("text:Create Prompt")?;
    assert!(!app.screen().enabled("role:button[Create]")?);
    assert!(app.screen().selected("label:Content analysis")?);
    app.wait_for("label:Comic")?;
    app.press("label:Comic")?;
    app.wait_for("label:Cover detection")?;
    assert!(app.screen().selected("label:Filename extraction")?);
    app.wait_for("text:/^Used for comic archive filenames/")?;
    app.press("label:Cover detection")?;
    app.wait_for("text:/^Used to rank candidate cover filenames/")?;
    app.type_text("label:Name", "  My cover prompt ")?;
    assert!(!app.screen().enabled("role:button[Create]")?);
    app.type_text("label:Content", "Pick the cover")?;
    app.press("role:button[Create]")?;
    app.wait_for_gone("text:Create Prompt", Duration::from_secs(5))?;
    app.wait_for("label:Edit My cover prompt")?;

    // Edit keeps the type and saves the new name.
    app.press("label:Edit My cover prompt")?;
    app.wait_for("text:Edit Prompt")?;
    app.wait_for("text:Comic · Cover detection")?;
    assert_eq!(
        app.screen().input_text("label:Name")?,
        Some("My cover prompt")
    );
    app.clear("label:Name")?;
    assert!(!app.screen().enabled("role:button[Save]")?);
    app.type_text("label:Name", "Renamed cover")?;
    app.press("role:button[Save]")?;
    app.wait_for_gone("text:Edit Prompt", Duration::from_secs(5))?;
    app.wait_for("label:Edit Renamed cover")?;

    // Set as active: the star moves to the seeded prompt.
    app.press("label:Set Renamed cover as active prompt")?;
    app.wait_for("label:Set Comic Cover Detection as active prompt")?;
    assert!(
        !app.screen()
            .matches("label:Set Renamed cover as active prompt")?
    );

    // The active prompt cannot be deleted.
    app.press("label:Delete Renamed cover")?;
    app.wait_for("text:Delete Prompt")?;
    app.wait_for("text:/This is the active prompt and cannot be deleted/")?;
    assert!(!app.screen().enabled("role:button[Delete]")?);
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Delete Prompt", Duration::from_secs(5))?;

    // The other one can.
    app.press("label:Delete Comic Cover Detection")?;
    app.wait_for("text:Are you sure you want to delete \"Comic Cover Detection\"?")?;
    app.press("role:button[Delete]")?;
    app.wait_for_gone("label:Edit Comic Cover Detection", Duration::from_secs(5))?;
    app.wait_for_gone("text:Delete Prompt", Duration::from_secs(5))?;
    drop(app);

    let prompts = with_library(dir.path(), |lib| {
        commands::prompts::prompt_list(lib, Some("comic".into()), Some("cover_pick".into()))
    });
    assert_eq!(prompts.len(), 1, "{prompts:?}");
    assert_eq!(prompts[0].name, "Renamed cover");
    assert_eq!(prompts[0].content, "Pick the cover");
    assert!(prompts[0].is_default);
    Ok(())
}

#[test]
fn prompts_offer_no_slot_for_the_vndb_step() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_page(dir.path(), "Prompts")?;
    app.wait_for("text:/^Prompts are grouped by mime type/")?;
    app.wait_for("label:Edit Comic Cover Detection")?;
    app.press("role:button[Add Prompt]")?;
    app.wait_for("text:Create Prompt")?;
    // Galgame's enabled steps are filename and vndb; only filename takes
    // a prompt.
    app.wait_for("label:Galgame")?;
    app.press("label:Galgame")?;
    app.wait_until("the galgame step list", Duration::from_secs(5), |screen| {
        screen
            .selected("label:Filename extraction")
            .unwrap_or(false)
            && !screen.matches("label:Content analysis").unwrap_or(true)
    })?;
    assert!(!app.screen().matches("label:VNDB metadata lookup")?);
    assert!(!app.screen().shows("VNDB metadata lookup"));
    Ok(())
}
