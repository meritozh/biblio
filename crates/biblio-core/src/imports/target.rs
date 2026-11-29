use std::{collections::HashSet, path::PathBuf, sync::Arc};

use crate::{
    Services,
    commands::{
        file::folder_import::{FileIdentity, ImportMode, storage_identity},
        schemas::SchemaRow,
        settings::probe_storage_path,
    },
};

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct RequiredField {
    pub field_key: String,
    pub semantic: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportRules {
    pub schema: SchemaRow,
    pub required_fields: Vec<RequiredField>,
    pub enabled_steps: HashSet<String>,
}

#[derive(Debug, Clone)]
pub struct EntryTarget {
    pub(crate) library: uuid::Uuid,
    pub(crate) category: i64,
    pub(crate) rule_revision: u64,
    pub(crate) rules: Arc<ImportRules>,
    pub(crate) storage: PathBuf,
    pub(crate) storage_identity: FileIdentity,
}

impl EntryTarget {
    pub fn category(&self) -> i64 {
        self.category
    }

    pub fn rule_revision(&self) -> u64 {
        self.rule_revision
    }

    pub fn rules(&self) -> &Arc<ImportRules> {
        &self.rules
    }

    pub fn storage(&self) -> &std::path::Path {
        &self.storage
    }

    pub fn storage_identity(&self) -> FileIdentity {
        self.storage_identity
    }
}

pub(crate) async fn capture(
    app: &Services,
    category: i64,
) -> Result<(EntryTarget, ImportMode), String> {
    let capture_started = app.imports.rules_revision();
    let mut tx = app.pool.begin().await.map_err(|e| e.to_string())?;
    let rules = Arc::new(load_rules(&mut tx, category).await?);
    let storage = sqlx::query_scalar::<_, String>(
        "SELECT value FROM app_settings WHERE key = 'storage_path'",
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(|e| e.to_string())?
    .filter(|path| !path.is_empty())
    .ok_or("IMPORT_STORAGE_UNCONFIGURED")?;
    let mode =
        sqlx::query_scalar::<_, String>("SELECT value FROM app_settings WHERE key = 'import_mode'")
            .fetch_optional(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    tx.commit().await.map_err(|e| e.to_string())?;

    let storage = PathBuf::from(storage);
    let before = read_identity(storage.clone()).await?;
    probe_storage_path(storage.clone()).await?;
    let storage_identity = read_identity(storage.clone()).await?;
    if before != storage_identity {
        return Err("STORAGE_ROOT_CHANGED".into());
    }
    let rule_revision = app.imports.target_revision(category, &rules.schema.id);
    if rule_revision > capture_started {
        return Err("IMPORT_RULES_CHANGED".into());
    }
    let target = EntryTarget {
        library: app.imports.id,
        category,
        rule_revision,
        rules,
        storage,
        storage_identity,
    };
    let mode = if mode.as_deref() == Some("copy") {
        ImportMode::Copy
    } else {
        ImportMode::Move
    };
    Ok((target, mode))
}

async fn read_identity(path: PathBuf) -> Result<FileIdentity, String> {
    tokio::task::spawn_blocking(move || storage_identity(&path))
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("Storage path unavailable: {e}"))
}

pub(crate) async fn rules_for(app: &Services, category: i64) -> Result<ImportRules, String> {
    let mut tx = app.pool.begin().await.map_err(|e| e.to_string())?;
    let rules = load_rules(&mut tx, category).await?;
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(rules)
}

pub(crate) async fn load_rules(
    connection: &mut sqlx::SqliteConnection,
    category: i64,
) -> Result<ImportRules, String> {
    let schema: SchemaRow = sqlx::query_as(
        "SELECT s.* FROM schemas s JOIN categories c ON c.schema_slug = s.id WHERE c.id = ?",
    )
    .bind(category)
    .fetch_optional(&mut *connection)
    .await
    .map_err(|e| e.to_string())?
    .ok_or("IMPORT_CATEGORY_UNAVAILABLE")?;
    let required_fields = sqlx::query_as(
        "SELECT field_key, semantic FROM schema_fields
         WHERE schema_id = ? AND required = 1 ORDER BY field_key",
    )
    .bind(&schema.id)
    .fetch_all(&mut *connection)
    .await
    .map_err(|e| e.to_string())?;
    let enabled_steps: Vec<String> = sqlx::query_scalar(
        "SELECT step_key FROM schema_pipeline_steps WHERE schema_id = ? AND enabled = 1",
    )
    .bind(&schema.id)
    .fetch_all(&mut *connection)
    .await
    .map_err(|e| e.to_string())?;
    Ok(ImportRules {
        schema,
        required_fields,
        enabled_steps: enabled_steps.into_iter().collect(),
    })
}
