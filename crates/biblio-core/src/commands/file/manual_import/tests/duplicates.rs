use super::*;

#[tokio::test]
async fn duplicate_disposal_restores_source_if_the_old_book_goes_missing_after_isolation() {
    let fixture = Fixture::new("Atlas.txt");
    fs::write(&fixture.source, BODY).unwrap();
    let mut child = fixture.child("duplicate-before-trash", "novel", false, Uuid::new_v4());
    let isolated = fixture.wait_for_stage(&mut child).await;
    let old = fixture.storage.join("shelf/Atlas.txt");
    let held = fixture.storage.join("held.txt");
    fs::rename(&old, &held).unwrap();
    fs::write(fixture.profile.join("resume"), b"").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            assert!(status.success(), "{status}");
            break;
        }
        assert!(Instant::now() < deadline, "disposal did not settle");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fs::read(&fixture.source).unwrap(), BODY);
    assert!(!isolated.exists());
    fs::rename(held, &old).unwrap();
    let app = fixture.open().await;
    assert!(recover(&app, RecoveryScope::Pending).await.unwrap().is_empty());
    let ids = file_ids(&app).await;
    assert_eq!(ids.len(), 1);
    assert_book(&app, ids[0], &old, b"The previous curated book").await;
}
