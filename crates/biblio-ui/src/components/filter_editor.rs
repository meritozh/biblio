//! `FilterEditor`: the saved filters, then rows of field / operator /
//! value conditions, live or buffered until Apply.

use super::saved_filters_section::saved_filters_section;
use super::{
    Handler, PaginatedPickerProps, PickerMode, author_page_fetcher, paginated_picker, reader,
    tag_manager::picker_panel, tag_page_fetcher,
};
use crate::model::{
    category_schema::CustomFilterField,
    filters::{
        Condition, ConditionValue, FAVORITE_OPTIONS, FIELDS, FILE_STATUS_OPTIONS, Field, Op,
        STORAGE_KIND_OPTIONS, new_condition, ops_by_field, with_field, with_op,
    },
};
use crate::runtime::{Backend, backend};
use crate::ui::{self, BtnSize, Choice, Icon, Variant};
use biblio_core::commands::{Author, Tag};
use nsh_base::{PopoverEvent, input, theme};
use nsh_core::{element::Input, prelude::*};
use std::rc::Rc;

/// What a [`filter_editor`] edits and offers (`FilterEditorProps`).
#[derive(Clone)]
pub struct FilterEditorProps {
    /// The conditions shown (tracked).
    pub conditions: Rc<dyn Fn() -> Vec<Condition>>,
    /// Receives the next conditions: on every edit, or on Apply when
    /// `buffer_until_apply`.
    pub on_conditions_change: Rc<dyn Fn(Vec<Condition>)>,
    pub tags: Rc<dyn Fn() -> Vec<Tag>>,
    pub authors: Rc<dyn Fn() -> Vec<Author>>,
    /// Filterable custom fields of the current schema; none hides
    /// "Custom field".
    pub custom_fields: Rc<dyn Fn() -> Vec<CustomFilterField>>,
    pub buffer_until_apply: bool,
    /// Called on Apply or Cancel in buffered mode.
    pub on_close: Option<Rc<dyn Fn()>>,
}

/// The lists a row reads, `Copy` for its closures.
#[derive(Clone, Copy)]
struct Lists {
    tags: Memo<Vec<Tag>>,
    authors: Memo<Vec<Author>>,
    custom_fields: Memo<Vec<CustomFilterField>>,
    backend: Backend,
}

/// The editor (`w-[460px]`).
pub fn filter_editor(props: FilterEditorProps) -> AnyElement {
    let buffered = props.buffer_until_apply;
    let conditions = reader(props.conditions.clone());
    let on_change = Handler::new(props.on_conditions_change.clone());
    let on_close = props
        .on_close
        .clone()
        .map(|f| Handler::new(Rc::new(move |()| f())));
    let lists = Lists {
        tags: reader(props.tags.clone()),
        authors: reader(props.authors.clone()),
        custom_fields: reader(props.custom_fields.clone()),
        backend: backend(),
    };

    // Buffered mode edits a draft, taken again whenever the owner's
    // conditions change (the popover reopening after an Apply).
    let draft = signal(conditions.get_untracked());
    if buffered {
        effect(move || {
            let next = conditions.get();
            untracked(|| draft.set(next));
        });
    }
    let working = computed(move || {
        if buffered {
            draft.get()
        } else {
            conditions.get()
        }
    });
    let commit = move |next: Vec<Condition>| {
        if buffered {
            draft.set(next);
        } else {
            on_change.call(next);
        }
    };
    let update = move |next: Condition| {
        commit(
            working
                .get_untracked()
                .into_iter()
                .map(|c| if c.id == next.id { next.clone() } else { c })
                .collect(),
        )
    };
    let remove = move |id: String| {
        commit(
            working
                .get_untracked()
                .into_iter()
                .filter(|c| c.id != id)
                .collect(),
        )
    };
    let add = move || {
        let mut next = working.get_untracked();
        next.push(new_condition(Field::Tags));
        commit(next);
    };
    let close = move || {
        if let Some(on_close) = on_close {
            on_close.call(());
        }
    };
    let apply = move || {
        // Both callbacks are taken first: the new conditions may reload
        // the owner's list and dispose this editor before `on_close` runs.
        let next = draft.get_untracked();
        let change = on_change.get();
        let close = on_close.map(Handler::get);
        change(next);
        if let Some(close) = close {
            close(());
        }
    };
    let cancel = move || {
        draft.set(conditions.get_untracked());
        close();
    };

    view()
        .w(px(460.0))
        .gap_4()
        .child(saved_filters_section(
            working,
            lists.tags,
            lists.authors,
            commit,
        ))
        .child(conditions_block(
            working, lists, commit, update, remove, add,
        ))
        .child(buffered.then(|| {
            view()
                .flex_row()
                .items_center()
                .justify_end()
                .gap_2()
                .pt_2()
                .border_t_1()
                .border_color(move || theme().border)
                .child(
                    ui::btn(Variant::Ghost, BtnSize::Sm)
                        .on_press(cancel)
                        .child(ui::btn_label("Cancel", BtnSize::Sm)),
                )
                .child(
                    ui::btn(Variant::Default, BtnSize::Sm)
                        .on_press(apply)
                        .child(ui::btn_label("Apply", BtnSize::Sm)),
                )
        }))
        .into_element()
}

/// The "Filter conditions" header, the rows and "Add condition".
fn conditions_block(
    working: Memo<Vec<Condition>>,
    lists: Lists,
    commit: impl Fn(Vec<Condition>) + Copy + 'static,
    update: impl Fn(Condition) + Copy + 'static,
    remove: impl Fn(String) + Copy + 'static,
    add: impl Fn() + Copy + 'static,
) -> View {
    let has_rows = move || working.with(|w| !w.is_empty());
    view()
        .gap_3()
        .pt_3()
        .border_t_1()
        .border_color(move || theme().border)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(
                    text("Filter conditions")
                        .uppercase()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .letter_spacing(px(0.3))
                        .text_color(move || theme().muted_foreground),
                )
                .child(when(has_rows, move || {
                    ui::btn(Variant::Link, BtnSize::Sm)
                        .h(px(20.0))
                        .px_0()
                        .text_color(move || theme().muted_foreground)
                        .hover(|s| s.text_color(move || theme().foreground))
                        .on_press(move || commit(Vec::new()))
                        .child(text("Clear all").text_xs())
                })),
        )
        .child(
            when(has_rows, move || {
                view().gap_2().child(each(
                    working,
                    |c: &Condition| c.id.clone(),
                    move |c, _| condition_row(c, lists, update, remove),
                ))
            })
            .otherwise(|| {
                text("No filters yet. Add a condition to narrow the library.")
                    .text_xs()
                    .py_2()
                    .text_color(move || theme().muted_foreground)
            }),
        )
        .child(
            view().pt_1().flex_row().child(
                ui::btn(Variant::Ghost, BtnSize::Sm)
                    .on_press(add)
                    .child(ui::icon_sized(Icon::Plus, 14.0))
                    .child(ui::btn_label("Add condition", BtnSize::Sm)),
            ),
        )
}

/// A compact select (`h-8 text-xs`) of `width` points, `None` filling the
/// row.
fn small_select(
    label: &'static str,
    choices: impl Fn() -> Vec<Choice> + 'static,
    value: impl Fn() -> Option<SharedString> + Copy + 'static,
    placeholder: &'static str,
    width: Option<f32>,
    on_pick: impl Fn(SharedString) + 'static,
) -> AnyElement {
    let select = ui::select_field_sm(choices, value, placeholder)
        .accessibility_label(label)
        .flex_shrink_0()
        .on_change(move |next: &Option<SharedString>| {
            if let Some(next) = next {
                on_pick(next.clone());
            }
        });
    match width {
        Some(w) => select.w(px(w)).into_element(),
        None => select.flex_1().min_w(px(0.0)).into_element(),
    }
}

/// `ConditionRow`: field, the custom key, operator, value, remove.
fn condition_row(
    c: ReadSignal<Condition>,
    lists: Lists,
    update: impl Fn(Condition) + Copy + 'static,
    remove: impl Fn(String) + Copy + 'static,
) -> View {
    let field = computed(move || c.with(|c| c.field));
    let op = computed(move || c.with(|c| c.op));
    let field_choices = move || {
        let with_custom = lists.custom_fields.with(|f| !f.is_empty());
        FIELDS
            .iter()
            .filter(|f| with_custom || **f != Field::Custom)
            .map(|f| Choice::new(f.as_str(), f.label()))
            .collect::<Vec<_>>()
    };
    let op_choices = move || {
        ops_by_field(field.get())
            .iter()
            .map(|op| Choice::new(op.as_str(), op.label()))
            .collect::<Vec<_>>()
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(small_select(
            "Condition field",
            field_choices,
            move || Some(field.get().as_str().into()),
            "",
            Some(110.0),
            move |picked| {
                if let Some(next) = FIELDS.iter().find(|f| f.as_str() == picked.as_ref()) {
                    update(with_field(&c.get_untracked(), *next));
                }
            },
        ))
        .child(when(
            move || field.get() == Field::Custom,
            move || {
                small_select(
                    "Custom field",
                    move || {
                        lists.custom_fields.with(|all| {
                            all.iter()
                                .map(|f| Choice::new(f.key.clone(), f.label.clone()))
                                .collect()
                        })
                    },
                    move || c.with(|c| c.key.clone().map(SharedString::from)),
                    "field…",
                    Some(120.0),
                    move |key| {
                        update(Condition {
                            key: Some(key.to_string()),
                            ..c.get_untracked()
                        })
                    },
                )
            },
        ))
        .child(small_select(
            "Condition operator",
            op_choices,
            move || Some(op.get().as_str().into()),
            "",
            Some(140.0),
            move |picked| {
                let field = c.with_untracked(|c| c.field);
                if let Some(next) = ops_by_field(field)
                    .iter()
                    .find(|o| o.as_str() == picked.as_ref())
                {
                    update(with_op(&c.get_untracked(), *next));
                }
            },
        ))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .flex_row()
                .child(dynamic(move || {
                    let shape = (field.get(), op.get());
                    untracked(|| value_editor(shape, c, lists, update))
                })),
        )
        .child(
            ui::icon_button(Variant::Ghost, Icon::X, "Remove condition")
                .size_8()
                .on_press(move || remove(c.with_untracked(|c| c.id.clone()))),
        )
}

/// A compact `Input` (`h-8 flex-1 text-xs`).
fn small_input(value: impl Fn() -> String + 'static, placeholder: &'static str) -> Input {
    ui::field_style(input())
        .h_8()
        .flex_1()
        .text_xs()
        .value(value)
        .placeholder(placeholder)
}

/// The `n` input of the count and length operators: a non-negative
/// number, empty when cleared.
fn count_input(
    c: ReadSignal<Condition>,
    update: impl Fn(Condition) + Copy + 'static,
) -> AnyElement {
    small_input(
        move || c.with(|c| c.n.map(|n| n.to_string()).unwrap_or_default()),
        "N",
    )
    .label("N")
    .keyboard_type(KeyboardType::Number)
    .on_change(move |raw: &str| {
        if !raw.chars().all(|ch| ch.is_ascii_digit() || ch == '-') {
            return;
        }
        let n = if raw.is_empty() {
            None
        } else {
            raw.parse::<i64>().ok().map(|n| n.max(0))
        };
        update(Condition {
            n,
            ..c.get_untracked()
        });
    })
    .into_element()
}

/// The text input of `progress contains` and `custom is / contains`.
fn text_input(
    c: ReadSignal<Condition>,
    placeholder: &'static str,
    update: impl Fn(Condition) + Copy + 'static,
) -> AnyElement {
    small_input(
        move || c.with(|c| c.text.clone().unwrap_or_default()),
        placeholder,
    )
    .label(placeholder)
    .on_change(move |text: &str| {
        update(Condition {
            text: Some(text.to_owned()),
            ..c.get_untracked()
        })
    })
    .into_element()
}

/// `ValueEditor`: the value control for a field and operator. Operators
/// without a value leave a spacer, so the row keeps its widths.
fn value_editor(
    (field, op): (Field, Op),
    c: ReadSignal<Condition>,
    lists: Lists,
    update: impl Fn(Condition) + Copy + 'static,
) -> AnyElement {
    match (field, op) {
        (Field::Authors | Field::Tags, Op::CountGte | Op::CountLt)
        | (Field::DisplayName, Op::LengthGte | Op::LengthLt) => count_input(c, update),
        (Field::Authors, Op::Includes) => single_picker(
            PickerKind::Author,
            move || {
                c.with(|c| c.author_id).map(|id| {
                    lists.authors.with(|all| {
                        all.iter()
                            .find(|a| a.id == id)
                            .map(|a| a.name.clone())
                            .unwrap_or_else(|| format!("#{id}"))
                    })
                })
            },
            move || c.with(|c| c.author_id),
            move |id| {
                update(Condition {
                    author_id: Some(id),
                    ..c.get_untracked()
                })
            },
            lists.backend,
        ),
        (Field::Authors, Op::IncludesAny) => multi_picker(PickerKind::Author, c, lists, update),
        (Field::Tags, Op::Includes | Op::Excludes) => single_picker(
            PickerKind::Tag,
            move || c.with(|c| c.tag_id).map(|id| tag_name(lists, id)),
            move || c.with(|c| c.tag_id),
            move |id| {
                update(Condition {
                    tag_id: Some(id),
                    ..c.get_untracked()
                })
            },
            lists.backend,
        ),
        (Field::Tags, Op::IncludesAny | Op::ExcludesAny) => {
            multi_picker(PickerKind::Tag, c, lists, update)
        }
        (Field::Progress, Op::Contains) => text_input(c, "text…", update),
        (Field::Custom, Op::Is | Op::Contains) => text_input(c, "value…", update),
        (Field::FileStatus, _) => small_select(
            "Status",
            || {
                FILE_STATUS_OPTIONS
                    .iter()
                    .map(|(v, l)| Choice::new(*v, *l))
                    .collect()
            },
            move || {
                c.with(|c| {
                    c.value
                        .as_ref()
                        .and_then(|v| v.as_str().map(|s| SharedString::from(s.to_owned())))
                })
            },
            "pick…",
            None,
            move |v| {
                update(Condition {
                    value: Some(ConditionValue::Text(v.to_string())),
                    ..c.get_untracked()
                })
            },
        ),
        (Field::StorageKind, _) => small_select(
            "Storage",
            || {
                STORAGE_KIND_OPTIONS
                    .iter()
                    .map(|(v, l)| Choice::new(*v, *l))
                    .collect()
            },
            move || {
                c.with(|c| {
                    c.value
                        .as_ref()
                        .and_then(|v| v.as_str().map(|s| SharedString::from(s.to_owned())))
                })
            },
            "pick…",
            None,
            move |v| {
                update(Condition {
                    value: Some(ConditionValue::Text(v.to_string())),
                    ..c.get_untracked()
                })
            },
        ),
        (Field::Favorite, _) => small_select(
            "Favorite",
            || {
                FAVORITE_OPTIONS
                    .iter()
                    .map(|(v, l)| Choice::new(v.to_string(), *l))
                    .collect()
            },
            move || {
                c.with(|c| {
                    c.value
                        .as_ref()
                        .and_then(ConditionValue::as_bool)
                        .map(|b| SharedString::from(b.to_string()))
                })
            },
            "pick…",
            None,
            move |v| {
                update(Condition {
                    value: Some(ConditionValue::Bool(v.as_ref() == "true")),
                    ..c.get_untracked()
                })
            },
        ),
        _ => view().flex_1().into_element(),
    }
}

fn tag_name(lists: Lists, id: i64) -> String {
    lists.tags.with(|all| {
        all.iter()
            .find(|t| t.id == id)
            .map(|t| t.name.clone())
            .unwrap_or_else(|| format!("#{id}"))
    })
}

fn author_name(lists: Lists, id: i64) -> String {
    lists.authors.with(|all| {
        all.iter()
            .find(|a| a.id == id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| format!("#{id}"))
    })
}

#[derive(Clone, Copy, PartialEq)]
enum PickerKind {
    Tag,
    Author,
}

/// The trigger of a picker popover (`h-8 flex-1 justify-start text-xs`),
/// muted while it shows a placeholder.
fn picker_trigger(
    label: impl Fn() -> String + 'static,
    muted: impl Fn() -> bool + 'static,
) -> impl IntoElement {
    ui::btn(Variant::Outline, BtnSize::Sm)
        .h_8()
        .w_full()
        .justify_start()
        .child(
            text(label)
                .text_xs()
                .number_of_lines(1)
                .text_color(move || {
                    if muted() {
                        theme().muted_foreground
                    } else {
                        theme().foreground
                    }
                }),
        )
}

/// `SinglePickerButton`: a popover with a single-pick picker; picking
/// closes it.
fn single_picker(
    kind: PickerKind,
    name: impl Fn() -> Option<String> + Copy + 'static,
    selected: impl Fn() -> Option<i64> + 'static,
    on_select: impl Fn(i64) + Copy + 'static,
    backend: Backend,
) -> AnyElement {
    let open = signal(false);
    let selected: Rc<dyn Fn() -> Vec<i64>> = Rc::new(move || selected().into_iter().collect());
    let fetcher = match kind {
        PickerKind::Tag => tag_page_fetcher(backend),
        PickerKind::Author => author_page_fetcher(backend),
    };
    let placeholder = match kind {
        PickerKind::Tag => "pick a tag…",
        PickerKind::Author => "pick an author…",
    };
    view()
        .flex_1()
        .min_w(px(0.0))
        .child(
            ui::popover_panel(picker_trigger(
                move || name().unwrap_or_else(|| placeholder.to_owned()),
                move || name().is_none(),
            ))
            .align(Align::Start)
            .open(move || Some(open.get()))
            .on_open_change(move |e: &PopoverEvent| {
                if let PopoverEvent::OpenChange(next, _) = e {
                    open.set(*next);
                }
            })
            .child(picker_panel(move || {
                let mut picker = PaginatedPickerProps::new(
                    PickerMode::Single,
                    fetcher.clone(),
                    selected.clone(),
                );
                picker.on_select = Some(Rc::new(move |(id, _)| {
                    on_select(id);
                    open.set(false);
                }));
                let (search, empty, no_match) = match kind {
                    PickerKind::Tag => ("Search tags…", "No tags defined", "No matching tags"),
                    PickerKind::Author => (
                        "Search authors…",
                        "No authors defined",
                        "No matching authors",
                    ),
                };
                picker.search_placeholder = search.into();
                picker.empty_label = empty.into();
                picker.no_match_label = no_match.into();
                paginated_picker(picker)
            })),
        )
        .into_element()
}

/// `MultiPicker`: the tags of `includes_any` / `excludes_any` or authors of
/// `includes_any`; the trigger names the first and counts the rest.
fn multi_picker(
    kind: PickerKind,
    c: ReadSignal<Condition>,
    lists: Lists,
    update: impl Fn(Condition) + Copy + 'static,
) -> AnyElement {
    let ids = computed(move || {
        c.with(|c| match kind {
            PickerKind::Tag => c.tag_ids.clone(),
            PickerKind::Author => c.author_ids.clone(),
        })
    });
    let label = move || {
        let ids = ids.get();
        let lookup = |id| match kind {
            PickerKind::Tag => tag_name(lists, id),
            PickerKind::Author => author_name(lists, id),
        };
        let placeholder = match kind {
            PickerKind::Tag => "pick tags…",
            PickerKind::Author => "pick authors…",
        };
        match ids.as_slice() {
            [] => placeholder.to_owned(),
            [only] => lookup(*only),
            [first, rest @ ..] => format!("{} +{}", lookup(*first), rest.len()),
        }
    };
    let (fetcher, search, empty, no_match) = match kind {
        PickerKind::Tag => (
            tag_page_fetcher(lists.backend),
            "Search tags…",
            "No tags defined",
            "No matching tags",
        ),
        PickerKind::Author => (
            author_page_fetcher(lists.backend),
            "Search authors…",
            "No authors defined",
            "No matching authors",
        ),
    };
    view()
        .flex_1()
        .min_w(px(0.0))
        .child(
            ui::popover_panel(picker_trigger(label, move || ids.with(Vec::is_empty)))
                .align(Align::Start)
                .child(picker_panel(move || {
                    let mut picker = PaginatedPickerProps::new(
                        PickerMode::Multi,
                        fetcher.clone(),
                        Rc::new(move || ids.get()),
                    );
                    picker.on_toggle = Some(Rc::new(move |next| match kind {
                        PickerKind::Tag => update(Condition {
                            tag_ids: next,
                            ..c.get_untracked()
                        }),
                        PickerKind::Author => update(Condition {
                            author_ids: next,
                            ..c.get_untracked()
                        }),
                    }));
                    picker.search_placeholder = search.into();
                    picker.empty_label = empty.into();
                    picker.no_match_label = no_match.into();
                    paginated_picker(picker)
                })),
        )
        .into_element()
}
