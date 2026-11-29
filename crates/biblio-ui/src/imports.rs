pub(crate) mod entry;
mod review;

use std::sync::Arc;

use crate::{
    app::{App, Page, run_service},
    ui::*,
};
use biblio_core::{
    commands::{
        category::category_list,
        file::{
            folder_import::{ImportMode, ScanSkipReason},
            manual_import,
        },
    },
    imports::batches::{
        AnalysisState, BatchAction, BatchId, BatchView, Confirmation, ItemView, SourceFeedback,
        SubmitScope,
    },
};
use nsh_core::prelude::*;

pub fn screen(app: App) -> AnyElement {
    let entry = app.import_entry;
    let batches = app.db().imports();
    let batch_id = computed(move || {
        entry.changes.get();
        let category = app.category.get()?;
        batches
            .active_batch(category)
            .or_else(|| entry.last_batches.with(|map| map.get(&category).copied()))
    });
    let batches = app.db().imports();
    let snapshot = signal_with(None::<Arc<BatchView>>, SignalEquals::Never);
    effect(move || {
        entry.changes.get();
        let next = batch_id.get().and_then(|id| batches.snapshot(id));
        let changed = snapshot.with_untracked(|current| match (current, &next) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        });
        if changed {
            snapshot.set(next);
        }
    });
    let categories = app.resource(move || {
        app.revision.get();
        category_list(app.db())
    });
    let picker = dynamic(move || {
        let Some(data) = categories.get() else {
            return caption("Loading categories…").into_element();
        };
        let categories = match data.as_ref() {
            Ok(categories) => categories,
            Err(e) => return notice(e).into_element(),
        };
        entry.changes.get();
        let batches = app.db().imports().summaries();
        let choices = categories
            .iter()
            .map(|category| {
                let pending = batches
                    .iter()
                    .filter(|batch| {
                        batch.category == category.id && !batch.finished && !batch.cancelled
                    })
                    .map(|batch| {
                        batch.pending_sources
                            + batch.analyzing
                            + batch.ready
                            + batch.review
                            + batch.writing
                    })
                    .sum::<usize>();
                let name = if pending > 0 {
                    format!("{} · {pending} pending", category.name)
                } else {
                    category.name.clone()
                };
                (category.id.to_string(), name)
            })
            .collect();
        setting(
            "Category",
            Some("Sources are analyzed with this category's schema."),
            select(
                "Import category",
                choices,
                move || app.category.get().map(|id| id.to_string()),
                move |id| {
                    if let Ok(id) = id.parse() {
                        app.import_entry.next_intent();
                        app.import_entry.error.set(String::new());
                        app.import_entry.checking.set(false);
                        app.category.set(Some(id));
                    }
                },
            ),
        )
        .into_element()
    });

    let current = computed(move || {
        let snapshot = snapshot.get()?;
        let id = entry
            .selected
            .with(|selected| selected.get(&snapshot.id).copied());
        let inspectable = |item: &&Arc<ItemView>| {
            !matches!(
                item.state,
                AnalysisState::Skipped | AnalysisState::Cancelled
            )
        };
        let row =
            snapshot
                .items
                .iter()
                .filter(inspectable)
                .find(|row| Some(row.attempt.item) == id)
                .or_else(|| {
                    snapshot.items.iter().filter(inspectable).find(|row| {
                        matches!(row.state, AnalysisState::Ready | AnalysisState::Review)
                    })
                })
                .or_else(|| snapshot.items.iter().find(inspectable))?;
        Some(row.attempt.item)
    });
    // A progress update or an appended source must not remount the active editor.
    let editor = computed(move || {
        let id = current.get()?;
        let snapshot = snapshot.get()?;
        let row = snapshot.items.iter().find(|row| row.attempt.item == id)?;
        matches!(row.state, AnalysisState::Ready | AnalysisState::Review).then_some(row.attempt)
    });
    effect(move || {
        if let Some(attempt) = editor.get()
            && entry
                .selected
                .with_untracked(|selected| selected.get(&attempt.batch) != Some(&attempt.item))
        {
            entry.selected.update(|selected| {
                selected.insert(attempt.batch, attempt.item);
            });
        }
    });
    let confirmation = ConfirmImport::new();
    let form = dynamic(move || {
        let Some(attempt) = editor.get() else {
            return view().into_element();
        };
        untracked(|| {
            let Some(item) = snapshot.get_untracked().and_then(|batch| {
                batch
                    .items
                    .iter()
                    .find(|row| row.attempt == attempt)
                    .cloned()
            }) else {
                return view().into_element();
            };
            review::screen(app, snapshot, item, confirmation)
        })
    });

    let completed = computed(move || {
        let batch = snapshot.get()?;
        let mut count = 0;
        let mut ordinary = batch.feedback.is_empty();
        if batch.finished {
            for row in &batch.items {
                match &row.state {
                    AnalysisState::Imported(receipt) => {
                        count += 1;
                        ordinary &= receipt.warning.is_none()
                            && receipt.source_retained.is_none()
                            && row.submission == Some(SubmitScope::Ordinary)
                            && row.issue.is_none();
                    }
                    _ => ordinary = false,
                }
            }
        }
        Some((batch.id, batch.category, count, ordinary))
    });
    let seen = stored(None);
    effect(move || {
        let Some((batch, category, count, ordinary)) = completed.get() else {
            return;
        };
        let previous = seen.with(|last| last.replace((batch, count)));
        if count == 0 || previous != Some((batch, 0)) {
            return;
        }
        untracked(|| {
            app.message.set(if count == 1 {
                "Imported".into()
            } else {
                format!("Imported {count} files")
            });
            if ordinary
                && app.page.get_untracked() == Page::Import
                && app.category.get_untracked() == Some(category)
            {
                app.open_shelf(Some(category));
            }
        });
    });

    let dragging = signal(false);
    let drop_area = view()
        .items_center()
        .justify_center()
        .gap_3()
        .py_6()
        .px_4()
        .border_1()
        .rounded(px(RADIUS))
        .transition_colors()
        .duration(tween(INSTANT))
        .style_with(move |s| if dragging.get() { s } else { s.border_dashed() })
        .border_color(move || if dragging.get() { accent() } else { keyline() })
        .bg(move || if dragging.get() { tint() } else { clear() })
        .child(subheading("Drop files or folders here").text_center())
        .child(
            wrap()
                .gap_2()
                .child(button("Choose files", move || {
                    entry::begin_import(app, entry::SourceAction::Files)
                }))
                .child(button("Choose folders", move || {
                    entry::begin_import(app, entry::SourceAction::Folders)
                })),
        );
    let rows = dynamic(move || {
        let Some(batch) = snapshot.get() else {
            return view().into_element();
        };
        let mut rows = view().gap_2();
        if batch.pending_sources > 0 {
            rows = rows.child(caption(format!(
                "{} sources scanning",
                batch.pending_sources
            )));
        }
        let batch_id = batch.id;
        for item in &batch.items {
            let id = item.attempt.item;
            let name = item
                .source
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy();
            let status = row_status(item);
            let path = item.source.path().display().to_string();
            rows = rows.child(
                row()
                    .gap_2()
                    .child(
                        control(
                            format!("{name} · {status}"),
                            Variant::Ghost,
                            ButtonSize::Md,
                            None,
                            move || {
                                entry.selected.update(|selected| {
                                    selected.insert(batch_id, id);
                                });
                            },
                        )
                        .selected(move || current.get() == Some(id))
                        .bg(move || {
                            if current.get() == Some(id) {
                                tint()
                            } else {
                                clear()
                            }
                        }),
                    )
                    .child(caption(path).selectable(true).number_of_lines(1).flex_1())
                    .child(when(move || current.get() == Some(id), {
                        let batch = batch.id;
                        let state = item.state.clone();
                        move || {
                            let mut buttons = row().gap_2();
                            if matches!(state, AnalysisState::NeedsAnalysis | AnalysisState::Failed)
                            {
                                buttons = buttons.child(small("Re-analyze", move || {
                                    batch_action(app, batch, BatchAction::Reanalyze(id));
                                }));
                            }
                            if !matches!(state, AnalysisState::Imported(_) | AnalysisState::Writing)
                            {
                                buttons = buttons.child(small("Remove source", move || {
                                    batch_action(app, batch, BatchAction::Remove(id));
                                }));
                            }
                            buttons
                        }
                    })),
            );
            if let Some(issue) = &item.issue {
                rows = rows.child(caption(issue.clone()));
            }
        }
        for feedback in &batch.feedback {
            match feedback {
                SourceFeedback::Skipped(skip) => {
                    rows = rows.child(notice(format!(
                        "{} · {}",
                        skip.path.display(),
                        skip_reason(&skip.reason)
                    )))
                }
                SourceFeedback::Held { path, category, .. } => {
                    let category = categories
                        .get()
                        .as_deref()
                        .and_then(|data| data.as_ref().ok())
                        .and_then(|list| list.iter().find(|c| c.id == *category))
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| category.to_string());
                    rows = rows.child(notice(format!(
                        "{} · Already in the {category} batch",
                        path.display()
                    )));
                }
            }
        }
        rows.into_element()
    });
    let write_destination = app.resource(move || {
        app.revision.get();
        let db = app.db();
        let category = app.category.get();
        async move {
            match category {
                Some(category) => manual_import::target(&db, category).await.map(Some),
                None => Ok(None),
            }
        }
    });
    let destination = dynamic(move || {
        if !snapshot.with(|batch| {
            batch
                .as_ref()
                .is_some_and(|batch| !batch.finished && !batch.cancelled)
        }) {
            return view().into_element();
        }
        let Some(result) = write_destination.get() else {
            return view().into_element();
        };
        match result.as_ref() {
            Ok(Some(target)) if Some(target.category_id) == app.category.get() => view()
                .gap_1()
                .child(label(target.category_name.clone()))
                .child(caption(target.directory.display().to_string()).selectable(true))
                .child(caption(import_mode(target.mode)))
                .into_element(),
            Ok(_) => view().into_element(),
            Err(error) => notice(error).into_element(),
        }
    });
    let controls = dynamic(move || {
        let Some(batch) = snapshot.get() else {
            return view().into_element();
        };
        if batch.finished || batch.cancelled {
            return view().into_element();
        }
        let id = batch.id;
        let count = batch
            .items
            .iter()
            .filter(|item| item.state == AnalysisState::Ready)
            .count() as i64;
        let mut actions = wrap().gap_2();
        if count > 0 {
            actions = actions.child(primary(
                format!("Import {}", counted(count, "file", "files")),
                move || confirmation.prepare(app, id, SubmitScope::Ordinary),
            ));
        }
        actions
            .child(confirm(
                "Discard import batch",
                "Discard this import batch?",
                "Analysis and any imports that have not started will stop.",
                false,
                move || batch_action(app, id, BatchAction::Discard),
            ))
            .into_element()
    });
    let header = page_header(
        Icon::Import,
        "Add files",
        Some(
            count_caption(move || {
                snapshot.get().map_or(String::new(), |batch| {
                    counted(batch.items.len() as i64, "file", "files")
                })
            })
            .into_element(),
        ),
        None,
    );
    page(
        header,
        page_scroll(
            760.,
            view()
                .gap_4()
                .child(entry::feedback(app))
                .child(picker)
                .child(drop_area)
                .child(rows)
                .child(form)
                .child(destination)
                .child(controls)
                .child(confirmation.dialog(app)),
        ),
    )
    .on_file_drag_enter(move |_: &()| dragging.set(true))
    .on_file_drag_leave(move |_: &()| dragging.set(false))
    .on_file_drop(move |e: &FileDropEvent| {
        dragging.set(false);
        entry::drop_urls(app, &e.uris);
    })
    .into_element()
}

fn import_mode(mode: ImportMode) -> &'static str {
    match mode {
        ImportMode::Copy => "Copy · Keep the source files",
        ImportMode::Move => "Move · Remove the source files after successful import",
    }
}

fn row_status(item: &ItemView) -> &str {
    match &item.state {
        AnalysisState::Queued => "Queued",
        AnalysisState::Analyzing(_) => "Analyzing",
        AnalysisState::Ready => "Ready for review",
        AnalysisState::Review if item.batch_conflict || !item.catalog_conflicts.is_empty() => {
            "Possible duplicate"
        }
        AnalysisState::Review => "Needs review",
        AnalysisState::Failed => "Analysis failed",
        AnalysisState::NeedsAnalysis => "Re-analyze",
        AnalysisState::Transferring => "Checking target category",
        AnalysisState::AwaitingWrite => "Waiting to import",
        AnalysisState::Writing => "Importing",
        AnalysisState::Imported(_) => "Imported",
        AnalysisState::Cancelled => "Cancelled",
        AnalysisState::Skipped => "Skipped",
    }
}

fn skip_reason(reason: &ScanSkipReason) -> String {
    match reason {
        ScanSkipReason::Missing => "Source unavailable".into(),
        ScanSkipReason::ReadFailed(reason) => reason.clone(),
        ScanSkipReason::EmptyDirectory => "No importable files in this folder".into(),
        ScanSkipReason::UnsupportedFormat => "Format unavailable for this category".into(),
        ScanSkipReason::DirectoryLink => "Choose the original folder".into(),
        ScanSkipReason::FileLinkRequiresCopy => "Choose the original file or use Copy".into(),
        ScanSkipReason::ArchiveMemberLink => "Linked file omitted from archive".into(),
        ScanSkipReason::InsideStorage => "Source is already inside storage".into(),
        ScanSkipReason::ContainsStorage => "Source contains the storage folder".into(),
        ScanSkipReason::CoveredByDirectory(path) => format!("Included in {}", path.display()),
    }
}

fn batch_action(app: App, batch: BatchId, action: BatchAction) {
    let imports = app.db().imports();
    let task = run_service(async move { imports.action(batch, action).await });
    app.owner.run(|| {
        spawn(async move {
            if let Ok(Err(error)) = task.await {
                app.import_entry.error.set(error);
            }
        })
    });
}

#[derive(Clone, Copy)]
struct ConfirmImport {
    opened: Signal<bool>,
    busy: Signal<bool>,
    frozen: Stored<Option<Confirmation>>,
    owner: Owner,
}

impl ConfirmImport {
    fn new() -> Self {
        Self {
            opened: signal(false),
            busy: signal(false),
            frozen: stored(None),
            owner: Owner::current(),
        }
    }

    fn prepare(self, app: App, batch: BatchId, scope: SubmitScope) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        let imports = app.db().imports();
        let intent = app.import_entry.sequence.with(|n| *n);
        let task = run_service(async move { imports.prepare(batch, scope).await });
        app.owner.run(|| {
            spawn(async move {
                let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
                if !self.owner.is_live() {
                    return;
                }
                self.busy.set(false);
                if !app.import_entry.current(intent) {
                    return;
                }
                match result {
                    Ok(confirmation) => {
                        self.frozen.with(|frozen| *frozen = Some(confirmation));
                        self.opened.set(true);
                    }
                    Err(e) => app.import_entry.error.set(e),
                }
            })
        });
    }

    fn dialog(self, app: App) -> AnyElement {
        modal(
            self.opened,
            || "Confirm import".into(),
            580.,
            move || {
                let Some(confirmation) = self.frozen.with(|frozen| frozen.clone()) else {
                    return view().into_element();
                };
                let target = confirmation.target();
                let mode = import_mode(target.mode);
                let mut titles = view().gap_1();
                for item in confirmation.items() {
                    titles = titles.child(label(item.title.clone()));
                }
                let batch = confirmation.batch();
                let scope = confirmation.scope();
                view().gap_4()
                .child(subheading(format!(
                    "{} into {}",
                    counted(confirmation.items().len() as i64, "file", "files"),
                    target.category_name,
                )))
                .child(caption(target.directory.display().to_string()).selectable(true))
                .child(label(mode))
                .child(when(
                    move || matches!(scope, SubmitScope::Reviewed(_, biblio_core::imports::batches::ReviewAction::Replace(_))),
                    move || notice("The existing library record keeps its place and its file is replaced."),
                ))
                .child(scroll().max_h(px(200.)).child(titles))
                .child(row().justify_end().gap_2()
                    .child(button("Cancel", move || self.opened.set(false)))
                    .child(primary("Confirm import", move || {
                        if self.busy.get_untracked() {
                            return;
                        }
                        self.busy.set(true);
                        let imports = app.db().imports();
                        let confirmation = confirmation.clone();
                        let task = run_service(async move { imports.submit(confirmation).await });
                        self.owner.run(|| spawn(async move {
                            let result = task.await;
                            self.busy.set(false);
                            match result {
                                Ok(Ok(_)) => self.opened.set(false),
                                Ok(Err(e)) if e == "IMPORT_TARGET_CHANGED" => {
                                    self.opened.set(false);
                                    self.prepare(app, batch, scope);
                                }
                                Ok(Err(e)) => {
                                    self.opened.set(false);
                                    app.import_entry.error.set(e);
                                }
                                Err(error) => {
                                    self.opened.set(false);
                                    app.import_entry.error.set(error.to_string());
                                }
                            }
                        }));
                    })),
                )
                .into_element()
            },
        )
    }
}
