//! Shared helpers for `#[cfg(test)]` code across the `commands` module tree.
//!
//! Gated with `#[cfg(test)]` at the module declaration in `mod.rs` so these
//! never compile into release builds.

use sqlx::SqlitePool;
use std::{fs, path::PathBuf, sync::Arc};

use crate::{
    Library,
    commands::{category::category_create, settings::settings_set},
    services::trash::FakeTrash,
};

pub(crate) struct Profile {
    pub app: Library,
    pub storage: PathBuf,
    pub sources: PathBuf,
    pub trash: Arc<FakeTrash>,
    _dir: tempfile::TempDir,
}

impl Profile {
    pub(crate) async fn new() -> Self {
        let dir = tempfile::tempdir().expect("create test profile");
        let trash = dir.path().join("trash");
        fs::create_dir(&trash).expect("create fake Trash");
        Self::open(dir, FakeTrash::new(trash)).await
    }

    pub(crate) async fn with_failing_trash() -> Self {
        let dir = tempfile::tempdir().expect("create test profile");
        Self::open(dir, FakeTrash::failing()).await
    }

    async fn open(dir: tempfile::TempDir, trash: FakeTrash) -> Self {
        let storage = dir.path().join("storage");
        let sources = dir.path().join("sources");
        fs::create_dir(&storage).expect("create test storage folder");
        fs::create_dir(&sources).expect("create test import source folder");
        let trash = Arc::new(trash);
        let app = Library::open_with(dir.path().join("config"), |_, _| {}, trash.clone())
            .await
            .expect("open test library");
        settings_set(
            app.clone(),
            "storage_path".into(),
            storage.to_str().expect("UTF-8 test folder").into(),
        )
        .await
        .expect("set test storage path");
        let profile = Self {
            app,
            storage,
            sources,
            trash,
            _dir: dir,
        };
        profile.set_import_mode("move").await;
        profile
    }

    pub(crate) async fn category(&self, slug: &str) -> i64 {
        category_create(
            self.app.clone(),
            format!("Test {}", uuid::Uuid::new_v4()),
            None,
            slug.into(),
            None,
        )
        .await
        .expect("create test category")
        .id
    }

    pub(crate) async fn set_import_mode(&self, mode: &str) {
        settings_set(self.app.clone(), "import_mode".into(), mode.into())
            .await
            .expect("set test import mode");
    }
}

/// Spin up an in-memory SQLite database with the production schema applied.
/// Reusable across per-module test suites that need realistic tables.
pub async fn setup_db() -> SqlitePool {
    let pool = SqlitePool::connect(":memory:")
        .await
        .expect("connect in-memory sqlite");
    sqlx::raw_sql(include_str!("../database/schema.sql"))
        .execute(&pool)
        .await
        .expect("apply schema");
    pool
}
