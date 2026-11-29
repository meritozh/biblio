use super::*;

#[tokio::test]
async fn stage() {
    let Ok(category) = std::env::var("BIBLIO_IMPORT_RECOVERY_CATEGORY") else {
        return;
    };
    let root = PathBuf::from(std::env::var_os("BIBLIO_IMPORT_NATIVE_ROOT").unwrap());
    assert!(!root.is_symlink());
    let root = root.canonicalize().unwrap();
    assert!(
        root.parent() == Path::new("/tmp").canonicalize().ok().as_deref()
            && root
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("biblio-step-10.")
    );
    let storage = root.join("storage");
    let profile = root.join("first-profile");
    assert!(!profile.is_symlink());
    assert!(matches!(
        std::env::var(PHASE).as_deref(),
        Ok("published" | "recorded")
    ));
    let attempt = std::env::var("BIBLIO_IMPORT_FIXTURE_UUID")
        .unwrap()
        .parse()
        .unwrap();
    let (category, source, title) = match category.as_str() {
        "game" => ("Recovery Games", "Pending Game", "Game checkpoint"),
        "novel" => ("Recovery Novels", "Pending Novel.txt", "Novel checkpoint"),
        _ => panic!("Unknown recovery fixture category"),
    };
    let was_offline = !storage.exists();
    let app = reopen(&profile).await;
    if was_offline {
        assert!(matches!(
            recovery_results(&app).as_slice(),
            [RecoveryItem { state: RecoveryState::WaitingForVolume(path), .. }] if path == &storage
        ));
        fs::write(root.join("reopened-offline"), b"first receipt held").unwrap();
        while !root.join("allow-second-write").exists() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
    assert!(storage.is_dir() && !storage.is_symlink());
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM categories")
        .fetch_one(&app.pool)
        .await
        .unwrap();
    if count == 0 {
        set_root(&app, &storage).await.unwrap();
        for (name, schema) in [("Recovery Games", "galgame"), ("Recovery Novels", "novel")] {
            category_create(app.clone(), name.into(), None, schema.into(), None)
                .await
                .unwrap();
        }
    }
    let category = sqlx::query_scalar("SELECT id FROM categories WHERE name = ?")
        .bind(category)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    let target = target(&app, category).await.unwrap();
    let source = legacy_source(&target, root.join("source").join(source))
        .await
        .unwrap();
    commit(&app, &target, item(attempt, source, title))
        .await
        .unwrap();
}
