//! v0.10.0's `components/schemas/SchemaEditorForm.tsx`: the schema
//! editor's basic info, field designer, pipeline steps and the
//! extension-overlap warning, editing a [`SchemaDraft`] in place.

use crate::{
    model::schema_draft::{
        CUSTOM_FIELD_TYPES, FieldDraft, SchemaDraft, StepDraft, TEMPLATES, draft_for_template,
    },
    runtime::Backend,
    ui::{self, ActionDialog, BadgeVariant, BtnSize, Choice, Icon, Variant},
};
use biblio_core::commands::{schema_admin::schema_field_data_count, schemas::SchemaDefinition};
use nsh_base::{input, theme};
use nsh_core::{element::Input, prelude::*};

/// `ExtensionConflicts`' list: each of the draft's extensions (trimmed,
/// without a leading dot, lowercased, once each in the order typed) that
/// other schemas also accept, with their names joined by `, `.
pub fn extension_conflicts(
    draft: &SchemaDraft,
    schemas: &[SchemaDefinition],
) -> Vec<(String, String)> {
    let mut mine: Vec<String> = Vec::new();
    for ext in draft.extensions_text.split(',') {
        let ext = ext.trim();
        let ext = ext.strip_prefix('.').unwrap_or(ext).to_lowercase();
        if !ext.is_empty() && !mine.contains(&ext) {
            mine.push(ext);
        }
    }
    mine.into_iter()
        .filter_map(|ext| {
            let others: Vec<String> = schemas
                .iter()
                .filter(|d| {
                    d.schema.id != draft.id
                        && crate::model::category_schema::accepted_extensions(d).contains(&ext)
                })
                .map(|d| d.schema.name.clone())
                .collect();
            (!others.is_empty()).then(|| (ext, others.join(", ")))
        })
        .collect()
}

/// Moves row `index` of `rows` by `delta` (`moveField` / `moveStep`);
/// nothing past either end.
fn move_row<T>(rows: &mut Vec<T>, index: usize, delta: isize) {
    let target = index as isize + delta;
    if target < 0 || target as usize >= rows.len() || index >= rows.len() {
        return;
    }
    let row = rows.remove(index);
    rows.insert(target as usize, row);
}

/// A field-removal waiting for confirmation: the row and how many files
/// hold a value for it.
#[derive(Clone, Copy, PartialEq)]
struct Removal {
    index: usize,
    count: i64,
}

/// The form. `draft` is the dialog's draft; `is_create` unlocks the slug
/// and re-seeds fields and steps when the template changes.
pub(super) fn schema_editor_form(
    draft: Signal<SchemaDraft>,
    is_create: bool,
    schemas: Signal<Vec<SchemaDefinition>>,
    backend: Backend,
) -> View {
    let removal = signal(None::<Removal>);
    let new_key = signal(String::new());
    let new_label = signal(String::new());
    let new_type = signal(SharedString::from("text"));
    let new_options = signal(String::new());

    let remove_at = move |index: usize| {
        draft.update(|d| {
            if index < d.fields.len() {
                d.fields.remove(index);
            }
        })
    };

    // `requestRemoveField`.
    let request_remove = move |index: usize| {
        let Some(field) = draft.with_untracked(|d| d.fields.get(index).cloned()) else {
            return;
        };
        if field.is_new {
            remove_at(index);
            return;
        }
        let schema_id = draft.with_untracked(|d| d.id.clone());
        backend.run(
            move |lib| schema_field_data_count(lib, schema_id, field.field_key),
            move |count| {
                if count == 0 {
                    remove_at(index);
                } else {
                    removal.set(Some(Removal { index, count }));
                }
            },
            |e| ui::alert(format!("Failed to check field data: {e}")),
        );
    };

    // `addField`.
    let add_field = move || {
        let key = new_key.get_untracked().trim().to_owned();
        let label = new_label.get_untracked();
        if key.is_empty() || label.trim().is_empty() {
            return;
        }
        if draft.with_untracked(|d| d.fields.iter().any(|f| f.field_key == key)) {
            ui::alert(format!("Field \"{key}\" already exists."));
            return;
        }
        let field_type = new_type.get_untracked().to_string();
        let options_text = (field_type == "enum").then(|| new_options.get_untracked());
        batch(|| {
            draft.update(|d| {
                d.fields.push(FieldDraft {
                    field_key: key,
                    semantic: None,
                    field_type,
                    label: label.trim().to_owned(),
                    options_text,
                    form_visible: true,
                    card_visible: false,
                    sortable: false,
                    filterable: false,
                    required: false,
                    is_new: true,
                })
            });
            new_key.set(String::new());
            new_label.set(String::new());
            new_type.set("text".into());
            new_options.set(String::new());
        });
    };

    view()
        .gap(px(20.0))
        .py_4()
        // ── Basic info ──
        .child(
            view()
                .flex_row()
                .gap_4()
                .child(
                    cell()
                        .child(label("Name"))
                        .child(draft_input(draft, "Name", |d| &d.name, |d, v| d.name = v)
                            .placeholder("e.g. Podcast")),
                )
                .child(
                    cell()
                        .child(label("Slug"))
                        .child(
                            draft_input(draft, "Slug", |d| &d.id, |d, v| d.id = v)
                                .placeholder("e.g. podcast")
                                .disabled(!is_create)
                                .font_family(ui::mono_family),
                        )
                        .child(help(if is_create {
                            "Lowercase letters, digits, underscores; starts with a letter. Immutable after creation."
                        } else {
                            "The slug is immutable — categories and prompts reference it."
                        })),
                ),
        )
        .child(
            view()
                .flex_row()
                .gap_4()
                .child(
                    cell()
                        .child(label("Pipeline template"))
                        .child(
                            ui::select_field(
                                || {
TEMPLATES
                                    .iter()
                                    .map(|(v, l)| Choice::new(*v, *l))
                                    .collect::<Vec<_>>()
},
                                move || {
                                    Some(SharedString::from(
                                        draft.with(|d| d.pipeline_template.clone()),
                                    ))
                                },
                                "",
                            )
                            .accessibility_label("Pipeline template")
                            .on_change(move |v: &Option<SharedString>| {
                                let Some(v) = v.as_ref().map(|v| v.to_string()) else {
                                    return;
                                };
                                if is_create {
                                    // Re-seed the field + step lists from the new template.
                                    let (id, name) =
                                        draft.with_untracked(|d| (d.id.clone(), d.name.clone()));
                                    let seeded =
                                        schemas.with_untracked(|s| draft_for_template(&v, s));
                                    draft.set(SchemaDraft {
                                        id,
                                        name,
                                        ..seeded
                                    });
                                } else {
                                    draft.update(|d| d.pipeline_template = v);
                                }
                            }),
                        )
                        .child(help(
                            "Which built-in import pipeline (and its prompts) files under this schema run through.",
                        )),
                )
                .child(
                    cell()
                        .child(label("Accepted extensions"))
                        .child(
                            draft_input(
                                draft,
                                "Accepted extensions",
                                |d| &d.extensions_text,
                                |d, v| d.extensions_text = v,
                            )
                            .placeholder("e.g. mp3, m4a")
                            .font_family(ui::mono_family),
                        )
                        .child(help(
                            "Comma-separated, without dots. Used to route files when no category is chosen yet.",
                        ))
                        .child(extension_conflict_box(draft, schemas)),
                ),
        )
        .child(
            view().child(label("Description")).child(
                draft_input(
                    draft,
                    "Description",
                    |d| &d.description,
                    |d, v| d.description = v,
                )
                .placeholder("Optional"),
            ),
        )
        // ── Field designer ──
        .child(
            section("Fields", "Order here is the form render order")
                .child(view().gap_2().child(each(
                    move || draft.with(|d| d.fields.clone()),
                    |f: &FieldDraft| f.field_key.clone(),
                    move |field, index| field_row(draft, field, index, request_remove),
                )))
                .child(
                    view()
                        .mt_4()
                        .rounded_lg()
                        .border_1()
                        .border_dashed()
                        .border_color(move || theme().border)
                        .p_3()
                        .child(
                            ui::muted("Add custom field")
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .mb_2(),
                        )
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(
                                    ui::text_field(new_key)
                                        .label("Field key")
                                        .placeholder("key (e.g. publisher)")
                                        .h_8()
                                        .w(px(160.0))
                                        .font_family(ui::mono_family),
                                )
                                .child(
                                    ui::text_field(new_label)
                                        .label("Field label")
                                        .placeholder("Label")
                                        .h_8()
                                        .flex_1(),
                                )
                                .child(
                                    view().w(px(112.0)).child(
                                        ui::select_field(
                                            || {
CUSTOM_FIELD_TYPES
                                                .iter()
                                                .map(|(v, l)| Choice::new(*v, *l))
                                                .collect::<Vec<_>>()
},
                                            move || Some(new_type.get()),
                                            "",
                                        )
                                        .accessibility_label("Field type")
                                        .on_change(move |v: &Option<SharedString>| {
                                            if let Some(v) = v {
                                                new_type.set(v.clone());
                                            }
                                        }),
                                    ),
                                )
                                .child(
                                    ui::btn(Variant::Outline, BtnSize::Sm)
                                        .h_8()
                                        .accessibility_label("Add field")
                                        .disabled(move || {
                                            new_key.with(|k| k.trim().is_empty())
                                                || new_label.with(|l| l.trim().is_empty())
                                        })
                                        .on_press(add_field)
                                        .child(ui::icon(Icon::Plus)),
                                ),
                        )
                        .child(when(
                            move || new_type.with(|t| t == "enum"),
                            move || {
                                ui::text_field(new_options)
                                    .label("Field options")
                                    .placeholder(
                                        "Options, comma-separated (e.g. ongoing, completed)",
                                    )
                                    .h_8()
                                    .mt_2()
                            },
                        )),
                ),
        )
        // ── Pipeline steps ──
        .child(
            section(
                "Pipeline steps",
                "Disabled steps are skipped at import; order drives the Prompts page",
            )
            .child(
                view()
                    .gap_2()
                    .child(each(
                        move || draft.with(|d| d.steps.clone()),
                        |s: &StepDraft| s.step_key.clone(),
                        move |step, index| step_row(draft, step, index),
                    ))
                    .child(when(
                        move || draft.with(|d| d.steps.is_empty()),
                        || {
                            ui::muted(
                                "No steps — pick a pipeline template above to seed the default set.",
                            )
                            .text_xs()
                        },
                    )),
            ),
        )
        // Field-removal confirmation.
        .child(ui::action_dialog(
            move || removal.with(Option::is_some),
            move || {
                let Removal { index, count } = removal.get_untracked().unwrap_or(Removal {
                    index: usize::MAX,
                    count: 0,
                });
                let field_label = draft
                    .with_untracked(|d| d.fields.get(index).map(|f| f.label.clone()))
                    .unwrap_or_default();
                ActionDialog {
                    title: "Remove field".into(),
                    description: ui::modal_description(format!(
                        "{count} file{} have a value stored for \"{field_label}\". Removing the \
                         field deletes that data permanently when you save.",
                        if count == 1 { "" } else { "s" }
                    )),
                    cancel_label: "Keep field".into(),
                    action_label: Box::new(|| "Remove and delete data".into()),
                    action_disabled: Box::new(|| false),
                    destructive: true,
                }
            },
            // `confirmRemoveField`.
            move || {
                if let Some(Removal { index, .. }) = removal.get_untracked() {
                    batch(|| {
                        remove_at(index);
                        removal.set(None);
                    });
                }
            },
            move || removal.set(None),
        ))
}

/// One grid cell of the basic info.
fn cell() -> View {
    view().flex_1().min_w(px(0.0))
}

/// `Label` with `text-sm font-medium mb-2 block`.
fn label(content: &'static str) -> Text {
    ui::field_label(content).mb_2()
}

/// The `text-xs text-muted-foreground mt-1.5` line under a control.
fn help(content: &'static str) -> Text {
    ui::muted(content).text_xs().mt(px(6.0))
}

/// A designer section: `pt-2 border-t`, its heading and hint.
fn section(title: &'static str, hint: &'static str) -> View {
    view()
        .pt_2()
        .border_t_1()
        .border_color(move || theme().border)
        .child(
            view()
                .flex_row()
                .items_baseline()
                .justify_between()
                .mb_3()
                .child(ui::field_label(title))
                .child(ui::muted(hint).text_xs()),
        )
}

/// An `Input` bound to one text of the draft.
fn draft_input(
    draft: Signal<SchemaDraft>,
    name: &'static str,
    read: fn(&SchemaDraft) -> &String,
    write: fn(&mut SchemaDraft, String),
) -> Input {
    ui::field_style(input())
        .label(name)
        .value(move || draft.with(|d| read(d).clone()))
        .on_change(move |next: &str| {
            let next = next.to_owned();
            draft.update(|d| write(d, next));
        })
}

/// The `h-4 w-4` ghost arrow that moves a row.
fn arrow_button(
    glyph: Icon,
    name: &'static str,
    disabled: impl Fn() -> bool + 'static,
    press: impl Fn() + 'static,
) -> impl IntoElement {
    ui::btn(Variant::Ghost, BtnSize::Icon)
        .size_4()
        .rounded_sm()
        .accessibility_label(name)
        .disabled(disabled)
        .on_press(press)
        .child(ui::icon_sized(glyph, 12.0))
}

/// A switch with its `text-xs text-muted-foreground` caption.
fn captioned_switch(
    caption: &'static str,
    name: &'static str,
    checked: impl Fn() -> bool + 'static,
    change: impl Fn(bool) + 'static,
) -> View {
    view()
        .flex_row()
        .items_center()
        .gap_1()
        .child(
            ui::toggle_switch(checked)
                .accessibility_label(name)
                .on_change(move |on: &bool| change(*on)),
        )
        .child(ui::muted(caption).text_xs())
}

/// The bordered row both lists use.
fn row_box() -> View {
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .px_3()
        .py_2()
}

/// One field of the designer.
fn field_row(
    draft: Signal<SchemaDraft>,
    field: ReadSignal<FieldDraft>,
    index: ReadSignal<usize>,
    request_remove: impl Fn(usize) + Copy + 'static,
) -> View {
    let patch = move |f: &dyn Fn(&mut FieldDraft)| {
        let i = index.get_untracked();
        draft.update(|d| {
            if let Some(row) = d.fields.get_mut(i) {
                f(row);
            }
        });
    };
    let moved = move |delta: isize| {
        let i = index.get_untracked();
        draft.update(|d| move_row(&mut d.fields, i, delta));
    };
    let key = field.with_untracked(|f| f.field_key.clone());
    let custom = move || field.with(|f| f.semantic.is_none());
    row_box()
        .child(
            view()
                .child(arrow_button(
                    Icon::ArrowUp,
                    "Move up",
                    move || index.get() == 0,
                    move || moved(-1),
                ))
                .child(arrow_button(
                    Icon::ArrowDown,
                    "Move down",
                    move || index.get() + 1 >= draft.with(|d| d.fields.len()),
                    move || moved(1),
                )),
        )
        .child(
            view().flex_1().min_w(px(0.0)).child(
                ui::field_style(input())
                    .h_8()
                    .label(format!("Label of {key}"))
                    .value(move || field.with(|f| f.label.clone()))
                    .on_change(move |next: &str| {
                        let next = next.to_owned();
                        patch(&|f| f.label = next.clone());
                    }),
            ),
        )
        .child(
            ui::mono(key.clone())
                .text_xs()
                .text_color(move || theme().muted_foreground)
                .w(px(112.0))
                .number_of_lines(1),
        )
        .child(dynamic(move || {
            let (variant, word) = field.with(|f| match &f.semantic {
                Some(semantic) => (BadgeVariant::Secondary, semantic.clone()),
                None => (BadgeVariant::Gray, f.field_type.clone()),
            });
            untracked(|| ui::badge(variant, word).w(px(80.0)).justify_center())
        }))
        .child(captioned_switch(
            "Form",
            "Show in form",
            move || field.with(|f| f.form_visible),
            move |on| patch(&|f| f.form_visible = on),
        ))
        .child(captioned_switch(
            "Card",
            "Show on card",
            move || field.with(|f| f.card_visible),
            move |on| patch(&|f| f.card_visible = on),
        ))
        .child(when(custom, move || {
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(captioned_switch(
                    "Sort",
                    "Sortable",
                    move || field.with(|f| f.sortable),
                    move |on| patch(&|f| f.sortable = on),
                ))
                .child(captioned_switch(
                    "Filter",
                    "Filterable",
                    move || field.with(|f| f.filterable),
                    move |on| patch(&|f| f.filterable = on),
                ))
                .child(
                    ui::btn(Variant::Ghost, BtnSize::Icon)
                        .size_8()
                        .text_color(move || theme().destructive)
                        .accessibility_label(format!(
                            "Remove {}",
                            field.with_untracked(|f| f.field_key.clone())
                        ))
                        .on_press(move || request_remove(index.get_untracked()))
                        .child(ui::icon(Icon::Trash2)),
                )
        }))
}

/// One pipeline step.
fn step_row(
    draft: Signal<SchemaDraft>,
    step: ReadSignal<StepDraft>,
    index: ReadSignal<usize>,
) -> View {
    let moved = move |delta: isize| {
        let i = index.get_untracked();
        draft.update(|d| move_row(&mut d.steps, i, delta));
    };
    let label = step.with_untracked(|s| s.label.clone());
    row_box()
        .child(
            view()
                .child(arrow_button(
                    Icon::ArrowUp,
                    "Move step up",
                    move || index.get() == 0,
                    move || moved(-1),
                ))
                .child(arrow_button(
                    Icon::ArrowDown,
                    "Move step down",
                    move || index.get() + 1 >= draft.with(|d| d.steps.len()),
                    move || moved(1),
                )),
        )
        .child(
            text(move || step.with(|s| SharedString::from(s.label.clone())))
                .text_sm()
                .flex_1(),
        )
        .child(
            ui::mono(move || step.with(|s| SharedString::from(s.step_key.clone())))
                .text_xs()
                .text_color(move || theme().muted_foreground),
        )
        .child(
            ui::toggle_switch(move || step.with(|s| s.enabled))
                .accessibility_label(format!("Enable {label}"))
                .on_change(move |on: &bool| {
                    let on = *on;
                    let i = index.get_untracked();
                    draft.update(|d| {
                        if let Some(s) = d.steps.get_mut(i) {
                            s.enabled = on;
                        }
                    });
                }),
        )
}

/// `ExtensionConflicts`: the amber box under the extensions.
fn extension_conflict_box(
    draft: Signal<SchemaDraft>,
    schemas: Signal<Vec<SchemaDefinition>>,
) -> impl IntoElement {
    let conflicts = move || draft.with(|d| schemas.with(|s| extension_conflicts(d, s)));
    when(
        move || !conflicts().is_empty(),
        move || {
            view()
                .mt_2()
                .rounded_lg()
                .border_1()
                .border_color(move || ui::token("warning").opacity(0.3))
                .bg(move || ui::token("warning-muted"))
                .px_3()
                .py_2()
                .child(each(
                    conflicts,
                    |(ext, _): &(String, String)| ext.clone(),
                    |conflict, _| {
                        text(move || {
                            conflict.with(|(ext, others)| {
                            SharedString::from(format!(
                                ".{ext} is also used by {others} — when no category is picked at \
                                 import, the schema with the lower sort order wins."
                            ))
                        })
                        })
                        .text_xs()
                        .text_color(move || ui::token("warning"))
                    },
                ))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::category_schema::builtin_fallback;

    #[test]
    fn conflicts_name_the_other_schemas_once_per_extension() {
        let schemas = builtin_fallback();
        let draft = SchemaDraft {
            id: "comic".into(),
            extensions_text: " .ZIP, zip, txt, mp3, ".into(),
            ..SchemaDraft::default()
        };
        assert_eq!(
            extension_conflicts(&draft, schemas),
            [
                ("zip".to_owned(), "Galgame".to_owned()),
                ("txt".to_owned(), "Novel".to_owned()),
            ]
        );
        let none = SchemaDraft {
            extensions_text: " , ".into(),
            ..SchemaDraft::default()
        };
        assert!(extension_conflicts(&none, schemas).is_empty());
    }

    #[test]
    fn rows_move_within_bounds() {
        let mut rows = vec![1, 2, 3];
        move_row(&mut rows, 0, -1);
        assert_eq!(rows, [1, 2, 3]);
        move_row(&mut rows, 0, 1);
        assert_eq!(rows, [2, 1, 3]);
        move_row(&mut rows, 2, -1);
        assert_eq!(rows, [2, 3, 1]);
        move_row(&mut rows, 2, 1);
        assert_eq!(rows, [2, 3, 1]);
    }
}
