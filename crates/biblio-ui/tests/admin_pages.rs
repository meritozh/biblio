//! The Prompts and Schemas pages against a temp profile: their lists, the
//! create, edit and delete dialogs, and schema export and import.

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

/// Waits until an alert titled `title` has shown (the driver answers it
/// with its cancel button, `OK` for `ui::alert`).
fn wait_alert(app: &mut Headless, title: &str) -> Result<(), String> {
    let title = title.to_owned();
    app.wait_until(
        &format!("the alert {title:?}"),
        Duration::from_secs(10),
        move |screen| {
            screen
                .dialogs()
                .iter()
                .any(|d| d.title.as_deref() == Some(title.as_str()))
        },
    )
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

/// Seeds a custom `podcast` schema on the comic template with one custom
/// `host` field, through the core.
fn seed_podcast(dir: &Path) {
    use commands::schema_admin::{SchemaFieldInput, SchemaUpsertPayload, schema_create};
    with_library(dir, |lib| async move {
        let payload = SchemaUpsertPayload {
            name: "Podcast".into(),
            icon: None,
            description: Some("Audio".into()),
            accepted_extensions: vec!["mp3".into()],
            pipeline_template: "novel".into(),
            fields: vec![SchemaFieldInput {
                field_key: "host".into(),
                semantic: None,
                field_type: "text".into(),
                label: "Host".into(),
                options: None,
                form_visible: true,
                card_visible: false,
                sortable: false,
                filterable: false,
                required: false,
                order_index: 0,
            }],
        };
        schema_create(lib, "podcast".into(), payload)
            .await
            .map(|_| ())
    });
}

#[test]
fn creates_edits_and_deletes_a_custom_schema() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_page(dir.path(), "Schemas")?;
    app.wait_for("text:— 3 schemas")?;
    app.wait_for("label:Edit Novel")?;
    assert_eq!(app.screen().count("text:Built-in")?, 3);
    // Built-ins can be edited and exported, not deleted.
    assert!(!app.screen().matches("label:Delete Novel")?);
    assert!(app.screen().matches("label:Export Comic")?);

    // New: the novel template's fields and steps.
    app.press("role:button[New Schema]")?;
    app.wait_for("label:Enable Content analysis")?;
    assert!(app.screen().matches("text:/^Lowercase letters, digits/")?);
    assert!(!app.screen().enabled("role:button[Create]")?);
    app.type_text("label:Name", "Podcast")?;
    app.type_text("label:Slug", "podcast")?;
    app.type_text("label:Accepted extensions", "mp3, .TXT")?;
    app.wait_for("text:/^\\.txt is also used by Novel/")?;
    app.clear("label:Accepted extensions")?;
    app.type_text("label:Accepted extensions", "mp3, m4a")?;
    app.wait_for_gone("text:/is also used by/", Duration::from_secs(5))?;

    // The comic template re-seeds fields, steps and extensions, and keeps
    // name and slug.
    app.press("label:Pipeline template")?;
    app.press("role:option[Comic pipeline]")?;
    app.wait_for("label:Enable Cover detection")?;
    assert!(app.screen().matches("label:Label of cover")?);
    assert!(!app.screen().matches("label:Label of progress")?);
    assert_eq!(app.screen().input_text("label:Name")?, Some("Podcast"));
    assert_eq!(app.screen().input_text("label:Slug")?, Some("podcast"));
    assert_eq!(
        app.screen().input_text("label:Accepted extensions")?,
        Some("")
    );
    assert!(!app.screen().enabled("role:button[Create]")?);
    app.type_text("label:Accepted extensions", "mp3, m4a")?;

    // A custom enum field, sortable.
    app.type_text("label:Field key", "mood")?;
    app.type_text("label:Field label", "Mood")?;
    app.press("label:Field type")?;
    app.press("role:option[Enum]")?;
    app.type_text("label:Field options", "calm, wild")?;
    app.press("label:Add field")?;
    app.wait_for("label:Remove mood")?;
    assert_eq!(app.screen().input_text("label:Field key")?, Some(""));
    app.press("label:Sortable")?;
    // A duplicate key is refused.
    app.type_text("label:Field key", "mood")?;
    app.type_text("label:Field label", "Again")?;
    app.press("label:Add field")?;
    wait_alert(&mut app, "Field \"mood\" already exists.")?;
    app.clear("label:Field key")?;
    app.clear("label:Field label")?;

    // Steps: Cover detection first, folder extraction off.
    app.press("label:Move step up >> nth=1")?;
    app.press("label:Enable Folder filename extraction")?;
    app.press("role:button[Create]")?;
    app.wait_for_gone("label:Field key", Duration::from_secs(5))?;
    app.wait_for("text:— 4 schemas")?;
    app.wait_for("label:Delete Podcast")?;
    app.wait_for("text:.mp3 .m4a")?;

    // Edit: the slug is locked; rename and drop the (empty) custom field.
    app.press("label:Edit Podcast")?;
    app.wait_for("text:Edit Podcast")?;
    assert!(!app.screen().enabled("label:Slug")?);
    assert!(app.screen().matches("text:/^The slug is immutable/")?);
    app.clear("label:Name")?;
    assert!(!app.screen().enabled("role:button[Save]")?);
    app.type_text("label:Name", "Podcasts")?;
    app.press("label:Remove mood")?;
    app.wait_for_gone("label:Remove mood", Duration::from_secs(5))?;
    app.press("role:button[Save]")?;
    app.wait_for("label:Edit Podcasts")?;

    // In use: a category on it blocks the delete.
    let backend_dir = dir.path().to_owned();
    drop(app);
    with_library(&backend_dir, |lib| {
        commands::category::category_create(lib, "Shows".into(), None, "podcast".into(), None)
    });
    let mut app = open_page(dir.path(), "Schemas")?;
    app.wait_for("label:Delete Podcasts")?;
    app.press("label:Delete Podcasts")?;
    app.wait_for("text:Delete schema")?;
    app.wait_for("text:/^Delete \"Podcasts\"\\? Its prompts are deleted too/")?;
    app.press("role:button[Delete]")?;
    wait_alert(
        &mut app,
        "Cannot delete \"Podcasts\": 1 category still use it. Move those categories to another schema first.",
    )?;
    // The dialog stays open; Cancel closes it.
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Delete schema", Duration::from_secs(5))?;
    drop(app);

    let def = with_library(dir.path(), |lib| async move {
        let all = commands::schemas::schema_list(lib).await?;
        Ok(all.into_iter().find(|d| d.schema.id == "podcast"))
    })
    .expect("saved the schema");
    assert_eq!(def.schema.name, "Podcasts");
    assert_eq!(def.schema.pipeline_template, "comic");
    assert_eq!(def.schema.accepted_extensions, r#"["mp3","m4a"]"#);
    assert!(def.fields.iter().all(|f| f.field_key != "mood"));
    let steps: Vec<_> = def
        .pipeline_steps
        .iter()
        .map(|s| (s.step_key.as_str(), s.enabled))
        .collect();
    assert_eq!(
        steps,
        [
            ("cover_pick", true),
            ("filename", true),
            ("filename_folder", false)
        ]
    );
    Ok(())
}

#[test]
fn keeps_a_new_custom_field_with_its_options() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_page(dir.path(), "Schemas")?;
    app.wait_for("label:Edit Novel")?;
    app.press("role:button[New Schema]")?;
    app.wait_for("label:Enable Content analysis")?;
    app.type_text("label:Name", "Audio")?;
    app.type_text("label:Slug", "audio")?;
    app.type_text("label:Accepted extensions", "flac")?;
    app.type_text("label:Field key", "mood")?;
    app.type_text("label:Field label", "Mood")?;
    app.press("label:Field type")?;
    app.press("role:option[Enum]")?;
    app.type_text("label:Field options", "calm, wild")?;
    app.press("label:Add field")?;
    app.wait_for("label:Remove mood")?;
    app.press("label:Sortable")?;
    // Mood moves above Progress.
    app.press("label:Move up >> nth=5")?;
    app.press("role:button[Create]")?;
    app.wait_for("label:Delete Audio")?;
    drop(app);

    let def = with_library(dir.path(), |lib| async move {
        let all = commands::schemas::schema_list(lib).await?;
        Ok(all.into_iter().find(|d| d.schema.id == "audio"))
    })
    .expect("saved the schema");
    let keys: Vec<_> = def.fields.iter().map(|f| f.field_key.as_str()).collect();
    assert_eq!(
        keys,
        [
            "display_name",
            "category",
            "authors",
            "tags",
            "mood",
            "progress"
        ]
    );
    let mood = def.fields.iter().find(|f| f.field_key == "mood").unwrap();
    assert_eq!(mood.field_type, "enum");
    assert_eq!(mood.options.as_deref(), Some(r#"["calm","wild"]"#));
    assert!(mood.sortable && mood.form_visible && !mood.card_visible);
    Ok(())
}

#[test]
fn exports_and_imports_a_schema_as_json() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    seed_podcast(dir.path());
    let export = files.path().join("podcast.schema.json");
    let bogus = files.path().join("bogus.json");
    std::fs::write(&bogus, "{\"a\": 1}").unwrap();

    let mut app = open_page(dir.path(), "Schemas")?;
    app.wait_for("label:Export Podcast")?;

    // Export through the save dialog; Cancel writes nothing.
    app.on_pick_save_path(None)?;
    app.press("label:Export Podcast")?;
    assert!(!export.exists());
    app.on_pick_save_path(Some(export.clone()))?;
    app.press("label:Export Podcast")?;
    wait_alert(
        &mut app,
        &format!("Exported \"Podcast\" to {}", export.display()),
    )?;
    let written = std::fs::read_to_string(&export).unwrap();
    assert!(written.contains("\"biblio-schema\""), "{written}");
    let requests = app.screen().file_requests().to_vec();
    assert!(
        requests.iter().any(|r| matches!(
            r,
            nsh_core::file_dialog::FileRequest::SaveDialog(save)
                if save.file_name.as_deref() == Some("podcast.schema.json")
        )),
        "{requests:?}"
    );

    // A file that is not an export.
    app.on_pick_paths(vec![bogus])?;
    app.press("role:button[Import]")?;
    wait_alert(&mut app, "This file is not a Biblio schema export.")?;

    // Importing over the existing slug fails at Create.
    app.on_pick_paths(vec![export.clone()])?;
    app.press("role:button[Import]")?;
    app.wait_for("label:Remove host")?;
    assert_eq!(app.screen().input_text("label:Name")?, Some("Podcast"));
    assert_eq!(app.screen().input_text("label:Slug")?, Some("podcast"));
    app.press("role:button[Create]")?;
    wait_alert(
        &mut app,
        "A schema with slug \"podcast\" already exists. Pick a different slug.",
    )?;
    // A new slug creates a copy; the imported field goes without a check.
    app.clear("label:Slug")?;
    app.type_text("label:Slug", "podcast_copy")?;
    app.press("label:Remove host")?;
    app.wait_for_gone("label:Remove host", Duration::from_secs(5))?;
    app.press("role:button[Create]")?;
    app.wait_for("text:— 5 schemas")?;
    app.wait_for("text:podcast_copy")?;

    // Delete the original, with the confirmation.
    app.press("label:Delete Podcast >> nth=0")?;
    app.wait_for("text:Delete schema")?;
    app.press("role:button[Delete]")?;
    app.wait_for("text:— 4 schemas")?;
    app.wait_for_gone("text:Delete schema", Duration::from_secs(5))?;
    drop(app);

    let schemas = with_library(dir.path(), commands::schemas::schema_list);
    let ids: Vec<_> = schemas.iter().map(|d| d.schema.id.as_str()).collect();
    assert_eq!(ids, ["novel", "comic", "galgame", "podcast_copy"]);
    let copy = &schemas[3];
    assert_eq!(copy.schema.name, "Podcast");
    assert_eq!(copy.schema.description.as_deref(), Some("Audio"));
    assert!(copy.fields.iter().all(|f| f.field_key != "host"));
    Ok(())
}

#[test]
fn removing_a_field_with_data_asks_first() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let source = tempfile::tempdir().unwrap();
    seed_podcast(dir.path());
    let episode = source.path().join("episode.mp3");
    std::fs::write(&episode, b"audio").unwrap();
    let storage_path = storage.path().to_str().unwrap().to_owned();
    let episode_path = episode.to_str().unwrap().to_owned();
    with_library(dir.path(), |lib| async move {
        commands::settings::settings_set(lib.clone(), "storage_path".into(), storage_path).await?;
        let category = commands::category::category_create(
            lib.clone(),
            "Shows".into(),
            None,
            "podcast".into(),
            None,
        )
        .await?;
        let file = commands::file::create_replace::file_create(
            lib.clone(),
            episode_path,
            "Episode".into(),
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
        commands::metadata::metadata_set(lib, file.id, "host".into(), "Ann".into(), None)
            .await
            .map(|_| ())
    });

    let mut app = open_page(dir.path(), "Schemas")?;
    app.wait_for("label:Edit Podcast")?;
    app.press("label:Edit Podcast")?;
    app.wait_for("label:Remove host")?;
    app.press("label:Remove host")?;
    app.wait_for("text:Remove field")?;
    app.wait_for(
        "text:1 file have a value stored for \"Host\". Removing the field deletes that data permanently when you save.",
    )?;
    app.press("role:button[Keep field]")?;
    app.wait_for_gone("text:Remove field", Duration::from_secs(5))?;
    assert!(app.screen().matches("label:Remove host")?);

    app.press("label:Remove host")?;
    app.wait_for("text:Remove field")?;
    app.press("role:button[Remove and delete data]")?;
    app.wait_for_gone("label:Remove host", Duration::from_secs(5))?;
    app.press("role:button[Save]")?;
    app.wait_for_gone("text:Edit Podcast", Duration::from_secs(5))?;
    app.wait_for("label:Delete Podcast")?;
    drop(app);

    let def = with_library(dir.path(), |lib| async move {
        let count = commands::schema_admin::schema_field_data_count(
            lib.clone(),
            "podcast".into(),
            "host".into(),
        )
        .await?;
        let all = commands::schemas::schema_list(lib).await?;
        Ok((count, all.into_iter().find(|d| d.schema.id == "podcast")))
    });
    assert_eq!(def.0, 0);
    assert!(def.1.unwrap().fields.iter().all(|f| f.field_key != "host"));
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

#[test]
fn the_schema_editor_toggles_the_vndb_step() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_page(dir.path(), "Schemas")?;
    app.wait_for("label:Edit Galgame")?;
    app.press("label:Edit Galgame")?;
    app.wait_for("text:Edit Galgame")?;
    app.wait_for("label:Enable VNDB metadata lookup")?;
    assert!(app.screen().matches("text:vndb")?);
    app.press("label:Enable VNDB metadata lookup")?;
    app.press("role:button[Save]")?;
    app.wait_for_gone("text:Edit Galgame", Duration::from_secs(5))?;
    app.wait_for("label:Edit Galgame")?;
    drop(app);

    let def = with_library(dir.path(), |lib| async move {
        let all = commands::schemas::schema_list(lib).await?;
        Ok(all.into_iter().find(|d| d.schema.id == "galgame"))
    })
    .expect("the galgame schema");
    let steps: Vec<_> = def
        .pipeline_steps
        .iter()
        .map(|s| (s.step_key.as_str(), s.enabled))
        .collect();
    assert_eq!(steps, [("filename", true), ("vndb", false)]);
    Ok(())
}
