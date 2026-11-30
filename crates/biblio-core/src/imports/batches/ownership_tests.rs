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
