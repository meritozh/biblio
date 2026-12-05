//! `FileListHeader.tsx` and `file-list/FileListHeaderConnected.tsx`: the
//! bar above the grid. Normally it holds the view, sort, favorites and
//! filter controls and the Select button; in selection mode, the count,
//! "Select first", the bulk actions and Cancel. A breadcrumb chip follows
//! while drilled into a collection.

use super::controller::Controller;
use crate::{
    components::{FilterEditorProps, filter_editor},
    model::{
        SortKey, ViewMode,
        category_schema::custom_sort_and_filter_fields,
        filters::{Condition, ConditionValue, Field, Op, describe_condition, make_id},
    },
    ui::{self, BtnSize, Choice, Icon, Variant, btn, btn_label, button_with, icon_sized},
};
use biblio_core::commands::{Author, Tag};
use nsh_base::{PopoverEvent, button, theme};
use nsh_core::prelude::*;
use std::{collections::HashMap, rc::Rc};

/// `SORT_OPTIONS`.
pub const SORT_OPTIONS: [(SortKey, &str); 3] = [
    (SortKey::Name, "Name"),
    (SortKey::Created, "Date added"),
    (SortKey::Updated, "Last updated"),
];

/// `VIEW_MODE_OPTIONS`.
pub const VIEW_MODE_OPTIONS: [(ViewMode, &str); 3] = [
    (ViewMode::Flat, "All"),
    (ViewMode::Author, "By author"),
    (ViewMode::NamePrefix, "By series"),
];

pub(crate) fn header(c: Controller) -> impl IntoElement {
    view()
        .flex_shrink_0()
        .px(px(c.prop(|p| p.gutter_x)))
        .child(when(c.selection_mode, move || selection_bar(c)).otherwise(move || normal_bar(c)))
        .child(when(
            move || c.read(|p| &p.breadcrumb).is_some(),
            move || breadcrumb(c),
        ))
}

/// A one-point vertical rule between control groups.
fn divider() -> View {
    view().h_5().w(px(1.0)).mx_1().bg(move || theme().border)
}

fn is_favorite_filter(c: &Condition) -> bool {
    c.field == Field::Favorite && c.op == Op::Is && c.value == Some(ConditionValue::Bool(true))
}

fn normal_bar(c: Controller) -> impl IntoElement {
    let show_collections = computed(move || c.show_collections());
    let view_select = move || {
        let available =
            c.read(|p| &p.view_mode_available) && c.prop(|p| p.on_view_mode_change.is_some());
        available
    };
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .pb_3()
        .child(when(view_select, move || {
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    ui::select_chip(
                        || {
                            VIEW_MODE_OPTIONS
                                .iter()
                                .map(|(mode, label)| Choice::new(mode.as_str(), *label))
                                .collect()
                        },
                        move || c.read(|p| &p.view_mode).as_str().into(),
                        Some(Icon::Layers),
                        "View",
                        "View",
                    )
                    .on_change(move |next: &Option<SharedString>| {
                        let mode = VIEW_MODE_OPTIONS
                            .iter()
                            .find(|(m, _)| Some(m.as_str()) == next.as_deref())
                            .map(|(m, _)| *m);
                        if let Some(mode) = mode {
                            c.set_view_mode(mode);
                        }
                    }),
                )
                .child(divider())
        }))
        .child(when(
            move || !show_collections.get(),
            move || file_controls(c),
        ))
        .child(view().flex_1())
        .child(when(
            move || !show_collections.get(),
            move || {
                button_with(Variant::Outline, BtnSize::Sm, None, "Select")
                    .disabled(move || c.app.privacy_mode.get() || c.visible.with(|v| v.ids.is_empty()))
                    .on_press(move || c.enter_selection_mode())
            },
        ))
}

/// Sort, direction, favorites, Filter and the condition chips.
fn file_controls(c: Controller) -> impl IntoElement {
    let app = c.app;
    let custom = computed(move || {
        app.schemas.with(|schemas| {
            app.categories.with(|categories| {
                custom_sort_and_filter_fields(schemas, categories, app.selected_category_id.get())
            })
        })
    });
    let favorite = computed(move || c.conditions().into_iter().find(is_favorite_filter));
    let has_favorite = move || favorite.with(Option::is_some);
    let count = move || c.conditions().len();
    let tags_by_id = computed(move || -> HashMap<i64, Tag> {
        c.read(|p| &p.available_tags)
            .into_iter()
            .map(|t| (t.id, t))
            .collect()
    });
    let authors_by_id = computed(move || -> HashMap<i64, Author> {
        c.read(|p| &p.available_authors)
            .into_iter()
            .map(|a| (a.id, a))
            .collect()
    });
    let toggle_favorite = move || {
        let mut next = untracked(|| c.conditions());
        match favorite.get_untracked() {
            Some(f) => next.retain(|x| x.id != f.id),
            None => next.push(Condition {
                value: Some(ConditionValue::Bool(true)),
                ..Condition::bare(make_id(), Field::Favorite, Op::Is)
            }),
        }
        c.set_conditions(next);
    };
    let active_style = |s: nsh_core::element::StyleRefinement| {
        s.bg(move || theme().primary)
            .border_color(move || theme().primary)
            .text_color(move || theme().primary_foreground)
    };
    let favorite_label = move || -> SharedString {
        if has_favorite() {
            "Show all files".into()
        } else {
            "Show favorites only".into()
        }
    };

    let filter_trigger = btn(Variant::Outline, BtnSize::Sm)
        .gap(px(6.0))
        .style_when(move || count() > 0, active_style)
        .child(icon_sized(Icon::Filter, 14.0))
        .child(btn_label("Filter", BtnSize::Sm))
        .child(when(
            move || count() > 0,
            move || {
                view()
                    .ml(px(2.0))
                    .px(px(6.0))
                    .rounded_md()
                    .bg(move || theme().background.opacity(0.25))
                    .child(ui::mono(move || count().to_string()).text_size(px(10.0)))
            },
        ));
    let editor = FilterEditorProps {
        conditions: Rc::new(move || c.conditions()),
        on_conditions_change: Rc::new(move |next| c.set_conditions(next)),
        tags: Rc::new(move || c.read(|p| &p.available_tags)),
        authors: Rc::new(move || c.read(|p| &p.available_authors)),
        custom_fields: Rc::new(move || custom.with(|(_, fields)| fields.clone())),
        buffer_until_apply: true,
        on_close: Some(Rc::new(move || c.filter_open.set(false))),
    };

    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap_2()
        .child(
            ui::select_chip(
                move || {
                    let mut choices: Vec<Choice> = SORT_OPTIONS
                        .iter()
                        .map(|(key, label)| Choice::new(key.as_string(), *label))
                        .collect();
                    custom.with(|(sorts, _)| {
                        choices.extend(
                            sorts
                                .iter()
                                .map(|(key, label)| Choice::new(key.as_string(), label.clone())),
                        )
                    });
                    choices
                },
                move || c.sort_by().as_string().into(),
                None,
                "Sort",
                "Sort",
            )
            .on_change(move |next: &Option<SharedString>| {
                if let Some(key) = next.as_deref().and_then(SortKey::parse) {
                    c.set_sort_by(key);
                }
            }),
        )
        .child(
            btn(Variant::Outline, BtnSize::Icon)
                .size_8()
                .accessibility_label(move || -> Option<SharedString> {
                    Some(if c.sort_desc() {
                        "Sort descending".into()
                    } else {
                        "Sort ascending".into()
                    })
                })
                .on_press(move || c.set_sort_desc(!c.sort_desc()))
                .child(dynamic(move || {
                    let desc = c.sort_desc();
                    untracked(move || {
                        icon_sized(if desc { Icon::ArrowDown } else { Icon::ArrowUp }, 14.0)
                    })
                })),
        )
        .child(divider())
        .child(
            view().tooltip(ui::hint(favorite_label)).child(
                btn(Variant::Outline, BtnSize::Icon)
                    .size_8()
                    .style_when(has_favorite, active_style)
                    .accessibility_label(move || Some(favorite_label()))
                    .selected(has_favorite)
                    .on_press(toggle_favorite)
                    .child(dynamic(move || {
                        let on = has_favorite();
                        untracked(move || super::cards::star(on))
                    })),
            ),
        )
        .child(
            ui::popover_panel(filter_trigger)
                .open(move || Some(c.filter_open.get()))
                .on_open_change(move |e: &PopoverEvent| {
                    if let PopoverEvent::OpenChange(open, _) = e {
                        c.filter_open.set(*open);
                    }
                })
                .offset(px(6.0))
                .child(ui::popover_body().p_3().child(filter_editor(editor))),
        )
        .child(each(
            move || {
                if c.read(|p| &p.show_condition_chips) {
                    c.conditions()
                } else {
                    Vec::new()
                }
            },
            |cond: &Condition| cond.id.clone(),
            move |cond, _| {
                let description = move || {
                    let cond = cond.get();
                    tags_by_id.with(|tags| {
                        authors_by_id.with(|authors| describe_condition(&cond, tags, authors))
                    })
                };
                view()
                    .flex_row()
                    .items_center()
                    .h_8()
                    .rounded_lg()
                    .border_1()
                    .border_color(move || theme().border)
                    .bg(move || theme().card)
                    .transition_colors()
                    .duration(120.0)
                    .ease_out()
                    .hover(|s| s.bg(move || theme().secondary))
                    .child(
                        button()
                            .h_full()
                            .justify_center()
                            .pl_3()
                            .pr(px(6.0))
                            .accessibility_label(move || -> Option<SharedString> {
                                Some(format!("Edit condition: {}", description()).into())
                            })
                            .on_press(move || c.filter_open.set(true))
                            .child(
                                text(description)
                                    .text_xs()
                                    .text_color(move || theme().foreground.opacity(0.8)),
                            ),
                    )
                    .child(
                        button()
                            .h_full()
                            .justify_center()
                            .px(px(6.0))
                            .accessibility_label("Remove condition")
                            .text_color(move || theme().muted_foreground)
                            .hover(|s| s.text_color(move || theme().foreground))
                            .on_press(move || {
                                c.remove_condition(&cond.with_untracked(|x| x.id.clone()))
                            })
                            .child(icon_sized(Icon::X, 12.0)),
                    )
            },
        ))
}

fn bulk_button(variant: Variant, glyph: Icon, label: &'static str) -> nsh_base::ButtonElement {
    btn(variant, BtnSize::Sm)
        .gap(px(6.0))
        .child(icon_sized(glyph, 14.0))
        .child(btn_label(label, BtnSize::Sm))
}

fn selection_bar(c: Controller) -> impl IntoElement {
    let selected_count = move || c.selected.with(Vec::len);
    let remote = move || c.read(|p| &p.remote_enabled);
    let can_download = c.prop(|p| p.on_bulk_download.is_some());
    let can_delete = c.prop(|p| p.on_bulk_delete.is_some());
    let can_clear_cache = c.prop(|p| p.on_bulk_clear_cache.is_some());
    let first_n = move |n: usize| {
        ui::menu_row(None, format!("First {n}")).on_select(move || c.select_first_n(n))
    };
    view()
        .flex_row()
        .items_center()
        .gap_3()
        .pb_3()
        .child(
            text(move || match selected_count() {
                0 => "Select files".to_owned(),
                1 => "1 file selected".to_owned(),
                n => format!("{n} files selected"),
            })
            .text_sm()
            .font_weight(FontWeight::MEDIUM),
        )
        .child(
            ui::dropdown(
                btn(Variant::Outline, BtnSize::Sm)
                    .gap(px(6.0))
                    .child(btn_label("Select first", BtnSize::Sm))
                    .child(icon_sized(Icon::ChevronDown, 12.0)),
            )
            .align(Align::Start)
            .child(first_n(10))
            .child(first_n(25))
            .child(first_n(50))
            .child(first_n(100))
            .child(ui::menu_rule())
            .child(
                ui::menu_row(None, "All eligible")
                    .on_select(move || c.select_first_n(c.visible.with_untracked(|v| v.ids.len()))),
            ),
        )
        .child(view().flex_1())
        .child(when(
            move || selected_count() > 0,
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_3()
                    .child(
                        button_with(Variant::Outline, BtnSize::Sm, None, "Clear")
                            .on_press(move || c.clear_selection()),
                    )
                    .child(
                        bulk_button(Variant::Outline, Icon::Cloud, "Upload")
                            .disabled(move || !remote())
                            .on_press(move || c.bulk_upload()),
                    )
                    .child(
                        bulk_button(Variant::Outline, Icon::Download, "Download")
                            .disabled(move || !remote() || !can_download)
                            .on_press(move || c.bulk_download()),
                    )
                    .child(
                        bulk_button(Variant::Outline, Icon::Eraser, "Clear cache")
                            .disabled(move || !can_clear_cache || !c.has_cacheable_selection())
                            .on_press(move || c.bulk_clear_cache()),
                    )
                    .child(
                        bulk_button(Variant::Destructive, Icon::Trash2, "Delete")
                            .disabled(!can_delete)
                            .on_press(move || c.bulk_delete()),
                    )
            },
        ))
        .child(
            bulk_button(Variant::Ghost, Icon::X, "Cancel")
                .accessibility_label("Cancel selection")
                .on_press(move || c.exit_selection_mode()),
        )
}

fn breadcrumb(c: Controller) -> impl IntoElement {
    view().flex_row().items_center().pb_3().child(
        button()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .h_8()
            .px_3()
            .rounded_lg()
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().card)
            .transition_colors()
            .duration(120.0)
            .ease_out()
            .hover(|s| s.bg(move || theme().secondary))
            .accessibility_label("Back to collections")
            .on_press(move || {
                if let Some(back) = c.prop(|p| p.on_back.clone()) {
                    back();
                }
            })
            .child(icon_sized(Icon::ArrowLeft, 12.0))
            .child(
                text("Collection")
                    .text_xs()
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                text(move || {
                    if c.app.privacy_mode.get() {
                        "Hidden".into()
                    } else {
                        c.read(|p| &p.breadcrumb).unwrap_or_default()
                    }
                })
                .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .number_of_lines(1u32)
                    .max_w(px(200.0)),
            ),
    )
}
