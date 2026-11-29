//! The library: a collection's header (search, a random pick, Add), its
//! toolbar (grouping, sort, favourites, filters, layout, selection) and the
//! shelf of results. The shelf is virtualized: only the slips or rows in
//! view exist, and the next files load as it nears the last.
use crate::{
    app::{App, Page},
    detail, filters, imports,
    paged::{self, Paged},
    search,
    selection::Selection,
    ui::{self, *},
};
use biblio_core::commands::{
    Category, FileListItem, category,
    file::{self, FilterCondition, collections::Collection},
};
use nsh_core::prelude::*;
use serde_json::Value;
use shelf::{file_grid, file_table, group_shelf, lucky_picks};
use std::rc::Rc;
mod browse;
mod shelf;
pub(crate) use browse::{BrowseState, reveal_after, reveal_import};

/// Files loaded at a time.
const CHUNK: i64 = 60;
/// The narrowest a slip gets before the grid drops a column.
const SLIP_MIN: f32 = 156.;
const GRID_GAP_X: f32 = 28.;
const GRID_GAP_Y: f32 = 28.;

/// A file on the shelf with the schema fields its card shows.
pub struct Shelved {
    pub file: FileListItem,
    pub fields: Vec<(String, String)>,
}

pub fn screen(app: App) -> AnyElement {
    dynamic(move || {
        let category = app.category.get();
        let render = move |category: Option<Category>| {
            app.browse.show(category.as_ref());
            dynamic(move || {
                let mount = app.browse.mount.get();
                untracked(|| browse(app, category.as_ref(), mount))
            })
            .into_element()
        };
        match category {
            Some(id) => app.load(category::category_get(app.db(), id), move |c| {
                render(Some(c.clone()))
            }),
            None => untracked(|| render(None)),
        }
    })
    .into_element()
}

/// What the shelf shows.
#[derive(Clone, PartialEq)]
enum Shelf {
    Files,
    Groups,
    Group(usize),
    LoadingGroup,
}

fn browse(app: App, category: Option<&Category>, mount: u64) -> AnyElement {
    let cat_id = category.map(|c| c.id);
    let schema = category
        .map(|c| c.schema_slug.clone())
        .unwrap_or_else(|| "novel".into());
    let title_text = category.map(|c| c.name.as_str()).unwrap_or("All files");
    let BrowseState {
        query,
        chips,
        sort,
        desc,
        mode,
        opened,
        selection,
        grid,
        anchor,
        ..
    } = app.browse;

    let previous = stored((
        query.get_untracked(),
        chips.get_untracked(),
        sort.get_untracked(),
        desc.get_untracked(),
        mode.get_untracked(),
        opened.get_untracked(),
        grid.get_untracked(),
    ));
    effect(move || {
        let next = (
            query.get(),
            chips.get(),
            sort.get(),
            desc.get(),
            mode.get(),
            opened.get(),
            grid.get(),
        );
        if app.browse.mount.get_untracked() != mount || app.category.get_untracked() != cat_id {
            return;
        }
        let old = previous.replace(next.clone());
        if old != next {
            app.import_entry.next_intent();
            app.browse.cancel_reveal();
            if old.4 != next.4 {
                opened.set(None);
            }
            if (old.0, old.1, old.2, old.3, old.4, old.5)
                != (next.0, next.1, next.2, next.3, next.4, next.5)
            {
                anchor.replace(0);
                selection.clear();
            }
        }
    });
    let imported = computed(move || {
        app.imported.with(|changes| match cat_id {
            Some(id) => changes.get(&id).copied().unwrap_or_default(),
            None => changes.values().sum(),
        })
    });
    let group_version = computed(move || (mode.get(), app.revision.get(), imported.get()));
    let group_data = app.resource(move || {
        let version = group_version.get();
        let (db, schema) = (app.db(), schema.clone());
        async move {
            let result = if version.0 == "flat" {
                Ok(Vec::new())
            } else {
                file::collections::collection_list(db, version.0.clone(), schema, cat_id).await
            };
            Ok((version, result))
        }
    });
    let groups = computed(move || {
        let loaded = group_data.get()?;
        let (version, groups) = loaded.as_ref().as_ref().ok()?;
        (*version == group_version.get()).then(|| Rc::new(groups.clone()))
    });
    let shelf = computed(move || {
        let searching = !query.with(|q| q.trim().is_empty()) || !chips.with(Vec::is_empty);
        if mode.with(|m| m == "flat") || searching {
            return Shelf::Files;
        }
        match opened.get() {
            None => Shelf::Groups,
            Some(key) => match groups.get().as_deref() {
                Some(Ok(list)) => list
                    .iter()
                    .position(|g| g.key == key)
                    .map_or(Shelf::Groups, Shelf::Group),
                _ => Shelf::LoadingGroup,
            },
        }
    });
    effect(move || {
        if let Some(key) = opened.get()
            && let Some(Ok(list)) = groups.get().as_deref()
            && !mode.with(|mode| mode == "flat")
            && !list.iter().any(|g| g.key == key)
        {
            app.message
                .set("The previous group is no longer available.".into());
            opened.set(None);
        }
    });
    let files = Paged::<Shelved>::at_offset(
        app,
        CHUNK,
        move || anchor.get(),
        move || {
            app.revision.get();
            imported.get();
            let db = app.db();
            match shelf.get() {
                Shelf::Group(index) => {
                    let groups = groups.get().expect("loaded group");
                    let ids = Rc::new(
                        groups.as_ref().as_ref().expect("successful group query")[index]
                            .file_ids
                            .clone(),
                    );
                    let key = (None, Some(ids.clone()));
                    let fetch = paged::fetcher(move |offset, limit| {
                        let db = db.clone();
                        let start = (offset as usize).min(ids.len());
                        let end = (start + limit as usize).min(ids.len());
                        let page = ids[start..end].to_vec();
                        let total = ids.len() as i64;
                        async move {
                            let mut found =
                                file::listing::file_list_by_ids(db.clone(), page.clone()).await?;
                            // Keep each group's committed member order in every offset page.
                            let mut by_id: std::collections::HashMap<_, _> =
                                found.drain(..).map(|row| (row.id, row)).collect();
                            let ordered = page
                                .into_iter()
                                .filter_map(|id| by_id.remove(&id))
                                .collect();
                            Ok((with_fields(db, ordered).await?, total))
                        }
                    });
                    (key, fetch)
                }
                Shelf::Groups | Shelf::LoadingGroup => (
                    (None, None),
                    paged::fetcher(|_, _| async { Ok((Vec::new(), 0)) }),
                ),
                Shelf::Files => {
                    let scope = browse::file_scope(
                        cat_id,
                        &query.get(),
                        &chips.get(),
                        &sort.get(),
                        desc.get(),
                    );
                    let key = (Some(scope.clone()), None);
                    let fetch = paged::fetcher(move |offset, limit| {
                        let (db, scope) = (db.clone(), scope.clone());
                        async move {
                            let page = scope.page(&db, offset, limit).await?;
                            Ok((with_fields(db, page.files).await?, page.total))
                        }
                    });
                    (key, fetch)
                }
            }
        },
    );
    app.browse.check_reveal(app, cat_id, shelf, files);
    let lucky = signal(false);
    let count = count_caption(move || match shelf.get() {
        Shelf::Groups => match groups.get().as_deref() {
            Some(Ok(list)) if !list.is_empty() => {
                let n: usize = list.iter().map(|g| g.file_ids.len()).sum();
                format!(
                    "{} in {}",
                    counted(n as i64, "file", "files"),
                    counted(list.len() as i64, "group", "groups")
                )
            }
            _ => String::new(),
        },
        // The empty state says it; a "0 files" caption would repeat it.
        _ => match files.total.get() {
            Some(n) if n > 0 => counted(n, "file", "files"),
            _ => String::new(),
        },
    });
    let header = page_header(
        Icon::Library,
        title_text,
        Some(count.into_element()),
        Some(
            row()
                .gap_2()
                .child(
                    view()
                        .w(move || px(if compact() { 200. } else { 300. }))
                        .child(search::bar(app, query, chips)),
                )
                .child(control(
                    "Lucky",
                    Variant::Ghost,
                    ButtonSize::Md,
                    Some(Icon::Shuffle),
                    move || lucky.set(true),
                ))
                .child(imports::entry::add_menu(app))
                .into_element(),
        ),
    );
    let schema_filter = category.map(|c| c.schema_slug.clone());
    let mut tools = wrap().gap(px(6.)).min_w_0().flex_1();
    if cat_id.is_some() {
        tools = tools.child(view_menu(mode));
    }
    tools = tools
        .child(sort_menu(app, sort, schema_filter))
        .child(icon_toggle(
            move || {
                if desc.get() {
                    "Descending order"
                } else {
                    "Ascending order"
                }
            },
            move || {
                if desc.get() {
                    Icon::ArrowDown
                } else {
                    Icon::ArrowUp
                }
            },
            move || false,
            move || desc.update(|v| *v = !*v),
        ))
        .child(icon_toggle(
            move || "Favorites only",
            move || Icon::Star,
            move || chips.with(|c| c.iter().any(is_favorite_filter)),
            move || toggle_favorites(chips),
        ))
        .child(filters::editor(app, chips));
    let toolbar = row()
        .items_start()
        .gap_3()
        .px(inset)
        .pt_4()
        .pb_3()
        .z_index(3)
        .child(tools)
        .child(
            row()
                .gap_2()
                .flex_shrink_0()
                .child(segmented(
                    "Layout",
                    vec![
                        Segment::icon("grid", "Grid", Icon::Grid),
                        Segment::icon("list", "List", Icon::List),
                    ],
                    move || if grid.get() { "grid" } else { "list" },
                    move |v| grid.set(v == "grid"),
                ))
                .child(
                    control("Select", Variant::Ghost, ButtonSize::Md, None, move || {
                        selection.active.update(|v| *v = !*v);
                        selection.clear();
                    })
                    .accessibility_label("Select files")
                    .selected(move || selection.active.get())
                    .bg(move || {
                        if selection.active.get() {
                            tint()
                        } else {
                            clear()
                        }
                    }),
                ),
        );
    let breadcrumb = dynamic(move || match shelf.get() {
        Shelf::Group(index) => row()
            .gap_2()
            .px(inset)
            .pb_3()
            .child(control(
                "All groups",
                Variant::Ghost,
                ButtonSize::Sm,
                Some(Icon::Back),
                move || opened.set(None),
            ))
            .child(caption("/"))
            .child(
                label(
                    groups
                        .get()
                        .as_deref()
                        .and_then(|result| result.as_ref().ok())
                        .and_then(|groups| groups.get(index))
                        .map(|group| group.title.clone())
                        .unwrap_or_default(),
                )
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1),
            )
            .into_element(),
        _ => view().hidden().into_element(),
    });
    let filtered = move || !query.with(|q| q.trim().is_empty()) || !chips.with(Vec::is_empty);
    // Rebuilt only when the kind of content changes; the list or table
    // inside follows the rows as they load.
    let state = computed(move || {
        let kind = match shelf.get() {
            Shelf::Groups | Shelf::LoadingGroup => match groups.get().as_deref() {
                None => 0,
                Some(Ok(list)) if list.is_empty() => 1,
                Some(Err(_)) => 3,
                Some(Ok(_)) => 4,
            },
            _ if files.error.get().is_some() => 5,
            _ => match files.total.get() {
                None => 0,
                Some(0) => 1,
                Some(_) => 2,
            },
        };
        (kind, grid.get(), matches!(shelf.get(), Shelf::Groups))
    });
    let results = dynamic(move || {
        let (kind, is_grid, grouped) = state.get();
        if grouped && kind == 4 {
            groups.get();
        }
        if app.import_entry.setup.get() {
            return untracked(|| {
                imports::entry::setup(app, kind == 1 && cat_id.is_none() && !filtered())
            });
        }
        untracked(|| match kind {
            0 => view().px(inset).child(caption("Loading…")).into_element(),
            1 if !filtered() && cat_id.is_none() => imports::entry::setup(app, true),
            1 => shelf_empty(filtered(), cat_id.is_some()),
            3 => match groups.get().as_deref() {
                Some(Err(e)) => view()
                    .px(inset)
                    .child(label(e.clone()))
                    .child(small("Reload groups", move || app.refresh()))
                    .into_element(),
                _ => view().into_element(),
            },
            4 => group_shelf(app, groups, opened, is_grid, anchor),
            5 => view()
                .px(inset)
                .child(label(files.error.get_untracked().unwrap_or_default()))
                .child(small("Reload files", move || app.refresh()))
                .into_element(),
            _ if is_grid => file_grid(app, files, selection, anchor),
            _ => file_table(app, files, selection, anchor),
        })
    });
    let shown = move || files.loaded(|rows| rows.map(|(_, item)| item.file.id).collect());
    let picks = modal(
        lucky,
        || "Lucky picks".to_owned(),
        720.,
        move || lucky_picks(app, cat_id, query, chips, lucky, selection),
    );
    ui::page(
        header,
        view()
            .flex_1()
            .min_h_0()
            .child(toolbar)
            .child(app.browse.controls(app, cat_id))
            .child(imports::entry::feedback(app))
            .child(imports::recovery::shelf_entry(app))
            .child(view().px(inset).child(search::chips(chips)))
            .child(view().px(inset).child(selection.bar(app, shown)))
            .child(breadcrumb)
            .child(view().flex_1().min_h_0().child(results))
            .child(picks),
    )
    .on_file_drop(move |e: &FileDropEvent| imports::entry::drop_urls(app, &e.uris))
    .into_element()
}

/// The cards' schema fields of `files`, with them.
async fn with_fields(
    db: biblio_core::Library,
    files: Vec<FileListItem>,
) -> Result<Vec<Shelved>, String> {
    let mut values = file::listing::card_metadata(db, files.iter().map(|f| f.id).collect()).await?;
    Ok(files
        .into_iter()
        .map(|file| Shelved {
            fields: values.remove(&file.id).unwrap_or_default(),
            file,
        })
        .collect())
}

fn is_favorite_filter(c: &search::Chip) -> bool {
    c.1.field == "favorite" && c.1.op == "is" && c.1.value.as_ref() == Some(&Value::Bool(true))
}

/// Shows only favourites, or every file again.
fn toggle_favorites(chips: Signal<Vec<search::Chip>>) {
    chips.update(|list| {
        if list.iter().any(is_favorite_filter) {
            list.retain(|c| !is_favorite_filter(c));
        } else {
            list.push(search::Chip(
                "Favorited".into(),
                FilterCondition {
                    field: "favorite".into(),
                    op: "is".into(),
                    value: Some(Value::Bool(true)),
                    ..Default::default()
                },
            ));
        }
    });
}

/// A square toolbar button that stays pressed while `on`; its name and
/// icon follow its state.
fn icon_toggle(
    name: impl Fn() -> &'static str + 'static,
    glyph: impl Fn() -> Icon + 'static,
    on: impl Fn() -> bool + Copy + 'static,
    action: impl Fn() + 'static,
) -> AnyElement {
    let action = Rc::new(action);
    dynamic(move || {
        let action = action.clone();
        icon_button(name(), glyph(), None, move || action())
            .selected(on)
            .bg(move || if on() { tint() } else { clear() })
            .into_element()
    })
    .into_element()
}

fn view_menu(mode: Signal<String>) -> impl IntoElement {
    let arrange = move |name: &'static str, key: &'static str| {
        menu_radio(
            name,
            move || mode.with(|m| m == key),
            move || mode.set(key.into()),
        )
    };
    menu(tool_trigger("View", Some(Icon::Layers), move || {
        match mode.get().as_str() {
            "author" => "By author",
            "name_prefix" => "By title",
            _ => "All",
        }
        .to_owned()
    }))
    .child(arrange("All", "flat"))
    .child(arrange("By author", "author"))
    .child(arrange("By title", "name_prefix"))
}

fn sort_menu(app: App, sort: Signal<String>, schema_filter: Option<String>) -> impl IntoElement {
    let by = move |name: &'static str, key: &'static str| {
        menu_radio(
            name,
            move || sort.with(|s| s == key),
            move || sort.set(key.into()),
        )
    };
    let schema_filter = stored(schema_filter);
    // Names of the schema fields one can sort by, for the trigger.
    let labels = signal(Vec::<(String, String)>::new());
    let fields = app.load(
        biblio_core::commands::schemas::schema_list(app.db()),
        move |schemas| {
            let mut extra = view().gap(px(1.));
            let mut seen = std::collections::HashSet::new();
            let mut names = Vec::new();
            for s in schemas {
                if schema_filter.with(|f| f.as_ref().is_some_and(|slug| slug != &s.schema.id)) {
                    continue;
                }
                for f in &s.fields {
                    if f.sortable && f.semantic.is_none() && seen.insert(f.field_key.clone()) {
                        let key = stored(format!("field:{}", f.field_key));
                        names.push((key.with(|k| k.clone()), f.label.clone()));
                        extra = extra.child(menu_radio(
                            f.label.clone(),
                            move || key.with(|k| sort.with(|s| s == k)),
                            move || sort.set(key.with(|k| k.clone())),
                        ));
                    }
                }
            }
            labels.set(names);
            extra.into_element()
        },
    );
    menu(tool_trigger("Sort", None, move || {
        let key = sort.get();
        match key.as_str() {
            "name" => "Name".to_owned(),
            "created" => "Date added".to_owned(),
            "updated" => "Date modified".to_owned(),
            other => labels.with(|l| {
                l.iter()
                    .find(|(k, _)| k == other)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| other.trim_start_matches("field:").to_owned())
            }),
        }
    }))
    .child(menu_heading("Sort by"))
    .child(by("Name", "name"))
    .child(by("Date added", "created"))
    .child(by("Date modified", "updated"))
    .child(fields)
}

fn shelf_empty(filtered: bool, category: bool) -> AnyElement {
    let (heading, help) = if filtered {
        (
            "No matching files",
            "Try another search or remove a filter.",
        )
    } else if category {
        (
            "This category is empty",
            "Drop files here to import them into this category.",
        )
    } else {
        (
            "Your library is empty",
            "Drop files here or choose Add to start your collection.",
        )
    };
    empty(heading, help).into_element()
}
