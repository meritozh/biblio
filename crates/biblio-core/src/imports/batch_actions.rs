use super::*;
use crate::{
    commands::file::manual_import::{self, ImportTarget, ReviewedItem},
    imports::review::{CatalogTitles, same_conflicts},
    pipeline::nodes::duplicate_detect::canonical_title,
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

pub(super) struct Transfer {
    pub(super) origin: Attempt,
    pub(super) target: EntryTarget,
    pub(super) interrupt: CancellationToken,
    source: SourceCandidate,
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
                state.finish_batch(attempt.batch);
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

    /// Publish the user's edit in input order, then check catalog conflicts off the UI thread.
    pub fn update_draft(
        &self,
        attempt: Attempt,
        draft: ReviewDraft,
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
                    if let Some(draft) = &mut row.draft {
                        let conflicts = titles.conflicts(&draft.display_name);
                        if !same_conflicts(&row.catalog_conflicts, &conflicts) {
                            Arc::make_mut(draft).duplicate_action = None;
                        }
                        row.catalog_conflicts = conflicts;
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
            state.finish_batch(confirmation.batch);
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
                .retain(|_, gesture| gesture.target.category != view.category);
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
            for transfer in state.transfers.values() {
                if transfer.origin.batch == batch || transfer.target.category == view.category {
                    transfer.interrupt.cancel();
                }
            }
            let view = state.batch_mut(batch).unwrap();
            view.cancelled = true;
            view.pending_sources = 0;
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
            state.finish_batch(attempt.batch);
        }
        self.publish(changes);
        true
    }

    pub(super) fn restart(&self, attempt: Attempt) -> Option<Attempt> {
        let row = self
            .snapshot(attempt.batch)?
            .items
            .iter()
            .find(|row| {
                row.attempt == attempt
                    && (row.is_editable()
                        || matches!(
                            row.state,
                            AnalysisState::Failed
                                | AnalysisState::NeedsAnalysis
                                | AnalysisState::Queued
                                | AnalysisState::Analyzing(_)
                        ))
            })?
            .clone();
        let category = self.snapshot(attempt.batch)?.category;
        let next = Attempt {
            revision: attempt.revision + 1,
            ..attempt
        };
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let (batch, index) = state.active_row(attempt)?;
            let current = Arc::make_mut(&mut batch.items[index]);
            if !current.is_editable()
                && !matches!(
                    current.state,
                    AnalysisState::Failed
                        | AnalysisState::NeedsAnalysis
                        | AnalysisState::Queued
                        | AnalysisState::Analyzing(_)
                )
            {
                return None;
            }
            current.interrupt.cancel();
            current.state = AnalysisState::Transferring;
            current.analysis_running = true;
            changes.changed(batch);
        }
        self.publish(changes);
        let imports = self.clone();
        tokio::spawn(async move {
            if row.analysis_running {
                row.analysis_done.cancelled().await;
            }
            let result = imports
                .start_transfer(row.clone(), category, next, false)
                .await;
            if let Err(reason) = result {
                imports.app.transfer_failed(attempt, reason, true);
            }
        });
        Some(next)
    }

    async fn transfer(&self, attempt: Attempt, category: i64) -> Result<(), String> {
        let row = {
            let mut changes = Changes::default();
            let row = {
                let mut state = self.app.imports.state.lock().unwrap();
                let (batch, index) = state.active_row(attempt).ok_or_else(stale)?;
                let row = Arc::make_mut(&mut batch.items[index]);
                if !row.is_editable() || category == batch.category {
                    return Err(stale());
                }
                row.state = AnalysisState::Transferring;
                row.analysis_running = true;
                row.interrupt = CancellationToken::new();
                let snapshot = Arc::new(row.clone());
                changes.changed(batch);
                snapshot
            };
            self.publish(changes);
            row
        };
        let result = self
            .start_transfer(
                row,
                category,
                Attempt {
                    batch: BatchId(Uuid::nil()),
                    item: attempt.item,
                    revision: attempt.revision + 1,
                },
                true,
            )
            .await;
        if let Err(reason) = &result {
            self.app.transfer_failed(attempt, reason.clone(), false);
        }
        result
    }

    async fn start_transfer(
        &self,
        origin: Arc<ItemView>,
        category: i64,
        mut attempt: Attempt,
        moving: bool,
    ) -> Result<(), String> {
        {
            let mut state = self.app.imports.state.lock().unwrap();
            let (batch, index) = state.active_row(origin.attempt).ok_or_else(stale)?;
            let row = Arc::make_mut(&mut batch.items[index]);
            if row.state != AnalysisState::Transferring {
                return Err(stale());
            }
            row.analysis_running = true;
        }
        let (target, mode) = target::capture(&self.app, category).await?;
        let mut scanned = scan_for_target(
            vec![origin.source.path().into()],
            &target.rules.schema,
            target.storage.clone(),
            mode,
            Some(target.storage_identity),
        )
        .await?;
        let source = scanned
            .pop()
            .and_then(|scan| {
                scan.candidates.into_iter().find(|source| {
                    source.identity() == origin.source.identity()
                        && source.entry_path() == origin.source.entry_path()
                })
            })
            .ok_or_else(|| "The source is no longer accepted by the target schema".to_string())?;
        let mut changes = Changes::default();
        {
            let mut state = self.app.imports.state.lock().unwrap();
            if state.target_revision(category, &target.rules.schema.id) != target.rule_revision {
                return Err("IMPORT_RULES_CHANGED".into());
            }
            let (batch, index) = state.active_row(origin.attempt).ok_or_else(stale)?;
            let row = Arc::make_mut(&mut batch.items[index]);
            if row.state != AnalysisState::Transferring {
                return Err(stale());
            }
            let interrupt = if moving {
                row.interrupt.clone()
            } else {
                CancellationToken::new()
            };
            let done = CancellationToken::new();
            let parent_authors = crate::commands::processing::scanned_parent_authors(
                std::slice::from_ref(&source),
                &target.rules,
            )
            .remove(source.path())
            .unwrap_or_default();
            if moving {
                attempt.batch = state.ensure_batch(category);
                state.transfers.insert(
                    attempt,
                    Transfer {
                        origin: origin.attempt,
                        target: target.clone(),
                        interrupt: interrupt.clone(),
                        source: source.clone(),
                    },
                );
            } else {
                row.attempt = attempt;
                row.state = AnalysisState::Queued;
                row.issue = None;
                row.rules = target.rules.clone();
                row.source = source.clone();
                row.interrupt = interrupt.clone();
                row.analysis_done = done.clone();
                row.parent_authors = parent_authors.clone();
                changes.changed(batch);
                state.claims.update(&origin.source, None);
                state.claims.update(&source, Some(attempt.batch));
                state.covers.remove(&origin.attempt);
            }
            changes.jobs.push(AnalysisJob {
                attempt,
                source,
                rules: target.rules,
                category,
                parent_authors,
                interrupt,
                done,
            });
        }
        self.publish(changes);
        Ok(())
    }
}

fn stale() -> String {
    "IMPORT_CONFIRMATION_STALE".into()
}

impl ItemView {
    fn is_editable(&self) -> bool {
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

    fn apply_analysis(&mut self, analysis: AnalysisResult, conflicts: Vec<CatalogConflict>) {
        let had_edits = self.edited;
        let suggested = analysis.prepared.as_ref().map(ReviewDraft::from);
        if !had_edits || self.draft.is_none() {
            self.draft = suggested.map(Arc::new);
        }
        self.state = analysis.state;
        self.analysis_running = false;
        self.checking_title = false;
        self.prepared = analysis.prepared;
        self.outcomes = analysis.outcomes;
        self.missing_fields = self
            .draft
            .as_ref()
            .map_or(analysis.missing_fields, |draft| {
                draft.missing(&self.rules, analysis.cover.is_some())
            });
        self.catalog_conflicts = conflicts;
        self.issue = None;
    }
}

impl BatchView {
    fn recompute_conflicts(&mut self) {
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
    fn row_mut(&mut self, attempt: Attempt) -> Option<(&mut BatchView, usize)> {
        let batch = self.batch_mut(attempt.batch)?;
        let index = batch.items.iter().position(|row| row.attempt == attempt)?;
        Some((batch, index))
    }

    fn active_row(&mut self, attempt: Attempt) -> Option<(&mut BatchView, usize)> {
        self.row_mut(attempt)
            .filter(|(batch, _)| !batch.cancelled && !batch.finished)
    }

    fn finish_batch(&mut self, id: BatchId) {
        let Some(batch) = self.batch_mut(id) else {
            return;
        };
        if batch.cancelled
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

impl ServiceState {
    pub(crate) async fn analysis_finished(&self, attempt: Attempt, mut analysis: AnalysisResult) {
        let context = {
            let state = self.imports.state.lock().unwrap();
            if let Some(transfer) = state.transfers.get(&attempt) {
                Some((transfer.target.category, transfer.origin))
            } else {
                state
                    .batches
                    .get(&attempt.batch)
                    .map(|batch| (batch.category, attempt))
            }
        };
        let Some((category, origin)) = context else {
            return;
        };
        let conflicts = if let Some(prepared) = &analysis.prepared {
            match self.pool.acquire().await {
                Ok(mut connection) => match CatalogTitles::load(&mut connection, category).await {
                    Ok(titles) => {
                        let title = {
                            let state = self.imports.state.lock().unwrap();
                            state
                                .batches
                                .get(&origin.batch)
                                .and_then(|batch| {
                                    batch.items.iter().find(|row| row.attempt == origin)
                                })
                                .filter(|row| row.edited && origin.batch == attempt.batch)
                                .and_then(|row| {
                                    row.draft.as_ref().map(|draft| draft.display_name.clone())
                                })
                        };
                        titles.conflicts(title.as_deref().unwrap_or(&prepared.display_name))
                    }
                    Err(error) => {
                        analysis.state = AnalysisState::Failed;
                        analysis.prepared = None;
                        analysis.outcomes.push(NodeOutcome {
                            name: "Catalog",
                            step: "duplicate",
                            input: InputVariant::Text,
                            status: NodeStatus::Blocking(error),
                        });
                        Vec::new()
                    }
                },
                Err(_) => {
                    analysis.state = AnalysisState::Failed;
                    analysis.prepared = None;
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        };
        let cover = analysis.cover.clone();
        let mut changes = Changes::default();
        {
            let mut state = self.imports.state.lock().unwrap();
            if let Some(transfer) = state.transfers.remove(&attempt) {
                if transfer.interrupt.is_cancelled()
                    || state.target_revision(category, &transfer.target.rules.schema.id)
                        != transfer.target.rule_revision
                    || !matches!(analysis.state, AnalysisState::Ready | AnalysisState::Review)
                {
                    let reason = analysis
                        .outcomes
                        .iter()
                        .find_map(|outcome| match &outcome.status {
                            NodeStatus::Blocking(reason) => Some(reason.clone()),
                            _ => None,
                        })
                        .unwrap_or_else(|| {
                            "Transfer or reanalysis did not finish under the target rules".into()
                        });
                    state.restore_transfer(
                        transfer.origin,
                        reason,
                        transfer.origin.batch == attempt.batch,
                        &mut changes,
                    );
                } else {
                    state.accept_transfer(attempt, transfer, analysis, conflicts, &mut changes);
                    if let Some(cover) = cover {
                        state.covers.insert(attempt, Arc::new(cover));
                    }
                }
            } else if let Some((batch, index)) = state.row_mut(attempt) {
                let row = Arc::make_mut(&mut batch.items[index]);
                if row.accepts_update(attempt) {
                    row.apply_analysis(analysis, conflicts);
                    batch.recompute_conflicts();
                    changes.changed(batch);
                    if let Some(cover) = cover {
                        state.covers.insert(attempt, Arc::new(cover));
                    }
                } else {
                    state.stop_analysis(attempt, &mut changes);
                }
            }
        }
        self.emit_changes(changes);
    }

    pub(crate) fn analysis_stopped(&self, attempt: Attempt) {
        let mut changes = Changes::default();
        {
            let mut state = self.imports.state.lock().unwrap();
            if let Some(transfer) = state.transfers.remove(&attempt) {
                state.restore_transfer(
                    transfer.origin,
                    "Transfer or reanalysis was cancelled".into(),
                    transfer.origin.batch == attempt.batch,
                    &mut changes,
                );
            } else {
                state.stop_analysis(attempt, &mut changes);
            }
        }
        self.emit_changes(changes);
    }

    fn transfer_failed(&self, attempt: Attempt, reason: String, reanalyze: bool) {
        let mut changes = Changes::default();
        {
            let mut state = self.imports.state.lock().unwrap();
            state.restore_transfer(attempt, reason, reanalyze, &mut changes);
        }
        self.emit_changes(changes);
    }

    fn emit_changes(&self, changes: Changes) {
        for (batch, version) in changes.versions {
            let _ = self.emit("import-batch-changed", BatchChanged { batch, version });
        }
        debug_assert!(changes.jobs.is_empty());
    }
}

impl State {
    fn accept_transfer(
        &mut self,
        attempt: Attempt,
        transfer: Transfer,
        analysis: AnalysisResult,
        conflicts: Vec<CatalogConflict>,
        changes: &mut Changes,
    ) {
        let Some((origin, index)) = self.active_row(transfer.origin) else {
            self.stop_analysis(transfer.origin, changes);
            return;
        };
        if origin.items[index].state != AnalysisState::Transferring {
            self.stop_analysis(transfer.origin, changes);
            return;
        }
        let mut row = (*origin.items.remove(index)).clone();
        origin.recompute_conflicts();
        changes.changed(origin);
        self.covers.remove(&transfer.origin);
        self.claims.update(&row.source, None);
        row.attempt = attempt;
        row.rules = transfer.target.rules;
        row.source = transfer.source;
        row.interrupt = CancellationToken::new();
        if attempt.batch != transfer.origin.batch {
            row.draft_revision = 0;
            row.edited = false;
        }
        row.apply_analysis(analysis, conflicts);
        self.claims.update(&row.source, Some(attempt.batch));
        let batch = self.batch_mut(attempt.batch).unwrap();
        batch.items.push(Arc::new(row));
        batch.recompute_conflicts();
        changes.changed(batch);
        self.finish_batch(transfer.origin.batch);
    }

    fn restore_transfer(
        &mut self,
        attempt: Attempt,
        reason: String,
        reanalysis: bool,
        changes: &mut Changes,
    ) {
        if let Some((batch, index)) = self.active_row(attempt)
            && batch.items[index].state == AnalysisState::Transferring
        {
            let row = Arc::make_mut(&mut batch.items[index]);
            row.state = if reanalysis {
                AnalysisState::NeedsAnalysis
            } else {
                AnalysisState::Review
            };
            row.issue = Some(reason);
            changes.changed(batch);
        }
        self.stop_analysis(attempt, changes);
    }

    fn stop_analysis(&mut self, attempt: Attempt, changes: &mut Changes) {
        let Some((batch, index)) = self.row_mut(attempt) else {
            return;
        };
        let row = Arc::make_mut(&mut batch.items[index]);
        if row.state == AnalysisState::Transferring {
            return;
        }
        let was_running = row.analysis_running;
        row.analysis_running = false;
        let source = (was_running && row.is_terminal()).then(|| row.source.clone());
        let removed = row.state == AnalysisState::Cancelled && !batch.cancelled;
        if removed {
            batch.items.remove(index);
        }
        changes.changed(batch);
        if let Some(source) = source {
            self.claims.update(&source, None);
        }
        // Jobs released from gestures need the normal Library publisher.
        self.finish_batch(attempt.batch);
    }
}
