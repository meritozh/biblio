use super::*;
use crate::commands::file::create_replace::{file_create, file_get};

#[tokio::test]
async fn duplicate_disposal_hands_off_only_the_incoming_source() {
    let mut fixture = Fixture::new().await;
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

    let source = fixture.write("Incoming.txt", b"Only this source may be disposed");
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
        assert_eq!(
            fs::read(isolated).unwrap(),
            b"Only this source may be disposed"
        );
        fs::rename(isolated, &received).map_err(|error| error.to_string())
    }));
    let confirmed = fixture
        .imports
        .prepare_duplicate(batch, item, conflicts[0].id)
        .await
        .unwrap();
    assert!(source.is_file());
    fixture
        .imports
        .action(batch, BatchAction::TrashDuplicateSource(confirmed))
        .await
        .unwrap();
    assert!(!source.exists());
    assert_eq!(
        fs::read(disposed).unwrap(),
        b"Only this source may be disposed"
    );
    assert_eq!(catalog_count(&fixture.app).await, 2);
    for (id, path, bytes) in existing {
        assert_eq!(file_get(fixture.app.clone(), id).await.unwrap().path, path);
        assert_eq!(fs::read(path).unwrap(), bytes);
    }
}
