use super::{OPS, op_caption};
use crate::{
    names,
    ui::{picker::*, *},
};
use biblio_core::{Library, commands::file::FilterCondition};
use nsh_core::prelude::*;
use std::{cell::Cell, collections::BTreeMap, rc::Rc};

#[derive(Clone)]
pub struct CustomField {
    pub key: String,
    pub label: String,
}

pub enum Commit {
    /// Rows stay a draft until Apply sends them all; Cancel sends nothing.
    Buffered {
        apply: Rc<dyn Fn(Vec<FilterCondition>)>,
        cancel: Rc<dyn Fn()>,
    },
    /// Every edit sends the whole list.
    Immediate(Rc<dyn Fn(Vec<FilterCondition>)>),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NameKind {
    Author,
    Tag,
}

type Names = BTreeMap<(NameKind, i64), String>;

/// The row editor for filter conditions. `names` gives the display names the
/// caller already knows for author and tag IDs in `conditions`.
pub fn conditions_editor(
    db: Library,
    conditions: Vec<FilterCondition>,
    names: BTreeMap<(NameKind, i64), String>,
    custom: Vec<CustomField>,
    commit: Commit,
) -> AnyElement {
    editor_with_sources(
        conditions,
        names,
        custom,
        commit,
        names::authors(db.clone()),
        names::tags(db),
    )
}

#[derive(Clone, PartialEq)]
struct ConditionRow {
    key: usize,
    condition: FilterCondition,
}

#[derive(Clone, Copy)]
struct Draft {
    rows: Signal<Vec<ConditionRow>>,
    next_key: Stored<usize>,
    commit: Stored<Commit>,
}

impl Draft {
    fn conditions(self) -> Vec<FilterCondition> {
        self.rows
            .with_untracked(|rows| rows.iter().map(|row| row.condition.clone()).collect())
    }

    fn edit(self, edit: impl FnOnce(&mut Vec<ConditionRow>)) {
        self.rows.update(edit);
        let on_change = self.commit.with(|commit| match commit {
            Commit::Immediate(on_change) => Some(on_change.clone()),
            Commit::Buffered { .. } => None,
        });
        if let Some(on_change) = on_change {
            on_change(self.conditions());
        }
    }

    fn update(self, key: usize, edit: impl FnOnce(&mut FilterCondition)) {
        self.edit(|rows| {
            if let Some(row) = rows.iter_mut().find(|row| row.key == key) {
                edit(&mut row.condition);
            }
        });
    }

    fn add(self) {
        let key = self.next_key.get();
        self.next_key.replace(key + 1);
        self.edit(|rows| {
            rows.push(ConditionRow {
                key,
                condition: new_condition("tags".into()),
            });
        });
    }
}

#[derive(Clone, Copy)]
struct Choices {
    names: Signal<Names>,
    custom: Stored<Vec<CustomField>>,
    authors: Stored<Fetch>,
    tags: Stored<Fetch>,
}

fn editor_with_sources(
    conditions: Vec<FilterCondition>,
    names: Names,
    custom: Vec<CustomField>,
    commit: Commit,
    authors: Fetch,
    tags: Fetch,
) -> AnyElement {
    let incoming = conditions
        .into_iter()
        .enumerate()
        .map(|(key, condition)| ConditionRow { key, condition })
        .collect::<Vec<_>>();
    let draft = Draft {
        rows: signal(incoming.clone()),
        next_key: stored(incoming.len()),
        commit: stored(commit),
    };
    let choices = Choices {
        names: signal(names),
        custom: stored(custom),
        authors: stored(authors),
        tags: stored(tags),
    };
    let mut body = view()
        .gap_2()
        .min_w_0()
        .child(when(
            move || draft.rows.with(Vec::is_empty),
            || caption("No filters yet. Add a condition to narrow the library."),
        ))
        .child(each(
            draft.rows,
            |row| row.key,
            move |item, _| condition_row(draft, item, choices),
        ))
        .child(
            row()
                .child(control(
                    "Add condition",
                    Variant::Ghost,
                    ButtonSize::Sm,
                    Some(Icon::Plus),
                    move || draft.add(),
                ))
                .child(when(
                    move || !draft.rows.with(Vec::is_empty),
                    move || ghost("Clear all", move || draft.edit(Vec::clear)),
                )),
        );
    if let Some((apply, cancel)) = draft.commit.with(|commit| match commit {
        Commit::Buffered { apply, cancel } => Some((apply.clone(), cancel.clone())),
        Commit::Immediate(_) => None,
    }) {
        body = body.child(separator()).child(
            row()
                .justify_end()
                .child(button("Cancel", move || {
                    draft.rows.set(incoming.clone());
                    cancel();
                }))
                .child(primary("Apply", move || apply(draft.conditions()))),
        );
    }
    body.into_element()
}

fn condition_row(draft: Draft, item: ReadSignal<ConditionRow>, choices: Choices) -> View {
    let key = item.with_untracked(|row| row.key);
    let field = computed(move || item.with(|row| row.condition.field.clone()));
    let op = computed(move || item.with(|row| row.condition.op.clone()));
    let has_custom = choices.custom.with(|fields| !fields.is_empty());
    let fields = OPS
        .iter()
        .filter(|(_, field, _)| *field != "custom" || has_custom)
        .map(|(label, field, _)| ((*field).into(), (*label).into()))
        .collect();
    wrap()
        .min_w_0()
        .child(
            row_select(
                "Field",
                fields,
                move || Some(field.get()),
                move |value| draft.update(key, |row| *row = new_condition(value)),
            )
            .w(px(110.))
            .flex_shrink_0(),
        )
        .child(when(
            move || field.with(|field| field == "custom"),
            move || {
                let fields = choices.custom.with(|fields| {
                    fields
                        .iter()
                        .map(|field| (field.key.clone(), field.label.clone()))
                        .collect()
                });
                row_select(
                    "Custom field key",
                    fields,
                    move || item.with(|row| row.condition.key.clone()),
                    move |value| draft.update(key, |row| row.key = Some(value)),
                )
                .w(px(110.))
                .flex_shrink_0()
            },
        ))
        .child(dynamic(move || {
            let options = field.with(|field| {
                OPS.iter()
                    .find(|(_, candidate, _)| field == candidate)
                    .map(|(_, _, ops)| {
                        ops.iter()
                            .map(|op| ((*op).into(), op_caption(op).into()))
                            .collect()
                    })
                    .unwrap_or_default()
            });
            row_select(
                "Operator",
                options,
                move || Some(op.get()),
                move |value| draft.update(key, |row| change_operator(row, value)),
            )
            .w(px(116.))
            .flex_shrink_0()
        }))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .child(condition_value(draft, item, choices)),
        )
        .child(icon_button(
            "Remove condition",
            Icon::Close,
            None,
            move || {
                draft.edit(|rows| rows.retain(|row| row.key != key));
            },
        ))
}

fn new_condition(field: String) -> FilterCondition {
    let op = match field.as_str() {
        "display_name" => "length_gte",
        "file_status" | "storage_kind" | "favorite" | "custom" => "is",
        _ => "not_empty",
    };
    FilterCondition {
        op: op.into(),
        value: (field == "favorite").then(|| true.into()),
        field,
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ValueControl {
    None,
    Number,
    Text,
    Name(NameKind),
    Tags,
    Status,
    Storage,
    Favorite,
}

fn value_control(field: &str, op: &str) -> ValueControl {
    match (field, op) {
        (_, "empty" | "not_empty") => ValueControl::None,
        (_, "count_gte" | "count_lt" | "length_gte" | "length_lt") => ValueControl::Number,
        ("authors", "includes") => ValueControl::Name(NameKind::Author),
        ("tags", "includes" | "excludes") => ValueControl::Name(NameKind::Tag),
        ("tags", "includes_any" | "excludes_any") => ValueControl::Tags,
        ("progress" | "custom", "is" | "contains") => ValueControl::Text,
        ("file_status", "is") => ValueControl::Status,
        ("storage_kind", "is") => ValueControl::Storage,
        ("favorite", "is") => ValueControl::Favorite,
        _ => ValueControl::None,
    }
}

fn change_operator(row: &mut FilterCondition, op: String) {
    let mut next = FilterCondition {
        field: row.field.clone(),
        key: row.key.take(),
        ..Default::default()
    };
    match value_control(&next.field, &op) {
        ValueControl::Number => next.n = row.n,
        ValueControl::Name(NameKind::Author) => next.author_id = row.author_id,
        ValueControl::Name(NameKind::Tag) => {
            next.tag_id = row
                .tag_id
                .or_else(|| row.tag_ids.as_ref()?.first().copied());
        }
        ValueControl::Tags => {
            next.tag_ids = Some(
                row.tag_ids
                    .take()
                    .unwrap_or_else(|| row.tag_id.into_iter().collect()),
            );
        }
        ValueControl::Status | ValueControl::Storage | ValueControl::Favorite => {
            next.value = row.value.take();
        }
        ValueControl::Text => next.text = row.text.take(),
        ValueControl::None if row.field == "custom" => next.text = row.text.take(),
        ValueControl::None => {}
    }
    next.op = op;
    *row = next;
}

fn condition_value(draft: Draft, item: ReadSignal<ConditionRow>, choices: Choices) -> AnyElement {
    let key = item.with_untracked(|row| row.key);
    let control =
        computed(move || item.with(|row| value_control(&row.condition.field, &row.condition.op)));
    dynamic(move || match control.get() {
        ValueControl::None => None,
        ValueControl::Number => Some(
            number_input_face()
                .accessibility_label("Count")
                .placeholder("N")
                .min(Some(0.))
                .value(move || item.with(|row| row.condition.n.map(|n| n as f64)))
                .on_change(move |n: &Option<f64>| {
                    draft.update(key, |row| row.n = n.map(|n| n.max(0.) as i64));
                })
                .into_element(),
        ),
        ValueControl::Text => Some(
            input_face()
                .min_h(px(28.))
                .py(px(4.))
                .label("Value")
                .placeholder("Value…")
                .value(move || item.with(|row| row.condition.text.clone().unwrap_or_default()))
                .auto_correct(false)
                .auto_capitalize(AutoCapitalize::None)
                .on_change(move |text: &str| draft.update(key, |row| row.text = Some(text.into())))
                .into_element(),
        ),
        ValueControl::Name(kind) => Some(name_picker(draft, item, choices, kind, false)),
        ValueControl::Tags => Some(name_picker(draft, item, choices, NameKind::Tag, true)),
        kind => {
            let options: &[(&str, &str)] = match kind {
                ValueControl::Status => &[
                    ("available", "Available"),
                    ("missing", "Missing"),
                    ("moved", "Moved"),
                ],
                ValueControl::Storage => &[("local", "Local"), ("remote", "Remote")],
                ValueControl::Favorite => &[("true", "Favorited"), ("false", "Not favorited")],
                _ => unreachable!("other value controls have their own inputs"),
            };
            Some(
                row_select(
                    "Value",
                    options
                        .iter()
                        .map(|(value, label)| ((*value).into(), (*label).into()))
                        .collect(),
                    move || {
                        item.with(|row| {
                            let value = row.condition.value.as_ref()?;
                            if kind == ValueControl::Favorite {
                                let favorite = match value {
                                    serde_json::Value::Bool(b) => *b,
                                    serde_json::Value::String(s)
                                        if matches!(s.as_str(), "true" | "1") =>
                                    {
                                        true
                                    }
                                    serde_json::Value::String(s)
                                        if matches!(s.as_str(), "false" | "0") =>
                                    {
                                        false
                                    }
                                    serde_json::Value::Number(n) if n.as_i64() == Some(1) => true,
                                    serde_json::Value::Number(n) if n.as_i64() == Some(0) => false,
                                    _ => return None,
                                };
                                Some(favorite.to_string())
                            } else {
                                value.as_str().map(str::to_owned)
                            }
                        })
                    },
                    move |value| {
                        draft.update(key, |row| {
                            row.value = Some(if kind == ValueControl::Favorite {
                                (value == "true").into()
                            } else {
                                value.into()
                            });
                        })
                    },
                )
                .into_element(),
            )
        }
    })
}

fn name_picker(
    draft: Draft,
    item: ReadSignal<ConditionRow>,
    choices: Choices,
    kind: NameKind,
    multiple: bool,
) -> AnyElement {
    let key = item.with_untracked(|row| row.key);
    let open = signal(false);
    let (name, placeholder) = match (kind, multiple) {
        (NameKind::Author, _) => ("Author", "Pick an author…"),
        (NameKind::Tag, false) => ("Tag", "Pick a tag…"),
        (NameKind::Tag, true) => ("Tags", "Pick tags…"),
    };
    let first = move || {
        item.with(|row| match (kind, multiple) {
            (NameKind::Author, _) => row.condition.author_id,
            (NameKind::Tag, false) => row.condition.tag_id,
            (NameKind::Tag, true) => row.condition.tag_ids.as_ref()?.first().copied(),
        })
    };
    let caption = move || {
        let Some(id) = first() else {
            return placeholder.into();
        };
        let name = choices
            .names
            .with(|names| names.get(&(kind, id)).cloned())
            .unwrap_or_else(|| format!("#{id}"));
        let extra = item.with(|row| {
            row.condition
                .tag_ids
                .as_ref()
                .map_or(0, |ids| ids.len().saturating_sub(1))
        });
        if multiple && extra != 0 {
            format!("{name} +{extra}")
        } else {
            name
        }
    };
    popover(
        trigger(name, None, false, false)
            .justify_start()
            .min_h(px(28.))
            .px(px(10.))
            .border_color(keyline)
            .child(
                text(caption)
                    .text_size(px(13.))
                    .number_of_lines(1)
                    .text_color(move || {
                        if first().is_some() {
                            ink()
                        } else {
                            secondary()
                        }
                    }),
            ),
        move || {
            let (fetch, words) = match kind {
                NameKind::Author => (
                    choices.authors.get(),
                    Words {
                        search: "Search authors…",
                        empty: "No authors defined",
                        no_match: "No matching authors",
                    },
                ),
                NameKind::Tag => (
                    choices.tags.get(),
                    Words {
                        search: "Search tags…",
                        empty: "No tags defined",
                        no_match: "No matching tags",
                    },
                ),
            };
            let fetch: Fetch = Rc::new(move |query, offset| {
                let page = fetch(query, offset);
                Box::pin(async move {
                    let page = page.await?;
                    choices.names.update(|names| {
                        names.extend(
                            page.items
                                .iter()
                                .map(|item| ((kind, item.id), item.name.clone())),
                        );
                    });
                    Ok(page)
                })
            });
            // The picker's first effect run reads its incoming selection.
            // Later runs report user selections.
            let initial = Cell::new(true);
            let pick = if multiple {
                let ids = signal(
                    item.with_untracked(|row| row.condition.tag_ids.clone().unwrap_or_default()),
                );
                effect(move || {
                    let ids = ids.get();
                    if !initial.replace(false) {
                        draft.update(key, |row| row.tag_ids = Some(ids));
                    }
                });
                Pick::Many(ids)
            } else {
                let id = signal_with(untracked(first), SignalEquals::Never);
                effect(move || {
                    let id = id.get();
                    if !initial.replace(false) {
                        open.set(false);
                        draft.update(key, |row| match kind {
                            NameKind::Author => row.author_id = id,
                            NameKind::Tag => row.tag_id = id,
                        });
                    }
                });
                Pick::One(id)
            };
            picker(fetch, pick, None, words)
        },
    )
    .open(move || Some(open.get()))
    .on_open_change(move |event: &nsh_base::PopoverEvent| {
        if let nsh_base::PopoverEvent::OpenChange(next, _) = event {
            open.set(*next);
        }
    })
    .into_element()
}

#[cfg(test)]
mod tests;
