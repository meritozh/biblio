use super::*;
use std::collections::BTreeSet;
fn cleanup_tools(app: App) -> AnyElement {
    let from = signal(None);
    let to = signal(None);
    let cat = signal(None);
    let assign = signal(None);
    let db = app.db();
    let errors = signal(Vec::<String>::new());
    view()
        .gap_2()
        .child(subheading("Analysis"))
        .child(app.load(
            async move {
                Ok((
                    file::reanalyze::file_count_novels_missing_tags(db.clone()).await?,
                    file::reanalyze::file_count_comics_missing_covers(db).await?,
                ))
            },
            move |(n, c)| {
                view()
                    .child(setting(
                        "Missing tags",
                        Some("Run analysis again on novels that have no tags."),
                        confirm(format!("Analyze {n} novels missing tags"),format!("Analyze {n} novels?"),"The configured analysis pipeline will run again for these files.",false,move || {
                            app.local_job(
                                file::reanalyze::file_reanalyze_missing_tags(app.db()),
                                move |r| {
                                    errors.set(r.errors.into_iter().map(|e|format!("{} · {}",e.display_name,e.message)).collect());
                                    app.refresh();
                                    app.message.set(format!(
                                        "{} succeeded · {} failed",
                                        r.succeeded, r.failed
                                    ))
                                },
                            )
                        }),
                    ))
                    .child(setting(
                        "Missing covers",
                        Some("Extract covers again for comics without one."),
                        confirm(format!("Regenerate {c} missing covers"),format!("Regenerate covers for {c} comics?"),"Biblio will read each comic and try to extract a new cover.",false,move || {
                            app.local_job(
                                file::reanalyze::file_regenerate_missing_covers(app.db()),
                                move |r| {
                                    errors.set(r.errors.into_iter().map(|e|format!("{} · {}",e.display_name,e.message)).collect());
                                    app.refresh();
                                    app.message.set(format!(
                                        "{} regenerated · {} skipped · {} failed",
                                        r.regenerated, r.skipped, r.failed
                                    ))
                                },
                            )
                        }),
                    ))
                    .child(setting(
                        "File locations",
                        Some("Mark files that were moved or deleted outside Biblio."),
                        button("Check file locations", move || {
                            app.save(file::search_lucky_status::file_check_status(app.db(), None))
                        }),
                    ))
                    .into_element()
            },
        ))
        .child(when(move || !errors.with(Vec::is_empty),move ||{
            let expanded=signal(false);
            stack().child(small("Analysis errors",move ||expanded.update(|v|*v=!*v)))
                .child(when(move ||expanded.get(),move || note(errors.get().join("\n"))))
        }))
        .child(section("Names"))
        .child(setting(
            "Merge authors",
            Some(
                "Move every file of the source author to the destination, then delete the source.",
            ),
            view()
                .gap_2()
                .child(
                    wrap()
                        .child(crate::names::choose(app, false, "Source author", from))
                        .child(crate::names::choose(app, false, "Destination author", to)),
                )
                .child(confirm(
                    "Merge authors",
                    "Merge these authors?",
                    "The source author's files move to the destination and the source is deleted.",
                    true,
                    move || {
                        if let (Some(a), Some(b)) = (from.get_untracked(), to.get_untracked()) {
                            app.save(author::author_merge(app.db(), a, b));
                        } else {
                            app.message.set("Choose both authors".into());
                        }
                    },
                )),
        ))
        .child(setting(
            "Authorless files",
            Some("Give every file without an author in a category the same author."),
            view()
                .gap_2()
                .child(category_scope(app, cat))
                .child(crate::names::choose(app, false, "Choose author", assign))
                .child(confirm(
                    "Assign to authorless files",
                    "Assign this author to every authorless file?",
                    "The selected scope includes every authorless file when All categories is chosen.",
                    false,
                    move || {
                        if let Some(id) = assign.get_untracked()
                        {
                            app.local_job(
                                file::reanalyze::file_assign_author_to_authorless(
                                    app.db(),
                                    cat.get_untracked(),
                                    id,
                                ),
                                move |r| app.message.set(format!("{} files updated", r.assigned)),
                            );
                        } else {
                            app.message.set("Choose an author".into());
                        }
                    },
                )),
        ))

        .into_element()
}

fn category_scope(app: App, cat: Signal<Option<i64>>) -> AnyElement {
    app.load(category::category_list(app.db()), move |categories| {
        let mut choices = vec![(String::new(), "All categories".into())];
        choices.extend(
            categories
                .iter()
                .map(|c| (c.id.to_string(), c.name.clone())),
        );
        select(
            "Category scope",
            choices,
            move || Some(cat.get().map(|id| id.to_string()).unwrap_or_default()),
            move |v| cat.set(v.parse().ok()),
        )
        .into_element()
    })
}

pub(super) fn screen(app: App) -> AnyElement {
    let cat = signal(None);
    let settings = signal((3usize, 0.5f32));
    let hidden = signal(BTreeSet::<String>::new());
    let unused = app.resource(move || {
        app.revision.get();
        file::duplicates::unused_names(app.db())
    });
    let groups = app.resource(move || {
        app.revision.get();
        let (chars, ratio) = settings.get();
        file::duplicates::file_duplicate_groups(app.db(), Some(chars), Some(ratio), cat.get())
    });
    let visible_count = move || {
        groups
            .get()
            .as_deref()
            .and_then(|result| result.as_ref().ok())
            .map(|list| {
                list.iter()
                    .filter(|g| !hidden.with(|s| s.contains(&g.prefix)))
                    .count()
            })
    };
    let header = page_header(
        Icon::Cleanup,
        "Cleanup",
        Some(
            count_caption(move || match (unused.get().as_deref(), visible_count()) {
                (Some(Ok((tags, authors))), Some(n)) => format!(
                    "{} unused · {}",
                    tags.0 + authors.0,
                    counted(n as i64, "group", "groups")
                ),
                _ => String::new(),
            })
            .into_element(),
        ),
        None,
    );
    let scan = button("Find possible duplicates", move || {
        hidden.set(BTreeSet::new());
        app.refresh();
    });
    let unused_section = dynamic(move || match unused.get().as_deref() {
        None => caption("Scanning…").into_element(),
        Some(Err(e)) => note(e).into_element(),
        Some(Ok((tags, authors))) if tags.0 + authors.0 == 0 => {
            note("All tags and authors are in use.").into_element()
        }
        Some(Ok((tags, authors))) => {
            let mut body = stack();
            for (tag, (count, names)) in [(true, tags), (false, authors)] {
                if *count == 0 {
                    continue;
                }
                let kind = if tag { "tags" } else { "authors" };
                let mut preview = wrap().gap_1();
                for item in names {
                    preview = preview.child(badge(item));
                }
                if *count > names.len() as i64 {
                    preview = preview.child(caption(format!("+{}", count - names.len() as i64)));
                }
                body = body
                    .child(setting(
                        format!("Unused {kind} · {count}"),
                        None,
                        confirm(
                            format!("Delete unused {kind}"),
                            format!("Delete {count} unused {kind}?"),
                            "These names have no files. Deleting them cannot be undone.",
                            true,
                            move || {
                                if tag {
                                    app.save(tag::tag_delete_unused(app.db()));
                                } else {
                                    app.save(author::author_delete_unused(app.db()));
                                }
                            },
                        ),
                    ))
                    .child(preview);
            }
            body.into_element()
        }
    });
    let dialog = signal(false);
    let sensitivity = popover(
        trigger("Sensitivity", Some(Icon::Filter), true, false),
        move || {
            let (chars, ratio) = settings.get_untracked();
            let chars = signal(chars.to_string());
            let ratio = signal(ratio.to_string());
            let parsed = move || {
                chars
                    .get()
                    .parse::<usize>()
                    .ok()
                    .filter(|v| (1..=50).contains(v))
                    .zip(
                        ratio
                            .get()
                            .parse::<f32>()
                            .ok()
                            .filter(|v| (0.0..=1.0).contains(v)),
                    )
            };
            stack()
                .child(field("Minimum shared prefix (1–50)", chars))
                .child(field("Prefix ratio (0–1)", ratio))
                .child(
                    row()
                        .gap_2()
                        .child(button("Cancel", move || dialog.set(false)))
                        .child(
                            primary("Apply", move || {
                                if let Some(pair) = parsed() {
                                    settings.set(pair);
                                    dialog.set(false);
                                }
                            })
                            .disabled(move || parsed().is_none()),
                        ),
                )
                .into_element()
        },
    )
    .open(move || Some(dialog.get()))
    .on_open_change(move |e: &nsh_base::PopoverEvent| {
        if let nsh_base::PopoverEvent::OpenChange(open, _) = e {
            dialog.set(*open);
        }
    })
    .popup_style(|s| popup(s).p_3());
    let results = dynamic(move || match groups.get().as_deref() {
        None => caption("Scanning…").into_element(),
        Some(Err(e)) => note(e).into_element(),
        Some(Ok(list)) if list.is_empty() => {
            note("No similar file names in this scope.").into_element()
        }
        Some(Ok(_)) if visible_count() == Some(0) => {
            note("All groups have been reviewed.").into_element()
        }
        Some(Ok(list)) => {
            let mut cards = stack();
            for g in list
                .iter()
                .filter(|g| !hidden.with(|s| s.contains(&g.prefix)))
            {
                let key = g.prefix.clone();
                let expanded = signal(visible_count().unwrap_or(0) <= 3);
                let mut members = view().gap_1();
                for f in &g.files {
                    let id = f.id;
                    let name = f.display_name.clone();
                    let open_name = name.clone();
                    let local =
                        f.storage_kind.as_deref() != Some("remote") || f.local_cache_path.is_some();
                    members = members.child(
                        row()
                            .gap_2()
                            .child(label(name.clone()).flex_1().number_of_lines(1))
                            .child(caption(if local {
                                f.created_at.split([' ', 'T']).next().unwrap_or("")
                            } else {
                                "Cloud only"
                            }))
                            .child(
                                small("Open", move || {
                                    crate::reader::navigation::activate(
                                        app,
                                        id,
                                        &open_name,
                                        biblio_core::commands::text_open::Entry::DetailOpen,
                                    )
                                })
                                .disabled(!local),
                            )
                            .child(icon_button(
                                format!("Delete {name}"),
                                Icon::Trash,
                                None,
                                move || crate::detail::delete_file(app, id, &name),
                            )),
                    );
                }
                cards = cards.child(
                    view()
                        .gap_2()
                        .py_2()
                        .border_t_1()
                        .border_color(rule)
                        .child(
                            row()
                                .justify_between()
                                .child(control(
                                    format!(
                                        "{} · {}",
                                        key,
                                        counted(g.files.len() as i64, "file", "files")
                                    ),
                                    Variant::Ghost,
                                    ButtonSize::Md,
                                    Some(Icon::Disclosure),
                                    move || expanded.update(|v| *v = !*v),
                                ))
                                .child(small("Keep all", move || {
                                    hidden.update(|s| {
                                        s.insert(key.clone());
                                    })
                                })),
                        )
                        .child(
                            members
                                .style_with(move |s| if expanded.get() { s } else { s.hidden() }),
                        ),
                );
            }
            cards.into_element()
        }
    });
    ui::page(
        header,
        page_scroll(
            960.,
            stack()
                .child(subheading("Unused metadata"))
                .child(unused_section)
                .child(cleanup_tools(app))
                .child(subheading("Similar file names"))
                .child(
                    wrap()
                        .gap_2()
                        .child(category_scope(app, cat))
                        .child(sensitivity)
                        .child(scan),
                )
                .child(results),
        ),
    )
    .into_element()
}
