//! Edit a file on the shelf using the fields of its selected category.
use crate::{
    app::App,
    filters::NameKind,
    metadata_form::{self, CoverIntent, FormContext, FormValues},
    ui::*,
};
use biblio_core::commands::{
    category,
    file::{
        create_replace::file_get,
        edit::{self, CoverChange, FileEdit},
    },
    schemas,
};
use nsh_core::prelude::*;
use std::{collections::BTreeMap, rc::Rc};

#[derive(Clone, Copy)]
pub struct Editor {
    file: Stored<i64>,
    open: Signal<bool>,
}

impl Editor {
    pub fn new() -> Self {
        Self {
            file: stored(0),
            open: signal(false),
        }
    }
    pub fn show(self, id: i64) {
        self.file.replace(id);
        self.open.set(true);
    }
    pub fn dialog(self, app: App) -> AnyElement {
        modal(
            self.open,
            || "Edit file".into(),
            640.,
            move || {
                let id = self.file.get();
                let db = app.db();
                app.load(
                    async move {
                        Ok((
                            file_get(db.clone(), id).await?,
                            category::category_list(db.clone()).await?,
                            schemas::schema_list(db).await?,
                        ))
                    },
                    move |(file, categories, definitions)| {
                        let tags = file.tags.iter().map(|t| t.id).collect::<Vec<_>>();
                        let authors = file.authors.iter().map(|a| a.id).collect::<Vec<_>>();
                        let custom = file
                            .metadata
                            .iter()
                            .map(|m| (m.key.clone(), m.value.clone()))
                            .collect::<BTreeMap<_, _>>();
                        let values = signal_with(
                            FormValues {
                                display_name: file.display_name.clone(),
                                category_id: file.category_id,
                                author_ids: authors.clone(),
                                tag_ids: tags.clone(),
                                progress: file.progress.clone().unwrap_or_default(),
                                custom: custom.clone(),
                                cover: CoverIntent::Keep,
                            },
                            SignalEquals::Never,
                        );
                        let names: BTreeMap<_, _> = file
                            .tags
                            .iter()
                            .map(|r| ((NameKind::Tag, r.id), r.name.clone()))
                            .chain(
                                file.authors
                                    .iter()
                                    .map(|r| ((NameKind::Author, r.id), r.name.clone())),
                            )
                            .collect();
                        let choices = categories
                            .iter()
                            .map(|c| (c.id, c.name.clone()))
                            .collect::<Vec<_>>();
                        let categories = categories
                            .iter()
                            .map(|c| (c.id, c.schema_slug.clone()))
                            .collect::<BTreeMap<_, _>>();
                        let fields = Rc::new(
                            definitions
                                .iter()
                                .map(|d| (d.schema.id.clone(), d.fields.clone()))
                                .collect::<BTreeMap<_, _>>(),
                        );
                        let schema = computed(move || {
                            values.with(|v| {
                                v.category_id
                                    .and_then(|id| categories.get(&id).cloned())
                                    .unwrap_or_else(|| "novel".into())
                            })
                        });
                        let visible = {
                            let fields = fields.clone();
                            move || fields.get(&schema.get()).cloned().unwrap_or_default()
                        };
                        let form_fields = visible.clone();
                        let error = signal(String::new());
                        stack()
                            .child(dynamic(move || {
                                let fields = form_fields();
                                untracked(|| {
                                    metadata_form::metadata_form(
                                        values,
                                        FormContext {
                                            db: app.db(),
                                            fields,
                                            categories: choices.clone(),
                                            names: names.clone(),
                                            file_id: Some(id),
                                        },
                                    )
                                })
                            }))
                            .child(text(move || error.get()).text_color(danger))
                            .child(
                                row()
                                    .gap_2()
                                    .justify_end()
                                    .child(button("Cancel", move || self.open.set(false)))
                                    .child(primary("Save file", move || {
                                        let draft = values.get_untracked();
                                        let fields = visible();
                                        let fields: Vec<_> =
                                            fields.into_iter().filter(|f| f.form_visible).collect();
                                        let mut entries =
                                            match metadata_form::validate(&fields, &draft) {
                                                Ok(values) => values,
                                                Err(errors) => {
                                                    error.set(
                                                        errors
                                                            .into_iter()
                                                            .map(|(_, message)| message)
                                                            .collect::<Vec<_>>()
                                                            .join(" "),
                                                    );
                                                    return;
                                                }
                                            };
                                        entries.retain(|m| custom.get(&m.key) != Some(&m.value));
                                        let remove_values = fields
                                            .iter()
                                            .filter(|f| {
                                                custom.contains_key(&f.field_key)
                                                    && draft
                                                        .custom
                                                        .get(&f.field_key)
                                                        .is_some_and(String::is_empty)
                                            })
                                            .map(|f| f.field_key.clone())
                                            .collect();
                                        let changes = FileEdit {
                                            title: draft.display_name,
                                            category: draft.category_id,
                                            progress: draft.progress,
                                            add_tags: draft
                                                .tag_ids
                                                .iter()
                                                .filter(|id| !tags.contains(id))
                                                .copied()
                                                .collect(),
                                            remove_tags: tags
                                                .iter()
                                                .filter(|id| !draft.tag_ids.contains(id))
                                                .copied()
                                                .collect(),
                                            authors: (authors != draft.author_ids)
                                                .then_some(draft.author_ids),
                                            values: entries,
                                            remove_values,
                                            cover: match draft.cover {
                                                CoverIntent::Replace { bytes, .. } => {
                                                    CoverChange::Replace(bytes.to_vec())
                                                }
                                                CoverIntent::Remove => CoverChange::Remove,
                                                _ => CoverChange::Keep,
                                            },
                                        };
                                        let db = app.db();
                                        app.local_job(
                                            async move { Ok(edit::save(db, id, changes).await) },
                                            move |result| match result {
                                                Ok(()) => {
                                                    self.open.set(false);
                                                    app.refresh();
                                                    app.message.set("Saved".into());
                                                }
                                                Err(message) => error.set(message),
                                            },
                                        );
                                    })),
                            )
                            .into_element()
                    },
                )
            },
        )
    }
}
