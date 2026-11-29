use super::*;
use crate::commands::{
    file::create_replace::file_replace,
    remote::{
        disposal::{ObjectState, RemoteDisposal},
        file_delete_via_worker,
    },
};
use std::{
    collections::{HashMap, HashSet},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const GIB: i64 = 1024 * 1024 * 1024;

#[derive(Default)]
struct ProviderState {
    objects: HashMap<String, String>,
    known_absent: HashSet<String>,
    deletes: Vec<(String, Option<String>, bool)>,
    fail: Option<String>,
    swap: Option<String>,
}

#[derive(Default)]
struct Provider {
    conditional: AtomicBool,
    state: Mutex<ProviderState>,
}

#[async_trait::async_trait]
impl RemoteDisposal for Provider {
    fn conditions(&self) -> bool {
        self.conditional.load(Ordering::Acquire)
    }

    async fn account(&self) -> Result<String, String> {
        Ok("isolated-fixture-account".into())
    }

    async fn inspect(
        &self,
        path: &str,
        id: Option<&str>,
        _: Option<&str>,
    ) -> Result<ObjectState, String> {
        let state = self.state.lock().unwrap();
        if let Some(id) = id {
            if state.objects.get(path).map(String::as_str) == Some(id) {
                return Ok(ObjectState::Match);
            }
            if state.known_absent.contains(id) {
                return Ok(ObjectState::Gone);
            }
        }
        Ok(ObjectState::Unknown)
    }

    async fn delete(&self, path: &str, id: Option<&str>, condition: bool) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state
            .deletes
            .push((path.into(), id.map(str::to_owned), condition));
        if state.fail.as_deref() == Some(path) {
            return Err("The fixture did not accept this part".into());
        }
        if state.swap.as_deref() == Some(path) {
            state.objects.insert(path.into(), "new occupant".into());
        }
        if condition && state.objects.get(path).map(String::as_str) != id {
            return Err("Original object no longer occupies this path".into());
        }
        if let Some(id) = state.objects.remove(path) {
            state.known_absent.insert(id);
        }
        Ok(())
    }
}

async fn remote_fixture(fixture: &Fixture) -> (Library, Arc<Provider>, i64, i64, PathBuf) {
    let app = fixture.open().await;
    set_root(&app, &fixture.storage).await.unwrap();
    let category = make_category(&app, "novel").await;
    let cache = fixture.storage.join("atlas-cached.txt");
    fs::write(&cache, b"Readable cache of the remote old book").unwrap();
    let old = sqlx::query("INSERT INTO files
        (path, display_name, category_id, storage_kind, remote_provider, remote_container, remote_size, local_cache_path)
        VALUES ('placeholder', 'Atlas', ?, 'remote', 'baidu_netdisk', 'bbx1-split', ?, 'atlas-cached.txt')")
        .bind(category).bind(12 * GIB).execute(&app.pool).await.unwrap().last_insert_rowid();
    for (index, name, id, size) in [
        (0, "one", "original-one", 10 * GIB),
        (1, "two", "original-two", 2 * GIB),
    ] {
        sqlx::query("INSERT INTO remote_parts (file_id, part_index, object_name, fs_id, md5, plaintext_size)
            VALUES (?, ?, ?, ?, ?, ?)").bind(old).bind(index).bind(name).bind(id).bind("known-md5").bind(size)
            .execute(&app.pool).await.unwrap();
    }
    let provider = Arc::new(Provider::default());
    {
        let mut state = provider.state.lock().unwrap();
        state
            .objects
            .insert("/apps/biblio/one".into(), "original-one".into());
        state
            .objects
            .insert("/apps/biblio/two".into(), "original-two".into());
    }
    *app.test_remote_disposal.lock().unwrap() = Some(provider.clone());
    (app, provider, category, old, cache)
}

async fn replace_remote(app: &Library, fixture: &Fixture, category: i64, old: i64) -> (Uuid, i64) {
    fs::write(&fixture.source, BODY).unwrap();
    let result = file_replace(
        app.clone(),
        old,
        path_string(&fixture.source).unwrap().into(),
        "Atlas".into(),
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
    assert!(result.warning.is_some());
    let key: String = sqlx::query_scalar("SELECT manual_import_id FROM files WHERE id = ?")
        .bind(result.id)
        .fetch_one(&app.pool)
        .await
        .unwrap();
    (Uuid::parse_str(&key).unwrap(), result.id)
}

fn confirmation(items: &[RecoveryItem]) -> Option<ConfirmedReplacement> {
    items
        .iter()
        .flat_map(|row| &row.actions)
        .find_map(|action| match action {
            RecoveryAction::ConfirmOldBookRemoval(confirmation) => Some(confirmation.clone()),
            _ => None,
        })
}

#[tokio::test]
async fn remote_receipts_gate_single_bulk_and_recovery_deletes() {
    let fixture = Fixture::new("Replacement.txt");
    let (app, provider, category, old, cache) = remote_fixture(&fixture).await;
    provider.state.lock().unwrap().fail = Some("/apps/biblio/two".into());
    let (attempt, new) = replace_remote(&app, &fixture, category, old).await;
    {
        let mut state = provider.state.lock().unwrap();
        assert_eq!(
            state.deletes,
            [
                (
                    "/apps/biblio/one".into(),
                    Some("original-one".into()),
                    false
                ),
                (
                    "/apps/biblio/two".into(),
                    Some("original-two".into()),
                    false
                ),
            ]
        );
        state
            .objects
            .insert("/apps/biblio/one".into(), "unrelated first part".into());
        state.fail = None;
    }
    drop(app);

    let app = fixture.open().await;
    *app.test_remote_disposal.lock().unwrap() = Some(provider.clone());
    let inspected = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
    assert!(confirmation(&inspected).is_none());
    let parts = inspected[0]
        .remaining
        .iter()
        .filter_map(|work| match work {
            RecoveryWork::RemotePart(part) => Some((part.index, part.state.as_str())),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(parts, [(0, "complete"), (1, "failed")]);
    let blocked = file_delete(app.clone(), old).await.err().unwrap();
    assert!(
        blocked.contains(&attempt.to_string())
            && blocked.contains("complete")
            && blocked.contains("failed")
    );
    let normal = fixture.source.with_file_name("different.txt");
    fs::write(&normal, b"Another item in the same delete request").unwrap();
    let normal = import(&app, category, &normal, "Different").await;
    file_delete_via_worker(app.clone(), vec![old, normal])
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while file_ids(&app).await.contains(&normal) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(file_ids(&app).await, [old, new]);
    assert_eq!(
        fs::read(&cache).unwrap(),
        b"Readable cache of the remote old book"
    );
    assert_eq!(provider.state.lock().unwrap().deletes.len(), 2);
    assert_eq!(
        provider.state.lock().unwrap().objects["/apps/biblio/one"],
        "unrelated first part"
    );

    provider.conditional.store(true, Ordering::Release);
    let inspected = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
    let confirmed = confirmation(&inspected).unwrap();
    provider.state.lock().unwrap().swap = Some("/apps/biblio/two".into());
    assert!(
        recover(&app, RecoveryScope::FinishReplacement(confirmed))
            .await
            .is_err()
    );
    {
        let mut state = provider.state.lock().unwrap();
        assert_eq!(state.deletes.len(), 3);
        assert_eq!(
            state.deletes[2],
            ("/apps/biblio/two".into(), Some("original-two".into()), true)
        );
        assert_eq!(state.objects["/apps/biblio/two"], "new occupant");
        state
            .objects
            .insert("/apps/biblio/two".into(), "original-two".into());
        state.swap = None;
    }
    assert_eq!(file_ids(&app).await, [old, new]);
    let inspected = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
    let confirmed = confirmation(&inspected).unwrap();
    assert!(
        recover(&app, RecoveryScope::FinishReplacement(confirmed.clone()))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        recover(&app, RecoveryScope::FinishReplacement(confirmed))
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(file_ids(&app).await, [new]);
    assert!(!cache.exists());
    assert_eq!(provider.state.lock().unwrap().deletes.len(), 4);
    assert_eq!(
        provider.state.lock().unwrap().objects["/apps/biblio/one"],
        "unrelated first part"
    );
    assert_eq!(
        fs::read(file_get(app.clone(), new).await.unwrap().path).unwrap(),
        BODY
    );
}

#[tokio::test]
async fn rejects_an_incomplete_or_inconsistent_manifest_before_any_delete() {
    for invalid in [
        "DELETE FROM remote_parts WHERE part_index = 1",
        "UPDATE remote_parts SET part_index = 2 WHERE part_index = 1",
        "UPDATE remote_parts SET plaintext_size = NULL WHERE part_index = 1",
        "UPDATE remote_parts SET object_name = 'one' WHERE part_index = 1",
        "UPDATE remote_parts SET plaintext_size = 9223372036854775807 WHERE part_index = 1",
    ] {
        let fixture = Fixture::new("Replacement.txt");
        let (app, provider, category, old, cache) = remote_fixture(&fixture).await;
        sqlx::query(invalid).execute(&app.pool).await.unwrap();
        let error = file_delete(app.clone(), old).await.err().unwrap();
        assert!(
            error.contains("Split manifest needs verification"),
            "{error}"
        );
        let (attempt, new) = replace_remote(&app, &fixture, category, old).await;
        let result = recover(&app, RecoveryScope::Retry(attempt)).await.unwrap();
        assert!(confirmation(&result).is_none());
        assert!(
            matches!(&result[0].state, RecoveryState::NeedsInspection {reason, ..} if reason.contains("Split manifest needs verification"))
        );
        assert_eq!(file_ids(&app).await, [old, new]);
        assert_eq!(
            fs::read(&cache).unwrap(),
            b"Readable cache of the remote old book"
        );
        assert!(provider.state.lock().unwrap().deletes.is_empty());
    }
}
