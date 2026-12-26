//! v0.10.0's `EditFileDialog`: the metadata form for one file, seeded from
//! the row and then from `file_get`, saved through `on_save`.

use super::{
    CategoryChangeFn, CreateFn, Handler, LocalFuture, MetadataFormProps, MetadataFormValues,
    MetadataValue, metadata_form, reader,
};
use crate::import::state::normalize_catalog_name;
use crate::model::FileEntry;
use crate::runtime::backend;
use crate::ui::{self, BtnSize, Icon, Variant};
use biblio_core::commands::{
    Author, Category, Tag,
    author::{FALLBACK_AUTHOR_NAME, author_get_or_create},
    file::create_replace::file_get,
};
use nsh_base::theme;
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
    let owner = Owner::current();
    let backend = backend();
    let open = reader(props.open.clone());
    let file = reader(props.file.clone());
    let set_open = Handler::new(props.on_open_change.clone());
    let on_save = stored(props.on_save.clone());
    let saving = signal(false);
    let resolving_fallback = signal(false);
    let session_seq = stored(0_u64);
    let values = signal(MetadataFormValues {
        progress: Some(String::new()),
        ..MetadataFormValues::default()
    });
    let missing_author = move || values.with(|v| v.author_ids.is_empty());

    // Seeds the form when the file or the dialog changes, then fills it
    // with the details the list does not carry (metadata such as a comic's
    // volume). A rerun drops the last fetch. Edits made while the fetch was
    // out stay: the details then only add the metadata.
    effect(move || {
        let is_open = open.get();
        let current = file.get();
        let seq = session_seq.with(|n| {
            *n += 1;
            *n
        });
        let (Some(file), true) = (current, is_open) else {
            return;
        };
        let seeded = seed(&file);
        values.set(seeded.clone());
        let details = backend.call(move |lib| file_get(lib, file.id));
        spawn(async move {
            match details.await {
                Ok(details) => {
                    if !session_seq.with(|n| *n == seq) {
                        return;
                    }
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
        if saving.get_untracked() || values.with_untracked(|v| v.author_ids.is_empty()) {
            return;
        }
        let seq = session_seq.with(|n| *n);
        saving.set(true);
        let saved = on_save.with(|f| f((file.id, values.get_untracked())));
        owner.run(|| {
            spawn(async move {
                match saved.await {
                    Ok(()) => {
                        if session_seq.with(|n| *n == seq) {
                            set_open.call(false);
                        }
                    }
                    Err(error) => {
                        log::error!("Failed to save: {error}");
                        ui::alert(format!("Failed to save: {error}"));
                    }
                }
                saving.set(false);
            })
        });
    };
    let close = move || set_open.call(false);

    let authors_fn = stored(props.authors.clone());
    let use_fallback_author = move || {
        let key = normalize_catalog_name(FALLBACK_AUTHOR_NAME);
        if let Some(found) = authors_fn
            .with(|f| f())
            .into_iter()
            .find(|a| normalize_catalog_name(&a.name) == key)
        {
            values.update(|v| {
                if !v.author_ids.contains(&found.id) {
                    v.author_ids.push(found.id);
                }
            });
            return;
        }
        if resolving_fallback.get_untracked() {
            return;
        }
        let seq = session_seq.with(|n| *n);
        resolving_fallback.set(true);
        let call = backend.call(|lib| author_get_or_create(lib, FALLBACK_AUTHOR_NAME.to_owned()));
        owner.run(|| {
            spawn(async move {
                match call.await {
                    Ok(author) => {
                        if session_seq.with(|n| *n == seq) {
                            values.update(|v| {
                                if !v.author_ids.contains(&author.id) {
                                    v.author_ids.push(author.id);
                                }
                            });
                        }
                    }
                    Err(error) => {
                        log::error!("Failed to resolve fallback author: {error}");
                        ui::alert(format!("Failed to resolve fallback author: {error}"));
                    }
                }
                resolving_fallback.set(false);
            })
        });
    };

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
                            .child(when(missing_author, move || {
                                view()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_3()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(move || ui::token("warning").opacity(0.4))
                                    .bg(move || ui::token("warning-muted"))
                                    .px_3()
                                    .py_2()
                                    .child(
                                        view()
                                            .flex_row()
                                            .items_center()
                                            .gap_2()
                                            .flex_1()
                                            .min_w(px(0.0))
                                            .child(
                                                ui::icon_sized(Icon::AlertTriangle, 14.0)
                                                    .text_color(move || ui::token("warning")),
                                            )
                                            .child(
                                                text("At least one author is required.")
                                                    .text_xs()
                                                    .text_color(move || theme().foreground),
                                            ),
                                    )
                                    .child(
                                        ui::btn(Variant::Outline, BtnSize::Sm)
                                            .disabled(resolving_fallback)
                                            .on_press(use_fallback_author)
                                            .child(ui::btn_label(
                                                format!("Use {FALLBACK_AUTHOR_NAME}"),
                                                BtnSize::Sm,
                                            )),
                                    )
                            }))
                            .child(
                                ui::modal_footer()
                                    .child(
                                        ui::btn(Variant::Outline, BtnSize::Default)
                                            .on_press(close)
                                            .child(ui::btn_label("Cancel", BtnSize::Default)),
                                    )
                                    .child(
                                        ui::btn(Variant::Default, BtnSize::Default)
                                            .disabled(move || saving.get() || missing_author())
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
