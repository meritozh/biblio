use super::entry;
use crate::{
    app::{App, Page},
    ui::*,
};
use biblio_core::{
    commands::category::category_list,
    imports::batches::{AnalysisState, BatchId, SubmitScope},
};
use nsh_core::prelude::*;
use std::collections::HashSet;

pub(crate) fn footer(app: App) -> AnyElement {
    let entry = app.import_entry;
    let batches = computed(move || {
        entry.changes.get();
        app.db().imports().summaries()
    });
    let categories = app.resource(move || {
        app.revision.get();
        category_list(app.db())
    });
    let considered = stored(HashSet::new());
    let auto_opened = signal(None::<BatchId>);
    effect(move || {
        for summary in batches.get() {
            if !summary.finished || summary.imported == 0 {
                continue;
            }
            if !considered.with(|seen| seen.insert(summary.id)) {
                continue;
            }
            untracked(|| {
                let intent = entry
                    .submitted
                    .with(|submissions| submissions.remove(&summary.id));
                if app.page.get_untracked() != Page::Import
                    || entry.batch(app) != Some(summary.id)
                    || !intent.is_some_and(|intent| entry.current(intent))
                {
                    return;
                }
                let imports = app.db().imports();
                let Some(batch) = imports.snapshot(summary.id) else {
                    return;
                };
                let all_ordinary = batch.feedback.is_empty()
                    && batch.items.iter().all(|item| {
                        matches!(&item.state, AnalysisState::Imported(receipt)
                        if receipt.source_retained.is_none() && receipt.warning.is_none())
                            && item.submission == Some(SubmitScope::Ordinary)
                            && item.issue.is_none()
                    });
                if all_ordinary {
                    imports.mark_batch_viewed(summary.id);
                    auto_opened.set(Some(summary.id));
                    let category = category_name(categories, summary.category);
                    app.message.set(imported_text(summary.imported, &category));
                    app.open_shelf(Some(summary.category));
                }
            });
        }
    });
    dynamic(move || {
        let current = (app.page.get() == Page::Import)
            .then(|| entry.batch(app))
            .flatten();
        let auto_opened = auto_opened.get();
        let mut results = view().gap_1();
        let mut visible = false;
        for batch in batches.get() {
            if current == Some(batch.id) || auto_opened == Some(batch.id) {
                continue;
            }
            let category = category_name(categories, batch.category);
            let text = if batch.cancelled && batch.writing != 0 {
                format!(
                    "Batch discarded in {category} · {} still writing",
                    batch.writing
                )
            } else if batch.submitting {
                continue;
            } else if batch.imported != 0 {
                imported_text(batch.imported, &category)
            } else if batch.write_failed != 0 {
                format!("Import needs attention in {category}")
            } else if batch.cancelled {
                format!("Batch discarded in {category}")
            } else {
                continue;
            };
            let mut line = wrap().gap_2().items_center().child(caption(text));
            if batch.imported != 0 {
                line = line.child(
                    small("View shelf", move || app.open_shelf(Some(batch.category)))
                        .accessibility_label(format!("View shelf · {category}")),
                );
            }
            line = line.child(
                small("View batch", move || {
                    entry::choose_batch(app, batch.category, Some(batch.id));
                })
                .accessibility_label(format!("View batch · {category}")),
            );
            results = results.child(line);
            visible = true;
        }
        if !visible {
            return view().into_element();
        }
        scroll()
            .max_h(px(104.))
            .flex_shrink_0()
            .child(
                results
                    .px(inset)
                    .py_1()
                    .border_t_1()
                    .border_color(rule)
                    .bg(paper),
            )
            .into_element()
    })
    .into_element()
}

fn category_name(
    categories: Signal<Option<std::rc::Rc<Result<Vec<biblio_core::commands::Category>, String>>>>,
    id: i64,
) -> String {
    categories.with(|data| {
        data.as_deref()
            .and_then(|data| data.as_ref().ok())
            .and_then(|list| list.iter().find(|category| category.id == id))
            .map(|category| category.name.clone())
            .unwrap_or_else(|| format!("category #{id}"))
    })
}

fn imported_text(count: usize, category: &str) -> String {
    format!(
        "{} imported into {category}",
        counted(count as i64, "file", "files")
    )
}
