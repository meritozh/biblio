//! v0.10.0's `DynamicMetadataForm`: one section per form-visible field of
//! the schema, built-in widgets for semantic fields and a typed control
//! for each custom field. Controlled: it shows `values` and reports every
//! edit through `on_change`. The edit dialog and the import pipeline embed
//! it, each with its own values and callbacks.

use super::{
    AuthorManagerProps, CreateFn, Handler, LocalFuture, TagManagerProps, author_manager,
    category_select, cover_placeholder, existing_cover_preview, inline_cover_preview, reader,
    staged_cover_preview, tag_manager,
};
use crate::model::category_schema::{CategorySchema, FormFieldKey, schema_for_category_id};
use crate::store::AppState;
use crate::ui::{self, BtnSize, Choice, Variant};
use biblio_core::commands::{Author, Category, Tag, schemas::SchemaFieldRow};
use nsh_base::{input, theme};
use nsh_core::{
    element::Input,
    file_dialog::{FileFilter, OpenDialog},
    prelude::*,
};
use std::rc::Rc;

/// One metadata entry of the form (`{ key, value, data_type }`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct MetadataValue {
    pub key: String,
    pub value: String,
    /// `text`, `number`, `date` or `boolean`.
    pub data_type: String,
}

/// `DynamicMetadataFormValues`.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct MetadataFormValues {
    pub display_name: String,
    pub category_id: Option<i64>,
    pub tag_ids: Vec<i64>,
    pub author_ids: Vec<i64>,
    pub metadata: Vec<MetadataValue>,
    /// A replacement cover the user picked, base64, written on save.
    pub cover_data: Option<String>,
    pub cover_mime_type: Option<String>,
    /// The user pressed Remove: the saved cover goes on save. Never set
    /// with `cover_data`.
    pub cover_removed: bool,
    /// A cover the import pipeline staged (its cache key), for the preview
    /// and the commit.
    pub staged_cover_path: Option<String>,
    pub progress: Option<String>,
}

impl MetadataFormValues {
    /// `getMetadataValue`: the entry's value, empty when absent.
    pub fn metadata_value(&self, key: &str) -> String {
        self.metadata
            .iter()
            .find(|m| m.key == key)
            .map(|m| m.value.clone())
            .unwrap_or_default()
    }

    /// `handleMetadataFieldChange`: replaces the entry; an empty value
    /// removes it.
    pub fn set_metadata(&mut self, key: &str, value: String, data_type: &str) {
        self.metadata.retain(|m| m.key != key);
        if !value.is_empty() {
            self.metadata.push(MetadataValue {
                key: key.to_owned(),
                value,
                data_type: data_type.to_owned(),
            });
        }
    }
}

/// `onCategoryChange`: moves a stored file to another category's folder;
/// an error keeps the confirmation open for a retry.
pub type CategoryChangeFn = Rc<dyn Fn(Option<i64>) -> LocalFuture<Result<(), String>>>;

/// `DynamicMetadataFormProps`. v0.10.0's legacy `fields` list had no
/// caller and is not ported: without `schema` the form follows the
/// category in `values`.
#[derive(Clone)]
pub struct MetadataFormProps {
    /// What the form shows (tracked).
    pub values: Rc<dyn Fn() -> MetadataFormValues>,
    /// Every edit, as the next whole values.
    pub on_change: Rc<dyn Fn(MetadataFormValues)>,
    /// The schema whose fields the form shows (tracked); `None` resolves
    /// it from `values.category_id`, so changing the category changes the
    /// sections.
    pub schema: Option<Rc<dyn Fn() -> CategorySchema>>,
    pub categories: Rc<dyn Fn() -> Vec<Category>>,
    pub tags: Rc<dyn Fn() -> Vec<Tag>>,
    pub authors: Rc<dyn Fn() -> Vec<Author>>,
    pub on_tag_create: Option<CreateFn<Tag>>,
    pub on_author_create: Option<CreateFn<Author>>,
    /// The file being edited: the cover shows its saved cover.
    pub file_id: Option<i64>,
    /// With `file_id` and `on_category_change`, a category change asks to
    /// move the file first.
    pub in_storage: bool,
    pub on_category_change: Option<CategoryChangeFn>,
}

/// The form's values and their writer, `Copy` for its many closures.
#[derive(Clone, Copy)]
struct Form {
    values: Memo<MetadataFormValues>,
    change: Handler<MetadataFormValues>,
}

impl Form {
    /// Applies `edit` to the current values and reports the result.
    fn edit(self, edit: impl FnOnce(&mut MetadataFormValues)) {
        let mut next = self.values.get_untracked();
        edit(&mut next);
        self.change.call(next);
    }

    fn metadata(self, key: &str) -> String {
        self.values.with(|v| v.metadata_value(key))
    }
}

/// `CUSTOM_TYPE_TO_METADATA`.
fn metadata_type(field_type: &str) -> &'static str {
    match field_type {
        "number" | "rating" => "number",
        "date" => "date",
        "bool" => "boolean",
        _ => "text",
    }
}

/// What an `<input type="number">` lets through: digits, a sign, a point
/// and an exponent.
fn numeric_text(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e' | 'E'))
}

/// The options of an `enum` field (a JSON array of strings).
fn enum_options(options: Option<&str>) -> Vec<String> {
    serde_json::from_str::<serde_json::Value>(options.unwrap_or("[]"))
        .ok()
        .and_then(|v| v.as_array().cloned())
        .map(|items| {
            items
                .into_iter()
                .filter_map(|o| o.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// The image types the cover's file dialog offers, with their MIME type.
const COVER_TYPES: [(&str, &str); 6] = [
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("png", "image/png"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("bmp", "image/bmp"),
];

fn mime_of(path: &std::path::Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    COVER_TYPES
        .iter()
        .find(|(e, _)| *e == ext)
        .map(|(_, m)| *m)
        .unwrap_or("image/jpeg")
}

/// A labelled section (`space-y-2`).
fn section(label: impl IntoReactive<SharedString>, control: impl IntoElement) -> View {
    view().gap_2().child(ui::field_label(label)).child(control)
}

/// An `Input` bound to `value`, reporting edits to `on_edit`.
fn bound_input(value: impl Fn() -> String + 'static, on_edit: impl Fn(String) + 'static) -> Input {
    ui::field_style(input())
        .value(value)
        .on_change(move |next: &str| on_edit(next.to_owned()))
}

/// A number `Input`: text that is not a number is refused.
fn number_input(value: impl Fn() -> String + 'static, on_edit: impl Fn(String) + 'static) -> Input {
    ui::field_style(input())
        .value(value)
        .keyboard_type(KeyboardType::Numeric)
        .on_change(move |next: &str| {
            if numeric_text(next) {
                on_edit(next.to_owned());
            }
        })
}

/// The form.
pub fn metadata_form(props: MetadataFormProps) -> AnyElement {
    let form = Form {
        values: reader(props.values.clone()),
        change: Handler::new(props.on_change.clone()),
    };
    let categories = reader(props.categories.clone());
    let schemas = use_context::<AppState>().map(|app| app.schemas);
    let schema = props.schema.clone();
    let resolved = computed(move || match &schema {
        Some(schema) => schema(),
        None => {
            let category_id = form.values.with(|v| v.category_id);
            let all = schemas.map(|s| s.get()).unwrap_or_default();
            categories.with(|c| schema_for_category_id(&all, category_id, c))
        }
    });
    let field_defs = computed(move || resolved.with(|s| s.field_defs.clone()));

    // The category move awaiting confirmation.
    let pending_category = signal(None::<Option<i64>>);
    let moving = signal(false);

    let props = Rc::new(props);
    let rows = {
        let props = props.clone();
        move |def: ReadSignal<SchemaFieldRow>, _| {
            let def = def.get_untracked();
            match def.semantic.as_deref().map(FormFieldKey::parse) {
                Some(Some(key)) => {
                    builtin_field(key, form, categories, pending_category, &props).into_element()
                }
                Some(None) => view().into_element(),
                None => custom_field(def, form).into_element(),
            }
        }
    };

    let on_category_change = props.on_category_change.clone();
    view()
        .gap_4()
        .child(each(
            field_defs,
            |def: &SchemaFieldRow| {
                format!(
                    "{}|{:?}|{}|{}|{:?}",
                    def.field_key, def.semantic, def.field_type, def.label, def.options
                )
            },
            rows,
        ))
        .child(move_dialog(
            form,
            pending_category,
            moving,
            on_category_change,
        ))
        .into_element()
}

/// The section of a built-in field.
fn builtin_field(
    key: FormFieldKey,
    form: Form,
    categories: Memo<Vec<Category>>,
    pending_category: Signal<Option<Option<i64>>>,
    props: &MetadataFormProps,
) -> AnyElement {
    match key {
        FormFieldKey::DisplayName => section(
            "Display Name",
            bound_input(
                move || form.values.with(|v| v.display_name.clone()),
                move |name| form.edit(|v| v.display_name = name),
            )
            .placeholder("File name")
            .label("Display Name"),
        )
        .into_element(),
        FormFieldKey::Category => {
            let asks_to_move =
                props.file_id.is_some() && props.in_storage && props.on_category_change.is_some();
            section(
                "Category",
                category_select(
                    Rc::new(move || categories.get()),
                    Rc::new(move || form.values.with(|v| v.category_id)),
                    Rc::new(move |category_id| {
                        let current = form.values.with_untracked(|v| v.category_id);
                        if asks_to_move && current != category_id {
                            pending_category.set(Some(category_id));
                        } else {
                            form.edit(|v| v.category_id = category_id);
                        }
                    }),
                    None,
                ),
            )
            .into_element()
        }
        FormFieldKey::Authors => section(
            "Authors",
            author_manager(AuthorManagerProps {
                authors: props.authors.clone(),
                selected_author_ids: Rc::new(move || form.values.with(|v| v.author_ids.clone())),
                on_author_assign: Rc::new(move |ids| form.edit(|v| v.author_ids = ids)),
                on_author_create: props.on_author_create.clone(),
            }),
        )
        .into_element(),
        FormFieldKey::Tags => section(
            "Tags",
            tag_manager(TagManagerProps {
                tags: props.tags.clone(),
                selected_tag_ids: Rc::new(move || form.values.with(|v| v.tag_ids.clone())),
                on_tag_assign: Rc::new(move |ids| form.edit(|v| v.tag_ids = ids)),
                on_tag_create: props.on_tag_create.clone(),
            }),
        )
        .into_element(),
        FormFieldKey::Progress => section(
            "Progress",
            bound_input(
                move || form.values.with(|v| v.progress.clone().unwrap_or_default()),
                move |progress| form.edit(|v| v.progress = Some(progress)),
            )
            .placeholder("e.g. 50%, Chapter 5, Reading...")
            .label("Progress"),
        )
        .into_element(),
        FormFieldKey::Volume => section(
            "Volume",
            number_input(
                move || form.metadata("volume"),
                move |value| form.edit(|v| v.set_metadata("volume", value, "number")),
            )
            .label("Volume"),
        )
        .into_element(),
        FormFieldKey::Cover => cover_field(form, props.file_id).into_element(),
    }
}

/// What the cover slot shows.
#[derive(Clone, PartialEq)]
enum CoverShown {
    /// The user picked a replacement.
    Picked(String, Option<String>),
    /// A cover the pipeline staged.
    Staged(String),
    /// The edited file's saved cover.
    Existing(i64),
    None,
}

/// The cover section: the preview, Upload / Replace and Remove.
fn cover_field(form: Form, file_id: Option<i64>) -> View {
    let shown = computed(move || {
        form.values.with(|v| {
            if let Some(data) = &v.cover_data {
                CoverShown::Picked(data.clone(), v.cover_mime_type.clone())
            } else if v.cover_removed {
                CoverShown::None
            } else if let Some(path) = &v.staged_cover_path {
                CoverShown::Staged(path.clone())
            } else if let Some(id) = file_id {
                CoverShown::Existing(id)
            } else {
                CoverShown::None
            }
        })
    });
    let has_preview = move || shown.with(|s| *s != CoverShown::None);

    let pick = move || {
        let mut dialog = OpenDialog::files();
        dialog = dialog.filter(FileFilter::new(
            "Images",
            COVER_TYPES.iter().map(|(ext, _)| *ext),
        ));
        let picked = pick_paths(dialog);
        spawn(async move {
            let path = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                Ok(None) => None,
                Err(error) => {
                    log::warn!("no file dialog: {error}");
                    None
                }
            };
            let Some(path) = path else { return };
            let mime = mime_of(&path);
            let read = blocking(move || std::fs::read(path)).await;
            match read {
                Ok(Ok(bytes)) => {
                    use base64::Engine;
                    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
                    form.edit(|v| {
                        v.cover_data = Some(data);
                        v.cover_mime_type = Some(mime.to_owned());
                        v.cover_removed = false;
                    });
                }
                Ok(Err(error)) => log::error!("Failed to read the cover: {error}"),
                Err(error) => log::error!("Failed to read the cover: {error}"),
            }
        });
    };
    let clear = move || {
        form.edit(|v| {
            v.cover_removed = true;
            v.cover_data = None;
            v.cover_mime_type = None;
            // The commit must not fall back to the staged cover.
            v.staged_cover_path = None;
        })
    };

    section(
        "Cover",
        view()
            .flex_row()
            .items_center()
            .gap_3()
            .child(dynamic(move || {
                let shown = shown.get();
                untracked(|| match shown {
                    CoverShown::Picked(data, mime) => inline_cover_preview(&data, mime.as_deref()),
                    CoverShown::Staged(path) => staged_cover_preview(path),
                    CoverShown::Existing(id) => existing_cover_preview(id),
                    CoverShown::None => cover_placeholder(Some("None")).into_element(),
                })
            }))
            .child(
                view()
                    .gap_2()
                    .child(
                        ui::btn(Variant::Secondary, BtnSize::Sm)
                            .h(px(28.0))
                            .px_3()
                            .py(px(6.0))
                            .rounded_lg()
                            .self_start()
                            .on_press(pick)
                            .child(ui::btn_label(
                                move || if has_preview() { "Replace" } else { "Upload" },
                                BtnSize::Sm,
                            )),
                    )
                    .child(when(has_preview, move || {
                        ui::btn(Variant::Ghost, BtnSize::Sm)
                            .h(px(24.0))
                            .py_1()
                            .self_start()
                            .on_press(clear)
                            .child(ui::btn_label("Remove", BtnSize::Sm))
                    })),
            ),
    )
}

/// `ENUM_EMPTY`: the "no value" choice of an enum select.
const ENUM_EMPTY: &str = "__none__";

/// The section of a custom field.
fn custom_field(def: SchemaFieldRow, form: Form) -> View {
    let key: Rc<str> = def.field_key.clone().into();
    let data_type = metadata_type(&def.field_type);
    let value = {
        let key = key.clone();
        move || form.metadata(&key)
    };
    let set = {
        let key = key.clone();
        move |next: String| form.edit(|v| v.set_metadata(&key, next, data_type))
    };
    let label = def.label.clone();
    let control = match def.field_type.as_str() {
        "number" => number_input(value, set).label(label.clone()).into_element(),
        "rating" => number_input(value, set)
            .placeholder("0–5")
            .label(label.clone())
            .into_element(),
        "date" => bound_input(value, set)
            .placeholder("YYYY-MM-DD")
            .label(label.clone())
            .into_element(),
        "enum" => {
            let mut choices = vec![Choice::new(ENUM_EMPTY, "—")];
            choices.extend(
                enum_options(def.options.as_deref())
                    .into_iter()
                    .map(|o| Choice::new(o.clone(), o)),
            );
            let chosen = computed(move || {
                let v = value();
                Some(SharedString::from(if v.is_empty() {
                    ENUM_EMPTY.to_owned()
                } else {
                    v
                }))
            });
            ui::select_field(move || choices.clone(), move || chosen.get(), "")
                .accessibility_label(label.clone())
                .on_change(move |next: &Option<SharedString>| {
                    let next = next.as_deref().unwrap_or(ENUM_EMPTY);
                    set(if next == ENUM_EMPTY {
                        String::new()
                    } else {
                        next.to_owned()
                    });
                })
                .into_element()
        }
        "bool" => ui::toggle_switch(move || value() == "true")
            .self_start()
            .accessibility_label(label.clone())
            .on_change(move |on: &bool| set(on.to_string()))
            .into_element(),
        _ => bound_input(value, set).label(label.clone()).into_element(),
    };
    section(label, control)
}

/// "Move file to new category folder?": asked before a stored file's
/// category changes; Move File awaits the move and keeps the question open
/// when it fails.
fn move_dialog(
    form: Form,
    pending: Signal<Option<Option<i64>>>,
    moving: Signal<bool>,
    on_category_change: Option<CategoryChangeFn>,
) -> impl IntoElement {
    let on_category_change = on_category_change.map(stored);
    let cancel = move || pending.set(None);
    let confirm = move || {
        let (Some(change), Some(category_id)) = (on_category_change, pending.get_untracked())
        else {
            return;
        };
        if moving.get_untracked() {
            return;
        }
        moving.set(true);
        let moved = change.with(|f| f(category_id));
        spawn(async move {
            match moved.await {
                Ok(()) => {
                    form.edit(|v| v.category_id = category_id);
                    pending.set(None);
                }
                Err(error) => log::error!("Failed to move file: {error}"),
            }
            moving.set(false);
        });
    };
    ui::modal(
        move || pending.with(Option::is_some),
        512.0,
        cancel,
        move || {
            view()
                .p_6()
                .gap_4()
                .role(AccessibilityRole::AlertDialog)
                .child(
                    view()
                        .gap_2()
                        .child(ui::modal_title("Move file to new category folder?"))
                        .child(ui::modal_description(
                            "The file will be moved to the new category's folder. This cannot be undone.",
                        )),
                )
                .child(
                    ui::modal_footer()
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Default)
                                .on_press(cancel)
                                .child(ui::btn_label("Cancel", BtnSize::Default)),
                        )
                        .child(
                            ui::btn(Variant::Default, BtnSize::Default)
                                .disabled(moving)
                                .on_press(confirm)
                                .child(ui::btn_label(
                                    move || if moving.get() { "Moving..." } else { "Move File" },
                                    BtnSize::Default,
                                )),
                        ),
                )
                .text_color(move || theme().foreground)
                .into_element()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_value_drops_the_entry() {
        let mut values = MetadataFormValues::default();
        values.set_metadata("volume", "3".into(), "number");
        assert_eq!(values.metadata_value("volume"), "3");
        values.set_metadata("volume", "4".into(), "number");
        assert_eq!(values.metadata.len(), 1);
        assert_eq!(values.metadata_value("volume"), "4");
        values.set_metadata("volume", String::new(), "number");
        assert!(values.metadata.is_empty());
    }

    #[test]
    fn custom_types_map_onto_metadata_types() {
        assert_eq!(metadata_type("rating"), "number");
        assert_eq!(metadata_type("bool"), "boolean");
        assert_eq!(metadata_type("enum"), "text");
        assert_eq!(metadata_type("date"), "date");
        assert_eq!(metadata_type("whatever"), "text");
    }

    #[test]
    fn enum_options_keep_only_strings() {
        assert_eq!(enum_options(Some(r#"["a", 2, "b"]"#)), vec!["a", "b"]);
        assert!(enum_options(Some("not json")).is_empty());
        assert!(enum_options(None).is_empty());
    }

    #[test]
    fn number_fields_refuse_letters() {
        assert!(numeric_text("12.5"));
        assert!(numeric_text(""));
        assert!(!numeric_text("12a"));
    }
}
