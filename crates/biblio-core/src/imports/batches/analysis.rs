use super::{actions::stale, *};
use crate::{commands::file::folder_import::scan_for_target, imports::review::CatalogTitles};

pub(super) struct Transfer {
    pub(super) origin: Attempt,
    pub(super) category: i64,
    pub(super) interrupt: CancellationToken,
    pub(super) target: Option<ValidatedTarget>,
}

pub(super) struct ValidatedTarget {
    pub(super) entry: EntryTarget,
    source: SourceCandidate,
}

impl ImportBatches {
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

    pub(super) async fn transfer(&self, attempt: Attempt, category: i64) -> Result<(), String> {
        let (row, next) = {
            let mut changes = Changes::default();
            let request = {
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
                let destination = state.ensure_batch(category);
                let view = state.batch_mut(destination).unwrap();
                view.pending_sources += 1;
                changes.changed(view);
                let next = Attempt {
                    batch: destination,
                    item: attempt.item,
                    revision: attempt.revision + 1,
                };
                state.transfers.insert(
                    next,
                    Transfer {
                        origin: attempt,
                        category,
                        interrupt: snapshot.interrupt.clone(),
                        target: None,
                    },
                );
                (snapshot, next)
            };
            self.publish(changes);
            request
        };
        let imports = self.clone();
        tokio::spawn(async move {
            let result = imports.start_transfer(row, category, next, true).await;
            if let Err(reason) = &result {
                imports.app.stop_transfer(next, reason.clone());
            }
            result
        })
        .await
        .map_err(|error| error.to_string())?
    }

    async fn start_transfer(
        &self,
        origin: Arc<ItemView>,
        category: i64,
        attempt: Attempt,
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
        let (target, mode) = tokio::select! {
            biased;
            _ = origin.interrupt.cancelled(), if moving => return Err("Transfer was cancelled".into()),
            result = target::capture(&self.app, category) => result?,
        };
        #[cfg(test)]
        let before_scan = self.app.test_transfer_scan.lock().unwrap().take();
        // Dropping a blocking scan's future does not stop the worker. Keep the
        // original claim until the scan has actually finished using the source.
        let mut scanned = scan_for_target(
            vec![origin.source.path().into()],
            &target.rules.schema,
            target.storage.clone(),
            mode,
            Some(target.storage_identity),
            #[cfg(test)]
            before_scan,
        )
        .await?;
        if moving && origin.interrupt.is_cancelled() {
            return Err("Transfer was cancelled".into());
        }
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
                let transfer = state.transfers.get_mut(&attempt).ok_or_else(stale)?;
                if transfer.interrupt.is_cancelled() {
                    return Err("Transfer was cancelled".into());
                }
                transfer.target = Some(ValidatedTarget {
                    entry: target.clone(),
                    source: source.clone(),
                });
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

impl ItemView {
    fn apply_analysis(&mut self, analysis: AnalysisResult, conflicts: Vec<CatalogConflict>) {
        let had_edits = self.edited;
        let suggested = analysis.prepared.as_ref().map(ReviewDraft::from);
        if !had_edits || self.draft.is_none() {
            self.draft = suggested.map(Arc::new);
            self.filename_fallback = analysis.filename_fallback;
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
        self.update_catalog_conflicts(conflicts);
        self.issue = None;
    }
}

impl ServiceState {
    pub(crate) async fn analysis_finished(&self, attempt: Attempt, mut analysis: AnalysisResult) {
        let context = {
            let state = self.imports.state.lock().unwrap();
            if let Some(transfer) = state.transfers.get(&attempt) {
                Some((transfer.category, transfer.origin))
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
            if let Some(transfer) = state.take_transfer(attempt, &mut changes) {
                if let Some(target) = transfer.target
                    && !transfer.interrupt.is_cancelled()
                    && state.target_revision(category, &target.entry.rules.schema.id)
                        == target.entry.rule_revision
                    && matches!(analysis.state, AnalysisState::Ready | AnalysisState::Review)
                {
                    if state.accept_transfer(
                        attempt,
                        transfer.origin,
                        target,
                        analysis,
                        conflicts,
                        &mut changes,
                    ) && let Some(cover) = cover
                    {
                        state.covers.insert(attempt, Arc::new(cover));
                    }
                } else {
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
                    state.restore_transfer(transfer.origin, reason, false, &mut changes);
                }
                state.finish_batch(attempt.batch, &mut changes);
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
        self.stop_transfer(attempt, "Transfer or reanalysis was cancelled".into());
    }

    fn stop_transfer(&self, attempt: Attempt, reason: String) {
        let mut changes = Changes::default();
        {
            let mut state = self.imports.state.lock().unwrap();
            if let Some(transfer) = state.take_transfer(attempt, &mut changes) {
                state.restore_transfer(transfer.origin, reason, false, &mut changes);
                state.finish_batch(attempt.batch, &mut changes);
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
    fn take_transfer(&mut self, attempt: Attempt, changes: &mut Changes) -> Option<Transfer> {
        let transfer = self.transfers.remove(&attempt)?;
        let view = self
            .batch_mut(attempt.batch)
            .expect("incoming transfer retains its batch");
        view.pending_sources -= 1;
        changes.changed(view);
        Some(transfer)
    }

    fn accept_transfer(
        &mut self,
        attempt: Attempt,
        origin_attempt: Attempt,
        target: ValidatedTarget,
        analysis: AnalysisResult,
        conflicts: Vec<CatalogConflict>,
        changes: &mut Changes,
    ) -> bool {
        let Some((origin, index)) = self.active_row(origin_attempt) else {
            self.stop_analysis(origin_attempt, changes);
            return false;
        };
        if origin.items[index].state != AnalysisState::Transferring {
            self.stop_analysis(origin_attempt, changes);
            return false;
        }
        let mut row = (*origin.items.remove(index)).clone();
        origin.recompute_conflicts();
        changes.changed(origin);
        self.covers.remove(&origin_attempt);
        self.claims.update(&row.source, None);
        row.attempt = attempt;
        row.rules = target.entry.rules;
        row.source = target.source;
        row.interrupt = CancellationToken::new();
        row.draft_revision = 0;
        row.edited = false;
        row.explicit_replacement = false;
        row.apply_analysis(analysis, conflicts);
        self.claims.update(&row.source, Some(attempt.batch));
        let batch = self.batch_mut(attempt.batch).unwrap();
        batch.items.push(Arc::new(row));
        batch.recompute_conflicts();
        changes.changed(batch);
        self.finish_batch(origin_attempt.batch, changes);
        true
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
                row.interrupt = CancellationToken::new();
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
        self.finish_batch(attempt.batch, changes);
    }
}
