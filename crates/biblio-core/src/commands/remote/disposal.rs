use std::collections::HashSet;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sqlx::{SqliteConnection, SqlitePool};

use super::{delete_on_remote, ensure_access_token};
use crate::{library::ServiceState, path_resolve, providers::baidu_netdisk};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RemoteManifest {
    provider: String,
    root: String,
    container: Option<String>,
    total: Option<i64>,
    objects: Vec<RemoteObject>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RemoteObject {
    index: i64,
    name: String,
    identity: RemoteIdentity,
    plaintext_size: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RemoteIdentity {
    fs_id: Option<String>,
    md5: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Parent {
    path: String,
    storage_kind: String,
    remote_provider: Option<String>,
    remote_container: Option<String>,
    remote_size: Option<i64>,
    remote_fs_id: Option<String>,
    remote_md5: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Part {
    part_index: i64,
    object_name: String,
    fs_id: Option<String>,
    md5: Option<String>,
    plaintext_size: Option<i64>,
}

fn invalid(reason: &str) -> String {
    format!("Split manifest needs verification: {reason}")
}

pub(crate) async fn manifest(
    db: &mut SqliteConnection,
    file: i64,
) -> Result<Option<RemoteManifest>, String> {
    let Some(parent): Option<Parent> = sqlx::query_as(
        "SELECT path, storage_kind, remote_provider, remote_container, remote_size, remote_fs_id, remote_md5
         FROM files WHERE id = ?"
    ).bind(file).fetch_optional(&mut *db).await.map_err(to_string)? else {
        return Ok(None);
    };
    if parent.storage_kind != "remote" {
        return Ok(None);
    }
    let root = sqlx::query_scalar::<_, String>(
        "SELECT value FROM app_settings WHERE key = 'remote_app_root'",
    )
    .fetch_optional(&mut *db)
    .await
    .map_err(to_string)?
    .unwrap_or_else(|| super::RemoteConfig::default().app_root);
    let parts: Vec<Part> = sqlx::query_as(
        "SELECT part_index, object_name, fs_id, md5, plaintext_size FROM remote_parts WHERE file_id = ? ORDER BY part_index"
    ).bind(file).fetch_all(&mut *db).await.map_err(to_string)?;
    let objects = match parent.remote_container.as_deref() {
        Some("bbx1-split") => {
            let total = parent
                .remote_size
                .filter(|total| *total > 0)
                .ok_or_else(|| invalid("unknown parent plaintext length"))?;
            if parts.is_empty() {
                return Err(invalid("no parts are recorded"));
            }
            let mut names = HashSet::new();
            let mut bytes: i64 = 0;
            for (index, part) in parts.iter().enumerate() {
                if i64::try_from(index).ok() != Some(part.part_index) {
                    return Err(invalid("part indices must be consecutive from zero"));
                }
                if part.object_name.trim().is_empty()
                    || part.object_name.contains('/')
                    || matches!(part.object_name.as_str(), "." | "..")
                    || !names.insert(&part.object_name)
                {
                    return Err(invalid("part names must be unique remote object names"));
                }
                let size = part
                    .plaintext_size
                    .filter(|size| *size > 0)
                    .ok_or_else(|| invalid("a part has unknown plaintext length"))?;
                bytes = bytes
                    .checked_add(size)
                    .ok_or_else(|| invalid("part lengths overflow"))?;
            }
            if bytes != total {
                return Err(invalid("part plaintext lengths do not match the parent"));
            }
            parts
                .into_iter()
                .map(|part| RemoteObject {
                    index: part.part_index,
                    name: part.object_name,
                    identity: RemoteIdentity {
                        fs_id: part.fs_id,
                        md5: part.md5,
                    },
                    plaintext_size: part.plaintext_size,
                })
                .collect()
        }
        None | Some("bbx1") if parts.is_empty() => {
            if parent.path.is_empty() {
                return Err("Missing remote object path".into());
            }
            vec![RemoteObject {
                index: 0,
                name: parent.path,
                identity: RemoteIdentity {
                    fs_id: parent.remote_fs_id,
                    md5: parent.remote_md5,
                },
                plaintext_size: parent.remote_size,
            }]
        }
        _ => return Err(invalid("remote container disagrees with the part rows")),
    };
    Ok(Some(RemoteManifest {
        provider: parent.remote_provider.unwrap_or_else(|| "baidu".into()),
        root,
        container: parent.remote_container,
        total: parent.remote_size,
        objects,
    }))
}

impl RemoteManifest {
    fn path(&self, object: &RemoteObject) -> String {
        path_resolve::to_absolute("remote", &object.name, "", &self.root)
            .to_string_lossy()
            .into_owned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RemotePartReceipt {
    pub index: i64,
    pub object: String,
    pub state: String,
    pub detail: Option<String>,
}

#[derive(sqlx::FromRow)]
struct ReceiptRow {
    attempt: String,
    object_index: i64,
    provider: String,
    account: String,
    remote_root: String,
    remote_container: Option<String>,
    object_name: String,
    object_identity: String,
    plaintext_size: Option<i64>,
    total_plaintext_size: Option<i64>,
    dispatch_state: String,
    receipt: Option<String>,
}

async fn receipts(db: &mut SqliteConnection, old: i64) -> Result<Vec<ReceiptRow>, String> {
    sqlx::query_as("SELECT * FROM manual_import_remote_receipts WHERE old_file_id = ? ORDER BY attempt, object_index")
        .bind(old).fetch_all(db).await.map_err(to_string)
}

pub(crate) async fn saved_receipts(
    pool: &SqlitePool,
    old: i64,
) -> Result<Vec<RemotePartReceipt>, String> {
    let mut db = pool.acquire().await.map_err(to_string)?;
    Ok(receipts(&mut db, old)
        .await?
        .into_iter()
        .map(ReceiptRow::view)
        .collect())
}

impl ReceiptRow {
    fn view(self) -> RemotePartReceipt {
        RemotePartReceipt {
            index: self.object_index,
            object: self.object_name,
            state: self.dispatch_state,
            detail: self.receipt,
        }
    }
}

pub(crate) async fn pending_replacement(
    db: &mut SqliteConnection,
    old: i64,
) -> Result<Option<String>, String> {
    sqlx::query_scalar("SELECT attempt FROM manual_import_attempts WHERE old_file_id = ? AND replacement_phase = 'pending' LIMIT 1")
        .bind(old).fetch_optional(db).await.map_err(to_string)
}

pub(crate) async fn disposal_is_tracked(pool: &SqlitePool, old: i64) -> Result<bool, String> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM manual_import_attempts WHERE old_file_id = ? AND replacement_phase = 'pending')
           OR EXISTS(SELECT 1 FROM manual_import_remote_receipts WHERE old_file_id = ?)"
    ).bind(old).bind(old).fetch_one(pool).await.map_err(to_string)
}

pub(crate) async fn guard_regular_disposal(pool: &SqlitePool, old: i64) -> Result<(), String> {
    let mut tx = pool.begin().await.map_err(to_string)?;
    if let Some(attempt) = pending_replacement(&mut tx, old).await? {
        let receipts = receipts(&mut tx, old)
            .await?
            .into_iter()
            .map(ReceiptRow::view)
            .collect::<Vec<_>>();
        return Err(format!(
            "Replacement {attempt} awaits verification: {}",
            serde_json::to_string(&receipts).map_err(to_string)?
        ));
    }
    Ok(())
}

pub(crate) async fn delete_regular(
    app: Option<&ServiceState>,
    pool: &SqlitePool,
    old: i64,
    single_path: &str,
) -> Result<(), String> {
    guard_regular_disposal(pool, old).await?;
    let (manifest, rows) = read(pool, old).await?;
    if rows.is_empty() {
        let mut failure = None;
        for object in &manifest.objects {
            let path = if manifest.container.as_deref() == Some("bbx1-split") {
                manifest.path(object)
            } else {
                single_path.to_owned()
            };
            let result = match test_adapter(app) {
                Some(adapter) => {
                    adapter
                        .delete(&path, object.identity.fs_id.as_deref(), false)
                        .await
                }
                None => delete_on_remote(pool, &path).await,
            };
            if failure.is_none() {
                failure = result.err();
            }
        }
        return failure.map_or(Ok(()), Err);
    }
    let adapter = adapter(app, pool, &manifest).await?;
    evaluate(pool, &manifest, rows, adapter.as_ref(), Dispatch::Retry)
        .await
        .map(|_| ())
}

pub(crate) async fn check_replacement(
    app: &ServiceState,
    old: i64,
) -> Result<(Vec<RemotePartReceipt>, bool), String> {
    let (manifest, rows) = read(&app.pool, old).await?;
    if rows.is_empty() {
        if let Ok(adapter) = adapter(Some(app), &app.pool, &manifest).await
            && adapter.conditions()
            && objects_match(&manifest, adapter.as_ref()).await?
        {
            return Ok((Vec::new(), true));
        }
        return Ok((Vec::new(), false));
    }
    let mut available = rows.iter().all(|row| row.dispatch_state == "complete");
    if !available
        && let Ok(adapter) = adapter(Some(app), &app.pool, &manifest).await
        && let Ok(can_confirm) = evaluate(
            &app.pool,
            &manifest,
            rows,
            adapter.as_ref(),
            Dispatch::Check,
        )
        .await
    {
        available = can_confirm;
    }
    let mut db = app.pool.acquire().await.map_err(to_string)?;
    Ok((
        receipts(&mut db, old)
            .await?
            .into_iter()
            .map(ReceiptRow::view)
            .collect(),
        available,
    ))
}

pub(crate) async fn delete_replacement(
    app: &ServiceState,
    attempt: &str,
    old: i64,
    first: bool,
) -> Result<(), String> {
    let (manifest, mut rows) = read(&app.pool, old).await?;
    let adapter = adapter(Some(app), &app.pool, &manifest).await?;
    if rows.is_empty() {
        if (!first && !adapter.conditions()) || !objects_match(&manifest, adapter.as_ref()).await? {
            return Err("The original remote objects need verification".into());
        }
        let account = adapter.account().await?;
        let mut tx = app
            .pool
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(to_string)?;
        for object in &manifest.objects {
            sqlx::query("INSERT INTO manual_import_remote_receipts
              (attempt, object_index, old_file_id, provider, account, remote_root, remote_container, object_name,
               object_identity, plaintext_size, total_plaintext_size, dispatch_state)
               VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, 'ready')")
                .bind(attempt).bind(object.index).bind(old).bind(&manifest.provider).bind(&account)
                .bind(&manifest.root).bind(&manifest.container).bind(&object.name)
                .bind(serde_json::to_string(&object.identity).map_err(to_string)?)
                .bind(object.plaintext_size).bind(manifest.total)
                .execute(&mut *tx).await.map_err(to_string)?;
        }
        rows = receipts(&mut tx, old).await?;
        tx.commit().await.map_err(to_string)?;
        return evaluate(
            &app.pool,
            &manifest,
            rows,
            adapter.as_ref(),
            if first {
                Dispatch::First
            } else {
                Dispatch::Retry
            },
        )
        .await
        .map(|_| ());
    }
    evaluate(
        &app.pool,
        &manifest,
        rows,
        adapter.as_ref(),
        Dispatch::Retry,
    )
    .await
    .map(|_| ())
}

async fn read(pool: &SqlitePool, old: i64) -> Result<(RemoteManifest, Vec<ReceiptRow>), String> {
    let mut tx = pool.begin().await.map_err(to_string)?;
    let manifest = manifest(&mut tx, old).await?.ok_or("Missing remote file")?;
    let rows = receipts(&mut tx, old).await?;
    tx.commit().await.map_err(to_string)?;
    Ok((manifest, rows))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dispatch {
    First,
    Retry,
    Check,
}

async fn evaluate(
    pool: &SqlitePool,
    manifest: &RemoteManifest,
    rows: Vec<ReceiptRow>,
    adapter: &dyn RemoteDisposal,
    mode: Dispatch,
) -> Result<bool, String> {
    if rows.len() != manifest.objects.len() {
        return Err(invalid(
            "the recorded receipt list differs from the original objects",
        ));
    }
    let mut source_attempt = None;
    for (row, object) in rows.iter().zip(&manifest.objects) {
        if row.provider != manifest.provider
            || row.remote_root != manifest.root
            || row.remote_container != manifest.container
            || row.total_plaintext_size != manifest.total
            || row.object_index != object.index
            || row.object_name != object.name
            || row.plaintext_size != object.plaintext_size
            || serde_json::from_str::<RemoteIdentity>(&row.object_identity).map_err(to_string)?
                != object.identity
            || source_attempt.get_or_insert_with(|| row.attempt.clone()) != &row.attempt
        {
            return Err(invalid("current part rows differ from the frozen manifest"));
        }
    }
    if rows.iter().all(|row| row.dispatch_state == "complete") {
        return Ok(true);
    }
    let account = adapter.account().await?;
    if rows.iter().any(|row| row.account != account) {
        return Err("The original remote account needs verification".into());
    }
    let mut can_confirm = true;
    let mut failure = None;
    for (row, object) in rows.into_iter().zip(&manifest.objects) {
        if row.dispatch_state == "complete" {
            continue;
        }
        let path = manifest.path(object);
        let fs_id = object.identity.fs_id.as_deref();
        let state = adapter
            .inspect(&path, fs_id, object.identity.md5.as_deref())
            .await
            .unwrap_or(ObjectState::Unknown);
        let disposition = match state {
            ObjectState::Gone if row.dispatch_state != "ready" => {
                update(
                    pool,
                    &row,
                    "complete",
                    Some("The original object is confirmed absent"),
                )
                .await?;
                continue;
            }
            ObjectState::Match if (mode == Dispatch::First || adapter.conditions()) => {
                if mode == Dispatch::Check {
                    continue;
                }
                update(pool, &row, "dispatched", None).await?;
                adapter.delete(&path, fs_id, adapter.conditions()).await
            }
            _ => {
                can_confirm = false;
                let detail = format!("Part {} needs verification at {path}", object.index);
                if mode != Dispatch::Check || row.dispatch_state == "dispatched" {
                    update(pool, &row, "verify", Some(&detail)).await?;
                }
                failure.get_or_insert(detail);
                continue;
            }
        };
        match disposition {
            Ok(()) => update(pool, &row, "complete", None).await?,
            Err(reason) => {
                update(pool, &row, "failed", Some(&reason)).await?;
                failure.get_or_insert(reason);
            }
        }
    }
    if mode == Dispatch::Check {
        return Ok(can_confirm);
    }
    failure.map_or(Ok(true), Err)
}

async fn objects_match(
    manifest: &RemoteManifest,
    adapter: &dyn RemoteDisposal,
) -> Result<bool, String> {
    for object in &manifest.objects {
        if adapter
            .inspect(
                &manifest.path(object),
                object.identity.fs_id.as_deref(),
                object.identity.md5.as_deref(),
            )
            .await?
            != ObjectState::Match
        {
            return Ok(false);
        }
    }
    Ok(true)
}

async fn update(
    pool: &SqlitePool,
    row: &ReceiptRow,
    state: &str,
    receipt: Option<&str>,
) -> Result<(), String> {
    sqlx::query("UPDATE manual_import_remote_receipts SET dispatch_state = ?, receipt = ? WHERE attempt = ? AND object_index = ?")
        .bind(state).bind(receipt).bind(&row.attempt).bind(row.object_index).execute(pool).await.map_err(to_string)?;
    Ok(())
}

fn to_string(error: impl std::fmt::Display) -> String {
    error.to_string()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObjectState {
    Match,
    Unknown,
    #[allow(dead_code)]
    Gone,
}

#[async_trait]
pub(crate) trait RemoteDisposal: Send + Sync {
    fn conditions(&self) -> bool;
    async fn account(&self) -> Result<String, String>;
    async fn inspect(
        &self,
        path: &str,
        id: Option<&str>,
        md5: Option<&str>,
    ) -> Result<ObjectState, String>;
    async fn delete(&self, path: &str, id: Option<&str>, condition: bool) -> Result<(), String>;
}

fn test_adapter(app: Option<&ServiceState>) -> Option<std::sync::Arc<dyn RemoteDisposal>> {
    #[cfg(feature = "native-import-acceptance")]
    if let Some(acceptance) = app.and_then(|app| app.import_acceptance.as_ref()) {
        return Some(acceptance.remote.clone());
    }
    #[cfg(test)]
    if let Some(app) = app {
        return app.test_remote_disposal.lock().unwrap().clone();
    }
    let _ = app;
    None
}

async fn adapter(
    app: Option<&ServiceState>,
    pool: &SqlitePool,
    manifest: &RemoteManifest,
) -> Result<std::sync::Arc<dyn RemoteDisposal>, String> {
    if let Some(adapter) = test_adapter(app) {
        return Ok(adapter);
    }
    if !matches!(manifest.provider.as_str(), "baidu" | "baidu_netdisk") {
        return Err("Unsupported remote provider".into());
    }
    let token = ensure_access_token(pool).await?;
    Ok(std::sync::Arc::new(BaiduDisposal { token }))
}

struct BaiduDisposal {
    token: String,
}

#[async_trait]
impl RemoteDisposal for BaiduDisposal {
    fn conditions(&self) -> bool {
        false
    }

    async fn account(&self) -> Result<String, String> {
        baidu_netdisk::disposal_account(&self.token)
            .await
            .map_err(to_string)
    }

    async fn inspect(
        &self,
        path: &str,
        id: Option<&str>,
        md5: Option<&str>,
    ) -> Result<ObjectState, String> {
        let (Some(id), Some(md5)) = (id, md5) else {
            return Ok(ObjectState::Unknown);
        };
        baidu_netdisk::matches_disposal_object(&self.token, path, id, md5)
            .await
            .map(|matched| {
                if matched {
                    ObjectState::Match
                } else {
                    ObjectState::Unknown
                }
            })
            .map_err(to_string)
    }

    async fn delete(&self, path: &str, _: Option<&str>, condition: bool) -> Result<(), String> {
        if condition {
            return Err("Baidu does not support conditional deletion".into());
        }
        baidu_netdisk::delete_existing_file(&self.token, path)
            .await
            .map_err(to_string)
    }
}
