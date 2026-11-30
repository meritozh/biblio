use super::*;

#[tokio::test]
async fn reopen_with_a_blocked_category_keeps_other_books_readable() {
    use crate::commands::text_open::{self, CopyState, Entry, OpenTarget};

    let fixture = Fixture::new("source.txt");
    let app = fixture.open().await;
    set_root(&app, &fixture.storage).await.unwrap();
    let shelf = make_category(&app, "novel").await;
    let other = category_create(app.clone(), "Other".into(), None, "novel".into(), None)
        .await
        .unwrap();
    fs::write(&fixture.source, BODY).unwrap();
    let good = import(&app, shelf, &fixture.source, "Good").await;
    fs::write(&fixture.source, BODY).unwrap();
    let blocked = import(&app, other.id, &fixture.source, "Blocked").await;
    let other_dir = fixture.storage.join("other");
    fs::rename(&other_dir, other_dir.with_extension("saved")).unwrap();
    fs::write(&other_dir, b"This is a file, so the book's directory is unavailable.").unwrap();
    drop(app);

    let app = fixture.open().await;
    assert_eq!(text_open::target(&app, good, Entry::Shelf).await.unwrap(), OpenTarget::Reader(good));
    let copy = text_open::readable_copy(&app, good).await.unwrap();
    let CopyState::Ready(path) = &*copy.borrow() else { panic!("healthy book is unreadable") };
    assert_eq!(fs::read(path).unwrap(), BODY);
    assert_eq!(text_open::target(&app, blocked, Entry::Shelf).await.unwrap(), OpenTarget::Reader(blocked));
    let error = text_open::readable_copy(&app, blocked).await.unwrap_err();
    assert!(error.contains("Cannot read") && error.contains("other/Blocked.txt"), "{error}");
    assert!(matches!(crate::commands::cache::cache_open(app.clone(), blocked).await, Err(error) if error.contains("Cannot read") && error.contains("other/Blocked.txt")));
    assert_eq!(file_ids(&app).await, [good, blocked]);
}

#[tokio::test]
async fn category_case_change_leaves_the_folder_and_allows_import() {
    for legacy in [true, false] {
        let fixture = Fixture::new("source.txt");
        let app = fixture.open().await;
        set_root(&app, &fixture.storage).await.unwrap();
        let category = make_category(&app, "novel").await;
        if legacy {
            sqlx::query("UPDATE categories SET folder_name = NULL WHERE id = ?")
                .bind(category)
                .execute(&app.pool)
                .await
                .unwrap();
        }
        fs::write(&fixture.source, BODY).unwrap();
        let original = import(&app, category, &fixture.source, "First").await;
        category_update(
            app.clone(),
            category,
            Some("SHELF".into()),
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        assert_case_rename_finished(&app, &fixture, category, original).await;
    }
}

#[tokio::test]
async fn category_case_change_replays_an_existing_receipt() {
    use super::{
        authority::{Authority, Stage},
        disk::Object,
    };

    let fixture = Fixture::new("source.txt");
    let app = fixture.open().await;
    set_root(&app, &fixture.storage).await.unwrap();
    let category = make_category(&app, "novel").await;
    sqlx::query("UPDATE categories SET folder_name = NULL WHERE id = ?")
        .bind(category)
        .execute(&app.pool)
        .await
        .unwrap();
    fs::write(&fixture.source, BODY).unwrap();
    let original = import(&app, category, &fixture.source, "First").await;
    let folder = fixture.storage.join("shelf");
    let operation = Uuid::new_v4();
    let auth = Authority::issue(&app.config_dir, operation, Stage::RenameCategory).unwrap();
    let object = Object::of(&disk::directory(&folder).unwrap()).unwrap();
    sqlx::query(
        "INSERT INTO category_directory_renames
         (operation, category_id, old_name, new_name, old_path, new_path, volume_identity,
          directory_identity, authorization_id, phase)
         VALUES (?1, ?2, 'Shelf', 'SHELF', ?3, ?3, ?4, ?5, ?6, 'prepared')",
    )
    .bind(operation.to_string())
    .bind(category)
    .bind(path_string(&folder).unwrap())
    .bind(serde_json::to_string(&object.volume).unwrap())
    .bind(serde_json::to_string(&object).unwrap())
    .bind(auth.id())
    .execute(&app.pool)
    .await
    .unwrap();
    drop(app);

    let saved = folder.with_extension("saved");
    fs::rename(&folder, &saved).unwrap();
    fs::create_dir(&folder).unwrap();
    let app = fixture.open().await;
    Authority::inspect(&app.config_dir, operation, &auth.id()).unwrap();
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM category_directory_renames")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(count, 1);
    drop(app);
    fs::remove_dir(&folder).unwrap();
    fs::rename(saved, folder).unwrap();

    let app = fixture.open().await;
    assert_case_rename_finished(&app, &fixture, category, original).await;
    assert!(Authority::inspect(&app.config_dir, operation, &auth.id()).is_err());
}

async fn assert_case_rename_finished(
    app: &Library,
    fixture: &Fixture,
    category: i64,
    original: i64,
) {
    let loaded = crate::commands::category::category_get(app.clone(), category)
        .await
        .unwrap();
    assert_eq!(loaded.name, "SHELF");
    assert_eq!(loaded.folder_name.as_deref(), Some("shelf"));
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM category_directory_renames")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    assert_eq!(count, 0);
    assert_book(
        app,
        original,
        &fixture.storage.join("shelf/First.txt"),
        BODY,
    )
    .await;
    fs::write(&fixture.source, b"Second book").unwrap();
    let second = import(app, category, &fixture.source, "Second").await;
    assert_book(
        app,
        second,
        &fixture.storage.join("shelf/Second.txt"),
        b"Second book",
    )
    .await;
}

#[tokio::test]
async fn saving_a_root_preserves_two_same_named_books_and_rejects_unverifiable_paths() {
    let fixture = Fixture::new("source.txt");
    let root_b = fixture.storage.with_file_name("other-volume");
    fs::create_dir(&root_b).unwrap();
    fs::write(&fixture.source, BODY).unwrap();
    let app = fixture.open().await;
    set_root(&app, &fixture.storage).await.unwrap();
    let category = make_category(&app, "novel").await;
    let target_a = target(&app, category).await.unwrap();
    let original = legacy_source(&target_a, fixture.source.clone())
        .await
        .unwrap();
    set_root(&app, &root_b).await.unwrap();
    let a = commit(&app, &target_a, item(Uuid::new_v4(), original, "Same name"))
        .await
        .unwrap();

    fs::write(&fixture.source, b"The second book has independent bytes.").unwrap();
    let b = import(&app, category, &fixture.source, "Same name").await;
    let first = fixture.storage.join("shelf/Same name.txt");
    let second = root_b.join("shelf/Same name.txt");
    assert_book(&app, a.file_id, &first, BODY).await;
    assert_book(&app, b, &second, b"The second book has independent bytes.").await;
    let offline = root_b.with_extension("offline");
    fs::rename(&root_b, &offline).unwrap();
    assert!(set_root(&app, &fixture.storage).await.is_err());
    assert_eq!(
        storage_get_path(app.clone()).await.unwrap().as_deref(),
        root_b.to_str()
    );
    fs::rename(offline, &root_b).unwrap();
    set_root(&app, &fixture.storage).await.unwrap();
    drop(app);
    let app = fixture.open().await;
    assert_book(&app, a.file_id, &first, BODY).await;
    assert_book(&app, b, &second, b"The second book has independent bytes.").await;
    file_delete(app.clone(), b).await.unwrap();
    assert!(!second.exists());
    assert_book(&app, a.file_id, &first, BODY).await;
}

#[tokio::test]
async fn category_rename_recovers_the_moved_directory_and_leaves_the_other_root_alone() {
    let fixture = Fixture::new("source.txt");
    fs::write(&fixture.source, BODY).unwrap();
    let mut child = fixture.child("renamed", "novel", false, Uuid::new_v4());
    fixture.wait_for_stage(&mut child).await;
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let app = fixture.open().await;
    let ids = file_ids(&app).await;
    assert_eq!(ids.len(), 1);
    let first = fixture.storage.join("renamed/Sample.txt");
    assert_book(&app, ids[0], &first, BODY).await;
    let category = file_get(app.clone(), ids[0])
        .await
        .unwrap()
        .category
        .unwrap();
    assert_eq!(category.name, "Renamed");

    let root_b = fixture.storage.with_file_name("other-volume");
    fs::create_dir(&root_b).unwrap();
    // Freeze the original into an absolute path by using the regular
    // target captured at A before B is selected.
    let a_target = target(&app, category.id).await.unwrap();
    fs::write(&fixture.source, b"Still in the first root.").unwrap();
    let a_source = legacy_source(&a_target, fixture.source.clone())
        .await
        .unwrap();
    set_root(&app, &root_b).await.unwrap();
    let a = commit(&app, &a_target, item(Uuid::new_v4(), a_source, "Different"))
        .await
        .unwrap();
    fs::write(&fixture.source, b"Still in the second root.").unwrap();
    let b = import(&app, category.id, &fixture.source, "Different").await;
    category_update(
        app.clone(),
        category.id,
        Some("Moved B".into()),
        None,
        None,
        None,
        None,
        None,
    )
    .await
    .unwrap();
    drop(app);
    let app = fixture.open().await;
    assert_book(
        &app,
        a.file_id,
        &fixture.storage.join("renamed/Different.txt"),
        b"Still in the first root.",
    )
    .await;
    assert_book(
        &app,
        b,
        &root_b.join("moved b/Different.txt"),
        b"Still in the second root.",
    )
    .await;
}

#[tokio::test]
async fn in_place_restore_retires_authority_while_an_import_is_still_pending() {
    let fixture = Fixture::new("source.txt");
    fs::write(&fixture.source, BODY).unwrap();
    let attempt = Uuid::new_v4();
    let mut child = fixture.child("published", "novel", true, attempt);
    let published = fixture.wait_for_stage(&mut child).await;
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let disconnected = fixture.storage.with_extension("disconnected");
    fs::rename(&fixture.storage, &disconnected).unwrap();
    let app = fixture.open().await;
    assert!(matches!(
        recover(&app, RecoveryScope::Retry(attempt)).await.unwrap()[0].state,
        RecoveryState::WaitingForVolume(_)
    ));
    DatabaseRecovery::restore_from_backup(&app).await.unwrap();
    drop(app);

    fs::rename(disconnected, &fixture.storage).unwrap();
    let app = fixture.open().await;
    let result = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
    assert!(matches!(
        result[0].state,
        RecoveryState::NeedsInspection { .. }
    ));
    assert_eq!(result[0].catalog, CatalogPhase::BeforeRecord);
    assert_eq!(fs::read(&published).unwrap(), BODY);
    assert_eq!(fs::read(&fixture.source).unwrap(), BODY);
    assert!(file_ids(&app).await.is_empty());
}
