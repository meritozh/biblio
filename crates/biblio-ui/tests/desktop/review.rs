use super::*;

#[test]
fn returning_to_duplicate_review_refreshes_the_old_title() -> Result<(), String> {
    use std::{fs, sync::mpsc};

    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec!["Existing".into()]);
    let source = dir.path().join("Incoming.txt");
    fs::write(&source, "Incoming book").unwrap();
    let mut app = window(&config);
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    drop_path(&mut app, "label:Choose files", &source)?;
    app.wait_for("label:Title")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Existing")?;
    app.wait_for("Possible duplicate · Existing")?;

    app.press("id:navigation >> label:Shelf")?;
    grid_details(&mut app, "label:Existing")?;
    app.wait_for("label:Save file")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "EXISTING")?;
    app.press("label:Save file")?;
    app.wait_for("Saved")?;
    app.press_key("mod+i")?;
    app.wait_for("Possible duplicate · EXISTING")?;

    let (opened, confirmation) = mpsc::channel();
    app.on_dialog(move |dialog| {
        opened.send(dialog.title.clone()).unwrap();
        nsh_testing::DialogAnswer::Press("Cancel".into())
    });
    app.press("label:Move Existing source to Trash · Source · Incoming.txt")?;
    app.wait_until("the incoming source confirmation opens", WAIT, |_| {
        confirmation
            .try_recv()
            .is_ok_and(|title| title.as_deref() == Some("Move the incoming file to the Trash?"))
    })?;
    assert_eq!(fs::read(&source).unwrap(), b"Incoming book");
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
    app.press("label:Replace existing file with Existing · Source · Existing.txt")?;
    app.wait_for("The new book inherits the existing book's metadata. The previous book is removed after the new one is recorded.")?;
    app.wait_for("id:confirmation-files >> Source · Existing.txt")?;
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
        assert!(
            dialog
                .message
                .as_deref()
                .unwrap_or_default()
                .contains("Source · Existing.txt")
        );
        DialogAnswer::Press("Cancel".into())
    });
    app.press("label:Move Existing source to Trash · Source · Existing.txt")?;
    app.wait_for("label:Existing.txt · Possible duplicate")?;
    assert_eq!(
        fs::read_to_string(&source).unwrap(),
        "Distinct incoming book"
    );

    app.press("label:Cover and metadata")?;
    app.clear("label:Progress")?;
    app.type_text("label:Progress", "Fixture progress")?;
    app.press("label:Cover and metadata")?;
    app.wait_for_gone("label:Progress", WAIT)?;
    app.press("label:Cover and metadata")?;
    assert_eq!(
        app.screen().input_text("label:Progress")?,
        Some("Fixture progress")
    );
    app.press("label:Keep both · Existing · Source · Existing.txt")?;
    app.wait_for("1 file into Shelf")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Existing.txt · Imported")?;
    app.wait_for("label:Choose files")?;

    let skip = dir.path().join("Skip this.txt");
    fs::write(&skip, "Skipped source contents").unwrap();
    drop_path(&mut app, "label:Choose files", &skip)?;
    app.wait_for("label:Skip this.txt · Ready for review")?;
    app.press("label:Skip this.txt · Ready for review")?;
    app.press("label:Skip Skip this.txt")?;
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
fn multiple_existing_books_can_be_selected_by_path_for_replacement() -> Result<(), String> {
    use nsh_testing::DialogAnswer;
    use std::fs;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let config = shelf(&root, vec!["Existing".into(), "Existing".into()]);
    seed(&config, |db| async move {
        biblio_core::commands::category::category_create(
            db, "Other shelf".into(), None, "novel".into(), None,
        ).await?;
        Ok(())
    });
    let older = root.join("books/shelf/Existing.txt");
    let newer = root.join("books/shelf/Existing (1).txt");
    fs::write(&older, "Older catalog entry").unwrap();
    fs::write(&newer, "Newer catalog entry").unwrap();
    let source = root.join("Incoming.txt");
    fs::write(&source, "Selected replacement bytes").unwrap();
    let other = root.join("Other incoming.txt");
    let background = root.join("Background.txt");
    fs::write(&other, "Other incoming book").unwrap();
    fs::write(&background, "Background draft").unwrap();
    let mut app = window(&config);
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    drop_path(&mut app, "label:Choose files", &source)?;
    app.wait_for("label:Title")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Existing")?;
    app.wait_for("label:Incoming.txt · Possible duplicate")?;
    app.wait_for("label:Keep both · Existing · Source · Incoming.txt")?;
    app.wait_for("label:Skip Existing · Source · Incoming.txt")?;

    app.on_dialog(|dialog| {
        assert_eq!(dialog.title.as_deref(), Some("Move the incoming file to the Trash?"));
        let message = dialog.message.as_deref().unwrap_or_default();
        assert!(message.contains("Source · Incoming.txt"));
        assert!(message.contains("Existing library files stay"));
        DialogAnswer::Press("Cancel".into())
    });
    app.wait_for("label:Move Existing source to Trash · Source · Incoming.txt")?;
    app.press("label:Move Existing source to Trash · Source · Incoming.txt")?;
    assert_eq!(fs::read(&source).unwrap(), b"Selected replacement bytes");
    assert_eq!(fs::read(&older).unwrap(), b"Older catalog entry");
    assert_eq!(fs::read(&newer).unwrap(), b"Newer catalog entry");

    app.press("label:Existing book to replace")?;
    app.wait_for("label:shelf/Existing (1).txt · Book #2")?;
    app.press("label:shelf/Existing.txt · Book #1")?;
    drop_path(&mut app, "label:Choose files", &other)?;
    app.wait_for("label:Other incoming.txt · Ready for review")?;
    app.press("label:Other incoming.txt · Ready for review")?;
    app.wait_for_gone("label:Existing book to replace", WAIT)?;
    app.press("label:Incoming.txt · Possible duplicate")?;
    app.wait_for("shelf/Existing.txt · Book #1")?;

    app.press("label:Import category")?;
    app.press("label:Other shelf · 0 pending")?;
    drop_path(&mut app, "label:Choose files", &background)?;
    app.wait_for("label:Background.txt · Ready for review")?;
    app.press("label:Import category")?;
    app.press("label:Shelf · 2 pending")?;
    app.wait_for("shelf/Existing.txt · Book #1")?;

    app.press("id:navigation >> label:Shelf")?;
    app.wait_for_gone("label:Choose files", WAIT)?;
    app.press_key("mod+i")?;
    app.wait_for("shelf/Existing.txt · Book #1")?;

    app.clear("label:Title")?;
    app.type_text("label:Title", "Unique")?;
    app.wait_for_gone("label:Existing book to replace", WAIT)?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Existing")?;
    app.wait_for("label:Existing book to replace")?;
    let replace = "label:Replace existing file with Existing · Source · Incoming.txt";
    assert!(app.screen().press_target(replace)?.is_none());
    assert!(!app.shows("shelf/Existing.txt · Book #1"));
    app.press("label:Existing book to replace")?;
    app.press("label:shelf/Existing.txt · Book #1")?;
    app.press(replace)?;
    app.wait_for("Replace shelf/Existing.txt · Book #1")?;
    app.press("label:Confirm import")?;
    app.wait_for("label:Incoming.txt · Imported")?;
    assert!(!older.exists(), "{:?}", app.screen().texts());
    assert!(!source.exists());
    assert_eq!(fs::read(&other).unwrap(), b"Other incoming book");
    assert_eq!(fs::read(&background).unwrap(), b"Background draft");
    assert_eq!(fs::read(&newer).unwrap(), b"Newer catalog entry");

    drop(app);
    wait_for_profile_closed(&config)?;
    seed(&config, |db| async move {
        use biblio_core::commands::file::create_replace::file_get;
        assert!(file_get(db.clone(), 1).await.is_err());
        assert_eq!(fs::read(file_get(db.clone(), 2).await?.path).unwrap(), b"Newer catalog entry");
        assert_eq!(fs::read(file_get(db, 3).await?.path).unwrap(), b"Selected replacement bytes");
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
    app.press("label:Cover and metadata")?;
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
    app.press("label:Check again · Other isolated source.txt")?;
    app.wait_for_gone(&waiting_other, WAIT)?;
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
fn editing_the_last_source_preserves_the_source_viewport() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec![]);
    let mut app = window(&config);
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    let sources = (1..=8)
        .map(|i| {
            let path = dir.path().join(format!("Book {i}.txt"));
            std::fs::write(&path, format!("Body of book {i}")).unwrap();
            url::Url::from_file_path(path).unwrap().to_string()
        })
        .collect();
    app.drop_files("label:Choose files", sources)?;
    app.wait_for("label:Import 8 files")?;
    app.wait_for("1–3 / 8")?;
    app.scroll("id:import-sources", px(800.))?;
    app.wait_for("6–8 / 8")?;
    app.press("label:Book 8.txt · Ready for review")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Last book edited")?;
    app.wait_for("label:Import only Last book edited")?;
    app.wait_for("6–8 / 8")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Book 1.txt")?;
    app.wait_for("label:Book 8.txt · Possible duplicate")?;
    app.wait_for("6–8 / 8")?;
    app.wait_for("Source · Book 8.txt")?;
    app.press("label:Keep both · Book 1.txt · Source · Book 8.txt")?;
    app.wait_for("id:confirmation-files >> Source · Book 8.txt")?;
    app.press("label:Cancel")?;
    app.scroll("id:import-sources", px(-800.))?;
    app.wait_for("1–3 / 8")?;
    Ok(())
}

#[test]
fn same_original_filenames_show_the_selected_path_in_both_decisions() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec![]);
    let mut app = window(&config);
    app.wait_for("id:navigation >> label:Shelf")?;
    app.press("id:navigation >> label:Shelf")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    let mut paths = Vec::new();
    for version in ["First", "Second"] {
        let parent = dir.path().canonicalize().unwrap().join(version);
        std::fs::create_dir(&parent).unwrap();
        let path = parent.join("Atlas.txt");
        std::fs::write(&path, format!("Text from {version}")).unwrap();
        paths.push(path);
    }
    app.drop_files(
        "label:Choose files",
        paths
            .iter()
            .map(|p| url::Url::from_file_path(p).unwrap().to_string())
            .collect(),
    )?;
    let selected = paths[1].display();
    let row = format!("label:Atlas.txt · Possible duplicate · {selected}");
    app.wait_for(&row)?;
    app.press(&row)?;
    let source = format!("Source · {selected}");
    app.wait_for(&source)?;
    app.press(&format!("label:Keep both · Atlas.txt · {source}"))?;
    app.wait_for(&format!("id:confirmation-files >> {source}"))?;
    assert!(!app.screen().matches(&format!(
        "id:confirmation-files >> Source · {}",
        paths[0].display()
    ))?);
    app.press("label:Confirm import")?;
    app.wait_for(&format!("label:Atlas.txt · Imported · {selected}"))?;
    assert!(!paths[1].exists());
    assert_eq!(
        std::fs::read_to_string(&paths[0]).unwrap(),
        "Text from First"
    );
    Ok(())
}
