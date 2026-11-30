use super::*;

#[tokio::test]
async fn appended_validation_keeps_the_batch_open_during_submission() {
    let mut fixture = Fixture::new().await;
    let category = fixture.category("Books", "novel").await;
    let first = fixture.write("First.txt", b"Ready before scanning");
    let second = fixture.write("Second.txt", b"Appended source");
    let batch = fixture.add(category, vec![first.clone()]).await;
    fixture.finished(batch, 1).await;
    let ticket = fixture.register(category, vec![second.clone()]).await;
    let duplicate = ticket.clone();
    submit_ordinary(&mut fixture, batch, 1).await;

    let view = fixture.imports.snapshot(batch).unwrap();
    assert!(!view.finished, "the appended source is still validating");
    assert_eq!(view.pending_sources, 1);
    assert!(!fixture.imports.dismiss_batch(batch));
    assert!(!first.exists());
    assert_eq!(fs::read(&second).unwrap(), b"Appended source");

    let checked = fixture.imports.validate(&ticket).await;
    assert_eq!(
        fixture
            .imports
            .complete_validation(ticket, checked)
            .unwrap(),
        batch
    );
    assert!(!fixture.imports.cancel_gesture(&duplicate));
    let duplicate_check = fixture.imports.validate(&duplicate).await;
    assert!(
        fixture
            .imports
            .complete_validation(duplicate, duplicate_check)
            .is_err()
    );
    let view = fixture.finished(batch, 2).await;
    assert_eq!(view.items[1].source.path(), second);
    submit_ordinary(&mut fixture, batch, 1).await;
    assert!(fixture.imports.snapshot(batch).unwrap().finished);
    assert_eq!(catalog_count(&fixture.app).await, 2);
    assert!(!second.exists());
}

#[tokio::test]
async fn appended_validation_releases_ownership_on_rejection_and_cancellation() {
    for outcome in [
        "empty",
        "unsupported",
        "cancel gesture",
        "discard batch",
        "rules changed",
    ] {
        let mut fixture = Fixture::new().await;
        let category = fixture.category("Books", "novel").await;
        let first = fixture.write("First.txt", b"Already ready");
        let pending = fixture.write("Pending.txt", b"Safe to retry");
        let batch = fixture.add(category, vec![first]).await;
        fixture.finished(batch, 1).await;
        let paths = match outcome {
            "empty" => vec![],
            "unsupported" => vec![fixture.write("Unsupported.exe", b"Unsupported")],
            _ => vec![pending.clone()],
        };
        let ticket = fixture.register(category, paths).await;
        let checked = fixture.imports.validate(&ticket).await;
        submit_ordinary(&mut fixture, batch, 1).await;
        assert!(
            !fixture.imports.snapshot(batch).unwrap().finished,
            "{outcome}"
        );

        match outcome {
            "cancel gesture" => assert!(fixture.imports.cancel_gesture(&ticket)),
            "discard batch" => assert!(fixture.imports.cancel(batch)),
            "rules changed" => fixture.imports.category_rules_changed(category),
            _ => {}
        }
        let retry = (outcome == "discard batch").then(|| fixture.imports.snapshot(batch).unwrap());
        let settled = fixture.imports.complete_validation(ticket, checked);
        if outcome == "unsupported" {
            assert_eq!(settled.unwrap(), batch);
        } else {
            assert!(settled.is_err(), "{outcome}");
        }
        let view = fixture.imports.snapshot(batch).unwrap();
        assert_eq!(view.pending_sources, 0, "{outcome}");
        assert!(view.can_dismiss(), "{outcome}");
        if let Some(discarded) = retry {
            assert!(discarded.cancelled);
        } else {
            assert!(view.finished, "{outcome}");
        }
        assert_eq!(view.items.len(), 1);
        assert_eq!(fs::read(&pending).unwrap(), b"Safe to retry");
        let next = fixture.add(category, vec![pending.clone()]).await;
        assert_ne!(next, batch);
        fixture.finished(next, 1).await;
        submit_ordinary(&mut fixture, next, 1).await;
        assert_eq!(catalog_count(&fixture.app).await, 2, "{outcome}");
        assert!(!pending.exists());
    }
}

async fn submit_ordinary(fixture: &mut Fixture, batch: BatchId, count: usize) {
    let imports = fixture.imports.clone();
    let confirmation = imports.prepare(batch, SubmitScope::Ordinary).await.unwrap();
    assert_eq!(confirmation.items().len(), count);
    imports.submit(confirmation).await.unwrap();
    if imports.snapshot(batch).unwrap().submitting {
        fixture
            .events_until(|_, _| !imports.snapshot(batch).unwrap().submitting)
            .await;
    }
}

#[tokio::test]
async fn incoming_transfer_keeps_destination_open_and_settles_once() {
    use crate::commands::file::create_replace::file_get;

    for outcome in ["success", "discard target", "change rules", "remove source"] {
        let mut fixture = Fixture::new().await;
        let source_category = fixture.category("Original", "novel").await;
        let destination = fixture.category("Target", "novel").await;
        let source = fixture.write("Transferred.txt", b"Source under transfer");
        let resident = fixture.write("Resident.txt", b"Ready in the destination");
        let origin = fixture.add(source_category, vec![source.clone()]).await;
        let item = fixture.finished(origin, 1).await.items[0].attempt.item;
        let target = fixture.add(destination, vec![resident.clone()]).await;
        fixture.finished(target, 1).await;

        let mut model = fixture.model().await;
        fixture
            .imports
            .action(origin, BatchAction::Transfer(item, destination))
            .await
            .unwrap();
        let held = request(&mut model, "Transferred.txt").await;
        submit_ordinary(&mut fixture, target, 1).await;
        let view = fixture.imports.snapshot(target).unwrap();
        assert!(
            !view.finished,
            "destination has an incoming transfer: {outcome}"
        );
        assert_eq!(view.pending_sources, 1);
        assert!(!fixture.imports.dismiss_batch(target));
        assert!(!resident.exists());
        assert_eq!(fs::read(&source).unwrap(), b"Source under transfer");

        match outcome {
            "discard target" => assert!(fixture.imports.cancel(target)),
            "change rules" => fixture.imports.category_rules_changed(destination),
            "remove source" => fixture
                .imports
                .action(origin, BatchAction::Remove(item))
                .await
                .unwrap(),
            _ => {}
        }
        held.answer(json!({"display_name":"Transferred"}));
        let (batch, new_row) = if outcome == "success" {
            let view = fixture.finished(target, 2).await;
            assert_eq!(view.items[1].attempt.item, item);
            assert!(fixture.imports.snapshot(origin).unwrap().items.is_empty());
            (target, view.items[1].clone())
        } else {
            let view = fixture.finished(target, 1).await;
            assert!(view.can_dismiss());
            assert!(fixture.imports.dismiss_batch(target));
            let remaining = usize::from(outcome != "remove source");
            let origin_view = fixture.finished(origin, remaining).await;
            assert_eq!(fs::read(&source).unwrap(), b"Source under transfer");
            fixture.disable_model().await;
            if remaining != 0 {
                assert_eq!(origin_view.items[0].attempt.item, item);
                assert_eq!(origin_view.items[0].state, AnalysisState::Review);
                fixture
                    .imports
                    .action(origin, BatchAction::Transfer(item, destination))
                    .await
                    .unwrap();
            } else {
                fixture.add(destination, vec![source.clone()]).await;
            }
            let batch = fixture.imports.active_batch(destination).unwrap();
            assert_ne!(batch, target);
            let row = fixture.finished(batch, 1).await.items[0].clone();
            (batch, row)
        };
        assert_eq!(new_row.state, AnalysisState::Ready);
        assert_eq!(new_row.source.path(), source);
        submit_ordinary(&mut fixture, batch, 1).await;
        let after_import = fixture.imports.snapshot(batch).unwrap();
        let AnalysisState::Imported(receipt) = &after_import.items.last().unwrap().state else {
            panic!("transfer was not submitted: {outcome}")
        };
        let book = file_get(fixture.app.clone(), receipt.file_id)
            .await
            .unwrap();
        assert_eq!(book.category.unwrap().id, destination);
        assert_eq!(fs::read(book.path).unwrap(), b"Source under transfer");
        assert_eq!(catalog_count(&fixture.app).await, 2);
        assert!(!source.exists());
    }
}
