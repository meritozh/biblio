mod review;

use crate::{app::App, detail, ui::*};
use biblio_core::commands::{self as api, file::folder_import, processing};
use nsh_core::prelude::*;
use std::collections::{BTreeMap, BTreeSet, HashSet};

#[derive(Clone, Copy)]
pub struct Panel {
    pub open: Signal<bool>,
    minimized: Signal<bool>,
    category: Signal<Option<i64>>,
    pub partial: Signal<BTreeSet<String>>,
    pub selected: Signal<BTreeSet<String>>,
    titles: Signal<BTreeMap<String, (Option<i64>, String)>>,
    decisions: Signal<BTreeMap<String, review::Disposition>>,
    imported: Signal<BTreeMap<(Option<i64>, String), i64>>,
    pub phase: Signal<BTreeMap<String, String>>,
    drafts: Stored<BTreeMap<String, review::Draft>>,
    pub failed: Signal<BTreeMap<String, String>>,
}

impl Panel {
    pub fn record_progress(self, data: &serde_json::Value, analyzing: Signal<Vec<String>>) {
        if let (Some(path), Some(status)) = (data["current_file"].as_str(), data["status"].as_str())
            && analyzing.with_untracked(|paths| paths.iter().any(|p| p == path))
        {
            self.phase.update(|p| {
                p.insert(path.into(), status.into());
            });
            match status {
                "partial" => self.partial.update(|s| {
                    s.insert(path.into());
                }),
                "error" => {
                    analyzing.update(|paths| paths.retain(|p| p != path));
                    self.failed.update(|rows| {
                        rows.entry(path.into())
                            .or_insert_with(|| "Analysis failed".into());
                    });
                }
                _ => {}
            }
        }
    }

    pub fn new() -> Self {
        Self {
            open: signal(false),
            minimized: signal(false),
            category: signal(None),
            partial: signal(BTreeSet::new()),
            selected: signal(BTreeSet::new()),
            titles: signal(Default::default()),
            decisions: signal(BTreeMap::new()),
            imported: signal(BTreeMap::new()),
            phase: signal(BTreeMap::new()),
            drafts: stored(BTreeMap::new()),
            failed: signal(BTreeMap::new()),
        }
    }
}

pub fn open(app: App) {
    if app.sources.with_untracked(Vec::is_empty)
        && app.pending.with_untracked(Vec::is_empty)
        && app.analyzing.with_untracked(Vec::is_empty)
        && app.import.failed.with_untracked(BTreeMap::is_empty)
    {
        app.import.category.set(app.category.get_untracked());
    }
    app.import.minimized.set(false);
    app.import.open.set(true);
}

pub fn dialog(app: App) -> AnyElement {
    floating::floating_dialog(
        app.import.open,
        app.import.minimized,
        || "Import files".into(),
        840.,
        move || screen(app),
    )
}

pub fn restore(app: App) -> AnyElement {
    when(
        move || app.import.open.get() && app.import.minimized.get(),
        move || {
            floating::restore_tab(
                move || {
                    let ready = app.pending.with(Vec::len);
                    let waiting = app.sources.with(Vec::len);
                    let running = app.analyzing.with(Vec::len);
                    let failed = app.import.failed.with(BTreeMap::len);
                    floating::Summary {
                        label: "Import files".into(),
                        status: if running > 0 {
                            format!("{running} analyzing · {ready} ready for review")
                        } else if waiting > 0 {
                            format!("{waiting} waiting for analysis · {ready} ready for review")
                        } else {
                            format!("{ready} ready for review")
                        },
                        failed,
                        running: running > 0,
                    }
                },
                move || app.import.minimized.set(false),
            )
        },
    )
    .into_element()
}

pub fn pick(app: App, folders: bool, destination: Option<i64>) {
    let dialog = rfd::FileDialog::new();
    let paths = if folders {
        dialog.pick_folders()
    } else {
        dialog.pick_files()
    };
    if let Some(paths) = paths {
        receive(
            app,
            paths
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect(),
            destination,
        );
    }
}

fn receive(app: App, paths: Vec<String>, destination: Option<i64>) {
    if paths.is_empty() {
        return;
    }
    if !app.import.open.get_untracked() {
        open(app);
    } else {
        app.import.minimized.set(false);
    }
    app.import.category.set(destination);
    add_sources(app, paths.clone());
    if destination.is_some() && !app.busy.get_untracked() {
        analyze(app, paths);
    }
}

pub fn drop_urls(app: App, urls: &[String], destination: Option<i64>) {
    let paths = urls
        .iter()
        .filter_map(|s| {
            url::Url::parse(s)
                .ok()?
                .to_file_path()
                .ok()?
                .into_os_string()
                .into_string()
                .ok()
        })
        .collect();
    receive(app, paths, destination);
}
fn add_sources(app: App, paths: Vec<String>) {
    app.sources.update(|old| {
        for p in paths {
            if !old.contains(&p) {
                old.push(p);
            }
        }
    });
}
fn discard(app: App) -> AnyElement {
    confirm(
            "Discard import batch",
            "Discard this import batch?",
            "The chosen sources, files being analyzed and analyses waiting for review are dropped. Nothing has been imported yet.",
            true,
            move || {
                let db = app.db();
                app.job(
                    async move {
                        processing::cancel_processing(db.clone()).await;
                        processing::prepared_cover_clear(db).await;
                        Ok(())
                    },
                    move |_| {
                        app.sources.set(vec![]);
                        app.pending.set(vec![]);
                        app.import.failed.set(BTreeMap::new());
                        app.import.selected.set(BTreeSet::new());
                        app.import.partial.set(BTreeSet::new());
                        app.import.drafts.with(BTreeMap::clear);
                        app.import.titles.set(Default::default());
                        app.import.decisions.set(BTreeMap::new());
                    app.import.imported.set(Default::default());
                        app.import.phase.set(BTreeMap::new());
                        app.analyzing.set(vec![]);
                        app.roots.with(|r| r.clear());
                    },
                );
            },
        ).into_element()
}
pub fn screen(app: App) -> AnyElement {
    let reviewing = computed(move || {
        !app.pending.with(Vec::is_empty)
            || !app.analyzing.with(Vec::is_empty)
            || !app.import.failed.with(BTreeMap::is_empty)
    });

    let dragging = signal(false);
    let mut pickers = row().gap_2();
    for (name, folder) in [("Choose files", false), ("Choose folders", true)] {
        pickers = pickers.child(button(name, move || {
            pick(app, folder, app.import.category.get_untracked());
        }));
    }
    let drop_area = view()
        .items_center()
        .justify_center()
        .gap_3()
        .py_8()
        .px_4()
        .min_h(px(200.))
        .border_1()
        .rounded(px(RADIUS))
        .transition_colors()
        .duration(tween(INSTANT))
        .style_with(move |s| if dragging.get() { s } else { s.border_dashed() })
        .border_color(move || if dragging.get() { accent() } else { keyline() })
        .bg(move || if dragging.get() { tint() } else { clear() })
        .child(icon(Icon::Import, secondary))
        .child(subheading("Drop files or folders here").text_center())
        .child(caption("or").text_center())
        .child(pickers);
    let sources = dynamic(move || {
        let list = app.sources.get();
        if list.is_empty() {
            return view().hidden().into_element();
        }
        let mut rows = view().border_t_1().border_color(rule);
        for path in list {
            let name = std::path::Path::new(&path)
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            let doomed = path.clone();
            rows = rows.child(
                row()
                    .gap_3()
                    .min_h(px(36.))
                    .border_b_1()
                    .border_color(rule)
                    .child(
                        label(name)
                            .number_of_lines(1)
                            .flex_shrink_0()
                            .max_w(px(240.)),
                    )
                    .child(caption(path.clone()).number_of_lines(1).flex_1())
                    .child(icon_button(
                        format!("Remove {path}"),
                        Icon::Close,
                        None,
                        move || app.sources.update(|v| v.retain(|p| p != &doomed)),
                    )),
            );
        }
        rows.into_element()
    });
    let controls = wrap()
        .gap_2()
        .child(primary("Analyze selected files", move || {
            analyze(app, app.sources.get_untracked())
        }))
        .child(
            text(move || {
                format!(
                    "{} waiting for analysis · {} analyzing · {} ready for review",
                    app.sources.with(Vec::len),
                    app.analyzing.with(Vec::len),
                    app.pending.with(Vec::len)
                )
            })
            .text_size(px(13.))
            .text_color(secondary)
            .pl_2(),
        );
    view()
        .flex_1()
        .min_h_0()
        .on_file_drag_enter(move |_: &()| dragging.set(true))
        .on_file_drag_leave(move |_: &()| dragging.set(false))
        .on_file_drop(move |e: &FileDropEvent| {
            dragging.set(false);
            drop_urls(app, &e.uris, app.import.category.get_untracked());
        })
        .child(
            view()
                .gap_4()
                .child(setting(
                    "Category",
                    Some("Files are analyzed with this category's schema."),
                    detail::category_picker(app, app.import.category),
                ))
                .child(drop_area.style_with(move |s| if reviewing.get() { s.hidden() } else { s }))
                .child(when(
                    move || reviewing.get(),
                    move || {
                        wrap()
                            .child(button("Add files…", move || {
                                pick(app, false, app.import.category.get_untracked())
                            }))
                            .child(button("Add folders…", move || {
                                pick(app, true, app.import.category.get_untracked())
                            }))
                            .child(discard(app))
                            .child(when(
                                move || !app.analyzing.with(Vec::is_empty),
                                move || {
                                    button("Cancel analysis", move || {
                                        let db = app.db();
                                        app.job(
                                            async move {
                                                processing::cancel_processing(db).await;
                                                Ok(())
                                            },
                                            move |_| {
                                                app.analyzing.set(vec![]);
                                                app.import.phase.set(Default::default());
                                            },
                                        );
                                    })
                                },
                            ))
                    },
                ))
                .child(sources)
                .child(controls.style_with(move |s| {
                    if reviewing.get() && app.sources.with(Vec::is_empty) {
                        s.hidden()
                    } else {
                        s
                    }
                }))
                .child(when(
                    move || !reviewing.get() && !app.sources.with(Vec::is_empty),
                    move || discard(app),
                ))
                .child(when(move || reviewing.get(), move || review::queue(app))),
        )
        .into_element()
}
fn analyze(app: App, sources: Vec<String>) {
    let Some(cat) = app.import.category.get_untracked() else {
        app.message.set("Choose an import category".into());
        return;
    };
    if sources.is_empty() {
        app.message.set("Choose files or folders first".into());
        return;
    }
    let submitted = sources.clone();
    let db = app.db();
    app.job(
        async move {
            if !api::settings::storage_check_access(db.clone()).await? {
                return Err("Choose a writable storage folder in Settings".into());
            }
            let category = api::category::category_get(db.clone(), cat).await?;
            let schemas = api::schemas::schema_list(db).await?;
            let schema = schemas
                .iter()
                .find(|s| s.schema.id == category.schema_slug)
                .ok_or("Unknown category schema")?;
            let allowed: Vec<String> = serde_json::from_str(&schema.schema.accepted_extensions)
                .map_err(|e| e.to_string())?;
            let mut picked = folder_import::expand_drop_paths(
                sources,
                Some(schema.schema.pipeline_template.clone()),
            )
            .await?;
            let mut skipped = Vec::new();
            picked.files.retain(|p| {
                let path = std::path::Path::new(p);
                let accepted = path.is_dir()
                    || allowed.is_empty()
                    || path
                        .extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|s| allowed.iter().any(|ext| ext.eq_ignore_ascii_case(s)));
                if !accepted {
                    skipped.push(p.clone());
                }
                accepted
            });
            Ok((picked, skipped))
        },
        move |(picked, skipped)| {
            app.import.failed.update(|errors| {
                for path in skipped {
                    errors.insert(path, "File type is not accepted by this category".into());
                }
            });
            app.sources.update(|v| v.retain(|p| !submitted.contains(p)));
            let mut seen: HashSet<_> = app.analyzing.get_untracked().into_iter().collect();
            seen.extend(
                app.pending
                    .with(|v| v.iter().map(|p| p.path.clone()).collect::<Vec<_>>()),
            );
            let paths: Vec<_> = picked
                .files
                .into_iter()
                .filter(|p| seen.insert(p.clone()))
                .collect();
            if paths.is_empty() {
                app.message.set("No new files match this category".into());
                return;
            }
            app.roots
                .with(|r| r.extend(picked.path_folder_roots.clone()));
            app.analyzing.update(|v| v.extend(paths.clone()));
            app.sources.update(|v| v.retain(|p| !submitted.contains(p)));
            app.import
                .failed
                .update(|v| v.retain(|p, _| !paths.contains(p)));
            let db = app.db();
            let queued = paths.clone();
            app.job(
                async move {
                    Ok(processing::enqueue_import(
                        db,
                        paths,
                        Some(picked.path_folder_roots),
                        Some(cat),
                    )
                    .await)
                },
                move |result| {
                    if let Err(error) = result {
                        app.analyzing.update(|v| v.retain(|p| !queued.contains(p)));
                        add_sources(app, queued);
                        app.message.set(error);
                    }
                },
            );
        },
    );
}
