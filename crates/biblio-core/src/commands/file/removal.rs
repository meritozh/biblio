use crate::{
    Services,
    commands::{remote::delete_on_remote, settings::load_path_roots},
    path_resolve::{cache_to_absolute, to_absolute},
};
use sqlx::SqlitePool;
use std::{fs, io, path::Path};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Removed {
    /// Bytes, cache and record are gone.
    Gone,
    /// The file lives outside the storage folder. Only the record is gone.
    RecordOnly,
}

/// Deletes one remote object. An already missing object is a success.
#[async_trait::async_trait]
pub(crate) trait RemoteDelete: Send + Sync {
    async fn delete(&self, pool: &SqlitePool, remote_path: &str) -> Result<(), String>;
}

pub(crate) struct BaiduRemoteDelete;

#[async_trait::async_trait]
impl RemoteDelete for BaiduRemoteDelete {
    async fn delete(&self, pool: &SqlitePool, remote_path: &str) -> Result<(), String> {
        delete_on_remote(pool, remote_path).await
    }
}

/// Deletes stored bytes or remote objects, then the local cache, then the
/// record and its dependent rows. External files only lose their record.
pub(crate) async fn remove(app: &Services, id: i64) -> Result<Removed, String> {
    remove_with(app, id, &BaiduRemoteDelete).await
}

pub(crate) async fn remove_with(
    app: &Services,
    id: i64,
    remote: &impl RemoteDelete,
) -> Result<Removed, String> {
    let pool = &app.pool;
    let file: Option<(String, bool, String, Option<String>)> = sqlx::query_as(
        "SELECT path, in_storage, COALESCE(storage_kind, 'local'), remote_container
         FROM files WHERE id = ?",
    )
    .bind(id)
    .fetch_optional(pool)
    .await
    .map_err(|error| format!("record: {error}"))?;
    let Some((path, in_storage, storage_kind, remote_container)) = file else {
        return Ok(Removed::Gone);
    };

    let removed = if storage_kind == "remote" {
        remove_remote(pool, id, &path, remote_container.as_deref(), remote)
            .await
            .map_err(|error| format!("remote: {error}"))?;
        Removed::Gone
    } else if in_storage {
        let roots = load_path_roots(pool)
            .await
            .map_err(|error| format!("file: {error}"))?;
        let path = to_absolute("local", &path, &roots.storage_path, "");
        remove_file(&path).map_err(|error| format!("file: {error}"))?;
        Removed::Gone
    } else {
        Removed::RecordOnly
    };

    // Read the current pointer under the same lock used to publish downloads.
    // Keep the lock until the record is gone so no new cache can slip in.
    let _cache_access = app.cache_access.write().await;
    if removed == Removed::Gone {
        let cache: Option<String> = sqlx::query_scalar(
            "SELECT local_cache_path FROM files WHERE id = ? AND local_cache_path <> ''",
        )
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|error| format!("cache: {error}"))?;
        if let Some(cache) = cache {
            let roots = load_path_roots(pool)
                .await
                .map_err(|error| format!("cache: {error}"))?;
            let path = cache_to_absolute(&cache, &roots.storage_path);
            remove_file(&path).map_err(|error| format!("cache: {error}"))?;
        }
    }

    sqlx::query("DELETE FROM files WHERE id = ?")
        .bind(id)
        .execute(pool)
        .await
        .map_err(|error| format!("record: {error}"))?;

    Ok(removed)
}

async fn remove_remote(
    pool: &SqlitePool,
    id: i64,
    path: &str,
    remote_container: Option<&str>,
    remote: &impl RemoteDelete,
) -> Result<(), String> {
    let roots = load_path_roots(pool).await?;
    if remote_container != Some("bbx1-split") {
        let path = to_absolute("remote", path, "", &roots.app_root);
        return remote.delete(pool, path.to_string_lossy().as_ref()).await;
    }

    let parts: Vec<(i64, String)> = sqlx::query_as(
        "SELECT part_index, object_name FROM remote_parts WHERE file_id = ? ORDER BY part_index",
    )
    .bind(id)
    .fetch_all(pool)
    .await
    .map_err(|error| error.to_string())?;
    let root = roots.app_root.trim_end_matches('/');
    for (index, name) in parts {
        remote.delete(pool, &format!("{root}/{name}")).await?;
        sqlx::query("DELETE FROM remote_parts WHERE file_id = ? AND part_index = ?")
            .bind(id)
            .bind(index)
            .execute(pool)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{
        file::{create_replace::file_get, delete_move::file_delete},
        settings::settings_set,
        test_helpers::Profile,
    };
    use std::{path::PathBuf, sync::Mutex};

    #[derive(Default)]
    struct FakeRemoteDelete {
        calls: Mutex<Vec<String>>,
        fails_at: Option<&'static str>,
    }

    #[async_trait::async_trait]
    impl RemoteDelete for FakeRemoteDelete {
        async fn delete(&self, _: &SqlitePool, path: &str) -> Result<(), String> {
            self.calls.lock().unwrap().push(path.into());
            if Some(path) == self.fails_at {
                return Err("Remote object could not be deleted".into());
            }
            Ok(())
        }
    }

    async fn add_remote_file(
        profile: &Profile,
        path: &str,
        container: Option<&str>,
    ) -> (i64, PathBuf) {
        settings_set(
            profile.app.clone(),
            "remote_app_root".into(),
            "/apps/test/".into(),
        )
        .await
        .unwrap();
        let cache = format!(".cache/{path}.txt");
        let id = sqlx::query(
            "INSERT INTO files (path, display_name, storage_kind, remote_container, local_cache_path)
             VALUES (?, 'Remote book', 'remote', ?, ?)",
        )
        .bind(path)
        .bind(container)
        .bind(&cache)
        .execute(&profile.app.pool)
        .await
        .unwrap()
        .last_insert_rowid();
        let cache = profile.storage.join(cache);
        fs::create_dir_all(cache.parent().unwrap()).unwrap();
        fs::write(&cache, b"cached book").unwrap();
        (id, cache)
    }

    async fn add_parts(profile: &Profile, id: i64, names: &[&str]) {
        for (index, name) in names.iter().enumerate() {
            sqlx::query(
                "INSERT INTO remote_parts (file_id, part_index, object_name) VALUES (?, ?, ?)",
            )
            .bind(id)
            .bind(index as i64)
            .bind(name)
            .execute(&profile.app.pool)
            .await
            .unwrap();
        }
    }

    async fn remaining_parts(profile: &Profile, id: i64) -> Vec<String> {
        sqlx::query_scalar(
            "SELECT object_name FROM remote_parts WHERE file_id = ? ORDER BY part_index",
        )
        .bind(id)
        .fetch_all(&profile.app.pool)
        .await
        .unwrap()
    }

    async fn assert_record_gone(profile: &Profile, id: i64) {
        assert_eq!(
            file_get(profile.app.clone(), id).await.err().as_deref(),
            Some("File not found")
        );
    }

    #[tokio::test]
    async fn delete_removes_stored_bytes_cache_and_record() {
        let profile = Profile::new().await;
        let stored = profile.storage.join("stored.txt");
        fs::write(&stored, b"stored book").unwrap();
        let local_id = sqlx::query(
            "INSERT INTO files (path, display_name, in_storage) VALUES ('stored.txt', 'Book', 1)",
        )
        .execute(&profile.app.pool)
        .await
        .unwrap()
        .last_insert_rowid();
        assert!(
            file_delete(profile.app.clone(), local_id)
                .await
                .unwrap()
                .success
        );
        assert!(!stored.exists());
        assert_record_gone(&profile, local_id).await;

        let remote = FakeRemoteDelete::default();
        for (path, container) in [("wrapped", Some("bbx1")), ("legacy", None)] {
            let (id, cache) = add_remote_file(&profile, path, container).await;
            assert_eq!(
                remove_with(&profile.app, id, &remote).await.unwrap(),
                Removed::Gone
            );
            assert!(!cache.exists());
            assert_record_gone(&profile, id).await;
        }
        assert_eq!(
            *remote.calls.lock().unwrap(),
            ["/apps/test/wrapped", "/apps/test/legacy"]
        );
    }

    #[tokio::test]
    async fn delete_of_an_external_file_keeps_its_bytes() {
        let profile = Profile::new().await;
        let external = profile.sources.join("external.txt");
        fs::write(&external, b"external book").unwrap();
        let id = sqlx::query("INSERT INTO files (path, display_name) VALUES (?, 'External book')")
            .bind(external.to_str().unwrap())
            .execute(&profile.app.pool)
            .await
            .unwrap()
            .last_insert_rowid();

        assert_eq!(remove(&profile.app, id).await.unwrap(), Removed::RecordOnly);
        assert_eq!(fs::read(external).unwrap(), b"external book");
        assert_record_gone(&profile, id).await;
    }

    #[tokio::test]
    async fn partial_remote_delete_keeps_the_record_and_the_undeleted_parts() {
        let profile = Profile::new().await;
        let (id, cache) = add_remote_file(&profile, "placeholder", Some("bbx1-split")).await;
        add_parts(&profile, id, &["first", "second", "third"]).await;
        let failing = FakeRemoteDelete {
            fails_at: Some("/apps/test/second"),
            ..Default::default()
        };

        let error = remove_with(&profile.app, id, &failing).await.unwrap_err();
        assert!(error.starts_with("remote: "));
        assert_eq!(
            *failing.calls.lock().unwrap(),
            ["/apps/test/first", "/apps/test/second"]
        );
        assert_eq!(remaining_parts(&profile, id).await, ["second", "third"]);
        assert_eq!(file_get(profile.app.clone(), id).await.unwrap().id, id);
        assert_eq!(fs::read(&cache).unwrap(), b"cached book");

        let retry = FakeRemoteDelete::default();
        assert_eq!(
            remove_with(&profile.app, id, &retry).await.unwrap(),
            Removed::Gone
        );
        assert_eq!(
            *retry.calls.lock().unwrap(),
            ["/apps/test/second", "/apps/test/third"]
        );
        assert!(remaining_parts(&profile, id).await.is_empty());
        assert!(!cache.exists());
        assert_record_gone(&profile, id).await;
    }

    #[tokio::test]
    async fn split_delete_retry_with_no_parts_left_calls_no_remote_delete() {
        let profile = Profile::new().await;
        let (id, cache) = add_remote_file(&profile, "placeholder", Some("bbx1-split")).await;
        add_parts(&profile, id, &["last"]).await;
        fs::remove_file(&cache).unwrap();
        fs::create_dir(&cache).unwrap();
        let remote = FakeRemoteDelete::default();

        let error = remove_with(&profile.app, id, &remote).await.unwrap_err();
        assert!(error.starts_with("cache: "));
        assert!(remaining_parts(&profile, id).await.is_empty());
        assert_eq!(file_get(profile.app.clone(), id).await.unwrap().id, id);

        fs::remove_dir(cache).unwrap();
        assert_eq!(
            remove_with(&profile.app, id, &remote).await.unwrap(),
            Removed::Gone
        );
        assert_eq!(*remote.calls.lock().unwrap(), ["/apps/test/last"]);
        assert_record_gone(&profile, id).await;
    }
}
