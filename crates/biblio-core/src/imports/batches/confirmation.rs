use super::{actions::stale, *};
use crate::{
    commands::file::manual_import::{self, ImportTarget, ReviewedItem},
    imports::review::{CatalogTitles, same_conflicts},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewAction {
    Create,
    KeepBoth,
    Replace(i64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitScope {
    Ordinary,
    Reviewed(ItemId, ReviewAction),
}

#[derive(Clone)]
pub struct Confirmation {
    id: Uuid,
    batch: BatchId,
    scope: SubmitScope,
    target: ImportTarget,
    items: Arc<[ConfirmationItem]>,
    rule_revision: u64,
}

impl Confirmation {
    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn batch(&self) -> BatchId {
        self.batch
    }

    pub fn scope(&self) -> SubmitScope {
        self.scope
    }

    pub fn target(&self) -> &ImportTarget {
        &self.target
    }

    pub fn items(&self) -> &[ConfirmationItem] {
        &self.items
    }
}

#[derive(Clone)]
pub struct ConfirmationItem {
    pub item: ItemId,
    pub title: String,
    pub path: PathBuf,
    row: Arc<ItemView>,
    write_id: Uuid,
    cover: Option<Arc<StagedCover>>,
    review: manual_import::ReviewCheck,
}

impl ConfirmationItem {
    pub fn replacement(&self) -> Option<&CatalogConflict> {
        let replace = self.review.replacement.as_ref()?;
        self.review.conflicts.iter().find(|conflict| conflict.id == replace.id)
    }
}

impl ImportBatches {
    pub async fn prepare(
        &self,
        batch: BatchId,
        scope: SubmitScope,
    ) -> Result<Confirmation, String> {
        let view = self
            .snapshot(batch)
            .filter(|view| !view.cancelled && !view.finished)
            .ok_or_else(stale)?;
        let target = manual_import::target(&self.app, view.category).await?;
        let rule_revision = self
            .app
            .imports
            .target_revision(view.category, &target.rules.schema.id);
        let selected: Vec<_> = view
            .items
            .iter()
            .filter(|row| match scope {
                SubmitScope::Ordinary => row.state == AnalysisState::Ready,
                SubmitScope::Reviewed(id, _) => {
                    row.attempt.item == id && row.is_editable() && !row.checking_title
                }
            })
            .cloned()
            .collect();
        let mut items = Vec::new();
        let mut problems = Vec::new();
        let mut tx = self.app.pool.begin().await.map_err(|e| e.to_string())?;
        let titles = CatalogTitles::load(&mut tx, view.category).await?;
        for row in selected {
            let draft = row.draft.as_ref().ok_or_else(stale)?;
            let cover = self.staged_cover(row.attempt);
            let conflicts = titles.conflicts(&draft.display_name);
            if !same_conflicts(&row.catalog_conflicts, &conflicts) {
                problems.push((
                    row.attempt,
                    conflicts,
                    "The catalog conflicts changed".into(),
                ));
                continue;
            }
            draft.validate(&target.rules, cover.is_some())?;
            if row.rules != target.rules {
                return Err("IMPORT_RULES_CHANGED".into());
            }
            let action = match scope {
                SubmitScope::Ordinary => ReviewAction::Create,
                SubmitScope::Reviewed(_, action) => action,
            };
            let replacement = match action {
                ReviewAction::Create if row.batch_conflict || !conflicts.is_empty() => {
                    return Err("IMPORT_DUPLICATE".into());
                }
                ReviewAction::Replace(old) => {
                    if !conflicts.iter().any(|conflict| conflict.id == old) {
                        return Err("IMPORT_DUPLICATE_CHANGED".into());
                    }
                    Some(manual_import::replacement_version(&mut tx, old).await?)
                }
                _ => None,
            };
            items.push(ConfirmationItem {
                item: row.attempt.item,
                title: draft.display_name.clone(),
                path: row.source.path().into(),
                review: manual_import::ReviewCheck {
                    draft: draft.clone(),
                    filename_fallback: row.filename_fallback,
                    conflicts,
                    replacement,
                },
                row,
                write_id: Uuid::new_v4(),
                cover,
            });
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        let mut eligible = Vec::new();
        for item in items {
            match manual_import::check_source(&self.app, &target, &item.row.source).await {
                Ok(()) => eligible.push(item),
                Err(reason) => problems.push((item.row.attempt, item.review.conflicts, reason)),
            }
        }
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let current = state
                .batch_mut(batch)
                .filter(|current| current.version == view.version)
                .ok_or_else(stale)?;
            for (attempt, conflicts, reason) in problems {
                let row = current
                    .items
                    .iter_mut()
                    .find(|row| row.attempt == attempt)
                    .unwrap();
                let row = Arc::make_mut(row);
                if !same_conflicts(&row.catalog_conflicts, &conflicts) {
                    Arc::make_mut(row.draft.as_mut().unwrap()).duplicate_action = None;
                }
                row.catalog_conflicts = conflicts;
                row.issue = Some(reason);
                row.draft_revision += 1;
                row.state = AnalysisState::Review;
                changes.changed(current);
            }
            current.recompute_conflicts();
        }
        self.publish(changes);
        if eligible.is_empty() {
            return Err("IMPORT_NO_ELIGIBLE_ITEMS".into());
        }
        Ok(Confirmation {
            id: Uuid::new_v4(),
            batch,
            scope,
            target,
            items: eligible.into(),
            rule_revision,
        })
    }

    pub async fn submit(&self, confirmation: Confirmation) -> Result<Uuid, String> {
        if confirmation.target.library_id() != self.app.imports.id {
            return Err(stale());
        }
        {
            let state = self.app.imports.state.lock().unwrap();
            if state.accepted_confirmations.contains(&confirmation.id) {
                return Ok(confirmation.id);
            }
        }
        let _position = self.app.positions.lock().await;
        if !manual_import::target_locked(&self.app, confirmation.target.category_id)
            .await?
            .matches(&confirmation.target)
        {
            return Err("IMPORT_TARGET_CHANGED".into());
        }
        let mut tx = self.app.pool.begin().await.map_err(|e| e.to_string())?;
        let titles = CatalogTitles::load(&mut tx, confirmation.target.category_id).await?;
        for item in confirmation.items() {
            if !same_conflicts(&item.review.conflicts, &titles.conflicts(&item.title)) {
                drop(tx);
                self.refresh_conflicts(confirmation.batch).await?;
                return Err("IMPORT_DUPLICATE_CHANGED".into());
            }
        }
        tx.commit().await.map_err(|e| e.to_string())?;
        let mut changes = Changes::default();
        let reservation = {
            let mut state = self.app.imports.state.lock().unwrap();
            let current_revision = state.target_revision(
                confirmation.target.category_id,
                &confirmation.target.rules.schema.id,
            );
            if state.accepted_confirmations.contains(&confirmation.id) {
                return Ok(confirmation.id);
            }
            if state.active_confirmations.contains_key(&confirmation.batch) {
                return Err("IMPORT_CONFIRMATION_RUNNING".into());
            }
            let batch = state
                .batch_mut(confirmation.batch)
                .filter(|view| !view.cancelled && !view.finished)
                .ok_or_else(stale)?;
            if current_revision != confirmation.rule_revision
                || (confirmation.scope == SubmitScope::Ordinary
                    && batch
                        .items
                        .iter()
                        .filter(|row| row.state == AnalysisState::Ready)
                        .count()
                        != confirmation.items.len())
                || confirmation.items.iter().any(|item| {
                    !batch.items.iter().any(|row| {
                        row.attempt == item.row.attempt
                            && row.draft_revision == item.row.draft_revision
                            && !row.checking_title
                            && row.batch_conflict == item.row.batch_conflict
                            && row.is_editable()
                            && (confirmation.scope != SubmitScope::Ordinary
                                || row.state == AnalysisState::Ready)
                    })
                })
            {
                return Err(stale());
            }
            for row in &mut batch.items {
                if confirmation
                    .items
                    .iter()
                    .any(|item| item.row.attempt == row.attempt)
                {
                    Arc::make_mut(row).state = AnalysisState::AwaitingWrite;
                }
            }
            batch.submitting = true;
            changes.changed(batch);
            state
                .active_confirmations
                .insert(confirmation.batch, confirmation.id);
            state.accepted_confirmations.insert(confirmation.id);
            manual_import::reserve_confirmation(&self.app, &confirmation.target)
        };
        drop(_position);
        self.publish(changes);
        let id = confirmation.id;
        let imports = self.clone();
        tokio::spawn(async move {
            imports.write_confirmation(confirmation).await;
            drop(reservation);
        });
        Ok(id)
    }

    async fn write_confirmation(&self, confirmation: Confirmation) {
        let mut receipts = Vec::new();
        for item in confirmation.items() {
            #[cfg(test)]
            super::tests::write_boundary(&self.app, item.item, false).await;
            #[cfg(feature = "native-import-acceptance")]
            crate::imports::acceptance::wait(&self.app, "before-claim", item.row.source.path()).await;
            let mut changes = Changes::default();
            {
                let mut state = self.app.imports.state.lock().unwrap();
                let Some((batch, index)) = state.active_row(item.row.attempt) else {
                    continue;
                };
                let row = Arc::make_mut(&mut batch.items[index]);
                if row.state != AnalysisState::AwaitingWrite {
                    continue;
                }
                row.state = AnalysisState::Writing;
                changes.changed(batch);
            }
            self.publish(changes);
            #[cfg(test)]
            super::tests::write_boundary(&self.app, item.item, true).await;
            #[cfg(feature = "native-import-acceptance")]
            crate::imports::acceptance::wait(&self.app, "after-claim", item.row.source.path()).await;
            let result = self.write_item(&confirmation, item).await;
            if let Ok(receipt) = &result {
                receipts.push(receipt.clone());
            }
            let mut changes = Changes::default();
            {
                let mut state = self.app.imports.state.lock().unwrap();
                let Some((batch, index)) = state.row_mut(item.row.attempt) else {
                    continue;
                };
                let row = Arc::make_mut(&mut batch.items[index]);
                let release = batch.cancelled || result.is_ok();
                let source = row.source.clone();
                match result {
                    Ok(receipt) => {
                        row.state = AnalysisState::Imported(receipt);
                        row.submission = Some(confirmation.scope);
                        row.issue = None;
                    }
                    Err(reason) => {
                        row.submission = Some(confirmation.scope);
                        row.state = if batch.cancelled {
                            AnalysisState::Cancelled
                        } else {
                            AnalysisState::Review
                        };
                        row.issue = Some(reason);
                    }
                }
                changes.changed(batch);
                if release {
                    state.claims.update(&source, None);
                    state.covers.remove(&item.row.attempt);
                    state.arbitrate(&mut changes);
                }
            }
            self.publish(changes);
        }
        let normalization = manual_import::finish_confirmation(&self.app, &receipts)
            .await
            .err();
        let _ = self.refresh_conflicts(confirmation.batch).await;
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            if let Some(batch) = state.batch_mut(confirmation.batch) {
                batch.submitting = false;
                if let Some(reason) = normalization {
                    for row in &mut batch.items {
                        if receipts.iter().any(|receipt| matches!(&row.state, AnalysisState::Imported(result) if result.attempt == receipt.attempt)) {
                            let row = Arc::make_mut(row);
                            row.issue = Some(reason.clone());
                        }
                    }
                }
                changes.changed(batch);
            }
            state.active_confirmations.remove(&confirmation.batch);
            state.finish_batch(confirmation.batch, &mut changes);
        }
        self.publish(changes);
    }

    async fn write_item(
        &self,
        confirmation: &Confirmation,
        item: &ConfirmationItem,
    ) -> Result<Receipt, String> {
        let draft = &item.review.draft;
        let rules = target::rules_for(&self.app, confirmation.target.category_id).await?;
        if rules != *confirmation.target.rules
            || self.app.imports.target_revision(
                confirmation.target.category_id,
                &confirmation.target.rules.schema.id,
            ) != confirmation.rule_revision
        {
            return Err("IMPORT_RULES_CHANGED".into());
        }
        let cover = tokio::select! {
            biased;
            _ = item.row.interrupt.cancelled() => return Err("IMPORT_RULES_CHANGED".into()),
            cover = draft.load_cover(&rules, item.cover.clone()) => cover?,
        };
        manual_import::commit_reviewed(
            &self.app,
            &confirmation.target,
            ReviewedItem {
                attempt: item.write_id,
                confirmation: confirmation.id,
                item: item.item.0,
                source: item.row.source.clone(),
                display_name: draft.display_name.clone(),
                progress: draft.progress.clone(),
                is_favorite: false,
                tag_ids: draft.tag_ids.clone(),
                author_ids: draft.author_ids.clone(),
                metadata: draft.metadata.clone(),
                cover,
            },
            item.review.clone(),
        )
        .await
    }

    async fn refresh_conflicts(&self, batch: BatchId) -> Result<(), String> {
        let view = self.snapshot(batch).ok_or_else(stale)?;
        let mut db = self.app.pool.acquire().await.map_err(|e| e.to_string())?;
        let titles = CatalogTitles::load(&mut db, view.category).await?;
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let batch = state.batch_mut(batch).ok_or_else(stale)?;
            for row in &mut batch.items {
                if row.is_editable()
                    && view.items.iter().any(|snapshot| {
                        snapshot.attempt == row.attempt
                            && snapshot.draft_revision == row.draft_revision
                    })
                    && let Some(draft) = &row.draft
                {
                    let conflicts = titles.conflicts(&draft.display_name);
                    if !same_conflicts(&row.catalog_conflicts, &conflicts) {
                        let row = Arc::make_mut(row);
                        Arc::make_mut(row.draft.as_mut().unwrap()).duplicate_action = None;
                        row.catalog_conflicts = conflicts;
                    }
                }
            }
            batch.recompute_conflicts();
            changes.changed(batch);
        }
        self.publish(changes);
        Ok(())
    }
}
