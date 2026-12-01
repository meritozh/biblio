use crate::{
    app::App,
    detail,
    filters::NameKind,
    metadata_form::{self, CoverIntent, FormContext, FormValues},
    ui::*,
};
use base64::Engine;
use biblio_core::{
    Library,
    commands::{
        self as api,
        file::{self, folder_import},
        processing::{self, FilePreparedImport},
    },
};
use nsh_core::prelude::*;
use std::collections::BTreeMap;
mod queue;
pub(super) use queue::queue;

async fn named_ids(
    db: &Library,
    tags: bool,
    names: String,
    mut ids: Vec<i64>,
) -> Result<Vec<i64>, String> {
    for name in names.lines().map(str::trim).filter(|v| !v.is_empty()) {
        let matches = detail::find_names(db.clone(), tags, name.into()).await?;
        let id = if let Some((id, _)) = matches.iter().find(|(_, n)| n.eq_ignore_ascii_case(name)) {
            *id
        } else if tags {
            api::tag::tag_create(db.clone(), name.into(), None)
                .await?
                .id
        } else {
            api::author::author_create(db.clone(), name.into())
                .await?
                .id
        };
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Ok(ids)
}
#[derive(Clone)]
pub(super) struct Draft {
    values: FormValues,
    tags: String,
    authors: String,
}

impl Draft {
    fn read(app: App, item: &FilePreparedImport) -> Self {
        app.import
            .drafts
            .with(|d| d.get(&item.path).cloned())
            .unwrap_or_else(|| Self {
                values: FormValues {
                    display_name: item.display_name.clone(),
                    progress: item.progress.clone().unwrap_or_default(),
                    category_id: item.category_id.or(app.import.category.get_untracked()),
                    author_ids: item.author_ids.clone(),
                    tag_ids: item.tag_ids.clone(),
                    cover: if item.cover_mime_type.is_some() {
                        CoverIntent::Staged(item.path.clone())
                    } else {
                        CoverIntent::Keep
                    },
                    custom: item
                        .metadata
                        .iter()
                        .map(|m| (m.key.clone(), m.value.clone()))
                        .collect(),
                },
                tags: String::new(),
                authors: item.unresolved_author_names.join("\n"),
            })
    }
    async fn commit(
        self,
        db: Library,
        mut item: FilePreparedImport,
        replace: Option<i64>,
        root: Option<String>,
    ) -> Result<Option<String>, String> {
        let values = self.values;
        let cat_id = values.category_id.ok_or("Choose a category")?;
        let category = api::category::category_get(db.clone(), cat_id).await?;
        let schemas = api::schemas::schema_list(db.clone()).await?;
        let fields = &schemas
            .iter()
            .find(|s| s.schema.id == category.schema_slug)
            .ok_or("Schema not found")?
            .fields;
        let entries = metadata_form::validate(fields, &values).map_err(|errors| {
            errors
                .into_iter()
                .map(|(_, msg)| msg)
                .collect::<Vec<_>>()
                .join(" ")
        })?;
        item.metadata
            .retain(|m| !fields.iter().any(|f| f.field_key == m.key));
        item.metadata
            .extend(entries.into_iter().map(|m| processing::ExtractedField {
                key: m.key,
                value: m.value,
                data_type: m.data_type.unwrap_or_else(|| "text".into()),
            }));
        item.display_name = values.display_name;
        item.progress = Some(values.progress);
        item.category_id = Some(cat_id);
        item.author_ids = values.author_ids;
        item.tag_ids = values.tag_ids;
        commit_review(
            db,
            item,
            replace,
            self.tags,
            self.authors,
            values.cover,
            root,
        )
        .await
    }
}

fn screen(app: App, item: FilePreparedImport) -> AnyElement {
    let draft = Draft::read(app, &item);
    let values = signal_with(draft.values, SignalEquals::Never);
    let authors = signal(draft.authors);
    let tags = signal(draft.tags);
    let path = item.path.clone();
    let path_key = path.clone();
    effect(move || {
        let draft = Draft {
            values: values.get(),
            tags: tags.get(),
            authors: authors.get(),
        };
        app.import.drafts.with(|drafts| {
            drafts.insert(path_key.clone(), draft);
        });
    });
    let db = app.db();
    let ids = (item.tag_ids.clone(), item.author_ids.clone());
    let title = path.clone();
    let waiting = app.pending.with_untracked(Vec::len);
    let mut body = stack().child(caption(title).selectable(true).number_of_lines(2));
    if item.source_is_directory {
        body = body.child(note("The image folder will be imported as a ZIP file."));
    }
    body = body.child(app.load(
        async move {
            Ok((
                api::category::category_list(db.clone()).await?,
                api::schemas::schema_list(db.clone()).await?,
                file::listing::filter_names(db, ids.0, ids.1).await?,
            ))
        },
        move |(cats, defs, (tag_names, author_names))| {
            let choices = cats
                .iter()
                .map(|c| (c.id, c.name.clone()))
                .collect::<Vec<_>>();
            let names = tag_names
                .iter()
                .map(|(id, n)| ((NameKind::Tag, *id), n.clone()))
                .chain(
                    author_names
                        .iter()
                        .map(|(id, n)| ((NameKind::Author, *id), n.clone())),
                )
                .collect::<BTreeMap<_, _>>();
            let by_category = cats
                .iter()
                .map(|c| (c.id, c.schema_slug.clone()))
                .collect::<BTreeMap<_, _>>();
            let schema = computed(move || {
                values.with(|v| {
                    v.category_id
                        .and_then(|id| by_category.get(&id).cloned())
                        .unwrap_or_else(|| "novel".into())
                })
            });
            let definitions = defs
                .iter()
                .map(|d| {
                    (
                        d.schema.id.clone(),
                        (
                            d.fields.clone(),
                            d.pipeline_steps
                                .iter()
                                .any(|s| s.enabled && s.step_key == "vndb"),
                        ),
                    )
                })
                .collect::<BTreeMap<_, _>>();
            dynamic(move || {
                let slug = schema.get();
                let Some((fields, vndb)) = definitions.get(&slug) else {
                    return note("Schema unavailable").into_element();
                };
                let vndb = *vndb;
                untracked(|| {
                    let mut section = stack().child(metadata_form::metadata_form(
                        values,
                        FormContext {
                            db: app.db(),
                            fields: fields.clone(),
                            categories: choices.clone(),
                            names: names.clone(),
                            file_id: None,
                        },
                    ));
                    if vndb {
                        section = section.child(vndb_search(app, values, authors));
                    }
                    section.into_element()
                })
            })
            .into_element()
        },
    ));
    body = body.child(when(
        move || !authors.with(String::is_empty),
        move || text_area("Additional authors", authors),
    ));
    if !item.suggested_tags.is_empty() {
        let mut suggestions = wrap();
        for suggestion in &item.suggested_tags {
            let name = suggestion.clone();
            suggestions = suggestions.child(small(format!("Add tag · {suggestion}"), move || {
                tags.update(|s| {
                    if !s.lines().any(|existing| existing == name) {
                        s.push_str(&name);
                        s.push('\n');
                    }
                })
            }));
        }
        body = body
            .child(field_label("Suggested tags"))
            .child(suggestions)
            .child(text_area("Additional tags", tags));
    }
    let dupe = item.duplicate_of.as_ref().map(|d| d.existing_file_id);
    if let Some(d) = &item.duplicate_of {
        body = body.child(label(format!(
            "Possible duplicate · {}",
            d.existing_display_name
        )));
    }
    let item = stored(item);
    let commit = move |replace: Option<i64>| {
        let data = item.get();
        let path = data.path.clone();
        let root = app.roots.with(|r| r.get(&path).cloned());
        let draft = Draft::read(app, &data);
        app.job(
            draft.commit(app.db(), data, replace, root),
            move |warning| {
                remove(app, &path);
                app.refresh();
                app.message
                    .set(warning.unwrap_or_else(|| "Imported".into()));
            },
        );
    };
    let mut actions = wrap()
        .gap_2()
        .child(primary("Import this file", move || commit(None)));
    if let Some(id) = dupe {
        actions = actions.child(confirm(
            "Replace existing file",
            "Replace the existing file?",
            "The library record keeps its place; its file is replaced by this one.",
            true,
            move || commit(Some(id)),
        ));
        let source = path.clone();
        actions = actions.child(confirm(
            "Move incoming source to Trash",
            "Move the incoming file to the Trash?",
            "It is not imported; the copy already in the library stays.",
            true,
            move || {
                let db = app.db();
                let p = source.clone();
                app.job(
                    file::delete_move::file_delete_source(p.clone()),
                    move |_| {
                        processing::discard_prepared_cover(&db, &p);
                        remove(app, &p);
                    },
                );
            },
        ));
    }

    let body = body.child(actions.child(button("Skip", move || {
        let db = app.db();
        processing::discard_prepared_cover(&db, &path);
        remove(app, &path);
    })));
    section_with(
        "Review import",
        if waiting == 1 {
            "1 file is ready for review.".to_owned()
        } else {
            format!("{waiting} files are ready for review.")
        },
    )
    .child(body)
    .into_element()
}

fn vndb_search(app: App, values: Signal<FormValues>, authors: Signal<String>) -> AnyElement {
    let suggestions = signal(String::new());
    stack()
        .child(button("Search VNDB", move || {
            suggestions.set(values.with_untracked(|f| f.display_name.clone()))
        }))
        .child(dynamic(move || {
            let q = suggestions.get();
            if q.is_empty() {
                return view().into_element();
            }
            app.load(api::vndb::vndb_search(q), move |rows| {
                let mut list = stack();
                for row in rows {
                    let candidate = row.clone();
                    list = list.child(button(&row.title, move || {
                        values.update(|v| {
                            v.display_name = candidate
                                .alttitle
                                .clone()
                                .unwrap_or_else(|| candidate.title.clone())
                        });
                        authors.set(candidate.developers.join("\n"));
                        if let Some(url) = candidate.image_url.clone() {
                            app.local_job(api::vndb::vndb_fetch_cover(url), move |c| {
                                match base64::engine::general_purpose::STANDARD.decode(c.data) {
                                    Ok(bytes) => values.update(|v| {
                                        v.cover = CoverIntent::Replace {
                                            bytes: bytes.into(),
                                            mime: c.mime_type,
                                        }
                                    }),
                                    Err(e) => app.message.set(e.to_string()),
                                }
                            });
                        }
                        suggestions.set(String::new());
                    }));
                }
                list.into_element()
            })
        }))
        .into_element()
}

async fn commit_review(
    db: Library,
    mut data: FilePreparedImport,
    replace: Option<i64>,
    tags: String,
    authors: String,
    cover: CoverIntent,
    root: Option<String>,
) -> Result<Option<String>, String> {
    data.tag_ids = named_ids(&db, true, tags, data.tag_ids).await?;
    data.author_ids = named_ids(&db, false, authors, data.author_ids).await?;
    let mut meta: Vec<_> = data
        .metadata
        .into_iter()
        .map(|m| api::MetadataInput {
            key: m.key,
            value: m.value,
            data_type: Some(m.data_type),
        })
        .collect();
    let inherit_cover = matches!(cover, CoverIntent::Keep) && data.cover_mime_type.is_none();
    let staged = match &cover {
        CoverIntent::Staged(token) => Some(token.clone()),
        _ => None,
    };
    let (mut bytes, mut mime) = match cover {
        CoverIntent::Replace { bytes, mime } => (Some(bytes.to_vec()), Some(mime)),
        _ => (None, data.cover_mime_type),
    };
    let mut favorite = None;
    if let Some(id) = replace {
        let old = file::create_replace::file_get(db.clone(), id).await?;
        favorite = Some(old.is_favorite);
        if data.display_name.trim().is_empty() {
            data.display_name = old.display_name;
        }
        if data.progress.as_deref().unwrap_or("").trim().is_empty() {
            data.progress = old.progress;
        }
        data.category_id = data.category_id.or(old.category_id);
        if data.author_ids.is_empty() {
            data.author_ids = old.authors.into_iter().map(|a| a.id).collect();
        }
        if data.tag_ids.is_empty() {
            data.tag_ids = old.tags.into_iter().map(|t| t.id).collect();
        }
        if meta.is_empty() {
            meta = old
                .metadata
                .into_iter()
                .map(|m| api::MetadataInput {
                    key: m.key,
                    value: m.value,
                    data_type: Some(m.data_type),
                })
                .collect();
        }
        if inherit_cover {
            match api::cover::cover_get(db.clone(), id).await {
                Ok(c) => {
                    bytes = Some(
                        base64::engine::general_purpose::STANDARD
                            .decode(c.data)
                            .map_err(|e| e.to_string())?,
                    );
                    mime = Some(c.mime_type);
                }
                Err(e) if e == "COVER_NOT_FOUND" => {}
                Err(e) => return Err(e),
            }
        }
    }
    if let Some(id) = data.category_id {
        let cat = api::category::category_get(db.clone(), id).await?;
        if let Some(schema) = api::schemas::schema_list(db.clone())
            .await?
            .into_iter()
            .find(|s| s.schema.id == cat.schema_slug)
        {
            for f in schema.fields {
                if f.required
                    && f.semantic.is_none()
                    && !meta
                        .iter()
                        .any(|m| m.key == f.field_key && !m.value.trim().is_empty())
                {
                    return Err(format!("{} is required", f.label));
                }
            }
        }
    }
    let path = data.path;
    let result = match replace {
        Some(id) => {
            file::search_lucky_status::file_replace(
                db.clone(),
                id,
                path.clone(),
                data.display_name,
                data.category_id,
                Some(data.tag_ids),
                Some(data.author_ids),
                Some(meta),
                data.progress,
                favorite,
                bytes,
                mime,
                staged,
            )
            .await?
        }
        None => {
            file::create_replace::file_create(
                db.clone(),
                path.clone(),
                data.display_name,
                data.category_id,
                Some(data.tag_ids),
                Some(data.author_ids),
                Some(meta),
                data.progress,
                favorite,
                bytes,
                mime,
                staged,
            )
            .await?
        }
    };
    processing::discard_prepared_cover(&db, &path);
    let cleanup = if let Some(root) = root {
        folder_import::import_finalize(db, root, data.source_is_directory)
            .await
            .err()
    } else {
        None
    };
    Ok(result.warning.or(cleanup))
}
fn remove(app: App, path: &str) {
    app.import.selected.update(|s| {
        s.remove(path);
    });
    app.import.partial.update(|s| {
        s.remove(path);
    });
    app.import.drafts.with(|d| d.remove(path));
    app.roots.with(|r| r.remove(path));
    app.pending.update(|v| v.retain(|p| p.path != path));
}
