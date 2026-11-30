use super::*;
use crate::commands::file::create_replace::{file_create, file_get};

struct DuplicateSources {
    batch: BatchId,
    item: ItemId,
    confirmation: super::super::actions::DuplicateConfirmation,
    source: PathBuf,
    disposed: PathBuf,
    existing: Vec<(i64, String, &'static [u8])>,
}

const INCOMING: &[u8] = b"Only this source may be disposed";

async fn confirmed_duplicate(fixture: &mut Fixture) -> DuplicateSources {
    let category = fixture.category("Books", "novel").await;
    let mut existing = Vec::new();
    for (name, bytes) in [
        ("First.txt", b"First existing book".as_slice()),
        ("Second.txt", b"Second existing book".as_slice()),
    ] {
        let source = fixture.write(name, bytes);
        let book = file_create(
            fixture.app.clone(),
            source.to_string_lossy().into_owned(),
            "Existing".into(),
            Some(category),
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
        let path = file_get(fixture.app.clone(), book.id).await.unwrap().path;
        existing.push((book.id, path, bytes));
    }

    let source = fixture.write("Incoming.txt", INCOMING);
    let batch = fixture.add(category, vec![source.clone()]).await;
    let view = fixture.finished(batch, 1).await;
    let item = view.items[0].attempt.item;
    let mut draft = view.items[0].draft.as_deref().unwrap().clone();
    draft.display_name = "Existing".into();
    fixture
        .imports
        .action(batch, BatchAction::Edit(item, draft))
        .await
        .unwrap();
    let view = fixture.imports.snapshot(batch).unwrap();
    let conflicts = &view.items[0].catalog_conflicts;
    assert_eq!(conflicts.len(), 2);

    let disposed = fixture.root.path().join("fixture-trash");
    let received = disposed.clone();
    let fixture_root = fixture.root.path().canonicalize().unwrap();
    *fixture.app.test_platform_disposal.lock().unwrap() = Some(Arc::new(move |isolated| {
        assert!(isolated.starts_with(&fixture_root));
        assert_eq!(fs::read(isolated).unwrap(), INCOMING);
        fs::rename(isolated, &received).map_err(|error| error.to_string())
    }));
    let confirmation = fixture
        .imports
        .prepare_duplicate(batch, item, conflicts[0].id)
        .await
        .unwrap();
    let selected = conflicts[0].id;
    existing.sort_by_key(|(id, _, _)| *id != selected);
    DuplicateSources {
        batch,
        item,
        confirmation,
        source,
        disposed,
        existing,
    }
}

#[tokio::test]
async fn stale_disposal_refreshes_the_row_for_a_new_confirmation() {
    let mut fixture = Fixture::new().await;
    let data = confirmed_duplicate(&mut fixture).await;
    let id = data.existing[0].0;
    sqlx::query("UPDATE files SET display_name = 'EXISTING' WHERE id = ?")
        .bind(id)
        .execute(&fixture.app.pool)
        .await
        .unwrap();

    let prepare = || fixture.imports.prepare_duplicate(data.batch, data.item, id);
    assert_eq!(prepare().await.unwrap_err(), "IMPORT_DUPLICATE_CHANGED");
    let view = fixture.imports.snapshot(data.batch).unwrap();
    assert!(view.items[0]
        .catalog_conflicts
        .iter()
        .any(|book| book.id == id && book.display_name == "EXISTING"));
    prepare().await.unwrap();
    assert_eq!(fs::read(data.source).unwrap(), INCOMING);
    assert!(!data.disposed.exists());
}

#[tokio::test]
async fn duplicate_disposal_hands_off_only_the_incoming_source() {
    let mut fixture = Fixture::new().await;
    let DuplicateSources {
        batch,
        confirmation,
        source,
        disposed,
        existing,
        ..
    } = confirmed_duplicate(&mut fixture).await;
    assert!(source.is_file());
    fixture
        .imports
        .action(batch, BatchAction::TrashDuplicateSource(confirmation))
        .await
        .unwrap();
    assert!(!source.exists());
    assert_eq!(fs::read(disposed).unwrap(), INCOMING);
    assert_eq!(catalog_count(&fixture.app).await, 2);
    for (id, path, bytes) in existing {
        assert_eq!(file_get(fixture.app.clone(), id).await.unwrap().path, path);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}

#[tokio::test]
async fn missing_remote_cache_reports_the_checked_path_and_allows_retry() {
    let mut fixture = Fixture::new().await;
    let data = confirmed_duplicate(&mut fixture).await;
    let (id, original, body) = &data.existing[0];
    let relative_cache = ".cache/missing.txt";
    let cache = fixture.root.path().join("storage").join(relative_cache);
    sqlx::query(
        "UPDATE files SET storage_kind = 'remote', original_path = path,
         path = '/objects/opaque', local_cache_path = ? WHERE id = ?",
    )
    .bind(relative_cache)
    .bind(id)
    .execute(&fixture.app.pool)
    .await
    .unwrap();
    assert_eq!(fs::read(original).unwrap(), *body);
    assert!(!cache.exists());

    let dispose = || async {
        let confirmed = fixture
            .imports
            .prepare_duplicate(data.batch, data.item, *id)
            .await?;
        fixture
            .imports
            .action(data.batch, BatchAction::TrashDuplicateSource(confirmed))
            .await
    };
    let reason = dispose().await.unwrap_err();
    assert!(reason.contains(cache.to_str().unwrap()), "{reason}");
    assert_eq!(fs::read(&data.source).unwrap(), INCOMING);
    assert!(!data.disposed.exists());

    fs::create_dir_all(cache.parent().unwrap()).unwrap();
    fs::write(&cache, body).unwrap();
    dispose().await.unwrap();
    assert_eq!(fs::read(&data.disposed).unwrap(), INCOMING);
    assert_eq!(fs::read(&cache).unwrap(), *body);
    assert_eq!(fs::read(original).unwrap(), *body);
    assert_eq!(catalog_count(&fixture.app).await, 2);
}

#[tokio::test]
async fn duplicate_disposal_rechecks_all_confirmed_books_for_readability() {
    for missing in [1, 2] {
        let mut fixture = Fixture::new().await;
        let DuplicateSources {
            batch,
            item,
            confirmation,
            source,
            disposed,
            existing,
        } = confirmed_duplicate(&mut fixture).await;
        let mut held = Vec::new();
        // In the first run the selected book is still readable, but the other
        // book's record now points to a directory. In the second both are gone.
        for (id, path, bytes) in existing.iter().rev().take(missing) {
            assert_eq!(fs::read(path).unwrap(), *bytes);
            let aside = fixture.root.path().join(format!("saved-{id}.txt"));
            fs::rename(path, &aside).unwrap();
            if missing == 1 {
                fs::create_dir(path).unwrap();
            }
            held.push((path, aside));
        }

        let result = fixture
            .imports
            .action(batch, BatchAction::TrashDuplicateSource(confirmation))
            .await;
        let reason = result.expect_err("a confirmed book has become unreadable");
        assert!(reason.contains("Review the duplicate again"), "{reason}");
        let view = fixture.imports.snapshot(batch).unwrap();
        let row = view
            .items
            .iter()
            .find(|row| row.attempt.item == item)
            .unwrap();
        assert_eq!(row.state, AnalysisState::Review);
        assert_eq!(row.issue.as_deref(), Some(reason.as_str()));
        assert_eq!(fs::read(&source).unwrap(), INCOMING);
        assert!(!disposed.exists());
        assert_eq!(catalog_count(&fixture.app).await, 2);
        for (path, aside) in held {
            if missing == 1 {
                fs::remove_dir(path).unwrap();
            }
            fs::rename(aside, path).unwrap();
        }
        for (id, path, bytes) in existing {
            assert_eq!(file_get(fixture.app.clone(), id).await.unwrap().path, path);
            assert_eq!(fs::read(path).unwrap(), bytes);
        }
    }
}

#[tokio::test]
async fn duplicate_disposal_distinguishes_a_dependent_book_from_an_unrelated_link_cycle() {
    use crate::commands::cache::{CopyState, readable_copy};
    use std::os::unix::fs::symlink;

    let mut fixture = Fixture::new().await;
    let category = fixture.category("Books", "novel").await;
    let other = fixture.category("Other books", "novel").await;
    settings::settings_set(fixture.app.clone(), "import_mode".into(), "copy".into())
        .await
        .unwrap();

    let previous = fixture.write("Previous.txt", b"Previous book");
    let contents = fixture.write("Contents.txt", b"Referenced book");
    let source = fixture.source("Incoming.txt");
    let alias = fixture.source("Legacy.txt");
    let outer = fixture.source("Shelf.txt");
    symlink("Contents.txt", &source).unwrap();
    symlink(&source, &alias).unwrap();
    symlink(".", fixture.source("Here")).unwrap();
    symlink("Here/Here/Legacy.txt", &outer).unwrap();

    for (id, shelf, title, path) in [
        (1, category, "Existing", &previous),
        (2, other, "Referenced shelf book", &outer),
    ] {
        sqlx::query("INSERT INTO files (id, category_id, display_name, path) VALUES (?, ?, ?, ?)")
            .bind(id)
            .bind(shelf)
            .bind(title)
            .bind(path.to_str().unwrap())
            .execute(&fixture.app.pool)
            .await
            .unwrap();
    }
    let app = fixture.app.clone();
    let read_book = |id| {
        let db = app.clone();
        async move {
            let copy = readable_copy(&db, id).await.unwrap();
            let CopyState::Ready(path) = copy.borrow().clone() else {
                panic!("book #{id} must have a readable copy");
            };
            fs::read(path).unwrap()
        }
    };
    assert_eq!(read_book(2).await, b"Referenced book");
    let batch = fixture.add(category, vec![source.clone()]).await;
    let view = fixture.finished(batch, 1).await;
    let item = view.items[0].attempt.item;
    let mut draft = view.items[0].draft.as_deref().unwrap().clone();
    draft.display_name = "Existing".into();
    fixture
        .imports
        .action(batch, BatchAction::Edit(item, draft))
        .await
        .unwrap();
    let confirmation = fixture
        .imports
        .prepare_duplicate(batch, item, 1)
        .await
        .unwrap();

    let trashed = fixture.root.path().join("fixture-trash");
    let receipt = trashed.clone();
    *fixture.app.test_platform_disposal.lock().unwrap() = Some(Arc::new(move |path| {
        fs::rename(path, &receipt).map_err(|error| error.to_string())
    }));
    let result = fixture
        .imports
        .action(batch, BatchAction::TrashDuplicateSource(confirmation))
        .await;
    assert!(
        matches!(&result, Err(reason) if reason.contains("Referenced shelf book")),
        "{result:?}"
    );
    assert!(!trashed.exists());
    assert_eq!(
        fs::read_link(&source).unwrap(),
        PathBuf::from("Contents.txt")
    );
    assert_eq!(fs::read(&contents).unwrap(), b"Referenced book");
    assert_eq!(catalog_count(&fixture.app).await, 2);
    assert_eq!(read_book(1).await, b"Previous book");
    assert_eq!(read_book(2).await, b"Referenced book");

    // The second book now reaches the same contents independently.
    fs::remove_file(&alias).unwrap();
    symlink(&contents, &alias).unwrap();
    let cycle = fixture.source("Cycle");
    let mut next = PathBuf::from(".");
    for i in 0..41 {
        let link = fixture.source(&format!("hop-{i}"));
        symlink(next, &link).unwrap();
        next = link;
    }
    symlink(next, &cycle).unwrap();
    sqlx::query("INSERT INTO files (category_id, display_name, path) VALUES (?, 'Broken book', ?)")
        .bind(other)
        .bind(cycle.join("Incoming.txt").to_str().unwrap())
        .execute(&fixture.app.pool)
        .await
        .unwrap();
    let dispose = || async {
        let confirmation = fixture.imports.prepare_duplicate(batch, item, 1).await?;
        fixture
            .imports
            .action(batch, BatchAction::TrashDuplicateSource(confirmation))
            .await
    };
    // Reaching the traversal limit does not prove this path is independent.
    assert!(
        dispose()
            .await
            .unwrap_err()
            .contains("Too many symbolic links")
    );
    assert!(source.is_symlink());
    assert!(!trashed.is_symlink());

    fs::remove_file(&cycle).unwrap();
    symlink("Cycle", &cycle).unwrap();
    dispose().await.unwrap();
    assert!(!source.is_symlink());
    assert_eq!(
        fs::read_link(&trashed).unwrap(),
        PathBuf::from("Contents.txt")
    );
    assert_eq!(fs::read_link(&cycle).unwrap(), PathBuf::from("Cycle"));
    assert_eq!(read_book(1).await, b"Previous book");
    assert_eq!(read_book(2).await, b"Referenced book");
}
