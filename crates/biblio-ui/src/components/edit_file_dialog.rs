//! v0.10.0's `EditFileDialog`: the metadata form for one file, seeded from
//! the row and then from `file_get`, saved through `on_save`.

use super::{
    CategoryChangeFn, CreateFn, Handler, LocalFuture, MetadataFormProps, MetadataFormValues,
    MetadataValue, metadata_form, reader,
};
use crate::model::FileEntry;
use crate::runtime::backend;
use crate::ui::{self, BtnSize, Variant};
use biblio_core::commands::{Author, Category, Tag, file::create_replace::file_get};
use nsh_core::prelude::*;
use std::rc::Rc;

/// `onSave`: writes the form for the file id; an error keeps the dialog
/// open and is shown.
pub type SaveFn = Rc<dyn Fn((i64, MetadataFormValues)) -> LocalFuture<Result<(), String>>>;

/// `EditFileDialogProps`.
#[derive(Clone)]
pub struct EditFileDialogProps {
    /// Tracked.
    pub open: Rc<dyn Fn() -> bool>,
    pub on_open_change: Rc<dyn Fn(bool)>,
    /// The file being edited (tracked).
    pub file: Rc<dyn Fn() -> Option<FileEntry>>,
    pub categories: Rc<dyn Fn() -> Vec<Category>>,
    pub tags: Rc<dyn Fn() -> Vec<Tag>>,
    pub authors: Rc<dyn Fn() -> Vec<Author>>,
    pub on_tag_create: CreateFn<Tag>,
    pub on_author_create: CreateFn<Author>,
    pub on_save: SaveFn,
    pub on_category_change: Option<CategoryChangeFn>,
}

/// The values a row already knows, shown while `file_get` loads.
fn seed(file: &FileEntry) -> MetadataFormValues {
    MetadataFormValues {
        display_name: file.display_name.clone(),
        category_id: file.category_id,
        tag_ids: file.tags.iter().map(|t| t.id).collect(),
        author_ids: file.authors.iter().map(|a| a.id).collect(),
        metadata: Vec::new(),
        progress: Some(file.progress.clone().unwrap_or_default()),
        ..MetadataFormValues::default()
    }
}

/// The dialog (`max-w-md`). Pressing outside and Escape do not close it.
pub fn edit_file_dialog(props: EditFileDialogProps) -> impl IntoElement {
    let backend = backend();
    let open = reader(props.open.clone());
    let file = reader(props.file.clone());
    let set_open = Handler::new(props.on_open_change.clone());
    let on_save = stored(props.on_save.clone());
    let saving = signal(false);
    let values = signal(MetadataFormValues {
        progress: Some(String::new()),
        ..MetadataFormValues::default()
    });

    // Seeds the form when the file or the dialog changes, then fills it
    // with the details the list does not carry (metadata such as a comic's
    // volume). A rerun drops the last fetch. Edits made while the fetch was
    // out stay: the details then only add the metadata.
    effect(move || {
        let (Some(file), true) = (file.get(), open.get()) else {
            return;
        };
        let seeded = seed(&file);
        values.set(seeded.clone());
        let details = backend.call(move |lib| file_get(lib, file.id));
        spawn(async move {
            match details.await {
                Ok(details) => {
                    let metadata: Vec<MetadataValue> = details
                        .metadata
                        .into_iter()
                        .map(|m| MetadataValue {
                            key: m.key,
                            value: m.value,
                            data_type: m.data_type,
                        })
                        .collect();
                    if values.get_untracked() == seeded {
                        values.set(MetadataFormValues {
                            display_name: details.display_name,
                            category_id: details.category_id,
                            tag_ids: details.tags.iter().map(|t| t.id).collect(),
                            author_ids: details.authors.iter().map(|a| a.id).collect(),
                            metadata,
                            progress: Some(details.progress.unwrap_or_default()),
                            ..MetadataFormValues::default()
                        });
                    } else {
                        values.update(|v| {
                            if v.metadata.is_empty() {
                                v.metadata = metadata;
                            }
                        });
                    }
                }
                Err(error) => log::error!("Failed to load file details: {error}"),
            }
        });
    });

    let save = move || {
        let Some(file) = file.get_untracked() else {
            return;
        };
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        let saved = on_save.with(|f| f((file.id, values.get_untracked())));
        spawn(async move {
            match saved.await {
                Ok(()) => set_open.call(false),
                Err(error) => {
                    log::error!("Failed to save: {error}");
                    ui::alert(format!("Failed to save: {error}"));
                }
            }
            saving.set(false);
        });
    };
    let close = move || set_open.call(false);

    let props = Rc::new(props);
    ui::modal(
        move || open.get(),
        448.0,
        || {},
        move || {
            let form = metadata_form(MetadataFormProps {
                values: Rc::new(move || values.get()),
                on_change: Rc::new(move |next| values.set(next)),
                schema: None,
                categories: props.categories.clone(),
                tags: props.tags.clone(),
                authors: props.authors.clone(),
                on_tag_create: Some(props.on_tag_create.clone()),
                on_author_create: Some(props.on_author_create.clone()),
                file_id: file.get_untracked().map(|f| f.id),
                in_storage: file.get_untracked().is_some_and(|f| f.in_storage),
                on_category_change: props.on_category_change.clone(),
            });
            view()
                .min_h(px(0.0))
                .role(AccessibilityRole::Dialog)
                .child(ui::modal_close(close))
                .child(
                    scroll().flex_shrink(1.0).min_h(px(0.0)).child(
                        view()
                            .p_6()
                            .gap_4()
                            .child(ui::modal_title("Edit File"))
                            .child(form)
                            .child(
                                ui::modal_footer()
                                    .child(
                                        ui::btn(Variant::Outline, BtnSize::Default)
                                            .on_press(close)
                                            .child(ui::btn_label("Cancel", BtnSize::Default)),
                                    )
                                    .child(
                                        ui::btn(Variant::Default, BtnSize::Default)
                                            .disabled(saving)
                                            .on_press(save)
                                            .child(ui::btn_label(
                                                move || {
                                                    if saving.get() { "Saving..." } else { "Save" }
                                                },
                                                BtnSize::Default,
                                            )),
                                    ),
                            ),
                    ),
                )
                .into_element()
        },
    )
}
