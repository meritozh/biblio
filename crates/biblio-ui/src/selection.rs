//! Selection mode: a tick on each file and a bar of bulk commands.
use crate::{
    app::App,
    consequences::{self, Item, Plan, Scope},
    ui::*,
};
use biblio_core::commands::{author, cache, file::listing::file_list_by_ids, remote, tag};
use nsh_core::prelude::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy)]
pub struct Selection {
    pub active: Signal<bool>,
    pub ids: Signal<BTreeSet<i64>>,
}
impl Selection {
    pub fn new() -> Self {
        Self {
            active: signal(false),
            ids: signal(BTreeSet::new()),
        }
    }
    pub fn toggle(self, id: i64) {
        self.ids.update(|ids| {
            if !ids.remove(&id) {
                ids.insert(id);
            }
        });
    }
    pub fn clear(self) {
        self.ids.set(BTreeSet::new());
    }
    /// The tick for one file while selecting.
    pub fn control(self, id: i64, name: &str) -> AnyElement {
        let name = format!("Select {name}");
        when(
            move || self.active.get(),
            move || {
                tick(
                    name.clone(),
                    move || self.ids.with(|ids| ids.contains(&id)),
                    move || self.toggle(id),
                )
            },
        )
        .into_element()
    }
    /// The bulk commands, shown while selecting. `shown` gives the files
    /// loaded on the shelf.
    pub fn bar(self, app: App, shown: impl Fn() -> Vec<i64> + Copy + 'static) -> AnyElement {
        when(
            move || self.active.get(),
            move || {
                let ids = move || {
                    self.ids
                        .with_untracked(|s| s.iter().copied().collect::<Vec<_>>())
                };
                let more = menu(trigger(
                    "More selection commands",
                    Some(Icon::More),
                    false,
                    false,
                ))
                .child(menu_item(
                    "Upload to Baidu Netdisk",
                    Some(Icon::Upload),
                    move || {
                        with_scope(app, ids(), move |scope| {
                            match consequences::upload(&scope) {
                                Plan::Ask(confirmation, ids) => {
                                    consequences::ask(confirmation, move || {
                                        app.job(
                                            remote::file_upload_to_remote(app.db(), ids),
                                            |_| {},
                                        );
                                    })
                                }
                                Plan::Nothing(message) => app.message.set(message),
                                Plan::Act { .. } => unreachable!("upload requires confirmation"),
                            }
                        });
                    },
                ))
                .child(menu_item(
                    "Clear cached copies",
                    Some(Icon::Trash),
                    move || {
                        with_scope(app, ids(), move |scope| {
                            match consequences::clear_cache(&scope) {
                                Plan::Ask(confirmation, ids) => {
                                    consequences::ask(confirmation, move || {
                                        clear_caches(app, ids);
                                    })
                                }
                                Plan::Nothing(message) => app.message.set(message),
                                Plan::Act { .. } => {
                                    unreachable!("clearing caches requires confirmation")
                                }
                            }
                        });
                    },
                ))
                .child(menu_separator())
                .child(menu_danger(
                    "Delete selected files",
                    Icon::Trash,
                    move || {
                        app.job(Scope::for_removal(app.db(), ids()), move |scope| {
                            match consequences::delete(&scope) {
                                Plan::Ask(confirmation, ids) => {
                                    consequences::ask(confirmation, move || {
                                        app.job(
                                            remote::file_delete_via_worker(app.db(), ids),
                                            |_| {},
                                        );
                                    })
                                }
                                Plan::Act { .. } | Plan::Nothing(_) => {
                                    unreachable!("delete always asks")
                                }
                            }
                        });
                    },
                ));
                wrap()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded(px(RADIUS))
                    .bg(tint)
                    .child(
                        text(move || format!("{} selected", self.ids.with(BTreeSet::len)))
                            .text_size(px(14.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(ink)
                            .min_w(px(88.)),
                    )
                    .child(ghost("Select all shown", move || {
                        let shown = untracked(shown);
                        self.ids.update(|s| s.extend(shown));
                    }))
                    .child(ghost("Clear selection", move || self.clear()))
                    .child(view().w(px(1.)).h(px(20.)).bg(keyline))
                    .child(self.assign(app, true))
                    .child(self.assign(app, false))
                    .child(control(
                        "Download",
                        Variant::Ghost,
                        ButtonSize::Sm,
                        Some(Icon::Download),
                        move || {
                            with_scope(app, ids(), move |scope| {
                                let Plan::Act { ids, note } = consequences::download(&scope) else {
                                    unreachable!("download does not ask");
                                };
                                if ids.is_empty() {
                                    if let Some(note) = note {
                                        app.message.set(note);
                                    }
                                } else {
                                    app.job(
                                        remote::file_download_from_remote(app.db(), ids),
                                        move |_| {
                                            if let Some(note) = note {
                                                app.message.set(note);
                                            }
                                        },
                                    );
                                }
                            })
                        },
                    ))
                    .child(more)
            },
        )
        .into_element()
    }
}

fn with_scope(app: App, ids: Vec<i64>, action: impl FnOnce(Scope) + 'static) {
    let db = app.db();
    app.job(
        async move {
            let rows = file_list_by_ids(db, ids).await?;
            Ok(Scope::new(rows.iter().map(Item::from).collect()))
        },
        action,
    );
}

fn clear_caches(app: App, selected: Vec<i64>) {
    let db = app.db();
    app.job(
        async move {
            let rows = file_list_by_ids(db.clone(), selected).await?;
            let mut cleared = 0;
            let mut failures = Vec::new();
            for row in rows {
                match cache::cache_clear(db.clone(), row.id).await {
                    Ok(_) => cleared += 1,
                    Err(error) => failures.push(format!("{} · {error}", row.display_name)),
                }
            }
            Ok((cleared, failures))
        },
        move |(cleared, failures)| {
            let mut summary = format!("{cleared} cleared, {} failed", failures.len());
            if !failures.is_empty() {
                summary.push_str(". ");
                summary.push_str(&failures.join(" · "));
            }
            app.message.set(summary);
            app.refresh();
        },
    );
}

impl Selection {
    /// Assign a tag or an author to every selected file, from a popover
    /// that searches the names.
    fn assign(self, app: App, tags: bool) -> AnyElement {
        let name = if tags { "Assign tag" } else { "Assign author" };
        popover(
            trigger(
                name,
                Some(if tags { Icon::Tags } else { Icon::Authors }),
                true,
                true,
            )
            .border_color(clear)
            .min_h(px(28.)),
            move || {
                let query = signal(String::new());
                view()
                    .gap_2()
                    .child(field_label(name))
                    .child(input(if tags { "Find tag" } else { "Find author" }, query))
                    .child(dynamic(move || {
                        let q = query.get();
                        if q.trim().is_empty() {
                            return caption("Type to find a name.").into_element();
                        }
                        app.load(
                            crate::detail::find_names(app.db(), tags, q),
                            move |matches| {
                                if matches.is_empty() {
                                    return caption("No matching names.").into_element();
                                }
                                let mut list = view().gap(px(1.));
                                for (target, name) in matches {
                                    let target = *target;
                                    list = list.child(
                                        control(
                                            name,
                                            Variant::Ghost,
                                            ButtonSize::Sm,
                                            None,
                                            move || {
                                                let files = self.ids.with_untracked(|s| {
                                                    s.iter().copied().collect::<Vec<_>>()
                                                });
                                                let db = app.db();
                                                app.local_job(
                                                    async move {
                                                        for &id in &files {
                                                            if tags {
                                                                tag::tag_assign(
                                                                    db.clone(),
                                                                    id,
                                                                    vec![target],
                                                                )
                                                                .await?;
                                                            } else {
                                                                author::author_assign(
                                                                    db.clone(),
                                                                    id,
                                                                    vec![target],
                                                                )
                                                                .await?;
                                                            }
                                                        }
                                                        Ok(files.len())
                                                    },
                                                    move |n| {
                                                        query.set(String::new());
                                                        app.refresh();
                                                        app.message
                                                            .set(format!("{n} files updated"));
                                                    },
                                                );
                                            },
                                        )
                                        .w_full()
                                        .justify_start(),
                                    );
                                }
                                list.into_element()
                            },
                        )
                    }))
                    .into_element()
            },
        )
        .into_element()
    }
}
