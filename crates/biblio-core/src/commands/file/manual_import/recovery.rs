use super::{write::is_reserved, *};
use authority::{Authority, Stage};

/// Release the frozen destination after the confirmation's last item.
pub async fn finish_confirmation(app: &Library, receipts: &[Receipt]) -> Result<(), String> {
    let _position = app.positions.lock().await;
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    locations::relativize(
        &mut tx,
        receipts.iter().map(|receipt| receipt.file_id).collect(),
    )
    .await?;
    tx.commit().await.map_err(error)
}

pub(crate) async fn normalize_after_open(app: &ServiceState) -> Result<(), String> {
    let _position = app.positions.lock().await;
    let mut tx = app
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(error)?;
    let ids: Vec<i64> = sqlx::query_scalar(
        "SELECT f.id FROM files f WHERE f.manual_import_id IS NOT NULL
         AND NOT EXISTS (SELECT 1 FROM manual_import_attempts a WHERE a.attempt = f.manual_import_id)",
    ).fetch_all(&mut *tx).await.map_err(error)?;
    locations::relativize(&mut tx, ids.into_iter().collect()).await?;
    tx.commit().await.map_err(error)
}

pub async fn recover(app: &Library, scope: RecoveryScope) -> Result<Vec<RecoveryItem>, String> {
    if let RecoveryScope::FinishReplacement(ref confirmed) = scope {
        let _writer = app.import_writer.lock().await;
        let key = confirmed.attempt.to_string();
        let Some(attempt) = load_attempt(&app.pool, &key).await? else {
            let results = app.import_writer.results.lock().unwrap();
            if let Some(RecoveryItem { state: RecoveryState::ReplacementEnded { reason, .. }, .. }) = results.get(&confirmed.attempt) {
                return Err(reason.clone());
            }
            return Ok(Vec::new());
        };
        if attempt.replacement()?.as_ref() != Some(confirmed) {
            return Err("The replacement confirmation no longer matches".into());
        }
        let result = replacement::dispose(app, &key, false).await;
        if result.is_ok() {
            dismiss_recovery(app, confirmed.attempt);
            return Ok(Vec::new());
        }
        let _ = recover_one(app, &key, true).await?;
        result?;
    }
    recover_started(app, scope).await
}

/// Reports the last checks without repeating recovery or inspecting remote objects.
pub fn recovery_results(app: &Library) -> Vec<RecoveryItem> {
    app.import_writer
        .results
        .lock()
        .expect("Recovery results lock")
        .values()
        .cloned()
        .collect()
}

pub fn dismiss_recovery(app: &Library, attempt: Uuid) {
    app.import_writer
        .results
        .lock()
        .expect("Recovery results lock")
        .remove(&attempt);
}

pub(crate) async fn recover_started(
    app: &ServiceState,
    scope: RecoveryScope,
) -> Result<Vec<RecoveryItem>, String> {
    let _writer = app.import_writer.lock().await;
    let keys: Vec<String> = match scope {
        RecoveryScope::Retry(id) => vec![id.to_string()],
        RecoveryScope::FinishReplacement(_) => return Err("An explicit new confirmation is required".into()),
        RecoveryScope::Pending => {
            sqlx::query_scalar("SELECT attempt FROM manual_import_attempts ORDER BY rowid")
                .fetch_all(&app.pool)
                .await
                .map_err(error)?
        }
    };
    for key in keys {
        recover_one(app, &key, matches!(scope, RecoveryScope::Retry(_))).await?;
    }
    for item in duplicates::recover(app, match scope {
        RecoveryScope::Retry(id) => Some(id),
        _ => None,
    }).await? {
        app.import_writer.results.lock().unwrap().insert(item.attempt, item);
    }
    let results = app
        .import_writer
        .results
        .lock()
        .expect("Recovery results lock");
    Ok(match scope {
        RecoveryScope::Pending => results.values().cloned().collect(),
        RecoveryScope::Retry(id) => results.get(&id).cloned().into_iter().collect(),
        RecoveryScope::FinishReplacement(_) => unreachable!(),
    })
}

pub(super) async fn recover_one(app: &ServiceState, key: &str, verify_remote: bool) -> Result<Option<RecoveryItem>, String> {
    let Some(attempt) = load_attempt(&app.pool, key).await? else {
        let id = Uuid::parse_str(key).map_err(error)?;
        return Ok(app
            .import_writer
            .results
            .lock()
            .expect("Recovery results lock")
            .get(&id)
            .cloned());
    };
    let replacement = attempt.replacement()?;
    let _books = if let Some(replacement) = &replacement {
        Some(app.book_locks.pair(replacement.old, replacement.new).await)
    } else {
        None
    };
    let _position = app.positions.lock().await;
    let id = file_id(&app.pool, key).await?;
    let catalog = match (id, attempt.file_id) {
        (Some(id), _) => CatalogPhase::Recorded(id),
        (None, Some(id)) => CatalogPhase::RecordRemoved(id),
        _ => CatalogPhase::BeforeRecord,
    };
    let settled = settle_attempt(app, &attempt, &catalog).await;
    let cleanup_complete = settled.is_ok();
    let authority = || Authority::inspect(&app.config_dir, attempt.uuid()?, &attempt.authorization_id).map_err(error);
    let mut isolated = if attempt.phase == "settled"
        && matches!(attempt.replacement_phase.as_deref(), Some("pending" | "removed"))
        && authority().is_ok_and(|auth| auth.stage() == Stage::FinishImport)
    {
        replacement::settle_isolated(app, &attempt, attempt.replacement_phase.as_deref() != Some("removed")).await?
    } else {
        Vec::new()
    };
    let mut work = cleanup::remaining(&app.pool, &attempt).await?;
    work.push(RecoveryWork::Artifact(attempt.work().to_owned()));
    if let Some(path) = &attempt.final_path {
        work.push(RecoveryWork::Artifact(path.into()));
    }
    let mut actions = vec![];
    if let Some(id) = id {
        actions.push(RecoveryAction::OpenBook(id));
    }
    let mut state = match settled {
        Ok(state) => {
            work.clear();
            if matches!(state, RecoveryState::NeedsInspection { .. }) {
                actions.push(RecoveryAction::InspectPaths);
            }
            state
        }
        Err(SettleError::Volume) => {
            actions.push(RecoveryAction::CheckAgain);
            RecoveryState::WaitingForVolume(attempt.storage_root.clone().into())
        }
        Err(SettleError::Inspection(reason)) => {
            let paths = work
                .iter()
                .filter_map(|work| match work {
                    RecoveryWork::Artifact(path)
                    | RecoveryWork::CleanSource(path)
                    | RecoveryWork::InspectIsolatedSource(path)
                    | RecoveryWork::RestoreSource(path) => Some(path.clone()),
                    RecoveryWork::VerifyPreviousBook { .. } | RecoveryWork::RemotePart(_) => None,
                })
                .collect();
            actions.extend([RecoveryAction::CheckAgain, RecoveryAction::InspectPaths]);
            RecoveryState::NeedsInspection { paths, reason }
        }
    };
    if !isolated.is_empty() {
        work.extend(isolated.iter().cloned().map(RecoveryWork::InspectIsolatedSource));
        if !actions.contains(&RecoveryAction::CheckAgain) {
            actions.push(RecoveryAction::CheckAgain);
        }
        actions.push(RecoveryAction::InspectPaths);
        state = RecoveryState::NeedsInspection {
            paths: std::mem::take(&mut isolated),
            reason: "Check the isolated copy of the previous book".into(),
        };
    } else if let Some(replacement) = replacement {
        if let Some(reason) = replacement::ending(app, &replacement).await? {
            if cleanup_complete {
                sqlx::query("DELETE FROM manual_import_attempts WHERE attempt = ?")
                    .bind(key).execute(&app.pool).await.map_err(error)?;
                if let Ok(auth) = authority() {
                    auth.revoke(&app.config_dir).map_err(error)?;
                }
            } else {
                sqlx::query("UPDATE manual_import_attempts SET replacement_phase = 'ended', warning = ? WHERE attempt = ?")
                    .bind(&reason).bind(key).execute(&app.pool).await.map_err(error)?;
            }
            state = RecoveryState::ReplacementEnded { old_id: replacement.old, reason };
        } else {
            work.push(RecoveryWork::VerifyPreviousBook { old: replacement.old, new: replacement.new });
            if !actions.contains(&RecoveryAction::CheckAgain) {
                actions.push(RecoveryAction::CheckAgain);
            }
            if cleanup_complete {
                let attempt = load_attempt(&app.pool, key).await?.unwrap_or(attempt.clone());
                match replacement::available(app, &attempt, &replacement, verify_remote).await {
                    Ok((receipts, available)) => {
                        work.extend(receipts.into_iter().map(RecoveryWork::RemotePart));
                        if available {
                            actions.push(RecoveryAction::ConfirmOldBookRemoval(replacement));
                        }
                    }
                    Err(reason) => {
                        let parts = crate::commands::remote::disposal::saved_receipts(&app.pool, replacement.old).await?;
                        work.extend(parts.into_iter().map(RecoveryWork::RemotePart));
                        state = RecoveryState::NeedsInspection { paths: Vec::new(), reason };
                    }
                }
            }
        }
    } else if attempt.replacement_phase.as_deref() == Some("removed") && cleanup_complete {
        sqlx::query("DELETE FROM manual_import_attempts WHERE attempt = ?")
            .bind(key).execute(&app.pool).await.map_err(error)?;
        if let Ok(auth) = authority() {
            auth.revoke(&app.config_dir).map_err(error)?;
        }
    } else if let (Some("ended"), Some(old_id), Some(reason)) = (attempt.replacement_phase.as_deref(), attempt.old_file_id, &attempt.warning) {
        state = RecoveryState::ReplacementEnded { old_id, reason: reason.clone() };
    }
    let result = RecoveryItem {
        attempt: attempt.uuid()?,
        category_id: attempt.category_id,
        category_name: attempt.category_name,
        source: attempt.source_path.into(),
        target_volume: serde_json::from_str(&attempt.target_volume_identity).map_err(error)?,
        target_directory: attempt.target_directory.into(),
        catalog,
        remaining: work,
        actions,
        state,
    };
    app.import_writer
        .results
        .lock()
        .expect("Recovery results lock")
        .insert(result.attempt, result.clone());
    Ok(Some(result))
}

enum SettleError {
    Volume,
    Inspection(String),
}

impl From<String> for SettleError {
    fn from(value: String) -> Self {
        Self::Inspection(value)
    }
}

async fn settle_attempt(
    app: &ServiceState,
    attempt: &Attempt,
    catalog: &CatalogPhase,
) -> Result<RecoveryState, SettleError> {
    let mut auth = Authority::inspect(&app.config_dir, attempt.uuid()?, &attempt.authorization_id)
        .map_err(error)?;
    if attempt.phase == "settled" && matches!(attempt.replacement_phase.as_deref(), Some("pending" | "removed")) {
        return match catalog {
            CatalogPhase::Recorded(id) => Ok(RecoveryState::Imported {
                file_id: *id, source_retained: None, warning: attempt.warning.clone(),
            }),
            CatalogPhase::RecordRemoved(id) => Ok(RecoveryState::NeedsInspection {
                paths: Vec::new(), reason: format!("Replacement #{id} was removed"),
            }),
            _ => Err("The replacement's recorded ID could not be verified".to_owned().into()),
        };
    }
    let dir = attempt.open_target().map_err(|_| SettleError::Volume)?;
    let state = match catalog {
        CatalogPhase::BeforeRecord => {
            if auth.stage() != Stage::RollBackImport {
                return Err("An older snapshot cannot undo a completed import"
                    .to_owned()
                    .into());
            }
            if let Some(path) = &attempt.final_path {
                let mut connection = app.pool.acquire().await.map_err(error)?;
                if is_reserved(&mut connection, attempt, Path::new(path)).await? {
                    return Err(format!("A library record uses {path}").into());
                }
            }
            let attempt = attempt.clone();
            blocking(move || artifact::clear(&attempt, &dir, true)).await?;
            RecoveryState::RolledBack
        }
        CatalogPhase::Recorded(id) => {
            auth.finish_import(&app.config_dir).map_err(error)?;
            let mut source_retained = None;
            if attempt.mode == "move" {
                let final_path = attempt
                    .final_path
                    .as_deref()
                    .ok_or("Missing published file path".to_owned())?;
                // The book can be edited or moved once it has an ID. In that case
                // keep the source unless the same recorded artifact can be proven.
                let pool = &app.pool;
                let row_path: String = sqlx::query_scalar("SELECT path FROM files WHERE id = ? AND COALESCE(storage_kind,'local') = 'local'")
                    .bind(id).fetch_one(pool).await.map_err(error)?;
                let current_root =
                    locations::root(&mut *pool.acquire().await.map_err(error)?).await?;
                let actual =
                    crate::path_resolve::to_absolute("local", &row_path, &current_root, "");
                if !locations::same_location(&actual, Path::new(final_path))? {
                    return Err("The catalog copy has moved. Sources were preserved"
                        .to_owned()
                        .into());
                }
                let file = disk::open(Path::new(final_path)).map_err(error)?;
                let size = attempt
                    .artifact_size
                    .ok_or("Missing artifact length".to_owned())?;
                let sha = attempt
                    .artifact_sha256
                    .clone()
                    .ok_or("Missing artifact checksum".to_owned())?;
                let identity = attempt
                    .final_identity
                    .as_deref()
                    .ok_or("Missing artifact identity".to_owned())?;
                let identity: Object = serde_json::from_str(identity).map_err(error)?;
                blocking(move || artifact::verify(file, &identity, size, &sha)).await?;
                source_retained = cleanup::finish(app, attempt, *id).await?;
            }
            artifact::clear(attempt, &dir, false)?;
            RecoveryState::Imported {
                file_id: *id,
                source_retained,
                warning: attempt.warning.clone(),
            }
        }
        CatalogPhase::RecordRemoved(id) => {
            auth.finish_import(&app.config_dir).map_err(error)?;
            cleanup::restore_isolated(app, attempt).await?;
            artifact::clear(attempt, &dir, false)?;
            RecoveryState::NeedsInspection {
                paths: vec![attempt.source_read_path.clone().into()],
                reason: format!("Book #{id} was removed. The remaining source was preserved"),
            }
        }
        CatalogPhase::NoRecordExpected => return Err("Unexpected source disposal".to_owned().into()),
    };
    if attempt.replacement_phase.as_deref() == Some("pending") {
        sqlx::query("UPDATE manual_import_attempts SET phase = 'settled' WHERE attempt = ?")
            .bind(&attempt.attempt).execute(&app.pool).await.map_err(error)?;
        return Ok(state);
    }
    sqlx::query("DELETE FROM manual_import_attempts WHERE attempt = ?")
        .bind(&attempt.attempt)
        .execute(&app.pool)
        .await
        .map_err(error)?;
    if let Err(e) = auth.revoke(&app.config_dir) {
        eprintln!("Could not revoke completed import authority: {e}");
    }
    Ok(state)
}
