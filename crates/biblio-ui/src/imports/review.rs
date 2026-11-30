use super::{ConfirmImport, batch_action, entry, sources::source_label};
use crate::{
    app::{App, run_service},
    ui::*,
};
use base64::Engine;
use biblio_core::{
    commands::{self as api, MetadataInput, vndb::VndbCandidate},
    imports::{
        batches::{
            AnalysisState, Attempt, BatchAction, BatchView, ItemView, NodeStatus, ReviewAction,
            SubmitScope, VndbReview,
        },
        review::{CatalogConflict, CoverSource, ReviewCover},
    },
};
use nsh_core::prelude::*;
use std::{collections::BTreeMap, rc::Rc, sync::Arc};

pub(super) fn screen(
    app: App,
    snapshot: Signal<Option<Arc<BatchView>>>,
    item: Arc<ItemView>,
    confirmation: ConfirmImport,
) -> AnyElement {
    let Some(initial) = item.draft.as_ref() else {
        return view().into_element();
    };
    let attempt = item.attempt;
    let name = signal(initial.display_name.clone());
    let progress = signal(initial.progress.clone().unwrap_or_default());
    let tags = signal(initial.new_tags.join("\n"));
    let authors = signal(initial.new_authors.join("\n"));
    let cover = signal_with(initial.cover.clone(), SignalEquals::Never);
    let metadata = signal_with(
        initial
            .metadata
            .iter()
            .map(|m| (m.key.clone(), m.clone()))
            .collect::<BTreeMap<_, _>>(),
        SignalEquals::Never,
    );
    let initial = initial.clone();
    let mounted = stored(false);
    effect(move || {
        let draft = biblio_core::imports::review::ReviewDraft {
            display_name: name.get(),
            progress: Some(progress.get()).filter(|text| !text.is_empty()),
            metadata: metadata.with(|values| {
                values
                    .values()
                    .filter(|entry| !entry.value.trim().is_empty())
                    .cloned()
                    .collect()
            }),
            new_authors: names(authors.get()),
            new_tags: names(tags.get()),
            cover: cover.get(),
            ..(*initial).clone()
        };
        if mounted.with(|mounted| std::mem::replace(mounted, true)) {
            let task = untracked(|| app.db().imports().update_draft(attempt, draft));
            if let Ok(task) = task {
                let check = run_service(task);
                let owner = Owner::current();
                spawn(async move {
                    if let Ok(Err(e)) = check.await
                        && owner.is_live()
                    {
                        app.import_entry.error.set(e);
                    }
                });
            }
        }
    });

    let transfer = snapshot.get_untracked().map(|batch| {
        let category = batch.category;
        app.load(api::category::category_list(app.db()), move |categories| {
            let options = categories
                .iter()
                .filter(|target| target.id != category)
                .map(|target| (target.id.to_string(), target.name.clone()))
                .collect::<Vec<_>>();
            if options.is_empty() {
                return view().into_element();
            }
            wrap()
                .child(field_label("Move to another category"))
                .child(view().w(px(224.)).child(select(
                    "Move to another category",
                    options,
                    || None,
                    move |target| {
                        if let Ok(target) = target.parse() {
                            entry::transfer(app, attempt, target);
                        }
                    },
                )))
                .into_element()
        })
    });
    let actions = dynamic(move || {
        let Some(batch) = snapshot.get() else {
            return view().into_element();
        };
        let Some(item) = ({
            batch
                .items
                .iter()
                .find(|row| row.attempt == attempt)
                .cloned()
        }) else {
            return view().into_element();
        };
        let mut problems = view().gap_2();
        for outcome in &item.outcomes {
            if let NodeStatus::Err(reason) = &outcome.status {
                problems = problems.child(caption(format!("{} · {reason}", outcome.step)));
            }
        }
        if !item.missing_fields.is_empty() {
            problems = problems.child(caption(format!(
                "Required fields · {}",
                item.missing_fields.join(", ")
            )));
        }
        let title = name.get();
        let title = if title.trim().is_empty() {
            item.source
                .path()
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
        } else {
            title.trim().into()
        };
        let duplicate = item.batch_conflict || !item.catalog_conflicts.is_empty();
        let source = duplicate.then(|| source_label(item.source.path(), Some(&batch)));
        let action_label = |verb: String| match &source {
            Some(source) => format!("{verb} · {source}"),
            None => verb,
        };
        if let Some(source) = &source {
            problems = problems.child(caption(source.clone()).selectable(true));
        }
        let submit = move |action, focus| {
            confirmation.prepare(
                app,
                attempt.batch,
                SubmitScope::Reviewed(attempt.item, action),
                focus,
            )
        };
        let single_ordinary = batch.items.len() == 1
            && batch.pending_sources == 0
            && batch.feedback.is_empty()
            && item.state == AnalysisState::Ready;
        let mut actions = wrap().gap_2();
        if !single_ordinary {
            let (caption, accessible_name, action) = if duplicate {
                (
                    "Keep both",
                    format!("Keep both · {title}"),
                    ReviewAction::KeepBoth,
                )
            } else {
                (
                    "Import only this file",
                    format!("Import only {title}"),
                    ReviewAction::Create,
                )
            };
            let import_focus = element_ref();
            actions = actions.child(
                button(caption, move || submit(action, import_focus))
                    .accessibility_label(action_label(accessible_name))
                    .element_ref(&import_focus)
                    .disabled(batch.submitting || !item.can_submit_review()),
            );
        }
        actions = actions.child(
            ghost("Skip", move || {
                batch_action(app, attempt.batch, BatchAction::Skip(attempt.item))
            })
            .accessibility_label(action_label(format!("Skip {title}"))),
        );
        if let Some(conflict) = item.catalog_conflicts.first() {
            let replace_focus = element_ref();
            let old = item.replacement_target();
            if !item.requires_replacement_choice() {
                problems = problems.child(caption(format!(
                    "Possible duplicate · {}",
                    conflict.display_name
                )));
            } else {
                let options = item.catalog_conflicts.iter().map(|conflict| {
                    (conflict.id.to_string(), catalog_book_label(conflict))
                }).collect();
                problems = problems.child(
                    view().gap_1()
                        .child(field_label("Existing book to replace"))
                        .child(select(
                            "Existing book to replace",
                            options,
                            move || old.map(|id| id.to_string()),
                            move |id| {
                                if let Ok(id) = id.parse() {
                                    let _ = app.db().imports().select_replacement(attempt, id);
                                }
                            },
                        )),
                );
            }
            actions = actions
                .child(
                    button("Replace existing file", move || {
                        if let Some(old) = old {
                            submit(ReviewAction::Replace(old), replace_focus)
                        }
                    })
                    .accessibility_label(action_label(format!(
                        "Replace existing file with {title}"
                    )))
                    .element_ref(&replace_focus)
                    .disabled(old.is_none() || batch.submitting || !item.can_submit_review()),
                )
                .child(
                    trash_duplicate(app, attempt, conflict.id, item.source.path().to_owned())
                        .accessibility_label(action_label(format!("Move {title} source to Trash"))),
                );
        }
        if single_ordinary {
            return problems.child(actions).into_element();
        }
        problems
            .child(
                wrap()
                    .justify_between()
                    .gap_x(px(12.))
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(144.))
                            .tooltip(hint(title.as_ref()))
                            .child(
                                label(title.as_ref())
                                    .number_of_lines(1)
                                    .font_weight(FontWeight::MEDIUM),
                            ),
                    )
                    .child(actions),
            )
            .into_element()
    });
    let expanded = signal(false);
    let details = when(
        move || expanded.get(),
        move || {
            let path = item.source.path().display().to_string();
            let mut details = view()
                .gap_3()
                .style_with(move |s| {
                    if compact() {
                        s.w_full().min_w_0()
                    } else {
                        s.flex_1().min_w(px(280.))
                    }
                })
                .child(caption(path).selectable(true))
                .child(schema_fields(app, &item, metadata))
                .child(field("Progress", progress))
                .child(text_area("Additional authors", authors))
                .child(caption("One author per line."))
                .child(text_area("Additional tags", tags))
                .child(caption("One tag per line."));
            if let Some(p) = &item.prepared
                && !p.suggested_tags.is_empty()
            {
                let mut suggestions = wrap().gap(px(6.));
                for tag in &p.suggested_tags {
                    let tag = tag.clone();
                    suggestions = suggestions.child(control(
                        format!("Add tag · {tag}"),
                        Variant::Default,
                        ButtonSize::Sm,
                        Some(Icon::Plus),
                        move || {
                            tags.update(|tags| {
                                if !tags.is_empty() && !tags.ends_with('\n') {
                                    tags.push('\n');
                                }
                                tags.push_str(&tag);
                            })
                        },
                    ));
                }
                details = details.child(
                    view()
                        .gap_1()
                        .child(field_label("Suggested tags"))
                        .child(suggestions),
                );
            }
            if item.rules.allows_vndb() {
                details = details.child(vndb(app, attempt, name, authors, cover));
            }
            wrap()
                .items_start()
                .gap_x(px(24.))
                .gap_y(px(16.))
                .child(cover_controls(app, attempt, cover))
                .child(details)
        },
    );
    section("Review import")
        .mt_0()
        .pt_3()
        .gap_2()
        .child(field("Title", name))
        .child(actions)
        .child(transfer)
        .child(disclosure("Cover and metadata", None, expanded))
        .child(details)
        .into_element()
}

pub(super) fn catalog_book_label(book: &CatalogConflict) -> String {
    format!("{} · Book #{}", book.path, book.id)
}

fn trash_duplicate(
    app: App,
    attempt: Attempt,
    old: i64,
    path: std::path::PathBuf,
) -> nsh_base::ButtonElement {
    let focus = element_ref();
    control(
        "Move incoming source to Trash",
        Variant::Danger,
        ButtonSize::Md,
        None,
        move || {
            let intent = app.import_entry.sequence.with(|serial| *serial);
            let imports = app.db().imports();
            let prepare = run_service(async move {
                imports
                    .prepare_duplicate(attempt.batch, attempt.item, old)
                    .await
            });
            let path = path.clone();
            spawn(async move {
                let confirmation = prepare
                    .await
                    .map_err(|error| error.to_string())
                    .and_then(|result| result);
                if !app.import_entry.current(intent) {
                    return;
                }
                let confirmation = match confirmation {
                    Ok(confirmation) => {
                        app.import_entry.error.set(String::new());
                        confirmation
                    }
                    Err(error) => {
                        app.import_entry.error.set(if error == "IMPORT_DUPLICATE_CHANGED" {
                            "The matching books changed. Review the current matches and try again.".into()
                        } else {
                            error
                        });
                        return;
                    }
                };
                let snapshot = app.db().imports().snapshot(attempt.batch);
                let source = source_label(&path, snapshot.as_deref());
                let answer = nsh_base::alert_dialog()
                    .title("Move the incoming file to the Trash?")
                    .description(format!("{source}\nExisting library files stay. The selected source moves to the Trash."))
                    .cancel("cancel", "Cancel")
                    .destructive("trash", "Move incoming source to Trash")
                    .close_on_escape(true)
                    .show()
                    .await;
                if answer.is_ok_and(|result| result.action.as_deref() == Some("trash")) {
                    batch_action(
                        app,
                        attempt.batch,
                        BatchAction::TrashDuplicateSource(confirmation),
                    );
                } else {
                    focus.focus();
                }
            });
        },
    )
    .element_ref(&focus)
}

fn names(value: String) -> Vec<String> {
    value
        .lines()
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

fn schema_fields(
    app: App,
    item: &ItemView,
    metadata: Signal<BTreeMap<String, MetadataInput>>,
) -> AnyElement {
    let schema = item.rules.schema.id.clone();
    app.load(api::schemas::schema_list(app.db()), move |definitions| {
        let mut fields = BTreeMap::new();
        if let Some(schema) = definitions.iter().find(|def| def.schema.id == schema) {
            for field in &schema.fields {
                if field.semantic.is_none() && (field.form_visible || field.required) {
                    fields.insert(
                        field.field_key.clone(),
                        (field.label.clone(), Some(field.field_type.clone())),
                    );
                }
            }
        }
        metadata.with_untracked(|values| {
            for (key, field) in values {
                fields.entry(key.clone()).or_insert_with(|| {
                    let label = if key == "mime_type" { "File type" } else { key };
                    (label.to_owned(), field.data_type.clone())
                });
            }
        });
        let mut rows = stack();
        for (key, (label, ty)) in fields {
            let initial = metadata.with_untracked(|m| {
                m.get(&key)
                    .map(|entry| entry.value.clone())
                    .unwrap_or_default()
            });
            let value = signal(initial.clone());
            let previous = stored(initial);
            effect(move || {
                let value = value.get();
                let changed = previous.with(|last| {
                    let changed = *last != value;
                    last.clone_from(&value);
                    changed
                });
                if changed {
                    metadata.update(|m| {
                        m.insert(
                            key.clone(),
                            MetadataInput {
                                key: key.clone(),
                                value,
                                data_type: ty.clone(),
                            },
                        );
                    });
                }
            });
            rows = rows.child(field(&label, value));
        }
        rows.into_element()
    })
}

fn cover_controls(app: App, attempt: Attempt, cover: Signal<ReviewCover>) -> View {
    let url = signal(String::new());
    let expanded = signal(false);
    view()
        .gap_2()
        .w(px(160.))
        .flex_shrink_0()
        .child(dynamic(move || {
            match cover.get() {
                ReviewCover::Staged => {
                    if let Some(staged) = app.db().imports().staged_cover(attempt) {
                        return image(format!(
                            "data:{};base64,{}",
                            staged.mime_type,
                            base64::engine::general_purpose::STANDARD.encode(&staged.data)
                        ))
                        .w(px(160.))
                        .aspect_ratio(0.75)
                        .rounded(px(RADIUS_SM))
                        .border_1()
                        .border_color(rule)
                        .into_element();
                    }
                }
                ReviewCover::Local(_) => return caption("Selected local cover").into_element(),
                ReviewCover::Url {
                    source: CoverSource::Vndb,
                    ..
                } => return caption("Selected VNDB cover").into_element(),
                ReviewCover::Url { .. } => return caption("Selected cover URL").into_element(),
                ReviewCover::Removed => {}
            }
            view()
                .w(px(160.))
                .aspect_ratio(0.75)
                .items_center()
                .justify_center()
                .rounded(px(RADIUS_SM))
                .border_1()
                .border_dashed()
                .border_color(keyline)
                .child(caption("No cover"))
                .into_element()
        }))
        .child(button("Choose import cover", move || {
            let Some(path) = rfd::FileDialog::new()
                .add_filter("Images", &["jpg", "jpeg", "png", "webp"])
                .pick_file()
            else {
                return;
            };
            let task = run_service(async move { tokio::fs::read(path).await });
            spawn(async move {
                match task.await {
                    Ok(Ok(bytes)) => cover.set(ReviewCover::Local(bytes.into())),
                    Ok(Err(e)) => app.import_entry.error.set(e.to_string()),
                    Err(_) => {}
                }
            });
        }))
        .child(button("Use cover URL…", move || {
            expanded.update(|on| *on = !*on)
        }))
        .child(when(
            move || expanded.get(),
            move || {
                view()
                    .gap_1()
                    .child(field("Cover URL", url))
                    .child(button("Use URL", move || {
                        let value = url.get_untracked();
                        if url::Url::parse(&value)
                            .is_ok_and(|url| matches!(url.scheme(), "https" | "http"))
                        {
                            cover.set(ReviewCover::Url {
                                url: value,
                                source: CoverSource::User,
                            });
                            expanded.set(false);
                        } else {
                            app.import_entry
                                .error
                                .set("Enter a valid HTTP or HTTPS image URL.".into());
                        }
                    }))
            },
        ))
        .child(ghost("Clear import cover", move || {
            cover.set(ReviewCover::Removed)
        }))
}

enum Lookup {
    Idle,
    Running,
    Failed(String),
    Results(VndbReview, Vec<VndbCandidate>),
}

fn vndb(
    app: App,
    attempt: Attempt,
    name: Signal<String>,
    authors: Signal<String>,
    cover: Signal<ReviewCover>,
) -> View {
    let owner = Owner::current();
    let query = signal(name.get_untracked());
    let state = signal_with(Rc::new(Lookup::Idle), SignalEquals::Never);
    let start = move || {
        let imports = app.db().imports();
        let Some(review) = imports.vndb_review(attempt) else {
            return;
        };
        let term = query.get_untracked();
        if term.trim().is_empty() || matches!(state.get_untracked().as_ref(), Lookup::Running) {
            return;
        }
        let endpoint = app.import_entry.options.with(|o| o.vndb_endpoint.clone());
        state.set(Rc::new(Lookup::Running));
        let requested = term.clone();
        let task = run_service(async move { imports.search_vndb(review, term, endpoint).await });
        owner.run(|| {
            spawn(async move {
                let response = task.await;
                if query.get_untracked() != requested {
                    state.set(Rc::new(Lookup::Idle));
                    return;
                }
                let result = match response {
                    Ok(Ok(results)) => Lookup::Results(review, results),
                    Ok(Err(e)) => Lookup::Failed(e),
                    Err(e) => Lookup::Failed(e.to_string()),
                };
                state.set(Rc::new(result));
            })
        });
    };
    view()
        .gap_2()
        .child(
            view()
                .gap_1()
                .child(field_label("VNDB search"))
                .child(input("VNDB search", query).on_submit(move |_: &str| start())),
        )
        .child(button("Search VNDB", start))
        .child(dynamic(move || match state.get().as_ref() {
            Lookup::Idle => view().into_element(),
            Lookup::Running => caption("Searching VNDB…").into_element(),
            Lookup::Failed(e) => view()
                .gap_2()
                .child(notice(e.clone()))
                .child(button("Retry VNDB search", start))
                .into_element(),
            Lookup::Results(_, rows) if rows.is_empty() => {
                caption("No VNDB matches").into_element()
            }
            Lookup::Results(review, rows) => {
                let review = *review;
                let mut results = view().gap_2();
                for row in rows {
                    let candidate = row.clone();
                    results = results.child(button(&row.title, move || {
                        if app.db().imports().vndb_review(attempt) != Some(review) {
                            state.set(Rc::new(Lookup::Failed(
                                "The draft changed. Search again to use a candidate.".into(),
                            )));
                            return;
                        }
                        name.set(
                            candidate
                                .alttitle
                                .clone()
                                .unwrap_or_else(|| candidate.title.clone()),
                        );
                        authors.set(candidate.developers.join("\n"));
                        if let Some(url) = &candidate.image_url {
                            cover.set(ReviewCover::Url {
                                url: url.clone(),
                                source: CoverSource::Vndb,
                            });
                        }
                        state.set(Rc::new(Lookup::Idle));
                    }));
                }
                results.into_element()
            }
        }))
}
