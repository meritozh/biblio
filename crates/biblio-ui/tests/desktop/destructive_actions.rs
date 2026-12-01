use super::{grid_details, seed, shelf, window};
use biblio_core::commands::category;
use nsh_testing::DialogAnswer;
use sqlx::Connection;
use sqlx::{SqliteConnection, sqlite::SqliteConnectOptions};
use std::{fs, path::Path};

/// Record the result of a remote transfer without contacting a provider.
fn mark_remote(config: &Path, files: &[(&str, &Path)]) {
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let options = SqliteConnectOptions::new().filename(config.join("biblio.db"));
        let mut db = SqliteConnection::connect_with(&options).await.unwrap();
        for (name, cache) in files {
            sqlx::query(
                "UPDATE files SET storage_kind = 'remote', in_storage = 0, path = ?,
                 local_cache_path = ? WHERE display_name = ?",
            )
            .bind(format!("{name}.remote"))
            .bind(cache.to_str().unwrap())
            .bind(name)
            .execute(&mut db)
            .await
            .unwrap();
        }
    });
}

#[test]
fn cached_remote_file_has_no_download_command() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec!["Cached story".into()]);
    let cache = dir.path().join("cache.txt");
    fs::write(&cache, "cached story").unwrap();
    mark_remote(&config, &[("Cached story", &cache)]);

    let mut app = window(&config);
    grid_details(&mut app, "label:Cached story")?;
    app.wait_for("label:More actions")?;
    app.press("label:More actions")?;
    app.wait_for("label:Clear cached file")?;
    assert!(!app.screen().matches("label:Download")?);
    Ok(())
}

#[cfg(unix)]
#[test]
fn delete_confirmation_keeps_a_book_at_its_old_storage_path() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    fs::create_dir(&library).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&library, &alias).unwrap();
    let config = shelf(&alias, vec!["Old Book".into()]);
    let new_storage = dir.path().join("new-storage");
    fs::create_dir(&new_storage).unwrap();
    seed(&config, |db| async move {
        biblio_core::commands::settings::settings_set(
            db,
            "storage_path".into(),
            new_storage.to_str().unwrap().into(),
        )
        .await
    });

    let book = library.join("books/shelf/Old Book.txt");
    assert!(book.is_file());
    let mut app = window(&config);
    grid_details(&mut app, "label:Old Book")?;
    app.on_dialog(|dialog| {
        let detail = dialog.message.as_deref().unwrap();
        assert!(
            detail.contains("only the library record is deleted"),
            "{detail}"
        );
        DialogAnswer::Press("Delete".into())
    });
    app.wait_for("label:More actions")?;
    app.press("label:More actions")?;
    app.press("label:Delete file and library record")?;
    app.wait_for("Your library is empty")?;
    assert_eq!(fs::read_to_string(book).unwrap(), "Text of Old Book");
    Ok(())
}

#[test]
fn category_change_asks_before_moving_the_file() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec!["Moving Book".into()]);
    seed(&config, |db| async move {
        category::category_create(db, "Moved shelf".into(), None, "novel".into(), None).await?;
        Ok(())
    });
    let original = dir.path().join("books/shelf/Moving Book.txt");
    let moved = dir.path().join("books/moved shelf/Moving Book.txt");
    assert_eq!(
        fs::read_to_string(&original).unwrap(),
        "Text of Moving Book"
    );

    let mut app = window(&config);
    grid_details(&mut app, "label:Moving Book")?;
    app.wait_for("label:Category")?;
    app.press("label:Category")?;
    app.press("role:option[Moved shelf]")?;
    let original_at_confirmation = original.clone();
    let moved_at_confirmation = moved.clone();
    app.on_dialog(move |dialog| {
        assert_eq!(
            dialog.title.as_deref(),
            Some("Move file to new category folder?")
        );
        assert!(dialog.message.as_deref().unwrap().contains("Moved shelf"));
        assert!(original_at_confirmation.is_file());
        assert!(!moved_at_confirmation.exists());
        DialogAnswer::Press("Cancel".into())
    });
    app.press("label:Save file")?;
    app.wait_for_gone("Working…", super::WAIT)?;
    assert!(original.is_file());
    assert!(!moved.exists());

    app.on_dialog(|_| DialogAnswer::Press("Move file".into()));
    app.press("label:Save file")?;
    app.wait_for("Saved")?;
    assert!(!original.exists());
    assert_eq!(fs::read_to_string(&moved).unwrap(), "Text of Moving Book");
    Ok(())
}

#[cfg(unix)]
#[test]
fn category_change_keeps_a_file_already_in_the_destination_through_an_alias() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let library = dir.path().join("library");
    fs::create_dir(&library).unwrap();
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&library, &alias).unwrap();
    let config = shelf(&alias, vec!["Alias Book.epub".into()]);
    seed(&config, |db| async move {
        category::category_create(db, "Other shelf".into(), None, "novel".into(), None).await?;
        Ok(())
    });

    let book = alias.join("books/other shelf/Alias Book.epub");
    fs::rename(alias.join("books/shelf/Alias Book.epub.epub"), &book).unwrap();
    // A library may retain an absolute catalog path through the storage alias.
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let options = SqliteConnectOptions::new().filename(config.join("biblio.db"));
        let mut db = SqliteConnection::connect_with(&options).await.unwrap();
        sqlx::query("UPDATE files SET path = ? WHERE display_name = 'Alias Book.epub'")
            .bind(book.to_str().unwrap())
            .execute(&mut db)
            .await
            .unwrap();
    });

    let mut app = window(&config);
    grid_details(&mut app, "label:Alias Book.epub")?;
    app.wait_for("label:Category")?;
    app.press("label:Category")?;
    app.press("role:option[Other shelf]")?;
    app.on_dialog(|dialog| panic!("unexpected confirmation: {:?}", dialog.title));
    app.press("label:Save file")?;
    app.wait_for("Saved")?;
    assert_eq!(
        fs::read_to_string(book).expect("keep the existing path"),
        "Text of Alias Book.epub"
    );
    Ok(())
}

#[test]
fn bulk_clear_cache_continues_past_a_failure_and_counts_both() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let config = shelf(dir.path(), vec!["Blocked book".into(), "Other book".into()]);
    let blocked = dir.path().join("blocked-cache.txt");
    let other = dir.path().join("other-cache.txt");
    fs::write(&blocked, "unavailable cache").unwrap();
    fs::write(&other, "removable cache").unwrap();
    mark_remote(
        &config,
        &[("Blocked book", &blocked), ("Other book", &other)],
    );

    let mut app = window(&config);
    app.wait_for("label:Other book")?;
    app.press("label:Select files")?;
    app.press("label:Select all shown")?;
    app.wait_for("2 selected")?;
    let blocked_at_clear = blocked.clone();
    app.on_dialog(move |dialog| {
        assert_eq!(dialog.title.as_deref(), Some("Clear cache for 2 files?"));
        // A directory in place of the cached file makes its removal fail.
        fs::remove_file(&blocked_at_clear).unwrap();
        fs::create_dir(&blocked_at_clear).unwrap();
        DialogAnswer::Press("Clear cache".into())
    });
    app.press("label:More selection commands")?;
    app.press("label:Clear cached copies")?;
    app.wait_for(r"text:/^1 cleared, 1 failed\. Blocked book/")?;
    assert!(blocked.is_dir());
    assert!(!other.exists());
    Ok(())
}
