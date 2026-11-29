use crate::Library;
use std::path::{Path, PathBuf};

/// The two roots that the path resolver needs. Most callers don't care
/// which one is empty — the resolver tolerates empty roots by returning
/// the stored value unchanged. Loaded once per command via a single
/// query; cheap enough that even hot paths can re-read each call rather
/// than caching.
#[derive(Debug, Clone, Default)]
pub struct PathRoots {
    pub storage_path: String,
    pub app_root: String,
}

/// Read both `storage_path` and `remote_app_root` in one shot. Missing
/// rows / NULL values become empty strings — the resolver passes the
/// stored path through unchanged in that case, so a freshly-installed
/// app with no settings still functions for existing absolute rows.
pub async fn load_path_roots(pool: &sqlx::SqlitePool) -> Result<PathRoots, String> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT key, value FROM app_settings WHERE key IN ('storage_path', 'remote_app_root')",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| e.to_string())?;
    let mut roots = PathRoots::default();
    for (k, v) in rows {
        match k.as_str() {
            "storage_path" => roots.storage_path = v,
            "remote_app_root" => roots.app_root = v,
            _ => {}
        }
    }
    Ok(roots)
}

pub async fn settings_get(app: Library, key: String) -> Result<Option<String>, String> {
    let pool = app.pool.clone();

    let result: Option<(String,)> = sqlx::query_as("SELECT value FROM app_settings WHERE key = ?")
        .bind(&key)
        .fetch_optional(&pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(result.map(|r| r.0))
}

pub async fn settings_set(app: Library, key: String, value: String) -> Result<(), String> {
    let pool = app.pool.clone();

    // Special handling for storage_path: validate accessibility (the
    // old "block change when any file exists" guard is gone — file rows
    // now hold paths relative to `storage_path`, so changing the root
    // is a one-line UPDATE on app_settings with no DB rewrite. The user
    // is responsible for actually moving the folder contents to the new
    // location off-band; biblio just resolves against whatever the
    // setting currently says).
    if key == "storage_path" && !value.is_empty() {
        probe_storage_path(PathBuf::from(&value)).await?;
    }

    sqlx::query("INSERT OR REPLACE INTO app_settings (key, value) VALUES (?, ?)")
        .bind(&key)
        .bind(&value)
        .execute(&pool)
        .await
        .map_err(|e| e.to_string())?;

    Ok(())
}

pub async fn storage_get_path(app: Library) -> Result<Option<String>, String> {
    settings_get(app, "storage_path".to_string()).await
}

pub async fn storage_check_access(app: Library) -> Result<bool, String> {
    let Some(path) = storage_get_path(app).await?.filter(|path| !path.is_empty()) else {
        return Ok(false);
    };
    Ok(probe_storage_path(PathBuf::from(path)).await.is_ok())
}

/// Check a selected storage directory without creating it or modifying any
/// existing entry. Both settings and import entry validation use this probe.
pub async fn probe_storage_path(path: PathBuf) -> Result<(), String> {
    tokio::task::spawn_blocking(move || {
        let resolved = path.canonicalize().map_err(|error| match error.kind() {
            std::io::ErrorKind::NotFound => "STORAGE_PATH_NOT_FOUND",
            _ => "STORAGE_PATH_NOT_WRITABLE",
        })?;
        if is_system_directory(&path) || is_system_directory(&resolved) {
            return Err("STORAGE_PATH_SYSTEM_DIRECTORY");
        }
        // An anonymous temporary file uses exclusive creation and has no
        // public name for cleanup once opened.
        tempfile::tempfile_in(resolved).map_err(|_| "STORAGE_PATH_NOT_WRITABLE")?;
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(str::to_owned)
}

fn is_system_directory(path: &Path) -> bool {
    let path = path.to_string_lossy().to_lowercase();
    path == "/"
        || ["/system", "/usr", "/bin", "/etc"].iter().any(|root| {
            path == *root
                || path
                    .strip_prefix(root)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        })
        || ["\\windows", "\\program files"]
            .iter()
            .any(|root| path.contains(root))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[tokio::test]
    async fn probe_preserves_existing_files() {
        let profile = tempfile::tempdir().unwrap();
        let volume = tempfile::tempdir().unwrap();
        let app = Library::open(profile.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        let storage = volume.path().join("storage");
        fs::create_dir(&storage).unwrap();
        let sentinel = storage.join(".biblio_test");
        fs::write(&sentinel, b"an existing document").unwrap();
        let saved = storage.to_str().unwrap().to_owned();

        settings_set(app.clone(), "storage_path".into(), saved.clone())
            .await
            .unwrap();
        assert!(storage_check_access(app.clone()).await.unwrap());
        assert_eq!(fs::read(&sentinel).unwrap(), b"an existing document");
        assert_eq!(fs::read_dir(&storage).unwrap().count(), 1);

        // Simulate a disconnected volume. The probe must not create a
        // replacement directory or persist an invalid setting.
        let disconnected = volume.path().join("disconnected");
        fs::rename(&storage, &disconnected).unwrap();
        assert!(!storage_check_access(app.clone()).await.unwrap());
        assert_eq!(
            probe_storage_path(storage.clone()).await.unwrap_err(),
            "STORAGE_PATH_NOT_FOUND"
        );
        assert!(!storage.exists());
        let invalid = disconnected.join(".biblio_test");
        assert_eq!(
            settings_set(
                app.clone(),
                "storage_path".into(),
                invalid.to_str().unwrap().into()
            )
            .await
            .unwrap_err(),
            "STORAGE_PATH_NOT_WRITABLE"
        );
        assert_eq!(storage_get_path(app).await.unwrap(), Some(saved));
        assert_eq!(fs::read(invalid).unwrap(), b"an existing document");
    }
}
