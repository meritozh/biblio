use super::*;
use crate::app::run_service;
use biblio_core::{Library, commands::file::listing::FileScope};
use std::collections::{BTreeSet, HashMap};

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct Scope {
    category: Option<i64>,
    schema: String,
}

impl Scope {
    fn for_category(category: Option<&Category>) -> Self {
        Self {
            category: category.map(|c| c.id),
            schema: category
                .map(|c| c.schema_slug.clone())
                .unwrap_or_else(|| "novel".into()),
        }
    }
}

#[derive(Clone)]
struct View {
    query: String,
    chips: Vec<search::Chip>,
    sort: String,
    desc: bool,
    mode: String,
    group: Option<String>,
    grid: bool,
    selecting: bool,
    selected: BTreeSet<i64>,
    anchor: usize,
}

impl View {
    fn defaults(category: Option<&Category>) -> Self {
        let config = category
            .and_then(|c| c.view_config.as_deref())
            .and_then(|s| serde_json::from_str::<Value>(s).ok())
            .unwrap_or_default();
        let conditions: Vec<FilterCondition> =
            serde_json::from_value(config["conditions"].clone()).unwrap_or_default();
        Self {
            query: String::new(),
            chips: conditions.into_iter().map(filters::chip).collect(),
            sort: config["sort"]["by"].as_str().unwrap_or("name").into(),
            desc: config["sort"]["desc"].as_bool().unwrap_or(false),
            mode: config["view_mode"].as_str().unwrap_or("flat").into(),
            group: None,
            grid: true,
            selecting: false,
            selected: BTreeSet::new(),
            anchor: 0,
        }
    }

    fn files(&self, category: Option<i64>) -> FileScope {
        file_scope(category, &self.query, &self.chips, &self.sort, self.desc)
    }

    fn flatten(&mut self) {
        self.query.clear();
        self.chips.clear();
        self.mode = "flat".into();
        self.group = None;
    }
}

pub(super) fn file_scope(
    category_id: Option<i64>,
    query: &str,
    chips: &[search::Chip],
    sort: &str,
    desc: bool,
) -> FileScope {
    FileScope {
        category_id,
        query: Some(query.to_owned()),
        conditions: chips.iter().map(|c| c.1.clone()).collect(),
        sort_by: Some(sort.to_owned()),
        sort_desc: Some(desc),
        ..Default::default()
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Focus {
    pub id: i64,
    pub index: usize,
    intent: u64,
    version: (u64, u64),
}

#[derive(Clone, Copy)]
pub struct BrowseState {
    scope: Stored<Option<Scope>>,
    saved: Stored<HashMap<Scope, View>>,
    pub(super) mount: Signal<u64>,
    pub(super) query: Signal<String>,
    pub(super) chips: Signal<Vec<search::Chip>>,
    pub(super) sort: Signal<String>,
    pub(super) desc: Signal<bool>,
    pub(super) mode: Signal<String>,
    pub(super) opened: Signal<Option<String>>,
    pub(super) selection: Selection,
    pub(super) grid: Signal<bool>,
    pub(super) anchor: Stored<usize>,
    temporary: Signal<bool>,
    pub(super) focus: Signal<Option<Focus>>,
    retry: Signal<Option<Retry>>,
}

#[derive(Clone, Copy, PartialEq)]
struct Retry {
    category: i64,
    target: Option<i64>,
}

impl BrowseState {
    pub fn new() -> Self {
        Self {
            scope: stored(None),
            saved: stored(HashMap::new()),
            mount: signal(0),
            query: signal(String::new()),
            chips: signal(vec![]),
            sort: signal("name".into()),
            desc: signal(false),
            mode: signal("flat".into()),
            opened: signal(None),
            selection: Selection::new(),
            grid: signal(true),
            anchor: stored(0),
            temporary: signal(false),
            focus: signal(None),
            retry: signal(None),
        }
    }

    fn apply(self, scope: Scope, view: View, temporary: bool) {
        self.scope.replace(Some(scope));
        self.query.set(view.query);
        self.chips.set(view.chips);
        self.sort.set(view.sort);
        self.desc.set(view.desc);
        self.mode.set(view.mode);
        self.opened.set(view.group);
        self.selection.active.set(view.selecting);
        self.selection.ids.set(view.selected);
        self.grid.set(view.grid);
        self.anchor.replace(view.anchor);
        self.temporary.set(temporary);
    }

    pub(super) fn show(self, category: Option<&Category>) {
        let scope = Scope::for_category(category);
        if self.scope.with(|current| current.as_ref() == Some(&scope)) {
            return;
        }
        let saved = self.previous(&scope, category);
        batch(|| {
            self.retry.set(None);
            self.apply(scope, saved, false);
        });
    }

    pub(crate) fn cancel_reveal(self) {
        self.focus.set(None);
    }

    pub fn save(self) {
        if self.temporary.get_untracked() || self.focus.get_untracked().is_some() {
            return;
        }
        let Some(scope) = self.scope.get() else {
            return;
        };
        self.saved.with(|saved| {
            saved.insert(
                scope,
                View {
                    query: self.query.get_untracked(),
                    chips: self.chips.get_untracked(),
                    sort: self.sort.get_untracked(),
                    desc: self.desc.get_untracked(),
                    mode: self.mode.get_untracked(),
                    group: self.opened.get_untracked(),
                    grid: self.grid.get_untracked(),
                    selecting: self.selection.active.get_untracked(),
                    selected: self.selection.ids.get_untracked(),
                    anchor: self.anchor.get(),
                },
            );
        });
    }

    fn previous(self, scope: &Scope, category: Option<&Category>) -> View {
        self.saved
            .with(|saved| saved.get(scope).cloned())
            .unwrap_or_else(|| View::defaults(category))
    }

    pub(super) fn current_focus(self, app: App) -> Option<Focus> {
        self.focus.get_untracked().filter(|focus| {
            app.page.get_untracked() == Page::Library
                && app.import_entry.current(focus.intent)
                && library_version(app, app.category.get_untracked()) == focus.version
        })
    }

    pub(super) fn check_reveal(
        self,
        app: App,
        category: Option<i64>,
        shelf: Memo<Shelf>,
        files: Paged<Shelved>,
    ) {
        effect(move || {
            let (Some(category), Some(focus)) = (category, self.focus.get()) else {
                return;
            };
            let revision = app.revision.get();
            let imported = app
                .imported
                .with(|counts| counts.get(&category).copied().unwrap_or_default());
            let wrong_page = matches!(shelf.get(), Shelf::Files | Shelf::Group(_))
                && files.covers(focus.index)
                && files
                    .at(focus.index)
                    .is_none_or(|item| item.file.id != focus.id);
            if (wrong_page || focus.version != (revision, imported))
                && app.category.get_untracked() == Some(category)
                && app.import_entry.current(focus.intent)
            {
                untracked(|| reveal_import(app, category, focus.id));
            }
        });
    }

    pub(super) fn controls(self, app: App, category: Option<i64>) -> AnyElement {
        dynamic(move || {
            let mut actions = wrap().gap_2().px(inset);
            if self.temporary.get() {
                actions = actions.child(small("Restore previous view", move || {
                    if let Some(category) = category {
                        navigate_to(app, category, None, || {});
                    }
                }));
            }
            if let Some(retry) = self.retry.get() {
                actions = actions.child(small("Reload shelf", move || {
                    navigate_to(app, retry.category, retry.target, || {});
                }));
            }
            actions.into_element()
        })
        .into_element()
    }
}

fn library_version(app: App, category: Option<i64>) -> (u64, u64) {
    let imported = app.imported.with_untracked(|counts| match category {
        Some(id) => counts.get(&id).copied().unwrap_or_default(),
        None => counts.values().sum(),
    });
    (app.revision.get_untracked(), imported)
}

pub(crate) fn reveal_import(app: App, category: i64, id: i64) {
    reveal_after(app, category, id, || {});
}

pub(crate) fn reveal_after(app: App, category: i64, id: i64, opened: impl FnOnce() + 'static) {
    navigate_to(app, category, Some(id), opened);
}

fn navigate_to(app: App, category: i64, target: Option<i64>, opened: impl FnOnce() + 'static) {
    let browse = app.browse;
    if app.page.get_untracked() == Page::Library {
        browse.save();
    }
    let intent = app.import_entry.next_intent();
    browse.focus.set(None);
    browse.retry.set(None);
    let db = app.db();
    app.owner.run(|| {
        spawn(async move {
            while app.import_entry.current(intent) {
                let version = library_version(app, Some(category));
                let lookup = run_service(category::category_get(db.clone(), category));
                let result = lookup.await.map_err(|e| e.to_string()).and_then(|r| r);
                if !app.import_entry.current(intent) {
                    return;
                }
                if version != library_version(app, Some(category)) {
                    continue;
                }
                let category_row = match result {
                    Ok(row) => row,
                    Err(error) => {
                        app.message.set(error);
                        if app.page.get_untracked() == Page::Library {
                            browse.retry.set(Some(Retry { category, target }));
                        }
                        return;
                    }
                };
                let scope = Scope::for_category(Some(&category_row));
                let original = browse.previous(&scope, Some(&category_row));
                let task =
                    run_service(resolve(db.clone(), scope.clone(), original.clone(), target));
                let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
                if !app.import_entry.current(intent) {
                    return;
                }
                if version != library_version(app, Some(category)) {
                    continue;
                }
                batch(|| {
                    match result {
                        Ok(resolved) => {
                            app.show_shelf(category);
                            let new_intent = app.import_entry.intent();
                            if resolved.group_missing {
                                app.message
                                    .set("The previous group is no longer available.".into());
                            }
                            if target.is_some() && resolved.index.is_none() {
                                app.message
                                    .set("The imported file is no longer on this shelf.".into());
                            }
                            browse.saved.with(|saved| {
                                saved
                                    .entry(scope.clone())
                                    .or_insert_with(|| original.clone());
                            });
                            browse.apply(scope.clone(), resolved.view, resolved.temporary);
                            browse
                                .focus
                                .set(target.zip(resolved.index).map(|(id, index)| Focus {
                                    id,
                                    index,
                                    intent: new_intent,
                                    version,
                                }));
                            if resolved.index.is_some() {
                                opened();
                            }
                        }
                        Err(error) => {
                            app.message.set(error);
                            if app.page.get_untracked() != Page::Library
                                || app.category.get_untracked() != Some(category)
                            {
                                app.show_shelf(category);
                                browse.apply(scope.clone(), original.clone(), false);
                            }
                            browse.retry.set(Some(Retry { category, target }));
                        }
                    }
                    browse.mount.update(|n| *n += 1);
                });
                break;
            }
        })
    });
}

struct Resolved {
    view: View,
    index: Option<usize>,
    temporary: bool,
    group_missing: bool,
}

async fn resolve(
    db: Library,
    scope: Scope,
    mut view: View,
    target: Option<i64>,
) -> Result<Resolved, String> {
    let group = if let Some(key) = &view.group {
        file::collections::collection_list(
            db.clone(),
            view.mode.clone(),
            scope.schema,
            scope.category,
        )
        .await?
        .into_iter()
        .find(|group| &group.key == key)
    } else {
        None
    };
    let group_missing = view.group.is_some() && group.is_none();
    if group_missing {
        view.group = None;
    }
    let mut temporary = false;
    let mut index = None;
    if let Some(id) = target {
        let matches = !view.query.trim().is_empty() || !view.chips.is_empty();
        index = if view.mode == "flat" || matches {
            view.files(scope.category)
                .locate(&db, id)
                .await?
                .1
                .map(|i| i as usize)
        } else {
            group.and_then(|group| group.file_ids.iter().position(|&member| member == id))
        };
        if index.is_none() {
            let mut flat = view.clone();
            flat.flatten();
            if let (_, Some(found)) = flat.files(scope.category).locate(&db, id).await? {
                view = flat;
                index = Some(found as usize);
                temporary = true;
            }
        }
        if let Some(found) = index {
            view.anchor = found;
            view.selecting = false;
            view.selected.clear();
        }
    }
    Ok(Resolved {
        view,
        index,
        temporary,
        group_missing,
    })
}
