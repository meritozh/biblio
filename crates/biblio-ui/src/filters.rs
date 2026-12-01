use crate::{app::App, search::Chip, ui::*};
use biblio_core::commands::{file::FilterCondition, settings as prefs};
use nsh_core::prelude::*;
use std::collections::BTreeMap;

mod conditions;
pub use conditions::{Commit, CustomField, NameKind, conditions_editor};
use std::rc::Rc;

const OPS: &[(&str, &str, &[&str])] = &[
    (
        "Authors",
        "authors",
        &["includes", "empty", "not_empty", "count_gte", "count_lt"],
    ),
    (
        "Tags",
        "tags",
        &[
            "includes",
            "excludes",
            "includes_any",
            "excludes_any",
            "empty",
            "not_empty",
            "count_gte",
            "count_lt",
        ],
    ),
    ("Progress", "progress", &["contains", "empty", "not_empty"]),
    ("Name length", "display_name", &["length_gte", "length_lt"]),
    ("Status", "file_status", &["is"]),
    ("Storage", "storage_kind", &["is"]),
    ("Cached", "local_cache", &["empty", "not_empty"]),
    ("Favorite", "favorite", &["is"]),
    (
        "Custom field",
        "custom",
        &["contains", "is", "empty", "not_empty"],
    ),
];
type Presets = BTreeMap<String, Vec<FilterCondition>>;
/// The Filters button and its popover: build a condition (field,
/// operator, value), add it, and keep named presets.
pub fn editor(
    app: App,
    chips: Signal<Vec<Chip>>,
    schema: Option<String>,
    open: Signal<bool>,
) -> AnyElement {
    let opener = trigger("Filters", Some(Icon::Filter), true, false)
        .border_color(clear)
        .child(dynamic(move || {
            let n = chips.with(Vec::len);
            if n == 0 {
                return view().hidden().into_element();
            }
            view()
                .min_w(px(18.))
                .h(px(18.))
                .px(px(5.))
                .items_center()
                .justify_center()
                .rounded(px(9.))
                .bg(accent)
                .child(
                    text(n.to_string())
                        .text_size(px(11.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(on_accent),
                )
                .into_element()
        }));
    let schema = stored(schema);
    popover(opener, move || {
        let conditions =
            chips.with_untracked(|v| v.iter().map(|c| c.1.clone()).collect::<Vec<_>>());
        let db = app.db();
        let scope = schema.get();
        let form = app.load(
            async move {
                let defs = biblio_core::commands::schemas::schema_list(db.clone()).await?;
                let fields = custom_fields(&defs, scope.as_deref());
                let names = condition_names(db, &conditions).await?;
                Ok((conditions, fields, names))
            },
            move |(conditions, fields, names)| {
                conditions_editor(
                    app.db(),
                    conditions.clone(),
                    names.clone(),
                    fields.clone(),
                    Commit::Buffered {
                        apply: Rc::new(move |v| {
                            chips.set(v.into_iter().map(chip).collect());
                            open.set(false);
                        }),
                        cancel: Rc::new(move || open.set(false)),
                    },
                )
            },
        );
        scroll()
            .max_h(move || window().height * 0.62)
            .child(
                stack()
                    .child(form)
                    .child(separator())
                    .child(presets(app, chips)),
            )
            .into_element()
    })
    .popup_style(|s| {
        popup(s)
            .p_3()
            .w(move || (window().width - px(24.)).min(px(580.)))
            .min_w_0()
    })
    .open(move || Some(open.get()))
    .on_open_change(move |e: &nsh_base::PopoverEvent| {
        if let nsh_base::PopoverEvent::OpenChange(next, _) = e {
            open.set(*next);
        }
    })
    .into_element()
}

pub fn custom_fields(
    defs: &[biblio_core::commands::schemas::SchemaDefinition],
    schema: Option<&str>,
) -> Vec<CustomField> {
    let mut fields = BTreeMap::new();
    for def in defs
        .iter()
        .filter(|d| schema.is_none_or(|s| d.schema.id == s))
    {
        for f in def
            .fields
            .iter()
            .filter(|f| f.semantic.is_none() && f.filterable)
        {
            fields
                .entry(f.field_key.clone())
                .or_insert_with(|| f.label.clone());
        }
    }
    fields
        .into_iter()
        .map(|(key, label)| CustomField { key, label })
        .collect()
}

pub async fn condition_names(
    db: biblio_core::Library,
    conditions: &[FilterCondition],
) -> Result<BTreeMap<(NameKind, i64), String>, String> {
    let tags = conditions
        .iter()
        .flat_map(|c| {
            c.tag_id
                .into_iter()
                .chain(c.tag_ids.iter().flatten().copied())
        })
        .collect();
    let authors = conditions.iter().filter_map(|c| c.author_id).collect();
    let (tags, authors) =
        biblio_core::commands::file::listing::filter_names(db, tags, authors).await?;
    Ok(tags
        .into_iter()
        .map(|(id, n)| ((NameKind::Tag, id), n))
        .chain(
            authors
                .into_iter()
                .map(|(id, n)| ((NameKind::Author, id), n)),
        )
        .collect())
}
/// How an operator reads in the condition builder.
fn op_caption(op: &str) -> &'static str {
    match op {
        "includes" => "Includes",
        "excludes" => "Excludes",
        "includes_any" => "Includes any",
        "excludes_any" => "Excludes any",
        "empty" => "Is empty",
        "not_empty" => "Is not empty",
        "count_gte" => "At least",
        "count_lt" => "Fewer than",
        "length_gte" => "At least",
        "length_lt" => "Shorter than",
        "contains" => "Contains",
        "is" => "Is",
        _ => "Matches",
    }
}
pub fn chip(c: FilterCondition) -> Chip {
    let v = c
        .text
        .clone()
        .or_else(|| {
            c.value.as_ref().map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
            })
        })
        .or_else(|| c.tag_id.or(c.author_id).or(c.n).map(|n| n.to_string()))
        .or_else(|| {
            c.tag_ids.as_ref().map(|ids| {
                ids.iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
        })
        .unwrap_or_default();
    Chip(
        format!(
            "{} {} {}",
            c.key.as_ref().unwrap_or(&c.field),
            c.op.replace('_', " "),
            v
        )
        .trim()
        .to_owned(),
        c,
    )
}
fn presets(app: App, chips: Signal<Vec<Chip>>) -> AnyElement {
    let name = signal(String::new());
    let revision = signal(0u64);
    dynamic(move || {
        revision.get();
        let db = app.db();
        app.load(
            async move {
                prefs::settings_get(db, "native_saved_filters".into())
                    .await?
                    .map(|v| serde_json::from_str::<Presets>(&v).map_err(|e| e.to_string()))
                    .unwrap_or_else(|| Ok(Presets::new()))
            },
            move |data| {
                let data = stored(data.clone());
                let write = move |presets: Presets| {
                    let value = serde_json::to_string(&presets).expect("conditions serialize");
                    app.local_job(
                        prefs::settings_set(app.db(), "native_saved_filters".into(), value),
                        move |_| revision.update(|n| *n += 1),
                    );
                };
                let mut list = view().gap(px(1.));
                for (preset, conditions) in data.with(|v| v.clone()) {
                    let doomed = preset.clone();
                    list = list.child(
                        row()
                            .gap_1()
                            .child(
                                control(
                                    preset.clone(),
                                    Variant::Ghost,
                                    ButtonSize::Sm,
                                    None,
                                    move || {
                                        chips.set(conditions.iter().cloned().map(chip).collect())
                                    },
                                )
                                .flex_1()
                                .justify_start(),
                            )
                            .child(icon_button(
                                format!("Delete preset {preset}"),
                                Icon::Trash,
                                None,
                                move || {
                                    let doomed = doomed.clone();
                                    ask(
                                        format!("Delete the preset “{doomed}”?"),
                                        "The filter conditions it saved are forgotten.",
                                        "Delete",
                                        true,
                                        move || {
                                            let mut all = data.with(|v| v.clone());
                                            all.remove(&doomed);
                                            write(all);
                                        },
                                    )
                                },
                            )),
                    );
                }
                view()
                    .gap_2()
                    .child(subheading("Presets"))
                    .child(list)
                    .child(
                        row()
                            .gap_2()
                            .child(input("Preset name", name).flex_1())
                            .child(small("Save current filter", move || {
                                let name = name.get_untracked().trim().to_owned();
                                let conditions = chips
                                    .get_untracked()
                                    .into_iter()
                                    .map(|c| c.1)
                                    .collect::<Vec<_>>();
                                if name.is_empty() || conditions.is_empty() {
                                    app.message
                                        .set("Choose a name and at least one condition".into());
                                    return;
                                }
                                let mut all = data.with(|v| v.clone());
                                all.insert(name, conditions);
                                write(all);
                            })),
                    )
                    .into_element()
            },
        )
    })
    .into_element()
}
