//! `src/stores/fileStore.ts`, `src/hooks/useView.ts` and the file fetchers
//! of `src/stores/index.ts`: one normalized cache of file rows per window,
//! the ordered id slices of the views that show them, and the reload
//! wiring that keeps those slices current.
//!
//! Make one [`FileStore`] per window with [`provide_file_store`] and read it
//! with [`file_store`] while building. Its methods are the only writers.
//! A view reads one row with [`FileStore::use_file`], which wakes only when
//! that row changes, and a list with [`use_view`].

use super::filters::{Condition, apply_conditions, parse_conditions, serialize_conditions};
use super::types::{FileEntry, SortKey};
use crate::runtime::{Backend, listen};
use biblio_core::commands::file::{
    listing::file_list, search_lucky_status::file_lucky, search_lucky_status::file_search,
};
use nsh_core::prelude::*;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;

/// `ViewState`: one view's ordered ids, its server-side total, and whether
/// a fetch is in flight.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ViewState {
    pub ids: Vec<i64>,
    pub total: i64,
    pub loading: bool,
}

/// `fileStore`: the window's file cache. `Copy`; capture it like a signal.
#[derive(Clone, Copy)]
pub struct FileStore {
    /// `byId`: every cached row, shared by all views.
    by_id: Signal<HashMap<i64, FileEntry>>,
    /// `views`: keyed `home::category=N::query=Q::sort=..::filters=[..]`,
    /// `tag::N`, `cat-detail::N`, ...
    views: Signal<HashMap<String, ViewState>>,
    /// `refreshEpoch`: bumped to make every active view fetch again.
    refresh_epoch: Signal<u64>,
}

/// `filterConditionsFromViewKey`: the conditions after the key's last
/// `::filters=`, or `None` when there is no such part or it is not a JSON
/// array.
fn filter_conditions_from_view_key(key: &str) -> Option<Vec<Condition>> {
    const MARKER: &str = "::filters=";
    let index = key.rfind(MARKER)?;
    let parsed: serde_json::Value = serde_json::from_str(&key[index + MARKER.len()..]).ok()?;
    parsed.is_array().then(|| parse_conditions(&parsed))
}

/// Drops `id` from a view's slice and counts it out of the total.
fn without(view: &ViewState, id: i64) -> ViewState {
    ViewState {
        ids: view.ids.iter().copied().filter(|x| *x != id).collect(),
        total: (view.total - 1).max(0),
        loading: view.loading,
    }
}

impl FileStore {
    /// An empty store owned by the current owner.
    pub fn new() -> Self {
        Self {
            by_id: signal_with(HashMap::new(), SignalEquals::Never),
            views: signal_with(HashMap::new(), SignalEquals::Never),
            refresh_epoch: signal(0),
        }
    }

    /// `setView`: replaces a view's slice and merges its rows into the
    /// cache. Use it for every full fetch.
    pub fn set_view(self, key: &str, files: Vec<FileEntry>, total: i64) {
        let ids = files.iter().map(|f| f.id).collect();
        batch(|| {
            self.by_id.update(|by_id| {
                for f in files {
                    by_id.insert(f.id, f);
                }
            });
            self.views.update(|views| {
                views.insert(
                    key.to_owned(),
                    ViewState {
                        ids,
                        total,
                        loading: false,
                    },
                );
            });
        });
    }

    /// `setViewLoading`.
    pub fn set_view_loading(self, key: &str, loading: bool) {
        self.views.update(|views| {
            views.entry(key.to_owned()).or_default().loading = loading;
        });
    }

    /// `appendToView`: adds rows to a view (load more), skipping ids it
    /// already has; `total` stays when `None`.
    pub fn append_to_view(self, key: &str, files: Vec<FileEntry>, total: Option<i64>) {
        batch(|| {
            self.views.update(|views| {
                let view = views.entry(key.to_owned()).or_default();
                for f in &files {
                    if !view.ids.contains(&f.id) {
                        view.ids.push(f.id);
                    }
                }
                if let Some(total) = total {
                    view.total = total;
                }
                view.loading = false;
            });
            self.by_id.update(|by_id| {
                for f in files {
                    by_id.insert(f.id, f);
                }
            });
        });
    }

    /// `patchFile`: edits a cached row in place (a no-op when it is not
    /// cached). A view whose key filters on conditions the edited row no
    /// longer meets drops it, so un-favoriting a row hides it from a
    /// favorites-only view without a fetch.
    pub fn patch_file(self, id: i64, patch: impl FnOnce(&mut FileEntry)) {
        let Some(mut updated) = self.by_id.with_untracked(|m| m.get(&id).cloned()) else {
            return;
        };
        patch(&mut updated);
        let changed: Vec<(String, ViewState)> = self.views.with_untracked(|views| {
            views
                .iter()
                .filter(|(_, view)| view.ids.contains(&id))
                .filter_map(|(key, view)| {
                    let conditions = filter_conditions_from_view_key(key)?;
                    if conditions.is_empty()
                        || !apply_conditions(std::slice::from_ref(&updated), &conditions).is_empty()
                    {
                        return None;
                    }
                    Some((key.clone(), without(view, id)))
                })
                .collect()
        });
        batch(|| {
            self.by_id.update(|m| {
                m.insert(id, updated);
            });
            if !changed.is_empty() {
                self.views.update(|views| views.extend(changed));
            }
        });
    }

    /// `patchFile(id, row)` with a whole row, e.g. the `file_get` result
    /// after a save.
    pub fn replace_file(self, file: FileEntry) {
        self.patch_file(file.id, move |f| *f = file);
    }

    /// `removeFile`: drops the row from the cache and from every view that
    /// held it, counting it out of those views' totals.
    pub fn remove_file(self, id: i64) {
        if !self.by_id.with_untracked(|m| m.contains_key(&id)) {
            return;
        }
        batch(|| {
            self.by_id.update(|m| {
                m.remove(&id);
            });
            self.views.update(|views| {
                for view in views.values_mut() {
                    if view.ids.contains(&id) {
                        *view = without(view, id);
                    }
                }
            });
        });
    }

    /// `hydrateFiles`: merges rows into the cache without touching any
    /// view (collection drill-downs, cleanup groups).
    pub fn hydrate_files(self, files: Vec<FileEntry>) {
        if files.is_empty() {
            return;
        }
        self.by_id.update(|by_id| {
            for f in files {
                by_id.insert(f.id, f);
            }
        });
    }

    /// `refreshActiveView`: every active [`use_view`] fetches again.
    pub fn refresh_active_view(self) {
        self.refresh_epoch.update(|n| *n += 1);
    }

    /// `useFile`: one row, as a memo that wakes its readers only when that
    /// row changes. Call it while building (the memo belongs to the
    /// current owner).
    pub fn use_file(self, id: i64) -> Memo<Option<FileEntry>> {
        computed(move || self.by_id.with(|m| m.get(&id).cloned()))
    }

    /// One row, tracked where it is read (wakes on any cache change).
    pub fn file(self, id: i64) -> Option<FileEntry> {
        self.by_id.with(|m| m.get(&id).cloned())
    }

    /// One row, untracked (`fileStore.state.byId.get(id)` in a handler).
    pub fn file_untracked(self, id: i64) -> Option<FileEntry> {
        self.by_id.with_untracked(|m| m.get(&id).cloned())
    }

    /// Reads the whole cache, tracked (`useStore(fileStore, s => s.byId)`).
    pub fn with_by_id<R>(self, f: impl FnOnce(&HashMap<i64, FileEntry>) -> R) -> R {
        self.by_id.with(f)
    }

    /// Reads the whole cache, untracked (`fileStore.state.byId`).
    pub fn with_by_id_untracked<R>(self, f: impl FnOnce(&HashMap<i64, FileEntry>) -> R) -> R {
        self.by_id.with_untracked(f)
    }

    /// `useView(key)` of the store: the view's state, tracked; an unknown
    /// key reads as empty.
    pub fn view(self, key: &str) -> ViewState {
        self.views.with(|v| v.get(key).cloned().unwrap_or_default())
    }

    /// The view's state, untracked.
    pub fn view_untracked(self, key: &str) -> ViewState {
        self.views
            .with_untracked(|v| v.get(key).cloned().unwrap_or_default())
    }

    /// `useRefreshEpoch`, tracked.
    pub fn refresh_epoch(self) -> u64 {
        self.refresh_epoch.get()
    }

    /// Applies the core events v0.10.0's remote stores forwarded to the
    /// file store, for as long as the current owner lives:
    /// `remote-upload-progress` success marks the row remote,
    /// `remote-download-progress` success records its cache path, and
    /// `remote-delete-progress` success removes it.
    pub fn listen_core_events(self) {
        listen("remote-upload-progress", move |event| {
            if event["status"] == "success"
                && let Some(id) = event["file_id"].as_i64()
            {
                self.patch_file(id, |f| f.storage_kind = Some("remote".into()));
            }
        });
        listen("remote-download-progress", move |event| {
            if event["status"] == "success"
                && let Some(id) = event["file_id"].as_i64()
                && let Some(path) = event["local_cache_path"].as_str().filter(|p| !p.is_empty())
            {
                let path = path.to_owned();
                self.patch_file(id, move |f| f.local_cache_path = Some(path));
            }
        });
        listen("remote-delete-progress", move |event| {
            if event["status"] == "success"
                && let Some(id) = event["file_id"].as_i64()
            {
                self.remove_file(id);
            }
        });
    }

    /// `useView` over this store; see [`use_view`].
    pub fn use_view<K, F, Fut>(self, key: K, fetcher: F) -> ViewHandle
    where
        K: Fn() -> String + 'static,
        F: Fn() -> Fut + 'static,
        Fut: Future<Output = Result<ViewFetcherResult, String>> + 'static,
    {
        let fetcher: Fetcher = Rc::new(move || Box::pin(fetcher()));
        let handle = ViewHandle {
            store: self,
            key: computed(key),
            seq: stored(0),
            fetcher: stored(fetcher),
        };
        effect(move || {
            handle.key.with(|_| ());
            self.refresh_epoch.with(|_| ());
            untracked(|| handle.reload());
        });
        handle
    }
}

impl Default for FileStore {
    fn default() -> Self {
        Self::new()
    }
}

/// Makes the window's store, provides it to what the current owner builds
/// next, and starts [`FileStore::listen_core_events`]. The shell calls it
/// once.
pub fn provide_file_store() -> FileStore {
    let store = FileStore::new();
    provide_context(store);
    store.listen_core_events();
    store
}

/// The window's store. Read it while building a view.
pub fn file_store() -> FileStore {
    use_context::<FileStore>().expect("the shell provides the file store")
}

/// `ViewFetcherResult`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ViewFetcherResult {
    pub files: Vec<FileEntry>,
    pub total: i64,
}

type Fetcher = Rc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<ViewFetcherResult, String>>>>>;

/// What [`use_view`] returns: the view's state and its reload controls.
/// `Copy`.
#[derive(Clone, Copy)]
pub struct ViewHandle {
    store: FileStore,
    key: Memo<String>,
    seq: Stored<u64>,
    fetcher: Stored<Fetcher>,
}

impl ViewHandle {
    /// The current view key, tracked.
    pub fn key(self) -> String {
        self.key.get()
    }

    /// The view's ordered ids, tracked.
    pub fn ids(self) -> Vec<i64> {
        self.state().ids
    }

    /// The server-side total, tracked.
    pub fn total(self) -> i64 {
        self.state().total
    }

    /// Whether a fetch is in flight, tracked.
    pub fn loading(self) -> bool {
        self.state().loading
    }

    /// The whole view state, tracked.
    pub fn state(self) -> ViewState {
        let key = self.key.get();
        self.store.view(&key)
    }

    /// `reload`: fetches the view again. Only the latest reload writes its
    /// result; a failure keeps the rows already shown and clears the
    /// loading flag.
    pub fn reload(self) {
        let seq = self.seq.with(|n| {
            *n += 1;
            *n
        });
        let key = self.key.get_untracked();
        let store = self.store;
        store.set_view_loading(&key, true);
        let request = untracked(|| self.fetcher.with(|f| f()));
        spawn(async move {
            let result = request.await;
            let latest = self.seq.try_with(|n| *n == seq).unwrap_or(false);
            match result {
                Ok(result) if latest => store.set_view(&key, result.files, result.total),
                Ok(_) => {}
                Err(error) => {
                    log::error!("useView fetch failed: {error}");
                    if latest {
                        store.set_view_loading(&key, false);
                    }
                }
            }
        });
    }

    /// `appendMore`: adds a page of rows to the current view.
    pub fn append_more(self, more: ViewFetcherResult) {
        let key = self.key.get_untracked();
        self.store
            .append_to_view(&key, more.files, Some(more.total));
    }
}

/// `useView`: owns the fetching of one list. It fetches now, whenever
/// `key` changes, and on every [`FileStore::refresh_active_view`], writing
/// the rows into the window's store; single-row patches reach the view
/// without a fetch. `key` is tracked; `fetcher` runs untracked, so read
/// the current filters inside it. Call it while building, with a
/// [`Backend`] captured for the fetcher (see [`fetch_files`]).
pub fn use_view<K, F, Fut>(key: K, fetcher: F) -> ViewHandle
where
    K: Fn() -> String + 'static,
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = Result<ViewFetcherResult, String>> + 'static,
{
    file_store().use_view(key, fetcher)
}

/// The parameters of `fetchFiles`.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct FetchFilesParams {
    pub category_id: Option<i64>,
    /// Free text; non-empty after trimming routes through `file_search`.
    pub query: Option<String>,
    pub sort_by: Option<SortKey>,
    pub sort_desc: Option<bool>,
    pub conditions: Vec<Condition>,
    pub limit: Option<i32>,
    pub offset: Option<i32>,
}

/// `fetchFiles`: one page of files through `file_search` (with a query) or
/// `file_list`. A failure is logged and reads as an empty page, as in
/// v0.10.0, so the future never fails.
pub fn fetch_files(
    backend: Backend,
    params: FetchFilesParams,
) -> impl Future<Output = Result<ViewFetcherResult, String>> {
    let query = params
        .query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let conditions = serialize_conditions(&params.conditions);
    let sort_by = params.sort_by.as_ref().map(SortKey::as_string);
    let request = backend.call(move |lib| async move {
        match query {
            Some(query) => {
                file_search(
                    lib,
                    query,
                    params.category_id,
                    None,
                    None,
                    sort_by,
                    params.sort_desc,
                    conditions,
                    params.limit,
                    params.offset,
                )
                .await
            }
            None => {
                file_list(
                    lib,
                    params.category_id,
                    None,
                    None,
                    sort_by,
                    params.sort_desc,
                    conditions,
                    params.limit,
                    params.offset,
                )
                .await
            }
        }
    });
    async move {
        match request.await {
            Ok(page) => Ok(ViewFetcherResult {
                files: page.files.into_iter().map(FileEntry::from).collect(),
                total: page.total,
            }),
            Err(error) => {
                log::error!("Failed to fetch files: {error}");
                Ok(ViewFetcherResult::default())
            }
        }
    }
}

/// `fetchLuckyFiles`: random picks through `file_lucky`. Errors are
/// returned (the Lucky dialog shows them).
pub fn fetch_lucky_files(
    backend: Backend,
    category_id: Option<i64>,
    query: Option<String>,
    conditions: Vec<Condition>,
    limit: Option<i32>,
) -> impl Future<Output = Result<Vec<FileEntry>, String>> {
    let query = query
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(str::to_owned);
    let conditions = serialize_conditions(&conditions);
    let request = backend.call(move |lib| file_lucky(lib, category_id, query, conditions, limit));
    async move { Ok(request.await?.into_iter().map(FileEntry::from).collect()) }
}

/// `listenTagAuthorChanges`: calls `callback` on `tag-deleted`,
/// `tag-updated`, `author-deleted` and `author-updated` until the current
/// owner goes. Library screens pass a callback that reloads their tag and
/// author lists and calls [`FileStore::refresh_active_view`], since chip
/// text is denormalized onto each row.
pub fn listen_tag_author_changes(callback: impl Fn() + 'static) {
    let callback = Rc::new(callback);
    for name in [
        "tag-deleted",
        "tag-updated",
        "author-deleted",
        "author-updated",
    ] {
        let callback = callback.clone();
        listen(name, move |_| callback());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::filters::{ConditionValue, Field, Op, conditions_key};

    fn make_file(id: i64, is_favorite: bool) -> FileEntry {
        FileEntry {
            id,
            path: format!("/library/{id}.cbz"),
            display_name: format!("File {id}"),
            category_id: Some(1),
            file_status: "available".into(),
            in_storage: true,
            storage_kind: Some("local".into()),
            is_favorite,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            metadata: Some(Vec::new()),
            ..FileEntry::default()
        }
    }

    /// Makes what `setup` makes in a root of a fresh reactive runtime (its
    /// effects run once the root is made), then runs `check` on it.
    fn run<T>(setup: impl FnOnce() -> T, check: impl FnOnce(T)) {
        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, made) = nsh_core::element::create_root(setup);
        check(made);
        owner.dispose();
    }

    fn in_root(f: impl FnOnce()) {
        run(|| (), |()| f());
    }

    // fileStore.test.ts
    #[test]
    fn removes_a_patched_row_from_cached_favorite_filtered_views_when_it_no_longer_matches() {
        in_root(|| {
            let store = FileStore::new();
            let favorite = Condition {
                value: Some(ConditionValue::Bool(true)),
                ..Condition::bare("favorite-filter", Field::Favorite, Op::Is)
            };
            let filtered = format!("home::filters={}", conditions_key(&[favorite]));
            let unfiltered = "home::filters=[]";
            store.set_view(&filtered, vec![make_file(1, true), make_file(2, true)], 2);
            store.set_view(unfiltered, vec![make_file(1, true), make_file(2, true)], 2);

            store.patch_file(1, |f| f.is_favorite = false);

            let v = store.view_untracked(&filtered);
            assert_eq!((v.ids, v.total), (vec![2], 1));
            let v = store.view_untracked(unfiltered);
            assert_eq!((v.ids, v.total), (vec![1, 2], 2));
            assert!(!store.file_untracked(1).unwrap().is_favorite);
        });
    }

    #[test]
    fn appends_without_duplicates_and_keeps_the_total_when_none() {
        in_root(|| {
            let store = FileStore::new();
            store.set_view("k", vec![make_file(1, false)], 5);
            store.set_view_loading("k", true);
            store.append_to_view("k", vec![make_file(1, false), make_file(2, false)], None);
            let v = store.view_untracked("k");
            assert_eq!((v.ids, v.total, v.loading), (vec![1, 2], 5, false));
            store.append_to_view("new", vec![make_file(3, false)], Some(9));
            assert_eq!(store.view_untracked("new").total, 9);
        });
    }

    #[test]
    fn removes_a_row_from_every_view_that_held_it() {
        in_root(|| {
            let store = FileStore::new();
            store.set_view("a", vec![make_file(1, false), make_file(2, false)], 2);
            store.set_view("b", vec![make_file(2, false)], 7);
            store.remove_file(1);
            assert!(store.file_untracked(1).is_none());
            let a = store.view_untracked("a");
            assert_eq!((a.ids, a.total), (vec![2], 1));
            assert_eq!(store.view_untracked("b").total, 7);
            // Unknown ids are a no-op.
            store.remove_file(42);
            assert_eq!(store.view_untracked("b").total, 7);
        });
    }

    #[test]
    fn patching_or_hydrating_leaves_views_alone() {
        in_root(|| {
            let store = FileStore::new();
            store.patch_file(1, |f| f.is_favorite = true);
            assert!(store.file_untracked(1).is_none());
            store.hydrate_files(vec![make_file(1, false)]);
            assert!(store.file_untracked(1).is_some());
            assert_eq!(store.view_untracked("x"), ViewState::default());
            let mut replaced = make_file(1, true);
            replaced.display_name = "Renamed".into();
            store.replace_file(replaced.clone());
            assert_eq!(store.file_untracked(1), Some(replaced));
        });
    }

    #[test]
    fn use_file_wakes_only_for_its_row() {
        run(
            || {
                let store = FileStore::new();
                store.hydrate_files(vec![make_file(1, false), make_file(2, false)]);
                let one = store.use_file(1);
                let runs = stored(0);
                effect(move || {
                    one.with(|_| ());
                    runs.with(|n| *n += 1);
                });
                (store, one, runs)
            },
            |(store, one, runs)| {
                assert_eq!(runs.get(), 1);
                store.patch_file(2, |f| f.is_favorite = true);
                assert_eq!(runs.get(), 1);
                store.patch_file(1, |f| f.is_favorite = true);
                assert_eq!(runs.get(), 2);
                assert!(one.get_untracked().unwrap().is_favorite);
            },
        );
    }

    #[test]
    fn a_refresh_or_key_change_reruns_the_view_effect() {
        // `use_view` itself needs the engine's executor for its fetch; this
        // checks the triggers it subscribes to.
        run(
            || {
                let store = FileStore::new();
                let key = signal(String::from("a"));
                let memo = computed(move || key.get());
                let runs = stored(0);
                effect(move || {
                    memo.with(|_| ());
                    store.refresh_epoch.with(|_| ());
                    runs.with(|n| *n += 1);
                });
                (store, key, runs)
            },
            |(store, key, runs)| {
                assert_eq!(runs.get(), 1);
                store.refresh_active_view();
                assert_eq!(runs.get(), 2);
                key.set("b".into());
                assert_eq!(runs.get(), 3);
                key.set("b".into());
                assert_eq!(runs.get(), 3);
            },
        );
    }

    #[test]
    fn reads_conditions_from_the_last_filters_part_of_a_key() {
        assert!(filter_conditions_from_view_key("tag::3").is_none());
        assert!(filter_conditions_from_view_key("a::filters={}").is_none());
        let key = r#"x::filters=[]::filters=[{"id":"a","field":"local_cache","op":"empty"}]"#;
        assert_eq!(filter_conditions_from_view_key(key).unwrap().len(), 1);
    }
}
