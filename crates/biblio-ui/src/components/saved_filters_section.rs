//! `FilterEditor`'s "Saved filters" section (`SavedFiltersSection`): the
//! named presets with their conditions, a press to load one into the
//! editor, a delete button each, and a name field to save the editor's
//! conditions. Presets live in the app's storage
//! ([`crate::model::saved_filters`]).

use crate::{
    model::{
        filters::{Condition, describe_condition},
        saved_filters::{
            AppStorage, SavedFilter, clone_preset_conditions, delete_saved_filter,
            list_saved_filters, save_filter_preset,
        },
    },
    ui::{self, BtnSize, Icon, Variant},
};
use biblio_core::commands::{Author, Tag};
use nsh_base::{button, input, theme};
use nsh_core::prelude::*;
use std::collections::HashMap;

/// The section. `working` is the editor's current set; `load` replaces it.
pub(super) fn saved_filters_section(
    working: Memo<Vec<Condition>>,
    tags: Memo<Vec<Tag>>,
    authors: Memo<Vec<Author>>,
    load: impl Fn(Vec<Condition>) + Copy + 'static,
) -> View {
    let saved = signal(list_saved_filters(&AppStorage));
    let name = signal(String::new());
    let error = signal(None::<String>);
    let save = move || {
        let conditions = working.get_untracked();
        match save_filter_preset(&mut AppStorage, &name.get_untracked(), &conditions) {
            Ok(_) => batch(|| {
                name.set(String::new());
                error.set(None);
                saved.set(list_saved_filters(&AppStorage));
            }),
            Err(message) => error.set(Some(message)),
        }
    };
    let delete = move |id: String| {
        delete_saved_filter(&mut AppStorage, &id);
        saved.set(list_saved_filters(&AppStorage));
    };
    let summary = move |preset: &SavedFilter| {
        let tags: HashMap<i64, Tag> = tags.get().into_iter().map(|t| (t.id, t)).collect();
        let authors: HashMap<i64, Author> = authors.get().into_iter().map(|a| (a.id, a)).collect();
        preset
            .conditions
            .iter()
            .map(|c| describe_condition(c, &tags, &authors))
            .collect::<Vec<_>>()
            .join(" · ")
    };
    let can_save = move || working.with(|w| !w.is_empty()) && name.with(|n| !n.trim().is_empty());

    view()
        .gap_2()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .child(
                    ui::icon_sized(Icon::Bookmark, 14.0)
                        .text_color(move || theme().muted_foreground),
                )
                .child(
                    text("Saved filters")
                        .uppercase()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .letter_spacing(px(0.3))
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(
            when(
                move || saved.with(Vec::is_empty),
                || {
                    text("Save the current conditions to reuse them later.")
                        .text_xs()
                        .text_color(move || theme().muted_foreground)
                },
            )
            .otherwise(move || {
                scroll().max_h(px(144.0)).child(view().gap_1p5().child(each(
                    move || saved.get(),
                    |p: &SavedFilter| p.id.clone(),
                    move |preset, _| {
                        let row_name = move || preset.with(|p| p.name.clone());
                        view()
                            .flex_row()
                            .items_start()
                            .gap_2()
                            .px(px(10.0))
                            .py_2()
                            .rounded_lg()
                            .border_1()
                            .border_color(move || theme().border.opacity(0.6))
                            .bg(move || theme().card)
                            .child(
                                button()
                                    .flex_1()
                                    .min_w(px(0.0))
                                    .items_start()
                                    .accessibility_label(move || -> Option<SharedString> {
                                        Some(format!("Apply saved filter {}", row_name()).into())
                                    })
                                    .on_press(move || {
                                        load(preset.with_untracked(|p| {
                                            clone_preset_conditions(&p.conditions)
                                        }))
                                    })
                                    .child(
                                        text(row_name)
                                            .text_xs()
                                            .font_weight(FontWeight::MEDIUM)
                                            .number_of_lines(1u32)
                                            .text_color(move || theme().foreground),
                                    )
                                    .child(
                                        text(move || preset.with(|p| summary(p)))
                                            .mt(px(2.0))
                                            .text_size(px(11.0))
                                            .number_of_lines(2u32)
                                            .text_color(move || theme().muted_foreground),
                                    ),
                            )
                            .child(
                                button()
                                    .flex_shrink_0()
                                    .p_1()
                                    .rounded_md()
                                    .text_color(move || theme().muted_foreground)
                                    .hover(|s| s.text_color(move || theme().destructive))
                                    .accessibility_label(move || -> Option<SharedString> {
                                        Some(format!("Delete saved filter {}", row_name()).into())
                                    })
                                    .on_press(move || {
                                        delete(preset.with_untracked(|p| p.id.clone()))
                                    })
                                    .child(ui::icon_sized(Icon::Trash2, 14.0)),
                            )
                    },
                )))
            }),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    ui::field_style(input())
                        .h_8()
                        .flex_1()
                        .text_xs()
                        .label("Saved filter name")
                        .placeholder("Name this filter…")
                        .value(move || name.get())
                        .on_change(move |next: &str| {
                            batch(|| {
                                name.set(next.to_owned());
                                error.set(None);
                            })
                        })
                        .submit_behavior(SubmitBehavior::Submit)
                        .on_submit(move |_: &str| save()),
                )
                .child(
                    ui::btn(Variant::Secondary, BtnSize::Sm)
                        .h_8()
                        .flex_shrink_0()
                        .disabled(move || !can_save())
                        .on_press(save)
                        .child(ui::btn_label("Save", BtnSize::Sm)),
                ),
        )
        .child(when(
            move || error.with(Option::is_some),
            move || {
                text(move || error.get().unwrap_or_default())
                    .text_size(px(11.0))
                    .text_color(move || theme().destructive)
            },
        ))
}
