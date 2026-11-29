use std::{
    fs,
    io::Read,
    process::{Child, Command},
    time::{Duration, Instant},
};

use super::*;
use crate::{
    commands::{
        category::{category_create, category_update},
        file::{
            create_replace::{file_create, file_get},
            delete_move::file_delete,
        },
        settings::{settings_set, storage_get_path},
    },
    database::recovery::DatabaseRecovery,
};

const CHILD: &str = "commands::file::manual_import::tests::import_interruption_child";
const PHASE: &str = "BIBLIO_IMPORT_FIXTURE_PHASE";
const BODY: &[u8] = b"This fixture has uniquely identifiable book bytes.";

struct TestChild(Child);
impl Drop for TestChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    profile: PathBuf,
    storage: PathBuf,
    source: PathBuf,
}

impl Fixture {
    fn new(source_name: &str) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let profile = root.join("profile");
        let storage = root.join("storage");
        let sources = root.join("source");
        fs::create_dir(&storage).unwrap();
        fs::create_dir(&sources).unwrap();
        let source = sources.join(source_name);
        Self {
            _temp: temp,
            profile,
            storage,
            source,
        }
    }

    async fn open(&self) -> Library {
        reopen(&self.profile).await
    }

    fn child(&self, phase: &str, schema: &str, snapshot: bool, id: Uuid) -> TestChild {
        TestChild(
            Command::new(std::env::current_exe().unwrap())
                .arg("--exact")
                .arg(CHILD)
                .arg("--nocapture")
                .env(PHASE, phase)
                .env("BIBLIO_CONFIG_DIR", &self.profile)
                .env("BIBLIO_IMPORT_FIXTURE_STORAGE", &self.storage)
                .env("BIBLIO_IMPORT_FIXTURE_SOURCE", &self.source)
                .env("BIBLIO_IMPORT_FIXTURE_SCHEMA", schema)
                .env(
                    "BIBLIO_IMPORT_FIXTURE_SNAPSHOT",
                    if snapshot { "true" } else { "false" },
                )
                .env("BIBLIO_IMPORT_FIXTURE_UUID", id.to_string())
                .spawn()
                .unwrap(),
        )
    }

    async fn wait_for_stage(&self, child: &mut TestChild) -> PathBuf {
        let deadline = Instant::now() + Duration::from_secs(30);
        let marker = self.profile.join("ready");
        loop {
            if marker.exists() {
                let path = fs::read_to_string(&marker).unwrap();
                return PathBuf::from(path);
            }
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "fixture exited before its checkpoint"
            );
            assert!(
                Instant::now() < deadline,
                "fixture did not reach its checkpoint"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn artifacts(&self) -> Vec<PathBuf> {
        let library = self.storage.join("shelf");
        if !library.exists() {
            return vec![];
        }
        let mut paths: Vec<_> = fs::read_dir(library)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        paths.sort();
        paths
    }
}

async fn reopen(path: &Path) -> Library {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match Library::open(path.into(), |_, _| {}).await {
            Ok(library) => return library,
            Err(error)
                if error.contains("Cannot acquire the library lock")
                    && Instant::now() < deadline =>
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Err(error) => panic!("Cannot open fixture {}: {error}", path.display()),
        }
    }
}

async fn set_root(app: &Library, root: &Path) -> Result<(), String> {
    settings_set(
        app.clone(),
        "storage_path".into(),
        path_string(root).unwrap().into(),
    )
    .await
}

async fn make_category(app: &Library, schema: &str) -> i64 {
    category_create(app.clone(), "Shelf".into(), None, schema.into(), None)
        .await
        .unwrap()
        .id
}

async fn rename(app: &Library, category_id: i64) -> Result<(), String> {
    category_update(
        app.clone(),
        category_id,
        Some("Renamed".into()),
        None,
        None,
        None,
        None,
        None,
    )
    .await
    .map(|_| ())
}

fn item(id: Uuid, source: SourceCandidate, title: &str) -> ReviewedItem {
    ReviewedItem {
        attempt: id,
        confirmation: id,
        item: id,
        source,
        display_name: title.into(),
        progress: None,
        is_favorite: false,
        tag_ids: vec![],
        author_ids: vec![],
        metadata: vec![],
        cover: None,
    }
}

async fn import(app: &Library, category: i64, source: &Path, title: &str) -> i64 {
    file_create(
        app.clone(),
        path_string(source).unwrap().into(),
        title.into(),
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
    .unwrap()
    .id
}

async fn file_ids(app: &Library) -> Vec<i64> {
    sqlx::query_scalar("SELECT id FROM files ORDER BY id")
        .fetch_all(&app.pool)
        .await
        .unwrap()
}

async fn category_id(app: &Library) -> i64 {
    sqlx::query_scalar("SELECT id FROM categories WHERE name = 'Shelf'")
        .fetch_one(&app.pool)
        .await
        .unwrap()
}

async fn assert_book(app: &Library, id: i64, expected: &Path, bytes: &[u8]) {
    let entry = file_get(app.clone(), id).await.unwrap();
    assert_eq!(Path::new(&entry.path), expected);
    assert_eq!(fs::read(&entry.path).unwrap(), bytes);
}

pub(super) async fn published(app: &Library, category: i64, path: &Path) {
    if std::env::var(PHASE).ok().as_deref() == Some("published_during_rename") {
        assert!(
            rename(app, category)
                .await
                .unwrap_err()
                .contains("Finish the import")
        );
        assert!(path.is_file());
        assert!(!path.parent().unwrap().with_file_name("renamed").exists());
        checkpoint("published_during_rename", app, Some(path)).await;
    }
    if std::env::var(PHASE).ok().as_deref() == Some("published")
        && std::env::var("BIBLIO_IMPORT_FIXTURE_SNAPSHOT")
            .ok()
            .as_deref()
            == Some("true")
    {
        DatabaseRecovery::create_backup(app).await.unwrap();
    }
    checkpoint("published", app, Some(path)).await;
}

pub(super) async fn checkpoint(phase: &str, app: &ServiceState, path: Option<&Path>) {
    if std::env::var(PHASE).ok().as_deref() != Some(phase) {
        return;
    }
    let marker = app.config_dir.join("marker");
    fs::write(
        &marker,
        path.map(|path| path.to_str().unwrap()).unwrap_or(""),
    )
    .unwrap();
    fs::rename(marker, app.config_dir.join("ready")).unwrap();
    while !app.config_dir.join("resume").exists() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn import_interruption_child() {
    let Ok(phase) = std::env::var(PHASE) else {
        return;
    };
    let profile = PathBuf::from(std::env::var_os("BIBLIO_CONFIG_DIR").unwrap());
    let storage = PathBuf::from(std::env::var_os("BIBLIO_IMPORT_FIXTURE_STORAGE").unwrap());
    let source = PathBuf::from(std::env::var_os("BIBLIO_IMPORT_FIXTURE_SOURCE").unwrap());
    let schema = std::env::var("BIBLIO_IMPORT_FIXTURE_SCHEMA").unwrap();
    let id = Uuid::parse_str(&std::env::var("BIBLIO_IMPORT_FIXTURE_UUID").unwrap()).unwrap();
    let app = reopen(&profile).await;
    set_root(&app, &storage).await.unwrap();
    let category = make_category(&app, &schema).await;
    let target = target(&app, category).await.unwrap();
    let original = legacy_source(&target, source).await.unwrap();
    if phase == "duplicate-isolated" {
        let old = prior_book(&app, category, original.path()).await;
        *app.test_platform_disposal.lock().unwrap() = Some(std::sync::Arc::new(|_| panic!("child must stop before platform handoff")));
        let review = duplicate_review(&app, target, original, old).await;
        dispose_duplicate(&app, review).await.unwrap();
        return;
    }
    if phase == "replacement-recorded" {
        let old = prior_book(&app, category, original.path()).await;
        crate::commands::metadata::metadata_set(app.clone(), old, "publisher".into(), "Inherited".into(), Some("text".into())).await.unwrap();
        let mut tx = app.pool.begin().await.unwrap();
        let version = replacement_version(&mut tx, old).await.unwrap();
        let conflicts = CatalogTitles::load(&mut tx, category).await.unwrap().conflicts("Atlas");
        tx.commit().await.unwrap();
        let draft = ReviewDraft {
            display_name: "Atlas".into(), progress: None, metadata: Vec::new(), author_ids: Vec::new(),
            tag_ids: Vec::new(), new_tags: Vec::new(), new_authors: Vec::new(),
            cover: crate::imports::review::ReviewCover::Staged, duplicate_action: None,
        };
        let check = ReviewCheck { draft: std::sync::Arc::new(draft), conflicts, replacement: Some(version) };
        commit_reviewed(&app, &target, item(id, original, "Atlas"), check).await.unwrap();
        return;
    }
    let receipt = commit(&app, &target, item(id, original.clone(), "Sample"))
        .await
        .unwrap();
    if phase == "renamed" {
        rename(&app, category).await.unwrap();
    } else {
        // A replay after Move uses the UUID even though its original is gone.
        let repeated = commit(&app, &target, item(id, original, "Sample"))
            .await
            .unwrap();
        assert_eq!(repeated.file_id, receipt.file_id);
    }
}

#[tokio::test]
async fn interrupted_import_reopens_once() {
    for phase in [
        "published",
        "recorded",
        "isolated",
        "published_during_rename",
    ] {
        let fixture = Fixture::new("source.txt");
        fs::write(&fixture.source, BODY).unwrap();
        let id = Uuid::new_v4();
        let mut child = fixture.child(phase, "novel", false, id);
        fixture.wait_for_stage(&mut child).await;
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let published = fixture.storage.join("shelf/Sample.txt");
        assert_eq!(fs::read(&published).unwrap(), BODY);
        let app = fixture.open().await;
        let recovered = recover(&app, RecoveryScope::Retry(id)).await.unwrap();
        assert_eq!(recovered.len(), 1);
        let row = &recovered[0];
        assert_eq!(row.source, fixture.source);
        assert_eq!(row.category_name, "Shelf");
        assert_eq!(row.target_directory, fixture.storage.join("shelf"));
        if phase.starts_with("published") {
            assert_eq!(row.catalog, CatalogPhase::BeforeRecord);
            assert_eq!(row.state, RecoveryState::RolledBack);
            assert!(file_ids(&app).await.is_empty());
            assert_eq!(fs::read(&fixture.source).unwrap(), BODY);
            assert!(fixture.artifacts().is_empty());
            let book_id = import(&app, category_id(&app).await, &fixture.source, "Sample").await;
            assert_book(&app, book_id, &published, BODY).await;
        } else {
            let ids = file_ids(&app).await;
            assert_eq!(ids.len(), 1);
            assert_eq!(row.catalog, CatalogPhase::Recorded(ids[0]));
            assert!(
                matches!(row.state, RecoveryState::Imported { file_id, .. } if file_id == ids[0])
            );
            assert_book(&app, ids[0], &published, BODY).await;
        }
        assert!(!fixture.source.exists());
        assert_eq!(fixture.artifacts(), [published.clone()]);
        let ids = file_ids(&app).await;
        drop(app);
        let app = fixture.open().await;
        assert_eq!(file_ids(&app).await, ids);
        assert_book(&app, ids[0], &published, BODY).await;
        assert!(
            recover(&app, RecoveryScope::Pending)
                .await
                .unwrap()
                .is_empty()
        );
    }
}

fn assert_zip(path: &Path) {
    let mut zip = zip::ZipArchive::new(fs::File::open(path).unwrap()).unwrap();
    let mut names: Vec<_> = zip.file_names().collect();
    names.sort_unstable();
    assert_eq!(names, ["empty/", "play.dat"]);
    let mut contents = Vec::new();
    zip.by_name("play.dat")
        .unwrap()
        .read_to_end(&mut contents)
        .unwrap();
    assert_eq!(contents, BODY);
}

#[tokio::test]
async fn move_preserves_unarchived_members() {
    let fixture = Fixture::new("game");
    fs::create_dir(&fixture.source).unwrap();
    fs::create_dir(fixture.source.join("empty")).unwrap();
    fs::write(fixture.source.join("play.dat"), BODY).unwrap();
    fs::write(fixture.source.join(".DS_Store"), b"excluded bytes").unwrap();
    let external = fixture.source.with_file_name("external.dat");
    fs::write(&external, b"external bytes").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&external, fixture.source.join("link.dat")).unwrap();

    let id = Uuid::new_v4();
    let mut child = fixture.child("published", "galgame", false, id);
    let published = fixture.wait_for_stage(&mut child).await;
    assert_zip(&published);
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let app = fixture.open().await;
    assert!(fixture.artifacts().is_empty());
    assert_eq!(fs::read(fixture.source.join("play.dat")).unwrap(), BODY);
    let book = import(&app, category_id(&app).await, &fixture.source, "Sample").await;
    assert!(!fixture.source.join("play.dat").exists());
    assert!(!fixture.source.join("empty").exists());
    assert_eq!(
        fs::read(fixture.source.join(".DS_Store")).unwrap(),
        b"excluded bytes"
    );
    #[cfg(unix)]
    assert_eq!(
        fs::read_link(fixture.source.join("link.dat")).unwrap(),
        external
    );
    assert_eq!(fs::read(&external).unwrap(), b"external bytes");
    drop(app);
    let app = fixture.open().await;
    assert_eq!(file_ids(&app).await, [book]);
    assert_eq!(fixture.artifacts(), [published.clone()]);
    assert_eq!(
        file_get(app, book).await.unwrap().path,
        path_string(&published).unwrap()
    );
    assert_zip(&published);
}

#[tokio::test]
async fn older_snapshot_has_no_authority_over_imported_book() {
    let fixture = Fixture::new("source.txt");
    fs::write(&fixture.source, BODY).unwrap();
    let attempt = Uuid::new_v4();
    let mut child = fixture.child("published", "novel", true, attempt);
    let published = fixture.wait_for_stage(&mut child).await;
    fs::write(fixture.profile.join("resume"), []).unwrap();
    assert!(child.0.wait().unwrap().success());
    let original = fixture.open().await;
    let ids = file_ids(&original).await;
    assert_eq!(ids.len(), 1);
    assert_book(&original, ids[0], &published, BODY).await;
    assert!(!fixture.source.exists());

    let other_profile = fixture.profile.with_file_name("snapshot");
    fs::create_dir(&other_profile).unwrap();
    let backup = DatabaseRecovery::get_backup_path(&original).unwrap();
    fs::copy(&backup, other_profile.join("biblio.db")).unwrap();
    let other = reopen(&other_profile).await;
    assert!(file_ids(&other).await.is_empty());
    for _ in 0..2 {
        let pending = recover(&other, RecoveryScope::Retry(attempt))
            .await
            .unwrap();
        assert!(matches!(
            pending[0].state,
            RecoveryState::NeedsInspection { .. }
        ));
        assert_book(&original, ids[0], &published, BODY).await;
    }
    DatabaseRecovery::restore_from_backup(&original)
        .await
        .unwrap();
    drop(original);
    let restored = fixture.open().await;
    assert!(file_ids(&restored).await.is_empty());
    let pending = recover(&restored, RecoveryScope::Retry(attempt))
        .await
        .unwrap();
    assert!(matches!(
        pending[0].state,
        RecoveryState::NeedsInspection { .. }
    ));
    assert_eq!(fs::read(&published).unwrap(), BODY);
}

#[tokio::test]
async fn recovery_waits_for_the_original_volume_and_preserves_foreign_bytes() {
    let fixture = Fixture::new("source.txt");
    fs::write(&fixture.source, BODY).unwrap();
    let attempt = Uuid::new_v4();
    let mut child = fixture.child("published", "novel", false, attempt);
    let published = fixture.wait_for_stage(&mut child).await;
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let displaced = fixture.storage.with_file_name("offline");
    fs::rename(&fixture.storage, &displaced).unwrap();
    fs::create_dir_all(fixture.storage.join("shelf")).unwrap();
    fs::write(&published, BODY).unwrap();
    let app = fixture.open().await;
    let pending = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
    assert_eq!(
        pending[0].state,
        RecoveryState::WaitingForVolume(fixture.storage.clone())
    );
    assert_eq!(fs::read(&published).unwrap(), BODY);
    let unrelated = fixture.storage.with_file_name("substitute");
    fs::rename(&fixture.storage, &unrelated).unwrap();
    fs::rename(displaced, &fixture.storage).unwrap();
    // Replace the published path with an independently written equal file.
    fs::remove_file(&published).unwrap();
    fs::write(&published, BODY).unwrap();
    let verified = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
    assert_eq!(verified[0].state, RecoveryState::RolledBack);
    assert_eq!(fs::read(&published).unwrap(), BODY);
    let new_id = import(&app, category_id(&app).await, &fixture.source, "Sample").await;
    assert_book(
        &app,
        new_id,
        &fixture.storage.join("shelf/Sample (1).txt"),
        BODY,
    )
    .await;
    assert_eq!(fixture.artifacts().len(), 2);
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

#[tokio::test]
async fn missing_catalog_path_still_reserves_the_destination_name() {
    let fixture = Fixture::new("source.txt");
    let missing = fixture.storage.join("shelf/Reserved.txt");
    fs::write(&fixture.source, BODY).unwrap();
    let app = fixture.open().await;
    set_root(&app, &fixture.storage).await.unwrap();
    let category = make_category(&app, "novel").await;
    let old = import(&app, category, &fixture.source, "Reserved").await;
    fs::remove_file(&missing).unwrap();
    sqlx::query(
        "UPDATE files SET display_name = 'Existing record', file_status = 'missing' WHERE id = ?",
    )
    .bind(old)
    .execute(&app.pool)
    .await
    .unwrap();
    fs::write(
        &fixture.source,
        b"Different book in the same destination family.",
    )
    .unwrap();
    let new = import(&app, category, &fixture.source, "Reserved").await;
    let destination = fixture.storage.join("shelf/Reserved (1).txt");
    assert!(!missing.exists());
    assert_book(
        &app,
        new,
        &destination,
        b"Different book in the same destination family.",
    )
    .await;
    file_delete(app.clone(), old).await.unwrap();
    drop(app);
    let app = fixture.open().await;
    assert_eq!(file_ids(&app).await, [new]);
    assert_book(
        &app,
        new,
        &destination,
        b"Different book in the same destination family.",
    )
    .await;
}

#[tokio::test]
async fn move_preserves_source_changed_after_the_catalog_commit() {
    let fixture = Fixture::new("source.txt");
    fs::write(&fixture.source, BODY).unwrap();
    let attempt = Uuid::new_v4();
    let mut child = fixture.child("recorded", "novel", false, attempt);
    let published = fixture.wait_for_stage(&mut child).await;
    child.0.kill().unwrap();
    child.0.wait().unwrap();
    let replacement = b"The source acquired new bytes after it was read.";
    fs::write(&fixture.source, replacement).unwrap();
    let app = fixture.open().await;
    assert_eq!(fs::read(&fixture.source).unwrap(), replacement);
    let ids = file_ids(&app).await;
    assert_eq!(ids.len(), 1);
    assert_book(&app, ids[0], &published, BODY).await;
    let result = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
    assert!(
        matches!(&result[0].state, RecoveryState::Imported { source_retained: Some(reason), .. }
        if reason.contains(fixture.source.to_str().unwrap()))
    );
    assert_eq!(fixture.artifacts(), [published]);
}

async fn prior_book(app: &Library, category: i64, source: &Path) -> i64 {
    let older = source.with_file_name("earlier.txt");
    fs::write(&older, b"The previous curated book").unwrap();
    import(app, category, &older, "Atlas").await
}

async fn duplicate_review(app: &Library, target: ImportTarget, source: SourceCandidate, old: i64) -> DuplicateReview {
    let mut tx = app.pool.begin().await.unwrap();
    let version = replacement_version(&mut tx, old).await.unwrap();
    tx.commit().await.unwrap();
    DuplicateReview { title: "Atlas".into(), old, digest: version.edit, source, target }
}

#[tokio::test]
async fn duplicate_disposal_reopens_without_handing_off_the_source() {
    for occupied in [false, true] {
        let fixture = Fixture::new("Atlas.txt");
        fs::write(&fixture.source, BODY).unwrap();
        let id = Uuid::new_v4();
        let mut child = fixture.child("duplicate-isolated", "novel", false, id);
        let isolated = fixture.wait_for_stage(&mut child).await;
        assert!(!fixture.source.exists());
        assert_eq!(fs::read(&isolated).unwrap(), BODY);
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        if occupied {
            fs::write(&fixture.source, b"Unrelated occupant of the original path").unwrap();
        }
        let app = fixture.open().await;
        let result = recover(&app, RecoveryScope::Pending).await.unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].catalog, CatalogPhase::NoRecordExpected);
        assert_eq!(result[0].source, fixture.source);
        if occupied {
            assert!(matches!(&result[0].state, RecoveryState::NeedsInspection { paths, .. } if paths == &[fixture.source.clone(), isolated.clone()]));
            assert_eq!(fs::read(&fixture.source).unwrap(), b"Unrelated occupant of the original path");
            assert_eq!(fs::read(&isolated).unwrap(), BODY);
        } else {
            assert_eq!(result[0].state, RecoveryState::SourceRestored);
            assert_eq!(fs::read(&fixture.source).unwrap(), BODY);
            assert!(!isolated.exists());
        }
        let ids = file_ids(&app).await;
        assert_eq!(ids.len(), 1);
        assert_book(&app, ids[0], &fixture.storage.join("shelf/Atlas.txt"), b"The previous curated book").await;
    }
}

#[tokio::test]
async fn entire_directory_disposal_protects_a_hidden_catalog_member() {
    let fixture = Fixture::new("Game");
    fs::create_dir_all(fixture.source.join(".hold")).unwrap();
    let hidden = fixture.source.join(".hold/Atlas.txt");
    let member = fixture.source.join("Game.exe");
    fs::write(&hidden, b"The only managed reference inside this directory").unwrap();
    fs::write(&member, BODY).unwrap();
    let app = fixture.open().await;
    set_root(&app, &fixture.storage).await.unwrap();
    let category = make_category(&app, "galgame").await;
    let old: i64 = sqlx::query(
        "INSERT INTO files (path, display_name, category_id, in_storage) VALUES (?, 'Atlas', ?, 1)"
    ).bind(path_string(&hidden).unwrap()).bind(category).execute(&app.pool).await.unwrap().last_insert_rowid();
    let target = target(&app, category).await.unwrap();
    let source = legacy_source(&target, fixture.source.clone()).await.unwrap();
    assert!(source.directory().is_some());
    assert!(source.directory().unwrap().members().iter().all(|entry| !entry.path.starts_with(".hold")));
    let failed_move = check_source(&app, &target, &source).await.unwrap_err();
    assert!(failed_move.contains("Atlas") && failed_move.contains(path_string(&hidden).unwrap()));
    *app.test_platform_disposal.lock().unwrap() = Some(std::sync::Arc::new(|_| panic!("managed directory must never reach platform disposal")));
    let review = duplicate_review(&app, target, source, old).await;
    let failed_disposal = dispose_duplicate(&app, review).await.unwrap_err();
    assert!(failed_disposal.contains("Atlas") && failed_disposal.contains(path_string(&hidden).unwrap()));
    assert_eq!(file_ids(&app).await, [old]);
    assert_eq!(fs::read(&member).unwrap(), BODY);
    assert!(fixture.artifacts().is_empty());
    assert_eq!(fs::read_dir(fixture.source.parent().unwrap()).unwrap().count(), 1);
    drop(app);
    let app = fixture.open().await;
    assert_book(&app, old, &hidden, b"The only managed reference inside this directory").await;
}

#[tokio::test]
async fn replacement_reopen_preserves_both_records_and_ends_a_stale_authorization() {
    use crate::commands::metadata::metadata_set;

    for delete_new in [false, true] {
        let fixture = Fixture::new("NewAtlas.txt");
        fs::write(&fixture.source, BODY).unwrap();
        let attempt = Uuid::new_v4();
        let mut child = fixture.child("replacement-recorded", "novel", false, attempt);
        let new_path = fixture.wait_for_stage(&mut child).await;
        child.0.kill().unwrap();
        child.0.wait().unwrap();
        let app = fixture.open().await;
        let ids = file_ids(&app).await;
        assert_eq!(ids.len(), 2);
        let (old, new) = (ids[0], ids[1]);
        assert_book(&app, old, &fixture.storage.join("shelf/Atlas.txt"), b"The previous curated book").await;
        assert_book(&app, new, &new_path, BODY).await;
        let initial = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
        let confirmation = initial[0].actions.iter().find_map(|action| match action {
            RecoveryAction::ConfirmOldBookRemoval(confirmation) => Some(confirmation.clone()),
            _ => None,
        }).unwrap();
        assert_eq!((confirmation.old_file_id(), confirmation.new_file_id()), (old, new));
        if delete_new {
            file_delete(app.clone(), new).await.unwrap();
        } else {
            metadata_set(app.clone(), old, "publisher".into(), "Corrected".into(), Some("text".into())).await.unwrap();
        }
        drop(app);
        let app = fixture.open().await;
        let result = recover(&app, RecoveryScope::Pending).await.unwrap();
        assert!(matches!(result.as_slice(), [RecoveryItem {state: RecoveryState::ReplacementEnded {old_id, reason}, ..}]
            if *old_id == old && reason.contains(if delete_new { "new book was deleted" } else { "previous book was edited" })));
        assert!(recover(&app, RecoveryScope::FinishReplacement(confirmation)).await.is_err());
        assert_book(&app, old, &fixture.storage.join("shelf/Atlas.txt"), b"The previous curated book").await;
        if !delete_new {
            let old = file_get(app.clone(), old).await.unwrap();
            let new = file_get(app.clone(), new).await.unwrap();
            assert!(old.metadata.iter().any(|row| row.key == "publisher" && row.value == "Corrected"));
            assert!(new.metadata.iter().any(|row| row.key == "publisher" && row.value == "Inherited"));
        }
    }
}

#[path = "remote_tests.rs"]
mod remote;
