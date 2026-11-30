use super::{batch_action, counted, discard_button, entry, row_status, skip_reason};
use crate::{app::App, ui::*};
use biblio_core::{
    commands::Category,
    imports::batches::{AnalysisState, BatchAction, BatchId, BatchView, ItemId, SourceFeedback},
};
use nsh_core::{element::ScrollEvent, prelude::*};
use std::{collections::HashMap, path::Path, rc::Rc, sync::Arc};

/// The source a duplicate decision applies to, even after its title was edited.
pub(super) fn source_label(path: &Path, batch: Option<&BatchView>) -> String {
    let filename = path.file_name().unwrap_or_default().to_string_lossy();
    let unique = batch.is_some_and(|batch| {
        batch.items.iter().all(|item| {
            let other = item.source.path();
            other == path || other.file_name().unwrap_or_default().to_string_lossy() != filename
        })
    });
    if unique {
        format!("Source · {filename}")
    } else {
        format!("Source · {}", path.display())
    }
}

#[derive(Clone, Copy)]
struct SourceRange {
    frames: Signal<Vec<(f32, f32)>>,
    offset: Signal<f32>,
    height: Signal<f32>,
}

impl SourceRange {
    fn measure(self, index: usize, frame: &Bounds<Points>) {
        let top = frame.origin.y.0;
        let bounds = (top, top + frame.size.height.0);
        if self
            .frames
            .with_untracked(|frames| frames.get(index) == Some(&bounds))
        {
            return;
        }
        self.frames.update(|frames| {
            if frames.len() <= index {
                frames.resize(index + 1, (0., 0.));
            }
            frames[index] = bounds;
        });
    }

    fn caption(self, count: usize) -> String {
        let top = self.offset.get();
        let bottom = top + self.height.get();
        self.frames.with(|frames| {
            let mut visible = frames
                .iter()
                .take(count)
                .enumerate()
                .filter(|(_, (start, end))| end > start && *end > top && *start < bottom)
                .map(|(i, _)| i + 1);
            match visible.next() {
                Some(first) => {
                    format!("{first}–{} / {count}", visible.next_back().unwrap_or(first))
                }
                None => counted(count as i64, "source", "sources"),
            }
        })
    }
}

pub(super) fn section(
    app: App,
    batch_id: BatchId,
    snapshot: Signal<Option<Arc<BatchView>>>,
    categories: Signal<Option<Rc<Result<Vec<Category>, String>>>>,
    current: Memo<Option<ItemId>>,
) -> AnyElement {
    let entry = app.import_entry;
    let range = SourceRange {
        frames: signal(Vec::new()),
        offset: signal(0.),
        height: signal(0.),
    };
    let count = computed(move || {
        snapshot.with(|batch| {
            batch
                .as_ref()
                .map_or(0, |batch| batch.items.len() + batch.feedback.len())
        })
    });
    let source_tools = computed(move || {
        let batch = snapshot.get()?;
        (!batch.cancelled && !batch.can_dismiss()).then_some(batch.id)
    });
    let contents = dynamic(move || {
        let Some(batch) = snapshot.get().filter(|batch| batch.id == batch_id) else {
            return view().into_element();
        };
        let mut rows = view().gap_2();
        if batch.pending_sources > 0 {
            rows = rows.child(caption(format!(
                "{} scanning",
                counted(batch.pending_sources as i64, "source", "sources")
            )));
        }

        let mut names = HashMap::new();
        for item in &batch.items {
            *names.entry(item.source.path().file_name()).or_insert(0) += 1;
        }
        for (index, item) in batch.items.iter().enumerate() {
            let id = item.attempt.item;
            let filename = item.source.path().file_name();
            let name = filename.unwrap_or_default().to_string_lossy();
            let status = row_status(item);
            let title = format!("{name} · {status}");
            let show_path = names[&filename] > 1
                || matches!(&item.state, AnalysisState::Imported(receipt)
                    if receipt.source_retained.is_some());
            let path = show_path.then(|| item.source.path().display().to_string());
            let accessible_name = match &path {
                Some(path) => format!("{title} · {path}"),
                None => title.clone(),
            };
            let mut source = view().gap_2().child(
                wrap()
                    .gap_2()
                    .items_center()
                    .child(
                        control(title, Variant::Ghost, ButtonSize::Md, None, move || {
                            entry.selected.update(|selected| {
                                selected.insert(batch_id, id);
                            });
                        })
                        .accessibility_label(accessible_name)
                        .max_w(move || {
                            let rail = if compact() { px(0.) } else { px(232.) };
                            (window().width - rail - inset() - inset()).min(px(760.))
                        })
                        .selected(move || current.get() == Some(id))
                        .bg(move || {
                            if current.get() == Some(id) {
                                tint()
                            } else {
                                clear()
                            }
                        }),
                    )
                    .child(when(move || current.get() == Some(id), {
                        let batch = batch.id;
                        let state = item.state.clone();
                        move || {
                            let mut buttons = wrap().gap_2();
                            if matches!(state, AnalysisState::NeedsAnalysis | AnalysisState::Failed)
                            {
                                buttons = buttons.child(small("Re-analyze", move || {
                                    batch_action(app, batch, BatchAction::Reanalyze(id));
                                }));
                            }
                            if matches!(
                                state,
                                AnalysisState::Failed
                                    | AnalysisState::NeedsAnalysis
                                    | AnalysisState::Ready
                                    | AnalysisState::Review
                                    | AnalysisState::Queued
                                    | AnalysisState::Analyzing(_)
                            ) {
                                buttons = buttons.child(small("Remove source", move || {
                                    batch_action(app, batch, BatchAction::Remove(id));
                                }));
                            }
                            buttons
                        }
                    })),
            );
            if let Some(path) = path {
                source = source.child(caption(path).selectable(true));
            }
            if let AnalysisState::Imported(receipt) = &item.state {
                if let Some(reason) = &receipt.source_retained {
                    source = source.child(notice(reason.clone()));
                }
                if let Some(warning) = &receipt.warning {
                    source = source.child(notice(warning.clone()));
                }
            }
            if matches!(item.state, AnalysisState::Failed) {
                for outcome in &item.outcomes {
                    if let biblio_core::imports::batches::NodeStatus::Blocking(reason) =
                        &outcome.status
                    {
                        source = source.child(caption(format!("{} · {reason}", outcome.step)));
                    }
                }
            }
            if let Some(issue) = &item.issue {
                source = source.child(caption(issue.clone()));
            }
            rows = rows
                .child(source.on_layout(move |frame: &Bounds<Points>| range.measure(index, frame)));
        }
        for (index, feedback) in batch.feedback.iter().enumerate() {
            let index = batch.items.len() + index;
            let feedback = match feedback {
                SourceFeedback::Skipped(skip) => notice(format!(
                    "{} · {}",
                    skip.path.display(),
                    skip_reason(&skip.reason)
                ))
                .into_element(),
                SourceFeedback::Held {
                    path,
                    batch,
                    category,
                } => {
                    let name = categories
                        .get()
                        .as_deref()
                        .and_then(|data| data.as_ref().ok())
                        .and_then(|list| list.iter().find(|c| c.id == *category))
                        .map(|c| c.name.clone())
                        .unwrap_or_else(|| category.to_string());
                    let mut feedback = view().gap_1().child(notice(format!(
                        "{} · Already in the {name} batch",
                        path.display()
                    )));
                    let (id, owner) = (*batch, *category);
                    if app.db().imports().snapshot(id).is_some() {
                        feedback = feedback.child(
                            small("View batch", move || {
                                entry::choose_batch(app, owner, Some(id));
                            })
                            .accessibility_label(format!("View batch · {name}")),
                        );
                    }
                    feedback.into_element()
                }
            };
            rows = rows.child(
                view()
                    .child(feedback)
                    .on_layout(move |frame: &Bounds<Points>| range.measure(index, frame)),
            );
        }
        rows.into_element()
    });
    view()
        .gap_1()
        .child(
            row()
                .justify_between()
                .child(
                    row()
                        .gap_2()
                        .items_center()
                        .child(subheading("Sources"))
                        .child(count_caption(move || range.caption(count.get()))),
                )
                .child(dynamic(move || {
                    source_tools.get().map(|id| discard_button(app, id))
                })),
        )
        .child(
            scroll()
                .test_id("import-sources")
                .max_h(px(120.))
                .on_layout(move |frame: &Bounds<Points>| range.height.set(frame.size.height.0))
                .on_scroll(move |event: &ScrollEvent| {
                    range.offset.set(event.offset.y.0);
                    range.height.set(event.size.height.0);
                })
                .child(contents),
        )
        .into_element()
}
