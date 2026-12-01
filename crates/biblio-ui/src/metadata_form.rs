//! Schema-driven fields shared by file editing and import review.

use crate::{
    app::run_service,
    filters::NameKind,
    names,
    ui::{
        picker::{Create, Fetch, Pick, Words, picker},
        *,
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use biblio_core::{
    Library,
    commands::{MetadataInput, cover, processing, schemas::SchemaFieldRow},
};
use nsh_base::{Date, DateTime, PickedDate};
use nsh_core::prelude::*;
use std::{collections::BTreeMap, future::Future, pin::Pin, rc::Rc};

#[derive(Clone, Default)]
pub struct FormValues {
    pub display_name: String,
    pub category_id: Option<i64>,
    pub author_ids: Vec<i64>,
    pub tag_ids: Vec<i64>,
    pub progress: String,
    /// Custom field values by `field_key`, as typed.
    pub custom: BTreeMap<String, String>,
    pub cover: CoverIntent,
}

#[derive(Clone, Default, PartialEq)]
pub enum CoverIntent {
    #[default]
    Keep,
    Replace {
        bytes: std::sync::Arc<[u8]>,
        mime: String,
    },
    Staged(String),
    Remove,
}

pub struct FormContext {
    pub db: Library,
    /// The Schema's fields, as `schema_list` returns them.
    pub fields: Vec<SchemaFieldRow>,
    pub categories: Vec<(i64, String)>,
    pub names: BTreeMap<(NameKind, i64), String>,
    /// The file whose stored cover previews under `Keep`, if any.
    pub file_id: Option<i64>,
}

enum StoredCover {
    File(i64),
    Staged(String),
}

type Preview = Pin<Box<dyn Future<Output = Result<Option<String>, String>>>>;

struct Sources {
    names: Rc<dyn Fn(NameKind) -> (Fetch, Create)>,
    cover: Rc<dyn Fn(StoredCover) -> Preview>,
    replacement: fn() -> Result<Option<CoverIntent>, String>,
}

/// The form for a file's metadata in Schema order. The dialog that hosts it
/// reads `values` and calls `validate`.
pub fn metadata_form(values: Signal<FormValues>, context: FormContext) -> AnyElement {
    let FormContext {
        db,
        fields,
        categories,
        names,
        file_id,
    } = context;
    let cover_db = db.clone();
    render_form(
        values,
        fields,
        categories,
        names,
        file_id,
        Sources {
            names: Rc::new(move |kind| match kind {
                NameKind::Author => (names::authors(db.clone()), names::create_author(db.clone())),
                NameKind::Tag => (names::tags(db.clone()), names::create_tag(db.clone())),
            }),
            cover: Rc::new(move |source| Box::pin(load_cover(cover_db.clone(), source))),
            replacement: choose_replacement,
        },
    )
}

fn render_form(
    values: Signal<FormValues>,
    mut fields: Vec<SchemaFieldRow>,
    categories: Vec<(i64, String)>,
    names: BTreeMap<(NameKind, i64), String>,
    file_id: Option<i64>,
    sources: Sources,
) -> AnyElement {
    fields.sort_by_key(|field| field.order_index);
    let names = signal(names);
    let mut form = stack().children(
        fields
            .iter()
            .filter(|field| field.form_visible)
            .filter_map(|field| {
                let control = match field.semantic.as_deref() {
                    Some("display_name") => form_input(
                        &field.label,
                        "File name",
                        move || values.with(|form| form.display_name.clone()),
                        move |value| values.update(|form| form.display_name = value),
                    )
                    .into_element(),
                    Some("category") => select(
                        &field.label,
                        categories
                            .iter()
                            .map(|(id, name)| (id.to_string(), name.clone()))
                            .collect(),
                        move || values.with(|form| form.category_id.map(|id| id.to_string())),
                        move |value| values.update(|form| form.category_id = value.parse().ok()),
                    )
                    .into_element(),
                    Some("authors") | Some("tags") => {
                        let kind = if field.semantic.as_deref() == Some("authors") {
                            NameKind::Author
                        } else {
                            NameKind::Tag
                        };
                        let (fetch, create) = (sources.names)(kind);
                        name_field(values, names, kind, fetch, create)
                    }
                    Some("progress") => form_input(
                        &field.label,
                        "e.g. 50%, Chapter 5, Reading…",
                        move || values.with(|form| form.progress.clone()),
                        move |value| values.update(|form| form.progress = value),
                    )
                    .into_element(),
                    Some("cover") => {
                        cover_field(values, file_id, sources.cover.clone(), sources.replacement)
                    }
                    Some("volume") | None => metadata_control(values, field)?,
                    Some(_) => return None,
                };
                Some(
                    view()
                        .gap_1()
                        .min_w_0()
                        .child(field_label(&field.label))
                        .child(control),
                )
            })
            .collect::<Vec<_>>(),
    );
    if file_id.is_none()
        && !fields
            .iter()
            .any(|f| f.semantic.as_deref() == Some("cover"))
    {
        form = form.child(
            view()
                .gap_1()
                .child(field_label("Cover"))
                .child(cover_field(
                    values,
                    None,
                    sources.cover,
                    sources.replacement,
                )),
        );
    }
    form.into_element()
}

fn form_input(
    name: &str,
    placeholder: &str,
    value: impl Fn() -> String + 'static,
    change: impl Fn(String) + 'static,
) -> Input {
    input_face()
        .label(name.to_owned())
        .placeholder(placeholder.to_owned())
        .value(value)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .on_change(move |value: &str| change(value.to_owned()))
}

fn metadata_type(field: &SchemaFieldRow) -> Option<&str> {
    match field.semantic.as_deref() {
        Some("volume") => Some("number"),
        None => Some(field.field_type.as_str()),
        Some(_) => None,
    }
}

fn enum_options(field: &SchemaFieldRow) -> Vec<String> {
    field
        .options
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok())
        .unwrap_or_default()
}

const DATE_FORMAT: &str = "%Y-%m-%d";

fn parse_date(value: &str) -> Option<DateTime> {
    let date = Date::Single(value.parse().ok()).start()?;
    (value.len() == 10 && date.to_string() == value).then(|| date.into())
}

fn parse_number(value: &str) -> Option<f64> {
    value.parse::<f64>().ok().filter(|value| value.is_finite())
}

fn metadata_control(values: Signal<FormValues>, field: &SchemaFieldRow) -> Option<AnyElement> {
    let key = stored(field.field_key.clone());
    let value = move || {
        values.with(|form| key.with(|key| form.custom.get(key).cloned().unwrap_or_default()))
    };
    let change = move |value: String| {
        values.update(|form| {
            key.with(|key| {
                if value.is_empty() {
                    form.custom.remove(key);
                } else {
                    form.custom.insert(key.clone(), value);
                }
            })
        })
    };
    let name = &field.label;
    let kind = metadata_type(field)?;
    Some(match kind {
        "text" => form_input(name, "", value, change).into_element(),
        "number" | "rating" => {
            let mut number = number_input_face()
                .accessibility_label(name.clone())
                .value(move || parse_number(&value()))
                .on_change(move |next: &Option<f64>| {
                    change(next.map(|next| next.to_string()).unwrap_or_default())
                });
            if kind == "rating" {
                number = number.min(0.).max(5.).step(1.).placeholder("0–5");
            }
            number.into_element()
        }
        "date" => date_control(name, value, change),
        "enum" => {
            let options = enum_options(field);
            let items = std::iter::once((String::new(), "—".into()))
                .chain(
                    options
                        .into_iter()
                        .filter(|option| !option.is_empty())
                        .map(|option| (option.clone(), option)),
                )
                .collect();
            select(name, items, move || Some(value()), change).into_element()
        }
        "bool" => nsh_base::switch()
            .accessibility_label(name.clone())
            .checked(move || value() == "true")
            .on_change(move |next: &bool| change(next.to_string()))
            .self_start()
            .rounded(px(RADIUS))
            .focus(|s| s.outline(px(2.)).outline_color(accent))
            .track_style(|s| {
                s.flex_row()
                    .items_center()
                    .justify_start()
                    .w(px(34.))
                    .h(px(20.))
                    .p(px(2.))
                    .rounded(px(10.))
                    .bg(rule)
                    .checked(|s| s.justify_end().bg(accent))
            })
            .thumb_style(|s| s.size(px(16.)).rounded(px(8.)).bg(sheet))
            .into_element(),
        _ => return None,
    })
}

fn date_control(
    name: &str,
    value: impl Fn() -> String + Copy + 'static,
    change: impl Fn(String) + 'static,
) -> AnyElement {
    let caption = move || {
        let current = value();
        if current.is_empty() {
            "Choose a date…".into()
        } else {
            current
        }
    };
    nsh_base::date_picker()
        .accessibility_label(name.to_owned())
        .date_format(DATE_FORMAT)
        .value(move || parse_date(&value()).unwrap_or_default())
        .on_change(move |date: &PickedDate| {
            change(
                date.value
                    .format(DATE_FORMAT)
                    .map(|d| d.to_string())
                    .unwrap_or_default(),
            )
        })
        .cleanable(true)
        .clear_button(icon(Icon::Close, secondary))
        .clear_button_accessibility_label(format!("Clear {name}"))
        .clear_button_class("focus:outline-2")
        .clear_button_style(|s| {
            s.size(px(28.))
                .rounded(px(RADIUS_SM))
                .items_center()
                .justify_center()
                .outline_color(accent)
        })
        .flex_row()
        .items_center()
        .gap_1()
        .offset(px(4.))
        .popup_style(|s| popup(s).p_2())
        .item_class("focus:outline-2")
        .item_style(|s| {
            s.min_w(px(32.))
                .min_h(px(28.))
                .px_1()
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SM))
                .text_color(ink)
                .outline_color(accent)
                .selected(|s| s.bg(tint))
        })
        .trigger(
            trigger(name, None, false, false)
                .w(px(200.))
                .px(px(10.))
                .justify_between()
                .bg(sheet)
                .border_color(keyline)
                .child(text(caption).text_color(ink).text_size(px(14.)))
                .child(
                    icon(Icon::Disclosure, secondary).rotate(Radians(std::f32::consts::FRAC_PI_2)),
                ),
        )
        .into_element()
}

fn selected_ids(values: &mut FormValues, kind: NameKind) -> &mut Vec<i64> {
    match kind {
        NameKind::Author => &mut values.author_ids,
        NameKind::Tag => &mut values.tag_ids,
    }
}

fn name_field(
    values: Signal<FormValues>,
    names: Signal<BTreeMap<(NameKind, i64), String>>,
    kind: NameKind,
    fetch: Fetch,
    create: Create,
) -> AnyElement {
    let selected = computed(move || {
        values.with(|form| match kind {
            NameKind::Author => form.author_ids.clone(),
            NameKind::Tag => form.tag_ids.clone(),
        })
    });
    let picked = signal(selected.get_untracked());
    effect(move || picked.set(selected.get()));
    effect(move || {
        let ids = picked.get();
        if ids != selected.get_untracked() {
            values.update(|form| *selected_ids(form, kind) = ids);
        }
    });

    let (name, search, empty, no_match) = match kind {
        NameKind::Author => (
            "Add authors",
            "Search or create author…",
            "No authors yet",
            "No matching authors",
        ),
        NameKind::Tag => (
            "Add tags",
            "Search or create tag…",
            "No tags yet",
            "No matching tags",
        ),
    };
    let fetch: Fetch = Rc::new(move |query, offset| {
        let page = fetch(query, offset);
        Box::pin(async move {
            let page = page.await?;
            names.update(|known| {
                known.extend(
                    page.items
                        .iter()
                        .map(|item| ((kind, item.id), item.name.clone())),
                )
            });
            Ok(page)
        })
    });
    let create: Create = Rc::new(move |query| {
        let item = create(query);
        Box::pin(async move {
            let item = item.await?;
            names.update(|known| {
                known.insert((kind, item.id), item.name.clone());
            });
            Ok(item)
        })
    });

    wrap()
        .child(dynamic(move || {
            names.with(|names| {
                selected
                    .get()
                    .into_iter()
                    .map(|id| {
                        let name = names
                            .get(&(kind, id))
                            .cloned()
                            .unwrap_or_else(|| format!("#{id}"));
                        chip(name, move || {
                            values.update(|form| {
                                selected_ids(form, kind).retain(|&current| current != id)
                            })
                        })
                        .bg(tint)
                        .border_color(accent)
                    })
                    .collect::<Vec<_>>()
            })
        }))
        .child(popover(
            trigger(name, Some(Icon::Plus), false, false)
                .gap_1()
                .child(label("Add…").text_size(px(13.))),
            move || {
                picker(
                    fetch.clone(),
                    Pick::Many(picked),
                    Some(create.clone()),
                    Words {
                        search,
                        empty,
                        no_match,
                    },
                )
            },
        ))
        .into_element()
}

async fn load_cover(db: Library, source: StoredCover) -> Result<Option<String>, String> {
    let task = run_service(async move {
        match source {
            StoredCover::File(id) => match cover::cover_get(db, id).await {
                Ok(cover) => Ok(Some(format!(
                    "data:{};base64,{}",
                    cover.mime_type, cover.data
                ))),
                Err(error) if error == "COVER_NOT_FOUND" => Ok(None),
                Err(error) => Err(error),
            },
            StoredCover::Staged(token) => processing::prepared_cover_get(db, token)
                .await
                .map(|cover| Some(format!("data:{};base64,{}", cover.mime_type, cover.data))),
        }
    });
    let abort = task.abort_handle();
    cleanup(move || abort.abort());
    task.await.map_err(|error| error.to_string())?
}

fn choose_replacement() -> Result<Option<CoverIntent>, String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Images", &["jpg", "jpeg", "png", "webp", "gif"])
        .pick_file()
    else {
        return Ok(None);
    };
    let mime = match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        _ => "image/jpeg",
    };
    let bytes =
        std::fs::read(path).map_err(|error| format!("Could not read the cover: {error}"))?;
    Ok(Some(CoverIntent::Replace {
        bytes: bytes.into(),
        mime: mime.into(),
    }))
}

fn cover_field(
    values: Signal<FormValues>,
    file_id: Option<i64>,
    load: Rc<dyn Fn(StoredCover) -> Preview>,
    replacement: fn() -> Result<Option<CoverIntent>, String>,
) -> AnyElement {
    let intent = computed(move || values.with(|form| form.cover.clone()));
    let preview = signal(Ok(None::<String>));
    let waiting = signal(false);
    let error = signal(None::<String>);
    effect(move || {
        let source = match intent.get() {
            CoverIntent::Keep => file_id.map(StoredCover::File),
            CoverIntent::Staged(token) => Some(StoredCover::Staged(token)),
            CoverIntent::Replace { bytes, mime } => {
                waiting.set(false);
                preview.set(Ok(Some(format!(
                    "data:{mime};base64,{}",
                    STANDARD.encode(bytes)
                ))));
                return;
            }
            CoverIntent::Remove => None,
        };
        preview.set(Ok(None));
        waiting.set(source.is_some());
        if let Some(source) = source {
            let loaded = load(source);
            spawn(async move {
                preview.set(loaded.await);
                waiting.set(false);
            });
        }
    });

    row()
        .items_start()
        .child(
            view()
                .w(px(64.))
                .aspect_ratio(0.75)
                .flex_shrink_0()
                .justify_center()
                .items_center()
                .rounded(px(RADIUS_SM))
                .border_1()
                .border_color(keyline)
                .bg(sheet)
                .child(dynamic(move || {
                    if let Ok(Some(uri)) = preview.get() {
                        image(uri)
                            .w_full()
                            .h_full()
                            .rounded(px(RADIUS_SM))
                            .into_element()
                    } else if waiting.get() {
                        loading(Some("")).into_element()
                    } else {
                        caption("None").into_element()
                    }
                })),
        )
        .child(
            view()
                .gap_1()
                .child(small("Replace", move || match replacement() {
                    Ok(Some(cover)) => {
                        error.set(None);
                        values.update(|form| form.cover = cover);
                    }
                    Ok(None) => {}
                    Err(message) => error.set(Some(message)),
                }))
                .child(when(
                    move || preview.with(|result| matches!(result, Ok(Some(_)))),
                    move || {
                        ghost("Remove", move || {
                            error.set(None);
                            values.update(|form| form.cover = CoverIntent::Remove);
                        })
                    },
                ))
                .child(dynamic(move || {
                    error.get().or_else(|| preview.get().err()).map(caption)
                })),
        )
        .into_element()
}

/// The custom values as `MetadataInput`s with their data type, or every
/// field (by key) whose value does not fit its type, with the reason.
pub fn validate(
    fields: &[SchemaFieldRow],
    values: &FormValues,
) -> Result<Vec<MetadataInput>, Vec<(String, String)>> {
    let mut metadata = Vec::new();
    let mut errors = Vec::new();
    for field in fields {
        let Some(kind) = metadata_type(field) else {
            continue;
        };
        let key = &field.field_key;
        let value = values
            .custom
            .get(key)
            .map(String::as_str)
            .unwrap_or_default();
        if value.is_empty() || (field.required && value.trim().is_empty()) {
            if field.required {
                errors.push((key.clone(), format!("Enter a value for {}.", field.label)));
            }
            continue;
        }
        let data_type = match kind {
            "text" => Ok("text"),
            "number" if parse_number(value).is_some() => Ok("number"),
            "number" => Err("Enter a number."),
            "rating"
                if parse_number(value)
                    .is_some_and(|value| (0. ..=5.).contains(&value) && value.fract() == 0.) =>
            {
                Ok("number")
            }
            "rating" => Err("Enter a whole number from 0 to 5."),
            "date" if parse_date(value).is_some() => Ok("date"),
            "date" => Err("Enter a valid date in YYYY-MM-DD format."),
            "enum" if enum_options(field).iter().any(|option| option == value) => Ok("text"),
            "enum" => Err("Choose one of the listed options."),
            "bool" if matches!(value, "true" | "false") => Ok("boolean"),
            "bool" => Err("Set the switch to on or off."),
            _ => continue,
        };
        match data_type {
            Ok(data_type) => metadata.push(MetadataInput {
                key: key.clone(),
                value: value.to_owned(),
                data_type: Some(data_type.into()),
            }),
            Err(reason) => errors.push((key.clone(), reason.into())),
        }
    }
    if errors.is_empty() {
        Ok(metadata)
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests;
