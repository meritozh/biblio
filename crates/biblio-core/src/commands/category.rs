use crate::Library;
use crate::commands::*;
use crate::commands::file::UndoableMove;
use crate::commands::schemas::schema_exists;
use crate::commands::validation::{sanitize_folder_name, validate_category_name};
use std::path::Path;

pub async fn category_list(app: Library) -> Result<Vec<Category>, String> {
    let pool = app.pool.clone();
    sqlx::query_as("SELECT id, name, description, icon, is_default, folder_name, schema_slug, view_config, created_at FROM categories ORDER BY name")
        .fetch_all(&pool)
        .await
        .map_err(|e| e.to_string())
}

pub async fn category_get(app: Library, id: i64) -> Result<Category, String> {
    let pool = app.pool.clone();
    sqlx::query_as("SELECT id, name, description, icon, is_default, folder_name, schema_slug, view_config, created_at FROM categories WHERE id = ?")
        .bind(id)
        .fetch_optional(&pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("CATEGORY_NOT_FOUND".to_string())
}

#[derive(serde::Serialize)]
pub struct CategoryCreateResponse {
    pub id: i64,
}

/// Create a new category. Mirrors the validation `category_update` applies:
/// the name is validated + uniqued, a sanitized unique `folder_name` is
/// derived, the schema slug is checked against the known set, and the
/// `view_config` JSON is normalized. The storage subfolder is created eagerly
/// when a storage path is configured (so the first import doesn't race folder
/// creation); a missing storage path is allowed — `file_create` makes the
/// folder on demand. New categories are never the default.
pub async fn category_create(
    app: Library,
    name: String,
    description: Option<String>,
    schema_slug: String,
    view_config: Option<String>,
) -> Result<CategoryCreateResponse, String> {
    let pool = app.pool.clone();

    let validated_name = validate_category_name(&name)?;

    if !schema_exists(&pool, &schema_slug).await? {
        return Err("INVALID_SCHEMA_SLUG".to_string());
    }
    let canonical_slug = schema_slug.trim().to_ascii_lowercase();

    // UNIQUE(name) is enforced by the table, but check up front for a clean
    // error instead of a raw constraint-violation string.
    let existing: Option<(i64,)> =
        sqlx::query_as("SELECT id FROM categories WHERE name = ?")
            .bind(&validated_name)
            .fetch_optional(&pool)
            .await
            .map_err(|e| e.to_string())?;
    if existing.is_some() {
        return Err("CATEGORY_NAME_EXISTS".to_string());
    }

    let base_folder = sanitize_folder_name(&validated_name);
    let folder_name = get_unique_folder_name(&pool, &base_folder).await?;

    let normalized_view_config = normalize_view_config(view_config)?;
    let description = description.filter(|d| !d.trim().is_empty());

    let id: i64 = sqlx::query_scalar(
        "INSERT INTO categories (name, description, schema_slug, folder_name, view_config, is_default)
         VALUES (?, ?, ?, ?, ?, 0) RETURNING id",
    )
    .bind(&validated_name)
    .bind(&description)
    .bind(canonical_slug)
    .bind(&folder_name)
    .bind(&normalized_view_config)
    .fetch_one(&pool)
    .await
    .map_err(|e| e.to_string())?;

    // Eagerly create the storage subfolder when a path is configured. Mirrors
    // the on-demand creation in `file_create`; failure here is non-fatal (the
    // import path recreates it), so a permission hiccup doesn't block the row.
    let storage_path: Option<(String,)> = sqlx::query_as(
        "SELECT value FROM app_settings WHERE key = 'storage_path'",
    )
    .fetch_optional(&pool)
    .await
    .map_err(|e| e.to_string())?;
    if let Some((storage,)) = storage_path {
        if !storage.is_empty() {
            let dir = std::path::PathBuf::from(&storage).join(&folder_name);
            if let Err(e) = std::fs::create_dir_all(&dir) {
                eprintln!(
                    "category_create: failed to pre-create folder {}: {e}",
                    dir.display()
                );
            }
        }
    }

    Ok(CategoryCreateResponse { id })
}

/// Coerce blank-string and whitespace-only payloads to NULL so the DB
/// column stays clean, and reject malformed JSON early. The frontend
/// owns the shape; we just confirm it parses.
fn normalize_view_config(raw: Option<String>) -> Result<Option<String>, String> {
    match raw {
        Some(s) if !s.trim().is_empty() => {
            serde_json::from_str::<serde_json::Value>(&s)
                .map_err(|e| format!("INVALID_VIEW_CONFIG_JSON: {e}"))?;
            Ok(Some(s))
        }
        _ => Ok(None),
    }
}

async fn get_unique_folder_name<'e>(
    executor: impl sqlx::SqliteExecutor<'e>,
    base: &str,
) -> Result<String, String> {
    // Escape LIKE wildcards (`_`, `%`) and the escape char itself so a
    // `base` containing them matches literally rather than as a pattern.
    let escaped = base
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let existing: Vec<(String,)> = sqlx::query_as(
        "SELECT folder_name FROM categories WHERE folder_name LIKE ? ESCAPE '\\'"
    )
    .bind(format!("{}%", escaped))
    .fetch_all(executor)
    .await
    .map_err(|e| e.to_string())?;

    if !existing.iter().any(|(f,)| f == base) {
        return Ok(base.to_string());
    }

    let mut counter = 1;
    loop {
        let candidate = format!("{}_{}", base, counter);
        if !existing.iter().any(|(f,)| f == &candidate) {
            return Ok(candidate);
        }
        counter += 1;
    }
}

pub async fn category_update(
    app: Library,
    id: i64,
    name: Option<String>,
    icon: Option<String>,
    description: Option<String>,
    schema_slug: Option<String>,
    view_config: Option<String>,
    clear_view_config: Option<bool>,
) -> Result<CategoryUpdateResponse, String> {
    let pool = &app.pool;
    let name = name.as_deref().map(validate_category_name).transpose()?;
    let schema_slug = if let Some(slug) = schema_slug {
        if !schema_exists(pool, &slug).await? {
            return Err("INVALID_SCHEMA_SLUG".into());
        }
        Some(slug.trim().to_ascii_lowercase())
    } else {
        None
    };

    // An omitted config keeps the current value. An explicit clear or a
    // blank config replaces it with NULL.
    let view_config = if clear_view_config.unwrap_or(false) {
        Some(None)
    } else {
        view_config
            .map(|raw| normalize_view_config(Some(raw)))
            .transpose()?
    };

    if name.is_none()
        && icon.is_none()
        && description.is_none()
        && schema_slug.is_none()
        && view_config.is_none()
    {
        return Ok(CategoryUpdateResponse { success: true });
    }

    let roots = settings::load_path_roots(pool).await?;
    let mut tx = pool.begin().await.map_err(|error| error.to_string())?;
    let mut folder_name = None;
    let mut moved = None;

    if let Some(name) = &name {
        let (current_name, current_folder): (String, Option<String>) =
            sqlx::query_as("SELECT name, folder_name FROM categories WHERE id = ?")
                .bind(id)
                .fetch_one(&mut *tx)
                .await
                .map_err(|error| error.to_string())?;
        if name != &current_name {
            let duplicate: bool =
                sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM categories WHERE name = ?)")
                    .bind(name)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(|error| error.to_string())?;
            if duplicate {
                return Err("CATEGORY_NAME_EXISTS".into());
            }

            let new_folder = get_unique_folder_name(&mut *tx, &sanitize_folder_name(name)).await?;
            if !roots.storage_path.is_empty() {
                let old_folder =
                    current_folder.unwrap_or_else(|| sanitize_folder_name(&current_name));
                moved = rename_category_folder(
                    &mut tx,
                    id,
                    &roots.storage_path,
                    &old_folder,
                    &new_folder,
                )
                .await?;
            }
            folder_name = Some(new_folder);
        }
    }

    sqlx::query(
        "UPDATE categories SET name = COALESCE(?, name), folder_name = COALESCE(?, folder_name),
         icon = COALESCE(?, icon), description = COALESCE(?, description),
         schema_slug = COALESCE(?, schema_slug),
         view_config = CASE WHEN ? THEN ? ELSE view_config END WHERE id = ?",
    )
    .bind(name)
    .bind(folder_name)
    .bind(icon)
    .bind(description)
    .bind(schema_slug)
    .bind(view_config.is_some())
    .bind(view_config.flatten())
    .bind(id)
    .execute(&mut *tx)
    .await
    .map_err(|error| error.to_string())?;

    tx.commit().await.map_err(|error| error.to_string())?;
    if let Some(moved) = moved {
        moved.keep();
    }

    Ok(CategoryUpdateResponse { success: true })
}

async fn rename_category_folder(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    id: i64,
    storage_path: &str,
    old_folder: &str,
    new_folder: &str,
) -> Result<Option<UndoableMove>, String> {
    if old_folder == new_folder {
        return Ok(None);
    }

    let root = Path::new(storage_path);
    let old_path = root.join(old_folder);
    let new_path = root.join(new_folder);
    let canonical_old_path = root.canonicalize().ok().map(|root| root.join(old_folder));
    let moved = if old_path.try_exists().map_err(|error| error.to_string())? {
        Some(UndoableMove::start(&old_path, &new_path)?)
    } else {
        match std::fs::symlink_metadata(&new_path) {
            Ok(_) => return Err("TARGET_EXISTS".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.to_string()),
        }
        None
    };

    let files: Vec<(i64, String)> = sqlx::query_as(
        "SELECT id, path FROM files WHERE category_id = ? AND in_storage = 1
         AND COALESCE(storage_kind, 'local') = 'local'",
    )
    .bind(id)
    .fetch_all(&mut **tx)
    .await
    .map_err(|error| error.to_string())?;
    for (file_id, path) in files {
        let path = crate::path_resolve::to_absolute("local", &path, storage_path, "");
        let relative = path.strip_prefix(&old_path).ok().or_else(|| {
            path.strip_prefix(canonical_old_path.as_ref()?).ok()
        });
        let Some(relative) = relative else {
            continue;
        };
        let new_relative = Path::new(new_folder).join(relative);
        sqlx::query("UPDATE files SET path = ? WHERE id = ?")
            .bind(new_relative.to_string_lossy().as_ref())
            .bind(file_id)
            .execute(&mut **tx)
            .await
            .map_err(|error| error.to_string())?;
    }
    Ok(moved)
}

#[derive(serde::Serialize)]
pub struct CategoryUpdateResponse {
    pub success: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{commands::test_helpers::Profile, schema::NOVEL};
    use std::{fs, path::PathBuf};

    async fn category_with_file(profile: &Profile) -> (Category, PathBuf) {
        let id = profile.category(NOVEL).await;
        let category = category_get(profile.app.clone(), id).await.unwrap();
        let folder = profile.storage.join(category.folder_name.as_ref().unwrap());
        fs::write(folder.join("book.txt"), b"book contents").unwrap();
        (category, folder)
    }

    #[tokio::test]
    async fn category_rename_with_invalid_view_config_moves_nothing() {
        let profile = Profile::new().await;
        let (original, folder) = category_with_file(&profile).await;
        let result = category_update(
            profile.app.clone(),
            original.id,
            Some("Renamed".into()),
            None,
            Some("New description".into()),
            Some(NOVEL.into()),
            Some("{".into()),
            None,
        )
        .await;

        assert!(result.err().unwrap().starts_with("INVALID_VIEW_CONFIG_JSON:"));
        let saved = category_get(profile.app.clone(), original.id).await.unwrap();
        assert_eq!(saved.name, original.name);
        assert_eq!(saved.folder_name, original.folder_name);
        assert_eq!(saved.description, original.description);
        assert_eq!(saved.view_config, original.view_config);
        assert_eq!(fs::read(folder.join("book.txt")).unwrap(), b"book contents");
        assert!(!profile.storage.join("renamed").exists());
    }

    #[tokio::test]
    async fn category_rename_refuses_an_existing_folder() {
        let profile = Profile::new().await;
        let (original, folder) = category_with_file(&profile).await;
        let target = profile.storage.join("occupied");
        fs::create_dir(&target).unwrap();
        let result = category_update(
            profile.app.clone(),
            original.id,
            Some("Occupied".into()),
            None,
            None,
            None,
            None,
            None,
        )
        .await;

        assert_eq!(result.err().as_deref(), Some("TARGET_EXISTS"));
        let saved = category_get(profile.app.clone(), original.id).await.unwrap();
        assert_eq!(saved.name, original.name);
        assert_eq!(saved.folder_name, original.folder_name);
        assert_eq!(fs::read(folder.join("book.txt")).unwrap(), b"book contents");
        assert_eq!(fs::read_dir(target).unwrap().count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn category_rename_updates_books_under_a_storage_alias() {
        use crate::commands::file::create_replace::{file_create, file_get};

        let profile = Profile::new().await;
        let alias = profile.sources.join("storage-alias");
        std::os::unix::fs::symlink(&profile.storage, &alias).unwrap();
        settings::settings_set(
            profile.app.clone(),
            "storage_path".into(),
            alias.to_str().unwrap().into(),
        )
        .await
        .unwrap();
        let category = profile.category(NOVEL).await;
        let mut books = Vec::new();
        for name in ["First Book", "Second Book"] {
            let source = profile.sources.join(format!("{name}.txt"));
            fs::write(&source, name).unwrap();
            let book = file_create(
                profile.app.clone(),
                source.to_str().unwrap().into(),
                name.into(),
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
            books.push((book.id, name));
        }

        category_update(
            profile.app.clone(),
            category,
            Some("Renamed".into()),
            None,
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();

        for (id, name) in books {
            let book = file_get(profile.app.clone(), id).await.unwrap();
            let expected = profile.storage.join("renamed").join(format!("{name}.txt"));
            assert_eq!(fs::read_to_string(&expected).unwrap(), name);
            assert_eq!(
                Path::new(&book.path)
                    .canonicalize()
                    .expect("catalog path after rename"),
                expected.canonicalize().unwrap()
            );
        }
    }
}
