use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq)]
enum Bucket {
    Review,
    Ready,
    Failed,
}

#[derive(Clone, Copy, PartialEq)]
pub(in crate::imports) enum Disposition {
    Keep,
    Replace(i64),
    Trash,
}

fn identity(app: App, item: &FilePreparedImport) -> (Option<i64>, String) {
    app.import
        .titles
        .with(|t| t.get(&item.path).cloned())
        .unwrap_or_else(|| (item.category_id, item.display_name.trim().to_lowercase()))
}

fn duplicates(app: App) -> BTreeSet<String> {
    app.pending.with(|items| {
        let mut by_name = BTreeMap::new();
        let mut duplicates = BTreeSet::new();
        for p in items {
            let key = identity(app, p);
            if p.duplicate_of.is_some() || app.import.imported.with(|v| v.contains_key(&key)) {
                duplicates.insert(p.path.clone());
            }
            if let Some(previous) = by_name.insert(key, &p.path) {
                duplicates.insert(previous.clone());
                duplicates.insert(p.path.clone());
            }
        }
        duplicates
    })
}

pub(in crate::imports) fn queue(app: App) -> AnyElement {
    let duplicate_paths = computed(move || duplicates(app));
    let current = signal(None::<Bucket>);
    let bucket = move |p: &FilePreparedImport| {
        if duplicate_paths.with(|v| v.contains(&p.path))
            || app.import.partial.with(|s| s.contains(&p.path))
            || !p.unresolved_author_names.is_empty()
            || !p.suggested_tags.is_empty()
        {
            Bucket::Review
        } else {
            Bucket::Ready
        }
    };
    let tab = computed(move || {
        current.get().unwrap_or_else(|| {
            if app
                .pending
                .with(|v| v.iter().any(|p| bucket(p) == Bucket::Review))
            {
                Bucket::Review
            } else if app.pending.with(Vec::is_empty) && !app.import.failed.with(BTreeMap::is_empty)
            {
                Bucket::Failed
            } else {
                Bucket::Ready
            }
        })
    });
    let paths = computed(move || {
        app.pending.with(|items| {
            items
                .iter()
                .filter(|p| bucket(p) == tab.get())
                .map(|p| p.path.clone())
                .collect::<Vec<_>>()
        })
    });
    let expanded = signal(None::<String>);
    let mut tabs = wrap().gap_1();
    for (kind, name) in [
        (Bucket::Review, "Review"),
        (Bucket::Ready, "Ready"),
        (Bucket::Failed, "Failed"),
    ] {
        tabs = tabs.child(
            control(name, Variant::Ghost, ButtonSize::Sm, None, move || {
                current.set(Some(kind))
            })
            .gap_1()
            .selected(move || tab.get() == kind)
            .bg(move || if tab.get() == kind { tint() } else { clear() })
            .child(count_caption(move || {
                if kind == Bucket::Failed {
                    app.import.failed.with(BTreeMap::len)
                } else {
                    app.pending
                        .with(|v| v.iter().filter(|p| bucket(p) == kind).count())
                }
                .to_string()
            })),
        );
    }
    let list = dynamic(move || {
        let kind = tab.get();
        let mut list = view().gap_1();
        if kind == Bucket::Failed {
            let failures = app.import.failed.get();
            if failures.is_empty() {
                return note("No failed files.").into_element();
            }
            for (path, message) in failures {
                list = list.child(
                    wrap()
                        .child(note(format!("{path} · {message}")))
                        .child(small("Retry analysis", move || {
                            super::super::receive(
                                app,
                                vec![path.clone()],
                                app.import.category.get_untracked(),
                            )
                        })),
                );
            }
            return list.into_element();
        }
        let matching = paths.get();
        if matching.is_empty() {
            return note(if kind == Bucket::Review {
                "No files need review."
            } else {
                "No files ready to import."
            })
            .into_element();
        }
        list = list.child(
            row()
                .justify_between()
                .child(count_caption({
                    let matching = matching.clone();
                    move || {
                        format!(
                            "{} of {} selected",
                            app.import
                                .selected
                                .with(|s| matching.iter().filter(|p| s.contains(*p)).count()),
                            matching.len()
                        )
                    }
                }))
                .child(ghost("Select / deselect all", move || {
                    let paths = paths.get_untracked();
                    app.import.selected.update(|selected| {
                        let all = paths.iter().all(|p| selected.contains(p));
                        for path in paths {
                            if all {
                                selected.remove(&path);
                            } else {
                                selected.insert(path);
                            }
                        }
                    });
                })),
        );
        for item in app.pending.get().into_iter().filter(|p| bucket(p) == kind) {
            let path = stored(item.path.clone());
            let expanded_here =
                computed(move || expanded.with(|value| value.as_ref() == Some(&path.get())));
            let title = item.file_name.clone();
            let incoming = duplicate_paths.with(|paths| paths.contains(&item.path));
            let partial = app.import.partial.with(|p| p.contains(&item.path));
            let status = if incoming {
                "Possible duplicate"
            } else if partial {
                "Partial extraction · review missing fields"
            } else if kind == Bucket::Review {
                "Review suggested metadata"
            } else {
                "Ready to import"
            };
            let item = stored(item);
            list = list.child(
                view()
                    .gap_2()
                    .border_b_1()
                    .border_color(rule)
                    .py_2()
                    .child(
                        row()
                            .gap_2()
                            .child(tick(
                                format!("Select {title}"),
                                move || app.import.selected.with(|s| s.contains(&path.get())),
                                move || {
                                    app.import.selected.update(|s| {
                                        let path = path.get();
                                        if !s.remove(&path) {
                                            s.insert(path);
                                        }
                                    });
                                },
                            ))
                            .child(control(
                                format!("Review {title}"),
                                Variant::Ghost,
                                ButtonSize::Sm,
                                Some(Icon::Disclosure),
                                move || {
                                    expanded.set(if expanded_here.get_untracked() {
                                        None
                                    } else {
                                        Some(path.get())
                                    });
                                },
                            ))
                            .child(caption(status)),
                    )
                    .child(when(
                        move || expanded_here.get(),
                        move || {
                            let data = item.get();
                            let mut body = stack();
                            if incoming {
                                let existing = data
                                    .duplicate_of
                                    .as_ref()
                                    .map(|d| d.existing_file_id)
                                    .or_else(|| {
                                        app.import
                                            .imported
                                            .with(|v| v.get(&identity(app, &data)).copied())
                                    });
                                let mut choices = vec![
                                    ("keep".into(), "Import anyway".into()),
                                    ("trash".into(), "Move incoming source to Trash".into()),
                                ];
                                if existing.is_some() {
                                    choices.insert(
                                        1,
                                        ("replace".into(), "Replace existing file".into()),
                                    );
                                }
                                body = body.child(field_label("Duplicate action")).child(select(
                                    "Duplicate action",
                                    choices,
                                    move || {
                                        app.import.decisions.with(|d| {
                                            d.get(&path.get()).map(|v| {
                                                match v {
                                                    Disposition::Keep => "keep",
                                                    Disposition::Trash => "trash",
                                                    Disposition::Replace(_) => "replace",
                                                }
                                                .into()
                                            })
                                        })
                                    },
                                    move |v| {
                                        let choice = match v.as_str() {
                                            "keep" => Disposition::Keep,
                                            "trash" => Disposition::Trash,
                                            "replace" => match existing {
                                                Some(id) => Disposition::Replace(id),
                                                None => return,
                                            },
                                            _ => return,
                                        };
                                        app.import.decisions.update(|d| {
                                            d.insert(path.get(), choice);
                                        });
                                    },
                                ));
                            }
                            body.child(screen(app, data, incoming))
                        },
                    )),
            );
        }
        list.into_element()
    });
    let counts = computed(move || {
        let mut import = 0;
        let mut trash = 0;
        let mut undecided = 0;
        for path in app.import.selected.get() {
            if !duplicate_paths.with(|s| s.contains(&path)) {
                import += 1;
                continue;
            }
            match app.import.decisions.with(|v| v.get(&path).copied()) {
                Some(Disposition::Trash) => trash += 1,
                None => undecided += 1,
                _ => import += 1,
            }
        }
        (import, trash, undecided)
    });
    stack()
        .child(tabs)
        .child(dynamic(move || {
            let mut line = view();
            for path in app.analyzing.get() {
                let stage = app
                    .import
                    .phase
                    .with(|p| p.get(&path).cloned())
                    .unwrap_or_else(|| "Queued".into());
                let name = std::path::Path::new(&path)
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy();
                line = line.child(caption(format!("{name} · {stage}")));
            }
            line
        }))
        .child(list)
        .child(
            row()
                .justify_between()
                .child(count_caption(move || {
                    let (keep, trash, waiting) = counts.get();
                    if waiting > 0 {
                        format!("{} need a duplicate action", waiting)
                    } else {
                        format!("{keep} to import · {trash} to trash")
                    }
                }))
                .child(
                    primary("Import selected", move || submit(app)).disabled(move || {
                        let (keep, trash, waiting) = counts.get();
                        app.busy.get() || keep + trash == 0 || waiting != 0
                    }),
                ),
        )
        .into_element()
}

fn submit(app: App) {
    let selected = app.import.selected.get_untracked();
    let duplicates = duplicates(app);
    let mut work = Vec::new();
    let mut trash = 0;
    let mut replacements = 0;
    for item in app
        .pending
        .get_untracked()
        .into_iter()
        .filter(|p| selected.contains(&p.path))
    {
        let choice = if duplicates.contains(&item.path) {
            let Some(choice) = app.import.decisions.with(|d| d.get(&item.path).copied()) else {
                return;
            };
            choice
        } else {
            Disposition::Keep
        };
        trash += usize::from(choice == Disposition::Trash);
        replacements += usize::from(matches!(choice, Disposition::Replace(_)));
        let draft = Draft::read(app, &item);
        let root = app.roots.with(|r| r.get(&item.path).cloned());
        work.push((draft, item, root, choice));
    }
    if work.is_empty() {
        return;
    }
    let db = app.db();
    let imported = work.len() - trash;
    ask(
        "Apply the selected import actions?",
        format!(
            "{imported} to import, including {replacements} replacements. {trash} incoming sources will move to Trash."
        ),
        "Confirm",
        trash + replacements > 0,
        move || {
            app.job(
                async move {
                    let mut done = Vec::new();
                    let mut errors = Vec::new();
                    for (draft, item, root, choice) in work {
                        let path = item.path.clone();
                        let identity = draft.identity();
                        let result = match choice {
                            Disposition::Trash => {
                                file::delete_move::file_delete_source(path.clone())
                                    .await
                                    .map(|_| {
                                        processing::discard_prepared_cover(&db, &path);
                                        (None, None)
                                    })
                            }
                            Disposition::Keep => draft
                                .commit(db.clone(), item, None, root)
                                .await
                                .map(|(id, w)| (Some(id), w)),
                            Disposition::Replace(id) => draft
                                .commit(db.clone(), item, Some(id), root)
                                .await
                                .map(|(id, w)| (Some(id), w)),
                        };
                        match result {
                            Ok((id, warning)) => {
                                done.push((path, identity, id));
                                errors.extend(warning);
                            }
                            Err(message) => errors.push(format!("{path} · {message}")),
                        }
                    }
                    Ok((done, errors))
                },
                move |(done, errors)| {
                    let n = done.len();
                    for (path, identity, id) in done {
                        if let Some(id) = id {
                            app.import.imported.update(|v| {
                                v.insert(identity, id);
                            });
                        }
                        remove(app, &path);
                    }
                    if errors.is_empty()
                        && app.pending.with_untracked(Vec::is_empty)
                        && app.analyzing.with_untracked(Vec::is_empty)
                        && app.import.failed.with_untracked(BTreeMap::is_empty)
                        && app.sources.with_untracked(Vec::is_empty)
                    {
                        app.import.open.set(false);
                    }
                    app.refresh();
                    app.message.set(
                        format!("{n} completed {}", errors.join("\n"))
                            .trim_end()
                            .into(),
                    );
                },
            )
        },
    );
}
