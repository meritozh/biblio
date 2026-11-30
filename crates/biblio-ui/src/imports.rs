mod confirmation;
pub(crate) mod entry;
pub(crate) mod recovery;
pub(crate) mod results;
mod review;
mod sources;

use std::sync::Arc;

use confirmation::ConfirmImport;

use crate::{
    app::{App, Page, run_service, status_bar},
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
    imports::batches::{AnalysisState, BatchAction, BatchId, BatchView, ItemView, SubmitScope},
};
use nsh_core::prelude::*;

pub fn screen(app: App) -> AnyElement {
    let entry = app.import_entry;
    let batch_id = computed(move || entry.batch(app));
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
            if let Some(batch) = &next
                && !batch.submitting
            {
                batches.mark_batch_viewed(batch.id);
            }
            snapshot.set(next);
        }
    });
    effect(move || {
        app.revision.get();
        let Some(id) = batch_id.get() else { return };
        let batches = app.db().imports();
        if batches.snapshot(id).is_some_and(|batch| {
            batch.items.iter().any(|row| {
                row.draft
                    .as_ref()
                    .is_some_and(|draft| draft.duplicate_action.is_some())
            })
        }) {
            run_service(async move { batches.refresh_conflicts(id).await });
        }
    });
    let categories = app.resource(move || {
        app.revision.get();
        category_list(app.db())
    });
    let choices = computed(move || {
        let result = categories.get()?;
        let categories = match result.as_ref() {
            Ok(categories) => categories,
            Err(e) => return Some(Err(e.clone())),
        };
        entry.changes.get();
        let batches = app.db().imports().summaries();
        Some(Ok(categories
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
                            + batch.failed
                            + batch.writing
                    })
                    .sum::<usize>();
                let name = if pending > 0 {
                    format!("{} · {pending} pending", category.name)
                } else {
                    format!("{} · 0 pending", category.name)
                };
                (category.id.to_string(), name)
            })
            .collect::<Vec<_>>()))
    });
    let picker = dynamic(move || {
        let Some(choices) = choices.get() else {
            return caption("Loading categories…").into_element();
        };
        let choices = match choices {
            Ok(choices) => choices,
            Err(error) => return notice(error).into_element(),
        };
        view()
            .gap_1()
            .flex_1()
            .min_w(px(224.))
            .child(field_label("Category"))
            .child(select(
                "Import category",
                choices,
                move || entry.category.get().map(|id| id.to_string()),
                move |id| {
                    if let Ok(id) = id.parse() {
                        entry::choose_batch(app, id, None);
                    }
                },
            ))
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

    let dragging = signal(false);
    let drop_area = row()
        .justify_center()
        .min_h(px(40.))
        .px_3()
        .border_1()
        .rounded(px(RADIUS))
        .transition_colors()
        .duration(tween(INSTANT))
        .style_with(move |s| if dragging.get() { s } else { s.border_dashed() })
        .border_color(move || if dragging.get() { accent() } else { keyline() })
        .bg(move || if dragging.get() { tint() } else { clear() })
        .child(icon(Icon::Import, secondary))
        .child(note("Drop files or folders here"));
    let sources = wrap()
        .items_end()
        .justify_between()
        .gap_x(px(16.))
        .gap_y(px(8.))
        .child(picker)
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
    // Editing a draft updates the rows while the batch keeps its scroll view.
    let rows = dynamic(move || {
        batch_id
            .get()
            .map(|id| sources::section(app, id, snapshot, categories, current))
    });
    let write_destination = app.resource(move || {
        app.revision.get();
        let db = app.db();
        let category = entry.category.get();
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
            Ok(Some(target)) if Some(target.category_id) == entry.category.get() => {
                let path = target.directory.display().to_string();
                view()
                    .gap_1()
                    .min_w_0()
                    .child(
                        label(format!(
                            "{} to {}",
                            mode_label(target.mode),
                            target.category_name
                        ))
                        .number_of_lines(1),
                    )
                    .child(
                        view()
                            .tooltip(hint(path.clone()))
                            .child(caption(path).number_of_lines(2).selectable(true)),
                    )
                    .child(caption(mode_consequence(target.mode)))
                    .into_element()
            }
            Ok(_) => view().into_element(),
            Err(error) => notice(error).into_element(),
        }
    });
    let ready = computed(move || {
        snapshot.with(|batch| {
            batch.as_ref().map_or(0, |batch| {
                batch
                    .items
                    .iter()
                    .filter(|item| item.state == AnalysisState::Ready)
                    .count()
            })
        })
    });
    let controls_state = computed(move || {
        let batch = snapshot.get()?;
        let writing = batch
            .items
            .iter()
            .filter(|item| item.state == AnalysisState::Writing)
            .count();
        let imported = batch
            .items
            .iter()
            .filter(|item| matches!(item.state, AnalysisState::Imported(_)))
            .count();
        Some((
            batch.id,
            batch.category,
            ready.get(),
            writing,
            imported,
            batch.submitting,
            batch.cancelled,
            batch.can_dismiss(),
        ))
    });
    let controls = dynamic(move || {
        let Some((id, category, count, writing, imported, submitting, cancelled, can_dismiss)) =
            controls_state.get()
        else {
            return view().into_element();
        };
        let mut actions = wrap().gap_2();
        if imported > 0 {
            actions = actions.child(small("View shelf", move || {
                if let Some(file) = results::first_imported(app, id) {
                    crate::catalog::reveal_import(app, category, file);
                }
            }));
        }
        if cancelled && can_dismiss {
            actions = actions.child(caption("Batch discarded"));
        }
        if can_dismiss {
            return actions
                .child(small("Close batch result", move || {
                    if app.db().imports().dismiss_batch(id) {
                        entry.changes.update(|n| *n += 1);
                    }
                }))
                .into_element();
        }
        if submitting || cancelled {
            actions = actions.child(label(if cancelled && writing > 0 {
                format!("Batch discarded · {writing} still writing")
            } else if cancelled {
                "Batch discarded · stopping remaining work".into()
            } else {
                "Importing…".into()
            }));
        } else if count > 0 {
            let focus = element_ref();
            actions = actions.child(
                primary(
                    format!("Import {}", counted(count as i64, "file", "files")),
                    move || confirmation.prepare(app, id, SubmitScope::Ordinary, focus),
                )
                .element_ref(&focus),
            );
        }
        actions.into_element()
    });
    let footer = view()
        .flex_shrink_0()
        .style_with(move |s| {
            if snapshot.with(Option::is_some) {
                s
            } else {
                s.hidden()
            }
        })
        .px(inset)
        .py_2()
        .border_t_1()
        .border_color(rule)
        .child(
            wrap()
                .max_w(px(760.))
                .justify_between()
                .gap_x(px(16.))
                .gap_y(px(8.))
                .child(view().min_w(px(240.)).flex_1().child(destination))
                .child(controls),
        );
    let status = computed(move || {
        if entry.checking.get() {
            return "Checking sources…".into();
        }
        let error = entry.error.get();
        if !error.is_empty() {
            return error;
        }
        if app.busy.get() {
            return "Working…".into();
        }
        let Some(batch) = snapshot.get() else {
            return String::new();
        };
        review_status(&batch, ready.get())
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
        Some(small("Back to shelf", move || app.navigate(Page::Library)).into_element()),
    );
    page(
        header,
        view()
            .flex_1()
            .min_h_0()
            .child(page_scroll(
                760.,
                view()
                    .gap_3()
                    .child(sources)
                    .child(drop_area)
                    .child(rows)
                    .child(form)
                    .child(entry::feedback(app))
                    .child(confirmation.dialog(app)),
            ))
            .child(footer)
            .child(when(
                move || !status.with(String::is_empty),
                move || status_bar(move || status.get()).bg(rail),
            )),
    )
    .on_file_drag_enter(move |_: &()| dragging.set(true))
    .on_file_drag_leave(move |_: &()| dragging.set(false))
    .on_file_drop(move |e: &FileDropEvent| {
        dragging.set(false);
        entry::drop_urls(app, &e.uris);
    })
    .into_element()
}

fn review_status(batch: &BatchView, ready: usize) -> String {
    if batch.cancelled {
        return "Batch discarded".into();
    }
    if batch.submitting {
        return "Importing…".into();
    }
    if ready > 0 {
        return format!(
            "{} ready for review · Waiting for confirmation",
            counted(ready as i64, "file", "files"),
        );
    }
    if batch.pending_sources > 0
        || batch.items.iter().any(|item| {
            matches!(
                item.state,
                AnalysisState::Queued | AnalysisState::Analyzing(_) | AnalysisState::Transferring
            )
        })
    {
        return "Analyzing sources…".into();
    }
    let imported = batch
        .items
        .iter()
        .filter(|item| matches!(item.state, AnalysisState::Imported(_)))
        .count();
    if imported > 0 && batch.finished {
        format!("{} imported", counted(imported as i64, "file", "files"))
    } else {
        "No files ready for batch import".into()
    }
}

fn import_mode(mode: ImportMode) -> String {
    format!("{} · {}", mode_label(mode), mode_consequence(mode))
}

fn mode_label(mode: ImportMode) -> &'static str {
    match mode {
        ImportMode::Copy => "Copy",
        ImportMode::Move => "Move",
    }
}

fn mode_consequence(mode: ImportMode) -> &'static str {
    match mode {
        ImportMode::Copy => "Keep the source files",
        ImportMode::Move => "Remove the source files after successful import",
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
        AnalysisState::Imported(receipt) if receipt.source_retained.is_some() => {
            "Imported · source retained"
        }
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
            if let Ok(Err(error)) = task.await
                && app.page.get_untracked() == Page::Import
                && untracked(|| app.import_entry.batch(app)) == Some(batch)
            {
                app.import_entry.error.set(error);
            }
        })
    });
}

fn discard_button(app: App, batch: BatchId) -> nsh_base::ButtonElement {
    let focus = element_ref();
    button("Discard batch…", move || {
        let Some(batch) = app.db().imports().snapshot(batch) else {
            return;
        };
        let mut writing = Vec::new();
        let mut stoppable = 0;
        for item in &batch.items {
            match item.state {
                AnalysisState::Writing => writing.push(
                    item.source
                        .path()
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy(),
                ),
                AnalysisState::Imported(_) | AnalysisState::Skipped | AnalysisState::Cancelled => {}
                _ => stoppable += 1,
            }
        }
        let mut description = format!(
            "{} can still be stopped.",
            counted(stoppable, "file", "files"),
        );
        if batch.pending_sources != 0 {
            description.push_str(&format!(
                " {} still scanning will stop.",
                counted(batch.pending_sources as i64, "source", "sources")
            ));
        }
        if !writing.is_empty() {
            description.push_str(&format!(
                "\n\n{} already writing will finish in this batch.\n{}",
                counted(writing.len() as i64, "file", "files"),
                writing.join("\n"),
            ));
        }
        let id = batch.id;
        let answer = nsh_base::alert_dialog()
            .title("Discard this import batch?")
            .description(description)
            .cancel("cancel", "Cancel")
            .action("discard", "Discard batch")
            .close_on_escape(true)
            .show();
        spawn(async move {
            if answer
                .await
                .is_ok_and(|r| r.action.as_deref() == Some("discard"))
            {
                batch_action(app, id, BatchAction::Discard);
            } else {
                focus.focus();
            }
        });
    })
    .element_ref(&focus)
}
