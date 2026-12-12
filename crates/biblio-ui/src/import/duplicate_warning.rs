//! v0.10.0's `DuplicateWarning`: the existing and the new file side by
//! side, and the choice of what to do with the new one.

use super::state::{DuplicateAction, format_authors, format_bytes};
use crate::components::{
    cover_placeholder, existing_cover_preview, inline_cover_preview, staged_cover_preview,
};
use crate::ui::{self, Icon};
use biblio_core::{
    category::{Builtin, FieldKind},
    commands::processing::DuplicateInfo,
};
use nsh_base::{radio, radio_group, theme};
use nsh_core::prelude::*;
use std::rc::Rc;

/// What the panel compares on the new side (the form's current values).
#[derive(Clone, PartialEq, Debug)]
pub struct NewSide {
    pub display_name: String,
    pub author_names: Vec<String>,
    pub progress: Option<String>,
    pub cover_data: Option<String>,
    pub cover_mime_type: Option<String>,
    pub staged_cover_path: Option<String>,
}

/// The label column's width (`grid-cols-[auto_1fr_1fr]`).
const LABEL_WIDTH: f32 = 64.0;

fn label_cell(label: &'static str) -> View {
    view().w(px(LABEL_WIDTH)).child(
        text(label)
            .text_xs()
            .text_color(move || theme().muted_foreground),
    )
}

/// One text cell; bold when the two sides differ.
fn value_cell(value: impl Fn() -> String + 'static, differs: impl Fn() -> bool + 'static) -> View {
    let differs = Rc::new(differs);
    let weight = differs.clone();
    view().flex_1().min_w(px(0.0)).child(
        text(value)
            .text_xs()
            .truncate()
            .style_when(move || weight(), |s| s.font_weight(FontWeight::SEMIBOLD))
            .text_color(move || {
                if differs() {
                    theme().foreground
                } else {
                    theme().foreground.opacity(0.8)
                }
            }),
    )
}

/// `CompareRow`.
fn compare_row(
    label: &'static str,
    existing: String,
    next: impl Fn() -> String + Clone + 'static,
) -> View {
    let (a, b) = (existing.clone(), existing.clone());
    let (n1, n2) = (next.clone(), next.clone());
    view()
        .flex_row()
        .gap_3()
        .child(label_cell(label))
        .child(value_cell(move || a.clone(), move || n1() != b))
        .child(value_cell(next, move || n2() != existing))
}

/// `CoverCompareRow`: the saved cover and the new one (inline bytes, a
/// staged cover, or the placeholder).
fn cover_row(existing_file_id: i64, new: impl Fn() -> NewSide + 'static) -> View {
    let new_cover = computed(move || {
        let n = new();
        (n.cover_data, n.cover_mime_type, n.staged_cover_path)
    });
    view()
        .flex_row()
        .gap_3()
        .child(label_cell("Cover").pt_1())
        .child(
            view()
                .flex_1()
                .child(existing_cover_preview(existing_file_id)),
        )
        .child(view().flex_1().child(dynamic(move || {
            let (data, mime, staged) = new_cover.get();
            untracked(move || match (data, staged) {
                (Some(data), _) => inline_cover_preview(&data, mime.as_deref()),
                (None, Some(staged)) => staged_cover_preview(staged),
                (None, None) => cover_placeholder(None).into_element(),
            })
        })))
}

/// The panel. `schema_slug` (tracked) picks the middle row: Progress for
/// novels, Cover for comics and galgames, none otherwise.
pub fn duplicate_warning(
    info: DuplicateInfo,
    schema_slug: impl Fn() -> String + 'static,
    new: impl Fn() -> NewSide + Clone + 'static,
    selected: impl Fn() -> Option<DuplicateAction> + Clone + 'static,
    on_change: impl Fn(DuplicateAction) + Clone + 'static,
) -> View {
    let existing_name = info.existing_display_name.clone();
    let slug = computed(schema_slug);
    let middle = {
        let new = new.clone();
        let info = info.clone();
        dynamic(move || {
            let slug = slug.get();
            let new = new.clone();
            let info = info.clone();
            // The rows of the category's fields that tell copies apart.
            let has = |builtin: Builtin| {
                biblio_core::category::for_slug(&slug)
                    .fields
                    .iter()
                    .any(|f| f.kind == FieldKind::Builtin(builtin))
            };
            let (progress, cover) = (has(Builtin::Progress), has(Builtin::Cover));
            untracked(move || {
                let mut rows = view().gap_3();
                if progress {
                    let new = new.clone();
                    rows = rows.child(compare_row(
                        "Progress",
                        info.existing_progress
                            .clone()
                            .unwrap_or_else(|| "None".into()),
                        move || new().progress.unwrap_or_else(|| "None".into()),
                    ));
                }
                if cover {
                    rows = rows.child(cover_row(info.existing_file_id, move || new()));
                }
                rows.into_element()
            })
        })
    };
    let name_new = new.clone();
    let authors_new = new.clone();
    let new_size = format_bytes(info.new_size);
    view()
        .rounded_xl()
        .border_1()
        .border_color(move || theme().destructive.opacity(0.35))
        .bg(move || theme().card)
        .p_4()
        .gap_3()
        .on_press(|| {})
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .text_color(move || theme().destructive)
                .child(ui::icon(Icon::AlertTriangle))
                .child(
                    text(format!("Duplicate of \u{201c}{existing_name}\u{201d}"))
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM),
                ),
        )
        .child(
            view()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .gap(px(6.0))
                .child(
                    view()
                        .flex_row()
                        .gap_3()
                        .child(view().w(px(LABEL_WIDTH)))
                        .child(
                            ui::mono_label("Existing")
                                .flex_1()
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            ui::mono_label("New")
                                .flex_1()
                                .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(compare_row(
                    "Name",
                    info.existing_display_name.clone(),
                    move || name_new().display_name,
                ))
                .child(compare_row(
                    "Authors",
                    format_authors(&info.existing_author_names),
                    move || format_authors(&authors_new().author_names),
                ))
                .child(middle)
                .child(compare_row(
                    "Size",
                    format_bytes(info.existing_size),
                    move || new_size.clone(),
                )),
        )
        .child(
            radio_group()
                .accessibility_label("Duplicate action")
                .gap_2()
                .children(DuplicateAction::ALL.map(|(action, label, description)| {
                    let checked = {
                        let selected = selected.clone();
                        move || selected() == Some(action)
                    };
                    let ring = checked.clone();
                    let dot = checked.clone();
                    let on_change = on_change.clone();
                    radio()
                        .checked(checked)
                        .accessibility_label(label)
                        .on_change(move |_: &bool| on_change(action))
                        .flex_row()
                        .items_start()
                        .gap_2()
                        .cursor_pointer()
                        .child(
                            view()
                                .mt(px(2.0))
                                .size_4()
                                .rounded_full()
                                .border_1()
                                .items_center()
                                .justify_center()
                                .border_color(move || {
                                    if ring() {
                                        theme().primary
                                    } else {
                                        theme().input
                                    }
                                })
                                .child(
                                    view()
                                        .size_2()
                                        .rounded_full()
                                        .bg(move || theme().primary)
                                        .style_when(move || !dot(), |s| s.hidden()),
                                ),
                        )
                        .child(
                            view()
                                .child(text(label).text_sm().font_weight(FontWeight::MEDIUM))
                                .child(
                                    text(description)
                                        .text_xs()
                                        .text_color(move || theme().muted_foreground),
                                ),
                        )
                })),
        )
}
