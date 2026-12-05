//! The Library page: v0.10.0's `routes/index.tsx` (`HomePage`) and
//! `routes/home/-HomeOverlays.tsx`, with `LuckyDialog` in [`lucky`].
//!
//! The page owns the selected category's view: the committed search, the
//! sort and filter conditions (both part of the SQL and the view key), the
//! grouping axis and the collection drill-down. Sort, conditions and view
//! mode are seeded from the category's `view_config` when the category or
//! that config changes. Rows load 200 at a time through
//! [`use_view`] / [`fetch_files`]; the list asks for more as it scrolls.
//!
//! The import pipeline (Add button, processing dialog, drop overlay) lives
//! in another module and plugs into [`import_button`] and
//! [`import_overlays`].

mod lucky;

use crate::{
    components::{FileActions, use_file_actions},
    file_list::{
        Callback, FileListProps, TokenSearchBarProps, callback, file_list, reader, token_search_bar,
    },
    import::{ImportController, ImportProps},
    model::{
        FileEntry, SortKey, ViewMode,
        category_schema::schema_for_category_id,
        collection_search::filter_collections_for_query,
        file_store::{
            FetchFilesParams, FileStore, ViewFetcherResult, ViewHandle, fetch_files,
            fetch_lucky_files, file_store, use_view,
        },
        filters::{Condition, conditions_key},
        view_config::resolve_view_config,
    },
    runtime::{Backend, backend},
    store::{AppState, Route, app},
    transfers::{TransferQueue, transfer_panels, transfers},
    ui::{self, BtnSize, Icon, Variant, icon},
};
use biblio_core::commands::{
    cache::cache_clear,
    file::{collections::Collection, collections::collection_list, listing::file_list_by_ids},
    remote::remote_config_get,
    settings::{storage_check_access, storage_get_path},
    text_open::Entry,
};
use lucky::{Lucky, LuckyDialogProps, lucky_dialog};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    pin::Pin,
    rc::Rc,
};

/// `FILES_PAGE_SIZE`: the first fetch fills the viewport; scrolling loads
/// the rest a page at a time.
const FILES_PAGE_SIZE: i32 = 200;

/// The page's state. `Copy`; handlers capture it.
#[derive(Clone, Copy)]
struct Home {
    owner: Owner,
    app: AppState,
    backend: Backend,
    store: FileStore,
    actions: FileActions,
    /// `searchQuery`: the search field's live text.
    search_query: Signal<String>,
    /// `debouncedQuery`: the committed, trimmed search the fetches use.
    debounced_query: Signal<String>,
    sort_by: Signal<SortKey>,
    sort_desc: Signal<bool>,
    conditions: Signal<Vec<Condition>>,
    loading_more: Signal<bool>,
    /// `storagePathConfigured`: unknown until the first check.
    storage_configured: Signal<Option<bool>>,
    storage_accessible: Signal<bool>,
    remote_enabled: Signal<bool>,
    view_mode: Signal<ViewMode>,
    /// `None` until the grouped view's first fetch answers.
    collections: Signal<Option<Vec<Collection>>>,
    expanded: Signal<Option<Collection>>,
    lucky: Lucky,
    book: crate::reader::ReaderNav,
}

impl Home {
    fn new() -> Self {
        Self {
            owner: Owner::current(),
            app: app(),
            backend: backend(),
            store: file_store(),
            actions: use_file_actions(),
            search_query: signal(String::new()),
            debounced_query: signal(String::new()),
            sort_by: signal(SortKey::Name),
            sort_desc: signal(false),
            conditions: signal(Vec::new()),
            loading_more: signal(false),
            storage_configured: signal(None),
            storage_accessible: signal(true),
            remote_enabled: signal(false),
            view_mode: signal(ViewMode::Flat),
            collections: signal(None),
            expanded: signal(None),
            lucky: Lucky::new(),
            book: crate::reader::reader_nav(),
        }
    }

    /// Runs `future` as the page's task: it outlives the dialog or row
    /// that started it and ends with the page.
    fn spawn(self, future: impl Future<Output = ()> + 'static) {
        self.owner.run(|| {
            spawn(future);
        });
    }

    /// The view cache key: category, committed query, sort and filters.
    fn view_key(self) -> String {
        let category = self
            .app
            .selected_category_id
            .get()
            .map_or_else(|| "none".to_owned(), |id| id.to_string());
        format!(
            "home::category={category}::query={}::sort={}:{}::filters={}",
            self.debounced_query.get(),
            self.sort_by.get(),
            if self.sort_desc.get() { "desc" } else { "asc" },
            self.conditions.with(|c| conditions_key(c)),
        )
    }

    /// The `fetchFiles` parameters of one page at `offset`, untracked.
    fn params(self, category_id: i64, offset: i32) -> FetchFilesParams {
        let query = self.debounced_query.get_untracked();
        FetchFilesParams {
            category_id: Some(category_id),
            query: (!query.is_empty()).then_some(query),
            sort_by: Some(self.sort_by.get_untracked()),
            sort_desc: Some(self.sort_desc.get_untracked()),
            conditions: self.conditions.get_untracked(),
            limit: Some(FILES_PAGE_SIZE),
            offset: Some(offset),
        }
    }

    /// `fetchView`: the first page, or nothing without a category.
    fn fetch_view(self) -> Pin<Box<dyn Future<Output = Result<ViewFetcherResult, String>>>> {
        match self.app.selected_category_id.get_untracked() {
            None => Box::pin(async { Ok(ViewFetcherResult::default()) }),
            Some(id) => Box::pin(fetch_files(self.backend, self.params(id, 0))),
        }
    }

    /// `handleLoadMore`: appends the next page after the loaded rows.
    fn load_more(self, handle: ViewHandle) {
        if self.loading_more.get_untracked() {
            return;
        }
        let Some(category_id) = self.app.selected_category_id.get_untracked() else {
            return;
        };
        self.loading_more.set(true);
        let offset = untracked(|| handle.ids().len()) as i32;
        let request = fetch_files(self.backend, self.params(category_id, offset));
        let loading_more = self.loading_more;
        self.spawn(async move {
            if let Ok(more) = request.await {
                handle.append_more(more);
            }
            loading_more.set(false);
        });
    }

    /// `checkStoragePath`: whether a storage folder is set and reachable.
    fn check_storage_path(self) {
        let request = self.backend.call(|lib| async move {
            match storage_get_path(lib.clone()).await? {
                Some(path) if !path.is_empty() => Ok(Some(storage_check_access(lib).await?)),
                _ => Ok(None),
            }
        });
        self.spawn(async move {
            match request.await {
                Ok(Some(accessible)) => batch(|| {
                    self.storage_configured.set(Some(true));
                    self.storage_accessible.set(accessible);
                }),
                Ok(None) => batch(|| {
                    self.storage_configured.set(Some(false));
                    self.storage_accessible.set(true);
                }),
                Err(error) => log::error!("storage check failed: {error}"),
            }
        });
    }

    /// `namesFor`: the cached display names of `ids`.
    fn names_for(self, ids: &[i64]) -> HashMap<i64, String> {
        self.store.with_by_id_untracked(|by_id| {
            ids.iter()
                .filter_map(|id| by_id.get(id).map(|f| (*id, f.display_name.clone())))
                .collect()
        })
    }

    /// `handleBulkUpload` / `handleBulkDownload` / `handleBulkDelete`.
    fn bulk(self, queue: TransferQueue) -> Option<Callback<Vec<i64>>> {
        callback(move |ids: Vec<i64>| {
            let names = self.names_for(&ids);
            self.owner.run(|| queue.enqueue(ids, names));
        })
    }

    /// `handleBulkClearCache`: clears each copy and marks its row
    /// uncached.
    fn clear_cache(self, ids: Vec<i64>) {
        for id in ids {
            let store = self.store;
            self.owner.run(|| {
                self.backend.run(
                    move |lib| cache_clear(lib, id),
                    move |_| store.patch_file(id, |f| f.local_cache_path = None),
                    move |e| log::error!("Failed to clear cache for file {id}: {e}"),
                )
            });
        }
    }

    /// `handleLucky`: opens the dialog on three fresh picks, or shuffles
    /// the picks it shows in place.
    fn lucky(self) {
        let Some(category_id) = self.app.selected_category_id.get_untracked() else {
            return;
        };
        let lucky = self.lucky;
        let refresh_in_place =
            lucky.open.get_untracked() && lucky.files.with_untracked(|f| !f.is_empty());
        batch(|| {
            lucky.open.set(true);
            lucky.error.set(None);
            if refresh_in_place {
                lucky.refreshing.set(true);
            } else {
                lucky.files.set(Vec::new());
                lucky.loading.set(true);
            }
        });
        let query = self.debounced_query.get_untracked();
        let request = fetch_lucky_files(
            self.backend,
            Some(category_id),
            (!query.is_empty()).then_some(query),
            self.conditions.get_untracked(),
            Some(3),
        );
        let store = self.store;
        self.spawn(async move {
            match request.await {
                Ok(files) => {
                    store.hydrate_files(files.clone());
                    lucky.files.set(files);
                }
                Err(error) => {
                    log::error!("file_lucky failed: {error}");
                    if !refresh_in_place {
                        lucky.files.set(Vec::new());
                    }
                    lucky.error.set(Some(error));
                }
            }
            if refresh_in_place {
                lucky.refreshing.set(false);
            } else {
                lucky.loading.set(false);
            }
        });
    }

    /// Fetches rows by id and merges them into the file store.
    fn hydrate(self, ids: Vec<i64>, what: &'static str) -> impl Future<Output = ()> + 'static {
        let request = self.backend.call(move |lib| file_list_by_ids(lib, ids));
        let store = self.store;
        async move {
            match request.await {
                Ok(files) => store.hydrate_files(files.into_iter().map(FileEntry::from).collect()),
                Err(error) => log::error!("{what} failed: {error}"),
            }
        }
    }
}

impl Home {
    /// `handleFileClick`: a TXT opens in the reader (or the external
    /// application chosen for TXT files); anything else is logged, as
    /// v0.10.0 did.
    fn open_file(self, file: FileEntry) {
        self.book.activate(file.id, file.display_name, Entry::Shelf);
    }
}

/// The page.
pub fn page() -> AnyElement {
    let home = Home::new();
    let app = home.app;

    let handle = use_view(move || home.view_key(), move || home.fetch_view());

    let schema_slug = computed(move || {
        let id = app.selected_category_id.get();
        app.schemas.with(|schemas| {
            app.categories
                .with(|categories| schema_for_category_id(schemas, id, categories).slug)
        })
    });

    follow_view_config(home);
    follow_collections(home, schema_slug);
    follow_storage(home);

    let body = computed(move || {
        if !app.categories_loaded.get() || !app.privacy_mode_loaded.get() {
            Body::Loading
        } else if app.categories.with(Vec::is_empty) {
            Body::NoCategories
        } else if handle.loading() {
            Body::Loading
        } else {
            Body::List
        }
    });

    let on_import_complete: Rc<dyn Fn()> = Rc::new(move || home.owner.run(|| handle.reload()));
    let import = ImportController::new(ImportProps {
        category_id: Rc::new(move || app.selected_category_id.get()),
        storage_ready: Rc::new(move || home.storage_configured.get() != Some(false)),
        actions: home.actions,
        on_import_complete,
    });

    import
        .drop_target(
            view()
                .flex_1()
                .relative()
                .child(
                    // Top Command Bar: aligned to the 52px top chrome band, token search on
                    // the left, quick actions on the right.
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .min_h(px(ui::TITLE_BAR_HEIGHT))
                        .pl_8()
                        .pr(move || {
                            let inset = nsh_core::element::desktop::title_bar().right.0;
                            px(if inset > 0.0 { 8.0 + inset } else { 10.0 })
                        })
                        .py_2()
                        .border_b_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().background)
                        .window_drag(true)
                        .child(
                            view()
                                .flex_1()
                                .max_w(px(520.0))
                                .min_w(px(220.0))
                                .window_drag(false)
                                .child(token_search_bar(TokenSearchBarProps {
                                    text: home.search_query,
                                    on_commit: Rc::new(move |query: String| {
                                        home.debounced_query.set(query.trim().to_owned())
                                    }),
                                    conditions: reader(move || home.conditions.get()),
                                    on_conditions_change: Rc::new(move |next| {
                                        home.conditions.set(next)
                                    }),
                                    tags: reader(move || home.actions.tags.get()),
                                    authors: reader(move || home.actions.authors.get()),
                                    placeholder: "Search or filter: tag, author, cache…",
                                })),
                        )
                        .child(header_actions(home, import)),
                )
                .child(
                    view()
                        .flex_1()
                        .overflow_hidden()
                        .py_6()
                        .child(
                            view()
                                .flex_row()
                                .items_baseline()
                                .gap_3()
                                .px_8()
                                .pb_4()
                                .child(
                                    ui::serif_text("Library")
                                        .text_size(px(28.0))
                                        .line_height(px(36.0))
                                        .letter_spacing(px(-0.25))
                                        .text_color(move || theme().foreground)
                                        .role(AccessibilityRole::Header),
                                )
                                .child(
                                    view()
                                        .px_2()
                                        .py(px(2.0))
                                        .rounded_md()
                                        .border_1()
                                        .border_color(move || theme().border)
                                        .bg(move || theme().card)
                                        .child(
                                            ui::mono_label(move || {
                                                let total = handle.total();
                                                format!(
                                                    "— {total} {}",
                                                    if total == 1 { "volume" } else { "volumes" }
                                                )
                                            })
                                            .text_color(move || theme().muted_foreground),
                                        ),
                                ),
                        )
                        .child(when(
                            move || home.storage_configured.get() == Some(false),
                            move || {
                                view().px_8().child(ui::notice(
                                    false,
                                    "Storage path not configured",
                                    "Select a storage folder to start adding files.",
                                    settings_button(app, "Configure"),
                                ))
                            },
                        ))
                        .child(when(
                            move || {
                                home.storage_configured.get() == Some(true)
                                    && !home.storage_accessible.get()
                            },
                            move || {
                                view().px_8().child(ui::notice(
                                    true,
                                    "Storage path inaccessible",
                                    "The storage folder cannot be accessed.",
                                    settings_button(app, "Reconfigure"),
                                ))
                            },
                        ))
                        .child(dynamic(move || {
                            let shown = body.get();
                            untracked(move || match shown {
                                Body::NoCategories => {
                                    view().flex_1().px_8().child(no_categories(app)).into_element()
                                }
                                Body::Loading => {
                                    view().px_8().child(ui::loading_state()).into_element()
                                }
                                Body::List => file_list(list_props(home, handle)),
                            })
                        })),
                )
                .child(overlays(home))
                .child(import.overlays()),
        )
        .into_element()
}

/// What the page body shows.
#[derive(Clone, Copy, PartialEq)]
enum Body {
    NoCategories,
    Loading,
    List,
}

/// Privacy toggle, Lucky, and the Add button in the top command bar.
fn header_actions(home: Home, import: ImportController) -> View {
    let privacy_on = move || home.app.privacy_mode.get();
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .flex_shrink_0()
        .window_drag(false)
        .child(
            ui::btn(Variant::Outline, BtnSize::Sm)
                .h_9()
                .gap_1p5()
                .accessibility_label("Toggle privacy mode")
                .selected(privacy_on)
                .style_when(privacy_on, |s| {
                    s.bg(move || ui::token("primary-container"))
                        .border_color(move || theme().primary)
                        .text_color(move || ui::token("on-primary-container"))
                })
                .on_press(move || {
                    home.app
                        .set_privacy_mode(!home.app.privacy_mode.get_untracked())
                })
                .child(dynamic(move || {
                    let on = privacy_on();
                    untracked(move || {
                        ui::icon_sized(if on { Icon::EyeOff } else { Icon::Eye }, 15.0)
                            .into_element()
                    })
                }))
                .child(ui::btn_label(
                    move || {
                        if privacy_on() {
                            "Privacy: On"
                        } else {
                            "Privacy: Off"
                        }
                    },
                    BtnSize::Sm,
                )),
        )
        .child(
            ui::btn(Variant::Outline, BtnSize::Sm)
                .h_9()
                .gap_1p5()
                .disabled(move || {
                    home.app.selected_category_id.get().is_none()
                        || home.lucky.loading.get()
                        || home.lucky.refreshing.get()
                })
                .on_press(move || home.lucky())
                .child(icon(Icon::Dices).text_color(move || theme().primary))
                .child(ui::btn_label("Lucky", BtnSize::Sm)),
        )
        .child(import.file_picker_button(move || home.storage_configured.get() == Some(false)))
}

fn settings_button(app: AppState, label: &'static str) -> impl IntoElement {
    ui::btn(Variant::Secondary, BtnSize::Sm)
        .on_press(move || app.set_settings_open(true))
        .child(ui::btn_label(label, BtnSize::Sm))
}

/// "No categories yet" with a way to the Categories page.
fn no_categories(app: AppState) -> View {
    view().flex_1().items_center().justify_center().child(
        view()
            .max_w(px(384.0))
            .items_center()
            .gap_3()
            .child(
                text("No categories yet")
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().foreground),
            )
            .child(
                ui::muted(
                    "Create a category to start organizing your library — comics, novels, or anything else.",
                )
                .text_xs()
                .text_center(),
            )
            .child(
                ui::btn(Variant::Secondary, BtnSize::Sm)
                    .on_press(move || app.navigate(Route::Categories))
                    .child(ui::btn_label("Manage Categories", BtnSize::Sm)),
            ),
    )
}

/// The `<FileList>` props of the page.
fn list_props(home: Home, handle: ViewHandle) -> FileListProps {
    let actions = home.actions;
    let queues = transfers();
    let expanded = home.expanded;
    let drilled = move || expanded.with(Option::is_some);
    FileListProps {
        ids: reader(move || match expanded.get() {
            Some(c) => c.file_ids,
            None => handle.ids(),
        }),
        total: reader(move || {
            Some(
                match expanded.with(|c| c.as_ref().map(|c| c.file_ids.len() as i64)) {
                    Some(len) => len,
                    None => handle.total(),
                },
            )
        }),
        loading_more: reader(move || home.loading_more.get()),
        on_load_more: Some(Rc::new(move || home.load_more(handle))),
        // Unlike v0.10.0 the committed search is not part of it: a new
        // search would clear the chips the token search just added.
        filter_key: reader(move || {
            format!(
                "{}::{}",
                home.app
                    .selected_category_id
                    .get()
                    .map_or_else(|| "none".to_owned(), |id| id.to_string()),
                home.view_mode.get().as_str(),
            )
        }),
        on_file_click: callback(move |file| home.open_file(file)),
        on_file_edit: callback(move |file| actions.edit_file(file)),
        on_file_delete: callback(move |file| actions.delete_file(file)),
        on_bulk_upload: home.bulk(queues.uploads),
        on_bulk_download: home.bulk(queues.downloads),
        on_bulk_delete: home.bulk(queues.deletes),
        on_bulk_clear_cache: callback(move |ids| home.clear_cache(ids)),
        remote_enabled: reader(move || home.remote_enabled.get()),
        available_tags: reader(move || actions.tags.get()),
        available_authors: reader(move || actions.authors.get()),
        sort_by: Some(reader(move || home.sort_by.get())),
        sort_desc: Some(reader(move || home.sort_desc.get())),
        on_sort_change: Some(Rc::new(move |key: SortKey, desc: bool| {
            batch(|| {
                home.sort_by.set(key);
                home.sort_desc.set(desc);
            })
        })),
        apply_sort: reader(drilled),
        conditions: Some(reader(move || home.conditions.get())),
        on_conditions_change: callback(move |next| home.conditions.set(next)),
        apply_conditions_client_side: reader(drilled),
        // The token search shows them.
        show_condition_chips: reader(|| false),
        view_mode: reader(move || home.view_mode.get()),
        on_view_mode_change: callback(move |mode| home.view_mode.set(mode)),
        // Every schema's categories support the grouped views; an unknown
        // schema just finds no collections.
        view_mode_available: reader(|| true),
        collections: reader(move || {
            let query = home.debounced_query.get();
            home.collections.with(|collections| {
                home.store.with_by_id(|by_id| {
                    filter_collections_for_query(collections.as_deref(), &query, by_id)
                })
            })
        }),
        on_open_collection: callback(move |c| expanded.set(Some(c))),
        breadcrumb: reader(move || expanded.with(|c| c.as_ref().map(|c| c.title.clone().into()))),
        on_back: Some(Rc::new(move || expanded.set(None))),
        gutter_x: 32.0,
    }
}

/// `HomeOverlays` without the import pipeline, which the page places as
/// its own last child: the transfer panels, the edit and delete dialogs
/// and Lucky.
fn overlays(home: Home) -> View {
    let actions = home.actions;
    view()
        .child(transfer_panels())
        .child(actions.dialogs())
        .child(lucky_dialog(LuckyDialogProps {
            lucky: home.lucky,
            can_shuffle: reader(move || home.app.selected_category_id.get().is_some()),
            on_shuffle: Rc::new(move || home.lucky()),
            on_file_click: Rc::new(move |file| {
                home.lucky.open.set(false);
                home.open_file(file);
            }),
            on_file_edit: callback(move |file| actions.edit_file(file)),
            on_file_delete: callback(move |file| actions.delete_file(file)),
            remote_enabled: reader(move || home.remote_enabled.get()),
        }))
}

/// Re-seeds sort, conditions and view mode from the selected category's
/// `view_config` when the category or that config changes (`seedKey`);
/// within a category, the user's changes stay.
///
/// The seed lands a turn later, after the list has reacted to the same
/// change (a new filter key clears its conditions), as v0.10.0's parent
/// effect ran after the list's layout effect.
fn follow_view_config(home: Home) {
    let app = home.app;
    let last_seed = stored(None::<String>);
    effect(move || {
        if app.categories.with(Vec::is_empty) {
            return;
        }
        let current = app.selected_category();
        let seed_key = format!(
            "{}::{}",
            current
                .as_ref()
                .map_or_else(|| "none".to_owned(), |c| c.id.to_string()),
            current
                .as_ref()
                .and_then(|c| c.view_config.clone())
                .unwrap_or_default()
        );
        if last_seed.replace(Some(seed_key.clone())).as_deref() == Some(seed_key.as_str()) {
            return;
        }
        let resolved = resolve_view_config(current.as_ref());
        home.spawn(async move {
            batch(|| {
                home.sort_by.set(resolved.sort_by);
                home.sort_desc.set(resolved.sort_desc);
                home.conditions.set(resolved.conditions);
                home.view_mode.set(resolved.view_mode);
            });
        });
    });
}

/// The grouped view: closes a drill-down when the axis or category
/// changes, fetches the collections (and their covers' rows) for a
/// grouped view, and fetches the rows a collection search or an opened
/// collection needs.
fn follow_collections(home: Home, schema_slug: Memo<String>) {
    let app = home.app;
    effect(move || {
        home.view_mode.with(|_| ());
        app.selected_category_id.with(|_| ());
        untracked(|| home.expanded.set(None));
    });

    effect(move || {
        let mode = home.view_mode.get();
        let category_id = app.selected_category_id.get();
        let slug = schema_slug.get();
        untracked(|| {
            home.collections.set(None);
            let Some(category_id) = category_id.filter(|_| mode != ViewMode::Flat) else {
                return;
            };
            let request = home.backend.call(move |lib| {
                collection_list(lib, mode.as_str().to_owned(), slug, Some(category_id))
            });
            // Owned by this effect: a rerun drops a fetch still running.
            spawn(async move {
                match request.await {
                    Ok(result) => {
                        let cover_ids: Vec<i64> =
                            result.iter().filter_map(|c| c.cover_file_id).collect();
                        home.collections.set(Some(result));
                        if !cover_ids.is_empty() {
                            home.hydrate(cover_ids, "cover hydration").await;
                        }
                    }
                    Err(error) => {
                        log::error!("collection_list failed: {error}");
                        home.collections.set(Some(Vec::new()));
                    }
                }
            });
        });
    });

    // A collection search matches member names, so the members not cached
    // yet are fetched.
    let search_member_ids = computed(move || {
        if home.view_mode.get() == ViewMode::Flat
            || home.debounced_query.with(|q| q.trim().is_empty())
        {
            return Vec::new();
        }
        home.collections.with(|collections| {
            let Some(collections) = collections else {
                return Vec::new();
            };
            home.store.with_by_id(|by_id| {
                let mut seen = HashSet::new();
                collections
                    .iter()
                    .flat_map(|c| c.file_ids.iter().copied())
                    .filter(|id| !by_id.contains_key(id) && seen.insert(*id))
                    .collect()
            })
        })
    });
    effect(move || {
        let ids = search_member_ids.get();
        if !ids.is_empty() {
            untracked(|| spawn(home.hydrate(ids, "collection search hydration")));
        }
    });

    // The flat view's pages may not hold an opened collection's rows.
    effect(move || {
        let ids = home
            .expanded
            .with(|c| c.as_ref().map(|c| c.file_ids.clone()));
        if let Some(ids) = ids {
            untracked(|| spawn(home.hydrate(ids, "file_list_by_ids")));
        }
    });
}

/// Checks the storage folder now and whenever Settings closes, and reads
/// whether remote storage is on.
fn follow_storage(home: Home) {
    home.check_storage_path();
    let remote_enabled = home.remote_enabled;
    home.backend.run(
        remote_config_get,
        move |config| remote_enabled.set(config.enabled),
        |_| {},
    );
    let was_open = stored(false);
    effect(move || {
        let open = home.app.settings_open.get();
        if was_open.replace(open) && !open {
            untracked(|| home.check_storage_path());
        }
    });
}
