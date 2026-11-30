use super::*;
use crate::{
    commands::file::manual_import,
    imports::review::{CatalogTitles, same_conflicts},
    pipeline::nodes::duplicate_detect::canonical_title,
};

pub enum BatchAction {
    Edit(ItemId, ReviewDraft),
    Transfer(ItemId, i64),
    Reanalyze(ItemId),
    Remove(ItemId),
    Skip(ItemId),
    TrashDuplicateSource(DuplicateConfirmation),
    Discard,
}

#[derive(Debug, Clone)]
pub struct DuplicateConfirmation {
    attempt: Attempt,
    revision: u64,
    review: manual_import::DuplicateReview,
}

impl ImportBatches {
    pub async fn action(&self, batch: BatchId, action: BatchAction) -> Result<(), String> {
        let find = |id| {
            self.snapshot(batch)
                .and_then(|view| {
                    view.items
                        .iter()
                        .find(|row| row.attempt.item == id)
                        .cloned()
                })
                .ok_or_else(|| "IMPORT_ITEM_NOT_FOUND".to_string())
        };
        match action {
            BatchAction::Edit(id, draft) => self.edit(find(id)?.attempt, draft).await,
            BatchAction::Transfer(id, category) => self.transfer(find(id)?.attempt, category).await,
            BatchAction::Reanalyze(id) => self
                .restart(find(id)?.attempt)
                .map(|_| ())
                .ok_or_else(stale),
            BatchAction::Remove(id) => self
                .remove_attempt(find(id)?.attempt, false)
                .then_some(())
                .ok_or_else(stale),
            BatchAction::Skip(id) => self
                .remove_attempt(find(id)?.attempt, true)
                .then_some(())
                .ok_or_else(stale),
            BatchAction::TrashDuplicateSource(confirmation)
                if confirmation.attempt.batch == batch =>
            {
                self.trash_duplicate(confirmation).await
            }
            BatchAction::TrashDuplicateSource(_) => Err(stale()),
            BatchAction::Discard => self.discard(batch).then_some(()).ok_or_else(stale),
        }
    }

    pub async fn prepare_duplicate(
        &self,
        batch: BatchId,
        item: ItemId,
        old: i64,
    ) -> Result<DuplicateConfirmation, String> {
        let view = self
            .snapshot(batch)
            .filter(|view| !view.cancelled && !view.finished)
            .ok_or_else(stale)?;
        let row = view
            .items
            .iter()
            .find(|row| row.attempt.item == item && row.is_editable() && !row.checking_title)
            .ok_or_else(stale)?;
        let draft = row.draft.as_ref().ok_or_else(stale)?;
        if !row
            .catalog_conflicts
            .iter()
            .any(|conflict| conflict.id == old)
        {
            return Err("IMPORT_DUPLICATE_CHANGED".into());
        }
        let target = manual_import::target(&self.app, view.category).await?;
        let mut tx = self.app.pool.begin().await.map_err(|e| e.to_string())?;
        let conflicts = CatalogTitles::load(&mut tx, view.category)
            .await?
            .conflicts(&draft.display_name);
        if !same_conflicts(&row.catalog_conflicts, &conflicts) {
            drop(tx);
            self.refresh_conflicts(batch).await?;
            return Err("IMPORT_DUPLICATE_CHANGED".into());
        }
        let version = manual_import::replacement_version(&mut tx, old).await?;
        tx.commit().await.map_err(|e| e.to_string())?;
        Ok(DuplicateConfirmation {
            attempt: row.attempt,
            revision: row.draft_revision,
            review: manual_import::DuplicateReview {
                title: draft.display_name.clone(),
                old,
                digest: version.edit,
                conflicts,
                source: row.source.clone(),
                target,
            },
        })
    }

    async fn trash_duplicate(&self, confirmation: DuplicateConfirmation) -> Result<(), String> {
        let attempt = confirmation.attempt;
        if confirmation.review.target.library_id() != self.app.imports.id {
            return Err(stale());
        }
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let (batch, index) = state.active_row(attempt).ok_or_else(stale)?;
            let row = Arc::make_mut(&mut batch.items[index]);
            if !row.is_editable()
                || row.draft_revision != confirmation.revision
                || row.rules != confirmation.review.target.rules
            {
                return Err(stale());
            }
            row.state = AnalysisState::Writing;
            changes.changed(batch);
        }
        self.publish(changes);
        let imports = self.clone();
        tokio::spawn(async move {
            let result = manual_import::dispose_duplicate(&imports.app, confirmation.review).await;
            let mut changes = Changes::default();
            {
                let mut state = imports.app.imports.state.lock().unwrap();
                let Some((batch, index)) = state.row_mut(attempt) else {
                    return result;
                };
                let row = Arc::make_mut(&mut batch.items[index]);
                let source = row.source.clone();
                let release = batch.cancelled || result.is_ok();
                row.state = if result.is_ok() {
                    AnalysisState::Skipped
                } else if batch.cancelled {
                    AnalysisState::Cancelled
                } else {
                    AnalysisState::Review
                };
                row.issue = Some(match &result {
                    Ok(()) => "Source moved to Trash. The previous book was kept".into(),
                    Err(reason) => reason.clone(),
                });
                changes.changed(batch);
                if release {
                    state.claims.update(&source, None);
                    state.covers.remove(&attempt);
                    state.arbitrate(&mut changes);
                }
                state.finish_batch(attempt.batch, &mut changes);
            }
            imports.publish(changes);
            result
        })
        .await
        .map_err(|e| e.to_string())?
    }

    async fn edit(&self, attempt: Attempt, draft: ReviewDraft) -> Result<(), String> {
        self.update_draft(attempt, draft)?.await
    }

    pub fn select_replacement(&self, attempt: Attempt, old: i64) -> Result<(), String> {
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let (batch, index) = state.active_row(attempt).ok_or_else(stale)?;
            let row = Arc::make_mut(&mut batch.items[index]);
            if !row.is_editable()
                || row.checking_title
                || !row.catalog_conflicts.iter().any(|book| book.id == old)
            {
                return Err(stale());
            }
            let draft = Arc::make_mut(row.draft.as_mut().ok_or_else(stale)?);
            draft.duplicate_action = Some(ReviewAction::Replace(old));
            row.explicit_replacement = true;
            row.draft_revision += 1;
            changes.changed(batch);
        }
        self.publish(changes);
        Ok(())
    }

    /// Publish the user's edit in input order, then check catalog conflicts off the UI thread.
    pub fn update_draft(
        &self,
        attempt: Attempt,
        mut draft: ReviewDraft,
    ) -> Result<impl std::future::Future<Output = Result<(), String>> + Send + 'static + use<>, String> {
        let mut changes = Changes::default();
        let (category, draft_revision) = {
            let mut state = self.app.imports.state.lock().unwrap();
            let has_cover = state.covers.contains_key(&attempt);
            let (batch, index) = state.active_row(attempt).ok_or_else(stale)?;
            let row = Arc::make_mut(&mut batch.items[index]);
            if !row.is_editable() {
                return Err(stale());
            }
            row.draft_revision += 1;
            row.edited = true;
            if row
                .draft
                .as_ref()
                .is_some_and(|old| old.display_name != draft.display_name)
            {
                row.filename_fallback = false;
            }
            draft.duplicate_action = row
                .draft
                .as_ref()
                .filter(|old| canonical_title(&old.display_name) == canonical_title(&draft.display_name))
                .and_then(|old| old.duplicate_action);
            row.checking_title = true;
            row.missing_fields = draft.missing(&row.rules, has_cover);
            row.draft = Some(Arc::new(draft));
            row.state = AnalysisState::Review;
            row.issue = None;
            let revision = row.draft_revision;
            let category = batch.category;
            batch.recompute_conflicts();
            changes.changed(batch);
            (category, revision)
        };
        self.publish(changes);
        let imports = self.clone();
        Ok(async move { imports.check_edited_title(attempt, category, draft_revision).await })
    }

    async fn check_edited_title(
        &self,
        attempt: Attempt,
        category: i64,
        draft_revision: u64,
    ) -> Result<(), String> {
        let titles = async {
            let mut db = self.app.pool.acquire().await.map_err(|e| e.to_string())?;
            CatalogTitles::load(&mut db, category).await
        }
        .await;
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let Some((batch, index)) = state.active_row(attempt) else {
                return Ok(());
            };
            let row = Arc::make_mut(&mut batch.items[index]);
            if row.draft_revision != draft_revision || !row.is_editable() {
                return Ok(());
            }
            row.checking_title = false;
            match &titles {
                Ok(titles) => {
                    if let Some(draft) = &row.draft {
                        let conflicts = titles.conflicts(&draft.display_name);
                        row.update_catalog_conflicts(conflicts);
                    }
                }
                Err(reason) => row.issue = Some(reason.clone()),
            }
            batch.recompute_conflicts();
            changes.changed(batch);
        }
        self.publish(changes);
        titles.map(|_| ())
    }

    pub(super) fn discard(&self, batch: BatchId) -> bool {
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let Some(view) = state
                .batches
                .get(&batch)
                .filter(|view| !view.cancelled && !view.finished)
                .cloned()
            else {
                return false;
            };
            state.by_category.remove(&view.category);
            state
                .gestures
                .retain(|_, gesture| gesture.batch != batch);
            for row in &view.items {
                if row.is_terminal() || row.state == AnalysisState::Writing {
                    continue;
                }
                row.interrupt.cancel();
                if !row.analysis_running {
                    state.claims.update(&row.source, None);
                }
                state.covers.remove(&row.attempt);
                let (batch, index) = state.row_mut(row.attempt).unwrap();
                let item = Arc::make_mut(&mut batch.items[index]);
                item.state = AnalysisState::Cancelled;
            }
            let mut incoming = 0;
            for (attempt, transfer) in &state.transfers {
                if attempt.batch == batch {
                    incoming += 1;
                }
                if transfer.origin.batch == batch || attempt.batch == batch {
                    transfer.interrupt.cancel();
                }
            }
            let view = state.batch_mut(batch).unwrap();
            view.cancelled = true;
            view.pending_sources = incoming;
            changes.changed(view);
            state.arbitrate(&mut changes);
        }
        self.publish(changes);
        true
    }

    pub(super) fn remove_attempt(&self, attempt: Attempt, skipped: bool) -> bool {
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let Some((batch, index)) = state.active_row(attempt) else {
                return false;
            };
            let row = Arc::make_mut(&mut batch.items[index]);
            if row.is_terminal()
                || matches!(
                    row.state,
                    AnalysisState::Writing | AnalysisState::AwaitingWrite
                )
            {
                return false;
            }
            row.interrupt.cancel();
            let source = row.source.clone();
            let running = row.analysis_running;
            row.state = if skipped {
                AnalysisState::Skipped
            } else {
                AnalysisState::Cancelled
            };
            if !running && !skipped {
                batch.items.retain(|row| row.attempt != attempt);
            }
            batch.recompute_conflicts();
            changes.changed(batch);
            if !running {
                state.claims.update(&source, None);
            }
            state.covers.remove(&attempt);
            for transfer in state
                .transfers
                .values()
                .filter(|transfer| transfer.origin == attempt)
            {
                transfer.interrupt.cancel();
            }
            state.arbitrate(&mut changes);
            state.finish_batch(attempt.batch, &mut changes);
        }
        self.publish(changes);
        true
    }

}

pub(super) fn stale() -> String {
    "IMPORT_CONFIRMATION_STALE".into()
}

impl ItemView {
    pub fn requires_replacement_choice(&self) -> bool {
        self.explicit_replacement || self.catalog_conflicts.len() > 1
    }

    pub fn replacement_target(&self) -> Option<i64> {
        if !self.requires_replacement_choice() {
            return self.catalog_conflicts.first().map(|book| book.id);
        }
        match self.draft.as_ref()?.duplicate_action {
            Some(ReviewAction::Replace(id)) if self.catalog_conflicts.iter().any(|book| book.id == id) => Some(id),
            _ => None,
        }
    }

    pub(super) fn update_catalog_conflicts(&mut self, conflicts: Vec<CatalogConflict>) {
        if !same_conflicts(&self.catalog_conflicts, &conflicts)
            && let Some(draft) = &mut self.draft
        {
            Arc::make_mut(draft).duplicate_action = None;
        }
        self.catalog_conflicts = conflicts;
    }

    pub(super) fn is_editable(&self) -> bool {
        matches!(self.state, AnalysisState::Ready | AnalysisState::Review)
    }

    pub fn can_submit_review(&self) -> bool {
        self.is_editable() && !self.checking_title && self.missing_fields.is_empty()
            && self.draft.as_ref().is_some_and(|draft| {
                crate::commands::validation::validate_display_name(&draft.display_name).is_ok()
            })
    }

    pub(super) fn is_terminal(&self) -> bool {
        matches!(
            self.state,
            AnalysisState::Imported(_) | AnalysisState::Skipped | AnalysisState::Cancelled
        )
    }

}

impl BatchView {
    pub(super) fn recompute_conflicts(&mut self) {
        let mut counts = HashMap::new();
        for row in &self.items {
            if (row.is_editable()
                || matches!(
                    row.state,
                    AnalysisState::Writing | AnalysisState::AwaitingWrite
                ))
                && let Some(draft) = &row.draft
            {
                *counts
                    .entry(canonical_title(&draft.display_name))
                    .or_insert(0) += 1;
            }
        }
        for row in &mut self.items {
            if let Some(draft) = &row.draft
                && row.is_editable()
            {
                let key = canonical_title(&draft.display_name);
                let duplicate = !key.is_empty() && counts.get(&key).copied().unwrap_or(0) > 1;
                let state = if duplicate
                    || row.checking_title
                    || !row.catalog_conflicts.is_empty()
                    || !row.missing_fields.is_empty()
                    || row.issue.is_some()
                    || crate::commands::validation::validate_display_name(&draft.display_name)
                        .is_err()
                    || row
                        .outcomes
                        .iter()
                        .any(|node| matches!(node.status, NodeStatus::Err(_)))
                {
                    AnalysisState::Review
                } else {
                    AnalysisState::Ready
                };
                if row.state != state || row.batch_conflict != duplicate {
                    let row = Arc::make_mut(row);
                    row.state = state;
                    row.batch_conflict = duplicate;
                }
            }
        }
    }
}

impl State {
    pub(super) fn row_mut(&mut self, attempt: Attempt) -> Option<(&mut BatchView, usize)> {
        let batch = self.batch_mut(attempt.batch)?;
        let index = batch.items.iter().position(|row| row.attempt == attempt)?;
        Some((batch, index))
    }

    pub(super) fn active_row(&mut self, attempt: Attempt) -> Option<(&mut BatchView, usize)> {
        self.row_mut(attempt)
            .filter(|(batch, _)| !batch.cancelled && !batch.finished)
    }

    pub(super) fn finish_batch(&mut self, id: BatchId, changes: &mut Changes) {
        // An empty selection contributes zero sources but still has to settle.
        if self.gestures.values().any(|gesture| gesture.batch == id) {
            return;
        }
        let Some(batch) = self.batch_mut(id) else {
            return;
        };
        if batch.cancelled
            || batch.finished
            || batch.submitting
            || batch.pending_sources != 0
            || batch.items.is_empty()
            || batch
                .items
                .iter()
                .any(|row| !row.is_terminal() || row.analysis_running)
        {
            return;
        }
        batch.finished = true;
        changes.changed(batch);
        let category = batch.category;
        if self.by_category.get(&category) == Some(&id) {
            self.by_category.remove(&category);
        }
    }

    pub(super) fn target_revision(&self, category: i64, schema: &str) -> u64 {
        self.category_revisions
            .get(&category)
            .copied()
            .unwrap_or(0)
            .max(self.schema_revisions.get(schema).copied().unwrap_or(0))
    }
}
