//! What the Tags and Authors routes share: the virtualized management
//! table (create, rename, single/batch merge, single/batch delete, clean
//! unused, multi-select Filter Library) and the drill-down into a tag's or
//! an author's files (`FilteredFileList` on the same route).

use crate::{
    components::{
        PaginatedPickerProps, PickerFetcher, PickerItem, PickerMode, paginated_picker,
        picker_panel, use_file_actions,
    },
    file_list::{FilteredFileListProps, callback, filtered_file_list, reader, search_bar},
    import::state::normalize_catalog_name,
    model::{
        file_store::{FileStore, file_store},
        filters::Condition,
    },
    runtime::{Backend, backend},
    ui::{self, ActionDialog, BtnSize, Icon, Variant},
};
use biblio_core::{
    Library,
    commands::author::{
        AuthorDeleteWithFilesResponse, FALLBACK_AUTHOR_NAME, author_affected_file_count,
        author_delete, author_delete_with_files, author_get_or_create, author_merge_many,
    },
};
use nsh_base::{PopoverEvent, radio, radio_group, theme};
use nsh_core::prelude::*;
use std::{cmp::Ordering, future::Future, pin::Pin, rc::Rc};

/// `PAGE_SIZE`.
const PAGE_SIZE: i64 = 200;
/// `ROW_HEIGHT`.
const ROW_HEIGHT: f32 = 44.0;
/// The width of the Actions column (`128px` for Edit, Merge, Delete or Save/Cancel).
const ACTIONS_WIDTH: f32 = 128.0;

/// A core call on the service runtime.
pub(super) type CoreFuture<T> = Pin<Box<dyn Future<Output = Result<T, String>> + Send>>;

/// `TagWithUsage` / `AuthorWithUsage`, as the table shows them.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    pub id: i64,
    pub name: String,
    pub usage_count: i64,
}

/// How deletion works for a [`Kind`].
#[derive(Clone, Copy)]
pub(super) enum DeleteMode {
    /// Tags: unlinks `file_tags` and deletes the tag rows.
    Unlink {
        delete_one: fn(Library, i64) -> CoreFuture<()>,
        delete_many: fn(Library, Vec<i64>) -> CoreFuture<()>,
    },
    /// Authors: unused authors delete directly; used authors offer merging
    /// into another author (default `佚名`) or deleting with their files.
    AuthorChoice,
}

/// What the table manages: its copy and its core commands.
#[derive(Clone, Copy)]
pub(super) struct Kind {
    pub title: &'static str,
    /// The noun in the tally and the alerts (`tag`).
    pub one: &'static str,
    pub many: &'static str,
    pub icon: Icon,
    /// `Add Tag`.
    pub add_label: &'static str,
    /// `Create Tag`.
    pub create_title: &'static str,
    /// `Tag name`.
    pub placeholder: &'static str,
    /// `No tags yet.`
    pub empty_message: &'static str,
    /// `Search tags…`, the header search field's placeholder.
    pub search_placeholder: &'static str,
    /// `Search tags`, the header search field's accessible name.
    pub search_label: &'static str,
    /// `Delete Tag`.
    pub delete_title: &'static str,
    /// The delete confirmation's description for a name.
    pub delete_description: fn(&str) -> String,
    /// One page with usage counts: `(limit, offset, name_query)`.
    pub list: fn(Library, i64, i64, Option<String>) -> CoreFuture<Vec<Row>>,
    /// The total, narrowed by `name_query`.
    pub count: fn(Library, Option<String>) -> CoreFuture<i64>,
    /// Total unused rows in the library.
    pub unused_count: fn(Library) -> CoreFuture<i64>,
    /// Bulk-delete unused rows, returning how many were removed.
    pub delete_unused: fn(Library) -> CoreFuture<i64>,
    /// Creates one and answers its id.
    pub create: fn(Library, String) -> CoreFuture<i64>,
    pub rename: fn(Library, i64, String) -> CoreFuture<()>,
    /// Merge `from_ids` into `to_id`, returning newly linked file count.
    pub merge: fn(Library, Vec<i64>, i64) -> CoreFuture<i64>,
    /// Paginated picker fetcher for choosing merge/delete targets.
    pub picker_fetcher: fn(Backend) -> PickerFetcher,
    pub delete_mode: DeleteMode,
}

/// Where a row click (or Apply) takes the route: v0.10.0's search params
/// `?tag=N` / `?author=N` and `?tags=[..]`.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Open {
    One(i64),
    Many(Vec<i64>),
}

/// `a.localeCompare(b)`, close enough for placing a new row: letters
/// compare without case, then lower case first.
fn locale_compare(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| b.cmp(a))
}

/// `handleCreate`'s local diff: `created` before the first row whose name
/// sorts after it, else at the end.
fn insert_sorted(rows: &mut Vec<Row>, created: Row) {
    let at = rows
        .iter()
        .position(|r| locale_compare(&r.name, &created.name) == Ordering::Greater)
        .unwrap_or(rows.len());
    rows.insert(at, created);
}

/// `handleLoadMore`'s dedup: the rows of `page` not already in `rows`.
fn append_new(rows: &mut Vec<Row>, page: Vec<Row>) {
    for row in page {
        if !rows.iter().any(|r| r.id == row.id) {
            rows.push(row);
        }
    }
}

/// The empty state's message: v0.10.1's `No tags match "q".` while a
/// query is active, else the page's `No tags yet.`
fn empty_message(kind: &Kind, query: &str) -> String {
    if query.is_empty() {
        kind.empty_message.to_owned()
    } else {
        format!("No {} match \"{query}\".", kind.many)
    }
}

/// The header tally: `…` while loading, `N of M` while pages remain.
fn tally(loading: bool, loaded: usize, total: i64) -> String {
    if loading {
        "…".into()
    } else if (loaded as i64) < total {
        format!("{loaded} of {total}")
    } else {
        total.to_string()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AuthorDeleteMode {
    Merge,
    DeleteWithFiles,
}

#[derive(Clone, PartialEq, Debug)]
enum AuthorDeleteTarget {
    Fallback,
    Picked(i64, String),
    None,
}

enum DeleteWithFilesOutcome {
    Complete(Vec<i64>),
    Partial {
        deleted_files: Vec<i64>,
        error: String,
    },
}

fn classify_author_delete_response(
    resp: AuthorDeleteWithFilesResponse,
) -> Result<DeleteWithFilesOutcome, String> {
    match resp.error {
        Some(err) if resp.deleted_file_ids.is_empty() => Err(err),
        Some(error) => Ok(DeleteWithFilesOutcome::Partial {
            deleted_files: resp.deleted_file_ids,
            error,
        }),
        None => Ok(DeleteWithFilesOutcome::Complete(resp.deleted_file_ids)),
    }
}

/// Selection-mode state: keeps `active` and picked `ids` in sync.
#[derive(Clone, Copy)]
struct SelectionState {
    active: Signal<bool>,
    /// The picked ids, in the order they were picked.
    ids: Signal<Vec<i64>>,
}

impl SelectionState {
    fn new() -> Self {
        Self {
            active: signal(false),
            ids: signal(Vec::new()),
        }
    }

    fn exit(self) {
        batch(|| {
            self.active.set(false);
            self.ids.set(Vec::new());
        });
    }

    fn toggle_mode(self) {
        batch(|| {
            if self.active.get_untracked() {
                self.ids.set(Vec::new());
            }
            self.active.update(|on| *on = !*on);
        });
    }

    fn toggle_row(self, id: i64) {
        self.ids.update(|s| {
            if let Some(at) = s.iter().position(|other| *other == id) {
                s.remove(at);
            } else {
                s.push(id);
            }
        });
    }

    fn remove_ids(self, removed: &[i64]) {
        self.ids.update(|s| s.retain(|id| !removed.contains(id)));
    }
}

/// Delete dialog state: coordinates `busy`, pending `rows`, and author-choice metadata.
#[derive(Clone, Copy)]
struct DeleteState {
    rows: Signal<Vec<Row>>,
    busy: Signal<bool>,
    mode: Signal<AuthorDeleteMode>,
    affected: Signal<Option<i64>>,
    affected_seq: Stored<u64>,
    target: Signal<AuthorDeleteTarget>,
}

impl DeleteState {
    fn new() -> Self {
        Self {
            rows: signal(Vec::new()),
            busy: signal(false),
            mode: signal(AuthorDeleteMode::Merge),
            affected: signal(None),
            affected_seq: stored(0),
            target: signal(AuthorDeleteTarget::Fallback),
        }
    }

    fn open_simple(self, rows: Vec<Row>) {
        self.affected_seq.with(|n| *n += 1);
        self.rows.set(rows);
    }

    fn open_author_choice(self, rows: Vec<Row>, deleting_fallback: bool) -> u64 {
        let seq = self.affected_seq.with(|n| {
            *n += 1;
            *n
        });
        batch(|| {
            self.mode.set(AuthorDeleteMode::Merge);
            self.target.set(if deleting_fallback {
                AuthorDeleteTarget::None
            } else {
                AuthorDeleteTarget::Fallback
            });
            self.affected.set(None);
            self.rows.set(rows);
        });
        seq
    }

    fn set_affected(self, seq: u64, count: i64) {
        if self.affected_seq.with(|n| *n == seq) {
            self.affected.set(Some(count));
        }
    }

    fn close(self) {
        if !self.busy.get_untracked() {
            self.affected_seq.with(|n| *n += 1);
            self.rows.set(Vec::new());
        }
    }

    fn begin(self) -> Option<Vec<Row>> {
        if self.busy.get_untracked() {
            return None;
        }
        let rows = self.rows.get_untracked();
        if rows.is_empty() {
            return None;
        }
        self.busy.set(true);
        Some(rows)
    }

    fn clear_rows(self) {
        self.affected_seq.with(|n| *n += 1);
        self.rows.set(Vec::new());
    }

    fn finish(self) {
        self.busy.set(false);
    }
}

/// The management page's state (its `useState`s).
#[derive(Clone, Copy)]
struct Table {
    kind: Kind,
    /// The page's owner: tasks a dialog starts outlive the dialog.
    owner: Owner,
    backend: Backend,
    files: FileStore,
    open: Signal<Option<Open>>,
    rows: Signal<Vec<Row>>,
    total: Signal<i64>,
    unused_count: Signal<i64>,
    fetched_offset: Signal<i64>,
    loading: Signal<bool>,
    loading_more: Signal<bool>,
    create_open: Signal<bool>,
    new_name: Signal<String>,
    saving: Signal<bool>,
    editing_id: Signal<Option<i64>>,
    edit_name: Signal<String>,
    clean_unused_open: Signal<bool>,
    clean_unused_busy: Signal<bool>,
    merge_sources: Signal<Vec<Row>>,
    merge_target: Signal<Option<PickerItem>>,
    merge_busy: Signal<bool>,
    delete: DeleteState,
    selection: SelectionState,
    /// The search field's live text.
    search_input: Signal<String>,
    /// The committed, trimmed name search (`""` for none).
    name_query: Signal<String>,
}

impl Table {
    fn new(kind: Kind, open: Signal<Option<Open>>) -> Self {
        Self {
            kind,
            owner: Owner::current(),
            backend: backend(),
            files: file_store(),
            open,
            rows: signal(Vec::new()),
            total: signal(0),
            unused_count: signal(0),
            fetched_offset: signal(0),
            loading: signal(true),
            loading_more: signal(false),
            create_open: signal(false),
            new_name: signal(String::new()),
            saving: signal(false),
            editing_id: signal(None),
            edit_name: signal(String::new()),
            clean_unused_open: signal(false),
            clean_unused_busy: signal(false),
            merge_sources: signal(Vec::new()),
            merge_target: signal(None),
            merge_busy: signal(false),
            delete: DeleteState::new(),
            selection: SelectionState::new(),
            search_input: signal(String::new()),
            name_query: signal(String::new()),
        }
    }

    /// Runs `task` under the page's owner.
    fn spawn(self, task: impl Future<Output = ()> + 'static) {
        self.owner.run(|| spawn(task));
    }

    /// The committed query as the core takes it: `None` for no search.
    fn query(self) -> Option<String> {
        Some(self.name_query.get_untracked()).filter(|q| !q.is_empty())
    }

    fn fetch_table(self, show_loading: bool, limit: i64) {
        let kind = self.kind;
        let query = self.query();
        if show_loading {
            self.loading.set(true);
        }
        let list_query = query.clone();
        let page = self
            .backend
            .call(move |lib| (kind.list)(lib, limit, 0, list_query));
        let count_query = query.clone();
        let count = self.backend.call(move |lib| (kind.count)(lib, count_query));
        let unused = self.backend.call(kind.unused_count);
        self.spawn(async move {
            let (page, count, unused) = match (page.await, count.await, unused.await) {
                (Ok(page), Ok(count), Ok(unused)) => (page, count, unused),
                (Err(e), _, _) | (_, Err(e), _) | (_, _, Err(e)) => {
                    log::error!("Failed to load {}: {e}", kind.many);
                    if show_loading {
                        self.loading.set(false);
                    }
                    return;
                }
            };
            // A later search started its own reload; this answer is stale.
            if self.query() != query {
                return;
            }
            batch(|| {
                self.fetched_offset.set(page.len() as i64);
                self.rows.set(page);
                self.total.set(count);
                self.unused_count.set(unused);
                if show_loading {
                    self.loading.set(false);
                }
            });
        });
    }

    /// `reload`: the first page, total, and unused count on mount and query changes.
    fn reload(self) {
        self.fetch_table(true, PAGE_SIZE);
    }

    /// Refreshes loaded rows, total, and unused count without flashing the loading spinner.
    fn refresh_after_mutation(self) {
        let limit = (self.rows.with_untracked(Vec::len) as i64).max(PAGE_SIZE);
        self.fetch_table(false, limit);
    }

    fn refresh_unused_count(self) {
        let kind = self.kind;
        let unused = self.backend.call(kind.unused_count);
        self.spawn(async move {
            if let Ok(n) = unused.await {
                self.unused_count.set(n);
            }
        });
    }

    /// `onSearch`: commits the trimmed text and refetches from offset 0
    /// when it differs from the committed query.
    fn search(self, text: String) {
        let trimmed = text.trim().to_owned();
        if self.name_query.get_untracked() == trimmed {
            return;
        }
        self.name_query.set(trimmed);
        self.reload();
    }

    /// `handleLoadMore`.
    fn load_more(self) {
        let offset = self.fetched_offset.get_untracked();
        if self.loading_more.get_untracked() || offset >= self.total.get_untracked() {
            return;
        }
        self.loading_more.set(true);
        let kind = self.kind;
        let query = self.query();
        let page_query = query.clone();
        let page = self
            .backend
            .call(move |lib| (kind.list)(lib, PAGE_SIZE, offset, page_query));
        self.spawn(async move {
            match page.await {
                // A search reset the list while this page was in flight.
                Ok(_) if self.query() != query => {}
                Ok(page) => {
                    let fetched = page.len() as i64;
                    batch(|| {
                        self.rows.update(|rows| append_new(rows, page));
                        self.fetched_offset.update(|o| *o += fetched);
                    });
                }
                Err(e) => log::error!("Failed to load more {}: {e}", kind.many),
            }
            self.loading_more.set(false);
        });
    }

    /// `handleCreate`.
    fn create(self) {
        let trimmed = self.new_name.get_untracked().trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        self.saving.set(true);
        let kind = self.kind;
        let name = trimmed.clone();
        let result = self.backend.call(move |lib| (kind.create)(lib, name));
        self.spawn(async move {
            match result.await {
                // A local diff can't tell whether the new row matches the
                // active search: refetch instead.
                Ok(_) if self.query().is_some() => {
                    batch(|| {
                        self.create_open.set(false);
                        self.new_name.set(String::new());
                    });
                    self.reload();
                }
                Ok(id) => batch(|| {
                    self.create_open.set(false);
                    self.new_name.set(String::new());
                    let created = Row {
                        id,
                        name: trimmed,
                        usage_count: 0,
                    };
                    self.rows.update(|rows| insert_sorted(rows, created));
                    self.total.update(|t| *t += 1);
                    self.unused_count.update(|u| *u += 1);
                }),
                Err(e) => {
                    log::error!("Failed to create {}: {e}", kind.one);
                    ui::alert(format!("Failed to create {}: {e}", kind.one));
                }
            }
            self.saving.set(false);
        });
    }

    /// `handleStartEdit`.
    fn start_edit(self, row: &Row) {
        batch(|| {
            self.editing_id.set(Some(row.id));
            self.edit_name.set(row.name.clone());
        });
    }

    /// `handleCancelEdit`.
    fn cancel_edit(self) {
        batch(|| {
            self.editing_id.set(None);
            self.edit_name.set(String::new());
        });
    }

    /// `handleSaveEdit`: patches the name in place, without re-sorting, or
    /// refetches while a search is active.
    fn save_edit(self) {
        let trimmed = self.edit_name.get_untracked().trim().to_owned();
        let Some(id) = self.editing_id.get_untracked() else {
            return;
        };
        if trimmed.is_empty() {
            return;
        }
        let kind = self.kind;
        let name = trimmed.clone();
        let result = self.backend.call(move |lib| (kind.rename)(lib, id, name));
        self.spawn(async move {
            match result.await {
                Ok(()) if self.query().is_some() => {
                    self.cancel_edit();
                    self.reload();
                }
                Ok(()) => batch(|| {
                    self.cancel_edit();
                    self.rows.update(|rows| {
                        if let Some(row) = rows.iter_mut().find(|r| r.id == id) {
                            row.name = trimmed;
                        }
                    });
                }),
                Err(e) => {
                    log::error!("Failed to update {}: {e}", kind.one);
                    ui::alert(format!("Failed to update {}: {e}", kind.one));
                }
            }
        });
    }

    fn selected_rows(self) -> Vec<Row> {
        let selected_ids = self.selection.ids.get_untracked();
        self.rows.with_untracked(|rows| {
            rows.iter()
                .filter(|r| selected_ids.contains(&r.id))
                .cloned()
                .collect()
        })
    }

    fn open_merge_single(self, row: Row) {
        batch(|| {
            self.merge_sources.set(vec![row]);
            self.merge_target.set(None);
        });
    }

    fn open_merge_from_selection(self) {
        let picked = self.selected_rows();
        if picked.len() < 2 {
            return;
        }
        let default_target = picked
            .iter()
            .max_by(|a, b| a.usage_count.cmp(&b.usage_count).then_with(|| b.id.cmp(&a.id)))
            .map(|r| PickerItem {
                id: r.id,
                name: r.name.clone(),
                color: None,
            });
        batch(|| {
            self.merge_sources.set(picked);
            self.merge_target.set(default_target);
        });
    }

    fn close_merge(self) {
        if !self.merge_busy.get_untracked() {
            batch(|| {
                self.merge_sources.set(Vec::new());
                self.merge_target.set(None);
            });
        }
    }

    fn confirm_merge(self) {
        if self.merge_busy.get_untracked() {
            return;
        }
        let sources = self.merge_sources.get_untracked();
        let Some(target) = self.merge_target.get_untracked() else {
            return;
        };
        if sources.is_empty() || (sources.len() == 1 && sources[0].id == target.id) {
            return;
        }
        let from_ids: Vec<i64> = sources
            .iter()
            .map(|r| r.id)
            .filter(|id| *id != target.id)
            .collect();
        if from_ids.is_empty() {
            return;
        }
        self.merge_busy.set(true);
        let kind = self.kind;
        let to_id = target.id;
        let call = self.backend.call(move |lib| (kind.merge)(lib, from_ids, to_id));
        self.spawn(async move {
            match call.await {
                Ok(_) => {
                    batch(|| {
                        self.merge_sources.set(Vec::new());
                        self.merge_target.set(None);
                        self.selection.exit();
                    });
                    self.refresh_after_mutation();
                }
                Err(e) => {
                    log::error!("Failed to merge {}: {e}", kind.many);
                    ui::alert(format!("Failed to merge {}: {e}", kind.many));
                }
            }
            self.merge_busy.set(false);
        });
    }

    fn confirm_clean_unused(self) {
        if self.clean_unused_busy.get_untracked() {
            return;
        }
        self.clean_unused_busy.set(true);
        let kind = self.kind;
        let call = self.backend.call(kind.delete_unused);
        self.spawn(async move {
            match call.await {
                Ok(_) => {
                    self.clean_unused_open.set(false);
                    self.refresh_after_mutation();
                }
                Err(e) => {
                    log::error!("Failed to clean unused {}: {e}", kind.many);
                    ui::alert(format!("Failed to clean unused {}: {e}", kind.many));
                }
            }
            self.clean_unused_busy.set(false);
        });
    }

    fn open_delete(self, rows: Vec<Row>) {
        if rows.is_empty() {
            return;
        }
        let is_used_author_choice = matches!(self.kind.delete_mode, DeleteMode::AuthorChoice)
            && rows.iter().any(|r| r.usage_count > 0);
        if is_used_author_choice {
            let fallback_key = normalize_catalog_name(FALLBACK_AUTHOR_NAME);
            let deleting_fallback = rows
                .iter()
                .any(|r| normalize_catalog_name(&r.name) == fallback_key);
            let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
            let seq = self.delete.open_author_choice(rows, deleting_fallback);
            let count = self
                .backend
                .call(move |lib| author_affected_file_count(lib, ids));
            self.spawn(async move {
                match count.await {
                    Ok(n) => self.delete.set_affected(seq, n),
                    Err(e) => log::error!("Failed to count affected files: {e}"),
                }
            });
        } else {
            self.delete.open_simple(rows);
        }
    }

    fn open_delete_from_selection(self) {
        let picked = self.selected_rows();
        self.open_delete(picked);
    }

    fn close_delete(self) {
        self.delete.close();
    }

    /// Confirms simple deletion (Tags single/batch, or unused Authors).
    fn confirm_simple_delete(self) {
        let Some(rows) = self.delete.begin() else {
            return;
        };
        let kind = self.kind;
        let ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let ids_copy = ids.clone();
        let result = self.backend.call(move |lib| async move {
            match kind.delete_mode {
                DeleteMode::Unlink {
                    delete_one,
                    delete_many,
                } => {
                    if ids.len() == 1 {
                        delete_one(lib, ids[0]).await?;
                    } else {
                        delete_many(lib, ids).await?;
                    }
                    Ok(DeleteWithFilesOutcome::Complete(Vec::new()))
                }
                DeleteMode::AuthorChoice => {
                    if ids.len() == 1 {
                        author_delete(lib, ids[0]).await?;
                        Ok(DeleteWithFilesOutcome::Complete(Vec::new()))
                    } else {
                        let resp = author_delete_with_files(lib, ids).await?;
                        classify_author_delete_response(resp)
                    }
                }
            }
        });
        self.spawn(async move {
            match result.await {
                Ok(DeleteWithFilesOutcome::Complete(deleted_files)) => {
                    let was_multi = ids_copy.len() > 1;
                    batch(|| {
                        for fid in deleted_files {
                            self.files.remove_file(fid);
                        }
                        self.delete.clear_rows();
                        self.selection.remove_ids(&ids_copy);
                        self.rows.update(|all| all.retain(|r| !ids_copy.contains(&r.id)));
                        self.total
                            .update(|t| *t = (*t - ids_copy.len() as i64).max(0));
                        if was_multi {
                            self.selection.exit();
                        }
                    });
                    self.refresh_unused_count();
                }
                Ok(DeleteWithFilesOutcome::Partial {
                    deleted_files,
                    error,
                }) => {
                    self.finish_partial_author_file_delete(deleted_files, &error);
                }
                Err(e) => {
                    log::error!("Failed to delete {}: {e}", kind.one);
                    ui::alert(format!("Failed to delete {}: {e}", kind.one));
                }
            }
            self.delete.finish();
        });
    }

    fn finish_partial_author_file_delete(self, deleted_files: Vec<i64>, error: &str) {
        let count = deleted_files.len();
        batch(|| {
            for fid in deleted_files {
                self.files.remove_file(fid);
            }
            self.delete.clear_rows();
        });
        self.refresh_after_mutation();
        ui::alert(format!(
            "Deleted {count} file(s), but failed to remove a remaining file: {error}. \
             The author was kept so you can retry."
        ));
    }

    /// Confirms used-author deletion: either merge into target (default `佚名`)
    /// or delete the author(s) together with their credited files.
    fn confirm_author_choice_delete(self) {
        let rows = self.delete.rows.get_untracked();
        if rows.is_empty() {
            return;
        }
        let source_ids: Vec<i64> = rows.iter().map(|r| r.id).collect();
        let mode = self.delete.mode.get_untracked();
        let target = self.delete.target.get_untracked();
        if mode == AuthorDeleteMode::Merge {
            match &target {
                AuthorDeleteTarget::None => return,
                AuthorDeleteTarget::Picked(id, _) if source_ids.contains(id) => return,
                _ => {}
            }
        }
        if self.delete.begin().is_none() {
            return;
        }
        self.spawn(async move {
            let res: Result<DeleteWithFilesOutcome, String> = match mode {
                AuthorDeleteMode::Merge => {
                    let to_id = match target {
                        AuthorDeleteTarget::Fallback => {
                            let call = self.backend.call(|lib| {
                                author_get_or_create(lib, FALLBACK_AUTHOR_NAME.to_owned())
                            });
                            match call.await {
                                Ok(author) => Ok(author.id),
                                Err(e) => Err(e),
                            }
                        }
                        AuthorDeleteTarget::Picked(id, _) => Ok(id),
                        AuthorDeleteTarget::None => Err("MERGE_TARGET_REQUIRED".to_owned()),
                    };
                    match to_id {
                        Ok(to_id) => {
                            let call = self
                                .backend
                                .call(move |lib| author_merge_many(lib, source_ids, to_id));
                            call.await.map(|_| DeleteWithFilesOutcome::Complete(Vec::new()))
                        }
                        Err(e) => Err(e),
                    }
                }
                AuthorDeleteMode::DeleteWithFiles => {
                    let call = self
                        .backend
                        .call(move |lib| author_delete_with_files(lib, source_ids));
                    call.await.and_then(classify_author_delete_response)
                }
            };
            match res {
                Ok(DeleteWithFilesOutcome::Complete(deleted_file_ids)) => {
                    batch(|| {
                        for fid in deleted_file_ids {
                            self.files.remove_file(fid);
                        }
                        self.delete.clear_rows();
                        self.selection.exit();
                    });
                    self.refresh_after_mutation();
                }
                Ok(DeleteWithFilesOutcome::Partial {
                    deleted_files,
                    error,
                }) => {
                    self.finish_partial_author_file_delete(deleted_files, &error);
                }
                Err(e) => {
                    log::error!("Failed to delete authors: {e}");
                    ui::alert(format!("Failed to delete authors: {e}"));
                }
            }
            self.delete.finish();
        });
    }

    /// `handleRowClick`: toggles the row in selection mode, else opens it.
    fn row_click(self, id: i64) {
        if self.selection.active.get_untracked() {
            self.selection.toggle_row(id);
            return;
        }
        self.open.set(Some(Open::One(id)));
    }

    /// `handleApplySelection`.
    fn apply_selection(self) {
        let ids = self.selection.ids.get_untracked();
        if ids.is_empty() {
            return;
        }
        self.open.set(Some(Open::Many(ids)));
    }

    /// `toggleSelectionMode`: leaving it clears the selection.
    fn toggle_selection_mode(self) {
        self.selection.toggle_mode();
    }
}

/// The management table of `kind`; a row click or Apply sets `open`.
pub(super) fn management(kind: Kind, open: Signal<Option<Open>>) -> AnyElement {
    let table = Table::new(kind, open);
    table.reload();

    let subtitle = move || -> SharedString {
        let total = table.total.get();
        let loaded = table.rows.with(Vec::len);
        format!(
            "— {} {}",
            tally(table.loading.get(), loaded, total),
            if total == 1 { kind.one } else { kind.many }
        )
        .into()
    };

    #[derive(Clone, Copy, PartialEq)]
    enum Body {
        Loading,
        Empty,
        NoMatches,
        Rows,
    }
    let body = computed(move || {
        if table.loading.get() {
            Body::Loading
        } else if !table.rows.with(Vec::is_empty) {
            Body::Rows
        } else if table.name_query.with(String::is_empty) {
            Body::Empty
        } else {
            Body::NoMatches
        }
    });

    view()
        .flex_1()
        .child(ui::page_header(
            kind.icon,
            kind.title,
            Some(Box::new(subtitle)),
            Some(header_actions(table)),
        ))
        .child(
            view()
                .flex_1()
                .overflow_hidden()
                .px_8()
                .py_6()
                .child(dynamic(move || {
                    let shape = body.get();
                    untracked(|| match shape {
                        Body::Loading => ui::loading_state().into_element(),
                        Body::NoMatches => ui::empty_state(
                            Icon::Search,
                            empty_message(&kind, &table.name_query.get_untracked()),
                        )
                        .into_element(),
                        Body::Empty => ui::empty_state(kind.icon, kind.empty_message)
                            .child(
                                ui::button_with(
                                    Variant::Outline,
                                    BtnSize::Sm,
                                    None,
                                    kind.add_label,
                                )
                                .on_press(move || table.create_open.set(true)),
                            )
                            .into_element(),
                        Body::Rows => rows_table(table).into_element(),
                    })
                })),
        )
        .child(create_dialog(table))
        .child(clean_unused_dialog(table))
        .child(merge_dialog(table))
        .child(simple_delete_dialog(table))
        .child(author_choice_delete_dialog(table))
        .into_element()
}

/// The search field, Clean unused / Select / Add (normal mode) or
/// Done / Filter Library / Merge / Delete (selection mode).
fn header_actions(table: Table) -> AnyElement {
    let kind = table.kind;
    let selection_mode = table.selection.active;
    let selected = table.selection.ids;
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .child(view().w_56().child(search_bar(
            table.search_input,
            Rc::new(move |text: String| table.search(text)),
            kind.search_placeholder,
            kind.search_label,
        )))
        .child(when(
            move || !selection_mode.get() && table.unused_count.get() > 0,
            move || {
                ui::button_with(
                    Variant::Outline,
                    BtnSize::Default,
                    Some(Icon::Eraser),
                    move || format!("Clean unused ({})", table.unused_count.get()),
                )
                .on_press(move || table.clean_unused_open.set(true))
            },
        ))
        .child(dynamic(move || {
            let on = selection_mode.get();
            untracked(|| {
                let variant = if on {
                    Variant::Default
                } else {
                    Variant::Outline
                };
                ui::button_with(
                    variant,
                    BtnSize::Default,
                    None,
                    if on { "Done" } else { "Select" },
                )
                .on_press(move || table.toggle_selection_mode())
                .into_element()
            })
        }))
        .child(when(selection_mode, move || {
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .child(
                    ui::btn(Variant::Outline, BtnSize::Default)
                        .disabled(move || selected.with(Vec::is_empty))
                        .on_press(move || table.apply_selection())
                        .child(ui::icon_sized(Icon::Filter, 14.0))
                        .child(ui::btn_label(
                            move || format!("Filter Library ({})", selected.with(Vec::len)),
                            BtnSize::Default,
                        )),
                )
                .child(
                    ui::btn(Variant::Outline, BtnSize::Default)
                        .disabled(move || selected.with(Vec::len) < 2)
                        .on_press(move || table.open_merge_from_selection())
                        .child(ui::icon_sized(Icon::ArrowRight, 14.0))
                        .child(ui::btn_label(
                            move || format!("Merge ({})", selected.with(Vec::len)),
                            BtnSize::Default,
                        )),
                )
                .child(
                    ui::btn(Variant::Destructive, BtnSize::Default)
                        .disabled(move || selected.with(Vec::is_empty))
                        .on_press(move || table.open_delete_from_selection())
                        .child(ui::icon_sized(Icon::Trash2, 14.0))
                        .child(ui::btn_label(
                            move || format!("Delete ({})", selected.with(Vec::len)),
                            BtnSize::Default,
                        )),
                )
        }))
        .child(when(
            move || !selection_mode.get(),
            move || {
                ui::button_with(
                    Variant::Default,
                    BtnSize::Default,
                    Some(Icon::Plus),
                    kind.add_label,
                )
                .on_press(move || table.create_open.set(true))
            },
        ))
        .into_element()
}

/// `rounded-md border h-full flex flex-col`: the column header over the
/// virtualized rows.
fn rows_table(table: Table) -> View {
    let rows = table.rows;
    let loading_more = table.loading_more;
    let selection_mode = table.selection.active;
    view()
        .h_full()
        .rounded_md()
        .border_1()
        .border_color(move || theme().border)
        .overflow_hidden()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_3()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(move || theme().border)
                .bg(move || theme().muted.opacity(0.3))
                .text_color(move || theme().muted_foreground)
                .child(when(selection_mode, || view().w_4()))
                .child(column_title("Name").flex_1())
                .child(column_title("Actions").w(px(ACTIONS_WIDTH))),
        )
        .child(
            list(move || rows.with(Vec::len), move |at| row_cell(table, at))
                .keys(move || rows.with(|all| all.iter().map(|r| r.id).collect::<Vec<_>>()))
                .estimated_item_size(px(ROW_HEIGHT))
                .on_load_more(move || table.load_more())
                .footer(when(loading_more, || {
                    view().items_center().justify_center().py_3().child(
                        text("Loading more…")
                            .text_xs()
                            .text_color(move || theme().muted_foreground),
                    )
                }))
                .flex_1(),
        )
}

/// A column title: `text-xs font-medium uppercase tracking-wide`.
fn column_title(title: &'static str) -> Text {
    text(title)
        .text_xs()
        .font_weight(FontWeight::MEDIUM)
        .uppercase()
}

/// A ghost `h-8 w-8` icon button named `name`.
fn row_icon(glyph: Icon, name: impl Fn() -> String + 'static) -> nsh_base::ButtonElement {
    ui::btn(Variant::Ghost, BtnSize::Icon)
        .size_8()
        .accessibility_label(move || Some(SharedString::from(name())))
        .child(ui::icon(glyph))
}

/// One recycled cell of the list; it follows the row at its position.
fn row_cell(table: Table, at: Position) -> impl IntoElement {
    let rows = table.rows;
    let row = computed(move || rows.with(|r| r.get(at.index()).cloned()));
    let id = move || row.with(|r| r.as_ref().map_or(-1, |r| r.id));
    let name = move || row.with(|r| r.as_ref().map(|r| r.name.clone()).unwrap_or_default());
    let usage = move || row.with(|r| r.as_ref().map_or(0, |r| r.usage_count));
    let editing = move || table.editing_id.get() == Some(id());
    let checked = move || table.selection.ids.with(|s| s.contains(&id()));

    view()
        .flex_row()
        .items_center()
        .gap_3()
        .px_4()
        .h(px(ROW_HEIGHT))
        .border_b_1()
        .border_color(move || theme().border)
        .bg(move || {
            if checked() {
                theme().primary.opacity(0.05)
            } else {
                theme().background.opacity(0.0)
            }
        })
        .hover(|s| s.bg(move || theme().muted.opacity(0.3)))
        .child(when(table.selection.active, move || {
            ui::check_box(checked)
                .accessibility_label(move || Some(SharedString::from(format!("Select {}", name()))))
                .on_change(move |_: &bool| table.row_click(id()))
        }))
        .child(
            view().flex_1().min_w(px(0.0)).child(
                when(editing, move || {
                    ui::text_field(table.edit_name)
                        .h_8()
                        .auto_focus(true)
                        .label("Name")
                })
                .otherwise(move || {
                    nsh_base::button()
                        .flex_row()
                        .items_baseline()
                        .self_start()
                        .text_color(move || theme().foreground)
                        .hover(|s| s.text_color(move || theme().primary).underline())
                        .accessibility_label(move || {
                            Some(SharedString::from(format!("Filter Library by {}", name())))
                        })
                        .on_press(move || table.row_click(id()))
                        .child(text(name).text_sm().number_of_lines(1))
                        .child(when(
                            move || usage() > 0,
                            move || {
                                text(move || format!("— {}", usage()))
                                    .ml_2()
                                    .text_xs()
                                    .text_color(move || theme().muted_foreground)
                            },
                        ))
                }),
            ),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_1()
                .w(px(ACTIONS_WIDTH))
                .flex_shrink_0()
                .child(
                    when(editing, move || {
                        view()
                            .flex_row()
                            .gap_1()
                            .child(
                                ui::button_with(Variant::Default, BtnSize::Sm, None, "Save")
                                    .on_press(move || table.save_edit()),
                            )
                            .child(
                                ui::button_with(Variant::Ghost, BtnSize::Sm, None, "Cancel")
                                    .on_press(move || table.cancel_edit()),
                            )
                    })
                    .otherwise(move || {
                        view()
                            .flex_row()
                            .gap_1()
                            .child(
                                row_icon(Icon::Pencil, move || format!("Edit {}", name()))
                                    .on_press(move || {
                                        if let Some(row) = row.get_untracked() {
                                            table.start_edit(&row);
                                        }
                                    }),
                            )
                            .child(
                                view()
                                    .flex_shrink_0()
                                    .tooltip(ui::hint("Merge into another…"))
                                    .child(
                                        row_icon(Icon::ArrowRight, move || {
                                            format!("Merge {}", name())
                                        })
                                        .on_press(move || {
                                            if let Some(row) = row.get_untracked() {
                                                table.open_merge_single(row);
                                            }
                                        }),
                                    ),
                            )
                            .child(
                                row_icon(Icon::Trash2, move || format!("Delete {}", name()))
                                    .text_color(move || theme().destructive)
                                    .on_press(move || {
                                        if let Some(row) = row.get_untracked() {
                                            table.open_delete(vec![row]);
                                        }
                                    }),
                            )
                    }),
                ),
        )
}

/// The "Create Tag" dialog.
fn create_dialog(table: Table) -> impl IntoElement {
    let kind = table.kind;
    let close = move || table.create_open.set(false);
    let blank = move || table.new_name.with(|n| n.trim().is_empty());
    ui::modal(table.create_open, 512.0, close, move || {
        view()
            .p_6()
            .gap_4()
            .child(ui::modal_title(kind.create_title))
            .child(
                view().gap_2().py_4().child(ui::field_label("Name")).child(
                    ui::text_field(table.new_name)
                        .placeholder(kind.placeholder)
                        .label("Name")
                        .auto_focus(true)
                        .on_submit(move |_: &str| {
                            if !blank() {
                                table.create();
                            }
                        }),
                ),
            )
            .child(
                ui::modal_footer()
                    .child(
                        ui::button_with(Variant::Outline, BtnSize::Default, None, "Cancel")
                            .on_press(close),
                    )
                    .child(
                        ui::button_with(Variant::Default, BtnSize::Default, None, move || {
                            SharedString::from(if table.saving.get() {
                                "Creating..."
                            } else {
                                "Create"
                            })
                        })
                        .disabled(move || table.saving.get() || blank())
                        .on_press(move || table.create()),
                    ),
            )
            .child(ui::modal_close(close))
            .into_element()
    })
}

/// Single-pick target popover used by the Merge and Author-delete dialogs.
fn target_picker(
    accessibility_label: String,
    fetcher: PickerFetcher,
    selected: Rc<dyn Fn() -> Vec<i64>>,
    shown: impl Fn() -> Option<String> + Copy + 'static,
    placeholder: String,
    search_placeholder: String,
    empty_label: String,
    no_match_label: String,
    on_pick: impl Fn(PickerItem) + Copy + 'static,
) -> impl IntoElement {
    let open = signal(false);
    ui::popover_panel(
        ui::btn(Variant::Outline, BtnSize::Sm)
            .gap(px(6.0))
            .accessibility_label(accessibility_label)
            .child(
                text(move || shown().unwrap_or_else(|| placeholder.clone()))
                    .text_xs()
                    .text_color(move || {
                        if shown().is_some() {
                            theme().foreground
                        } else {
                            theme().muted_foreground
                        }
                    }),
            )
            .child(
                ui::icon_sized(Icon::ChevronDown, 12.0)
                    .text_color(move || theme().muted_foreground),
            ),
    )
    .align(Align::Start)
    .open(move || Some(open.get()))
    .on_open_change(move |e: &PopoverEvent| {
        if let PopoverEvent::OpenChange(next, _) = e {
            open.set(*next);
        }
    })
    .child(picker_panel(move || {
        let mut picker = PaginatedPickerProps::new(
            PickerMode::Single,
            fetcher.clone(),
            selected.clone(),
        );
        picker.on_select = Some(Rc::new(move |(_, item)| {
            open.set(false);
            on_pick(item);
        }));
        picker.search_placeholder = search_placeholder.clone().into();
        picker.empty_label = empty_label.clone().into();
        picker.no_match_label = no_match_label.clone().into();
        paginated_picker(picker)
    }))
}

/// Bulk-clean unused tags or authors.
fn clean_unused_dialog(table: Table) -> impl IntoElement {
    let kind = table.kind;
    ui::action_dialog(
        table.clean_unused_open,
        move || {
            let n = table.unused_count.get_untracked();
            ActionDialog {
                title: format!("Delete {n} unused {}?", kind.many).into(),
                description: ui::modal_description(format!(
                    "This removes all unused {} from the library. Files are untouched. This \
                     cannot be undone.",
                    kind.many
                )),
                cancel_label: "Cancel".into(),
                action_label: Box::new(move || {
                    if table.clean_unused_busy.get() {
                        "Deleting..."
                    } else {
                        "Delete all"
                    }
                    .into()
                }),
                action_disabled: Box::new(move || table.clean_unused_busy.get()),
                destructive: true,
            }
        },
        move || table.confirm_clean_unused(),
        move || {
            if !table.clean_unused_busy.get_untracked() {
                table.clean_unused_open.set(false);
            }
        },
    )
}

/// Merge one or more selected tags/authors into a target.
fn merge_dialog(table: Table) -> impl IntoElement {
    let kind = table.kind;
    let fetcher = (kind.picker_fetcher)(table.backend);
    let close = move || table.close_merge();
    ui::modal(
        move || table.merge_sources.with(|s| !s.is_empty()),
        512.0,
        close,
        move || {
            let sources = table.merge_sources.get_untracked();
            let single = sources.len() == 1;
            let title = if single {
                format!("Merge {}", kind.one)
            } else {
                format!("Merge {} {}", sources.len(), kind.many)
            };
            let description = if single {
                format!(
                    "Relink every file from \u{201c}{}\u{201d} into the target {}, then delete \
                     \u{201c}{}\u{201d}. This cannot be undone.",
                    sources[0].name, kind.one, sources[0].name
                )
            } else {
                format!(
                    "Choose which {} to keep as the target. The other {} will be merged into it \
                     and deleted. This cannot be undone.",
                    kind.one,
                    sources.len() - 1
                )
            };
            let source_id_single = single.then(|| sources[0].id);
            let same_source_error = move || {
                source_id_single.is_some_and(|sid| {
                    table
                        .merge_target
                        .with(|t| t.as_ref().is_some_and(|t| t.id == sid))
                })
            };
            let can_merge = move || {
                !table.merge_busy.get()
                    && table.merge_target.with(Option::is_some)
                    && !same_source_error()
            };
            let picker_shown = move || {
                table.merge_target.with(|t| {
                    t.as_ref()
                        .filter(|t| {
                            single
                                || !table
                                    .merge_sources
                                    .with(|s| s.iter().any(|r| r.id == t.id))
                        })
                        .map(|t| t.name.clone())
                })
            };
            let selected_ids: Rc<dyn Fn() -> Vec<i64>> =
                Rc::new(move || table.merge_target.get().map(|t| t.id).into_iter().collect());

            view()
                .p_6()
                .gap_4()
                .role(AccessibilityRole::Dialog)
                .child(
                    view()
                        .gap_2()
                        .pr(px(40.0))
                        .child(ui::modal_title(title))
                        .child(ui::modal_description(description)),
                )
                .child((!single).then(|| {
                    let choices = table.merge_sources.get_untracked();
                    view()
                        .gap_2()
                        .child(ui::field_label("Keep as target"))
                        .child(
                            radio_group()
                                .accessibility_label("Keep as target")
                                .gap_2()
                                .children(choices.into_iter().map(|row| {
                                    let row_id = row.id;
                                    let item = PickerItem {
                                        id: row.id,
                                        name: row.name.clone(),
                                        color: None,
                                    };
                                    let checked = move || {
                                        table
                                            .merge_target
                                            .with(|t| t.as_ref().is_some_and(|t| t.id == row_id))
                                    };
                                    ui::radio_option(
                                        checked,
                                        format!("{} ({})", row.name, row.usage_count),
                                    )
                                    .on_change(move |_: &bool| {
                                        table.merge_target.set(Some(item.clone()))
                                    })
                                })),
                        )
                }))
                .child(
                    view()
                        .gap_2()
                        .child(ui::field_label(if single {
                            format!("Target {}", kind.one)
                        } else {
                            format!("Or merge all into another {}", kind.one)
                        }))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .gap_2()
                                .child(target_picker(
                                    format!("Target {}", kind.one),
                                    fetcher.clone(),
                                    selected_ids,
                                    picker_shown,
                                    format!("Pick a {}…", kind.one),
                                    kind.search_placeholder.to_owned(),
                                    kind.empty_message.to_owned(),
                                    format!("No matching {}", kind.many),
                                    move |item| table.merge_target.set(Some(item)),
                                )),
                        )
                        .child(when(same_source_error, move || {
                            text("Source and target are the same.")
                                .text_xs()
                                .text_color(move || theme().destructive)
                        })),
                )
                .child(
                    ui::modal_footer()
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Default)
                                .disabled(table.merge_busy)
                                .on_press(close)
                                .child(ui::btn_label("Cancel", BtnSize::Default)),
                        )
                        .child(
                            ui::btn(Variant::Default, BtnSize::Default)
                                .disabled(move || !can_merge())
                                .on_press(move || table.confirm_merge())
                                .child(ui::btn_label(
                                    move || {
                                        if table.merge_busy.get() {
                                            "Merging..."
                                        } else {
                                            "Merge"
                                        }
                                    },
                                    BtnSize::Default,
                                )),
                        ),
                )
                .child(ui::modal_close(close))
                .into_element()
        },
    )
}

/// Simple delete confirmation for Tags (single or batch) and unused Authors.
fn simple_delete_dialog(table: Table) -> impl IntoElement {
    let kind = table.kind;
    let delete = table.delete;
    let is_open = move || {
        delete.rows.with(|rows| {
            !rows.is_empty()
                && (matches!(kind.delete_mode, DeleteMode::Unlink { .. })
                    || rows.iter().all(|r| r.usage_count == 0))
        })
    };
    ui::action_dialog(
        is_open,
        move || {
            let rows = delete.rows.get_untracked();
            let (title, description) = if rows.len() == 1 {
                (
                    kind.delete_title.to_owned(),
                    (kind.delete_description)(&rows[0].name),
                )
            } else {
                (
                    format!("Delete {} {}?", rows.len(), kind.many),
                    format!(
                        "Are you sure you want to delete {} {}? They will be removed from any \
                         files currently using them.",
                        rows.len(),
                        kind.many
                    ),
                )
            };
            ActionDialog {
                title: title.into(),
                description: ui::modal_description(description),
                cancel_label: "Cancel".into(),
                action_label: Box::new(move || {
                    if delete.busy.get() {
                        "Deleting..."
                    } else {
                        "Delete"
                    }
                    .into()
                }),
                action_disabled: Box::new(move || delete.busy.get()),
                destructive: true,
            }
        },
        move || table.confirm_simple_delete(),
        move || table.close_delete(),
    )
}

/// Delete confirmation for used Authors: lets the user choose between
/// merging affected files into another author (default `佚名`) or deleting
/// the author(s) together with their credited files.
fn author_choice_delete_dialog(table: Table) -> impl IntoElement {
    let kind = table.kind;
    let delete = table.delete;
    let is_open = move || {
        delete.rows.with(|rows| {
            !rows.is_empty()
                && matches!(kind.delete_mode, DeleteMode::AuthorChoice)
                && rows.iter().any(|r| r.usage_count > 0)
        })
    };
    let close = move || table.close_delete();
    ui::modal(is_open, 512.0, close, move || {
        let rows = delete.rows.get_untracked();
        let fallback_key = normalize_catalog_name(FALLBACK_AUTHOR_NAME);
        let deleting_fallback = rows
            .iter()
            .any(|r| normalize_catalog_name(&r.name) == fallback_key);
        let single = rows.len() == 1;
        let title = if single {
            format!("Delete \u{201c}{}\u{201d}?", rows[0].name)
        } else {
            format!("Delete {} authors?", rows.len())
        };
        let who = if single {
            format!("\u{201c}{}\u{201d}", rows[0].name)
        } else {
            "these authors".to_owned()
        };
        let who_copy = who.clone();

        let target_in_deleting = move || {
            delete.target.with(|t| match t {
                AuthorDeleteTarget::Picked(id, _) => delete
                    .rows
                    .with(|rows| rows.iter().any(|r| r.id == *id)),
                _ => false,
            })
        };
        let missing_merge_target = move || {
            delete.target.with(|t| *t == AuthorDeleteTarget::None)
        };
        let is_merge = move || delete.mode.get() == AuthorDeleteMode::Merge;
        let can_confirm = move || {
            if delete.busy.get() {
                return false;
            }
            if is_merge() {
                !missing_merge_target() && !target_in_deleting()
            } else {
                true
            }
        };
        let shown_target = move || {
            delete.target.with(|t| match t {
                AuthorDeleteTarget::Fallback => Some(format!("{FALLBACK_AUTHOR_NAME} (Default)")),
                AuthorDeleteTarget::Picked(_, name) => Some(name.clone()),
                AuthorDeleteTarget::None => None,
            })
        };
        let selected_target_ids: Rc<dyn Fn() -> Vec<i64>> = Rc::new(move || {
            delete.target.with(|t| match t {
                AuthorDeleteTarget::Picked(id, _) => vec![*id],
                _ => Vec::new(),
            })
        });

        let choice_row = |mode_value: AuthorDeleteMode, label: &'static str, desc: String| {
            let checked = move || delete.mode.get() == mode_value;
            let ring = checked;
            let dot = checked;
            radio()
                .checked(checked)
                .accessibility_label(label)
                .on_change(move |_: &bool| delete.mode.set(mode_value))
                .flex_row()
                .items_start()
                .gap_2()
                .cursor_pointer()
                .child(
                    view()
                        .mt(px(2.0))
                        .size_4()
                        .rounded_full()
                        .border_1()
                        .items_center()
                        .justify_center()
                        .border_color(move || {
                            if ring() {
                                theme().primary
                            } else {
                                theme().input
                            }
                        })
                        .child(
                            view()
                                .size_2()
                                .rounded_full()
                                .bg(move || theme().primary)
                                .style_when(move || !dot(), |s| s.hidden()),
                        ),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(text(label).text_sm().font_weight(FontWeight::MEDIUM))
                        .child(
                            text(desc)
                                .text_xs()
                                .text_color(move || theme().muted_foreground),
                        ),
                )
        };

        let delete_files_label = if single {
            "Delete author and its files"
        } else {
            "Delete authors and their files"
        };

        view()
            .p_6()
            .gap_4()
            .role(AccessibilityRole::AlertDialog)
            .child(
                view()
                    .gap_2()
                    .child(ui::modal_title(title))
                    .child(ui::modal_description(move || match delete.affected.get() {
                        Some(n) => format!(
                            "{n} {} {who_copy}. Choose what to do with them:",
                            if n == 1 {
                                "file currently credits"
                            } else {
                                "files currently credit"
                            }
                        ),
                        None => format!("Checking files crediting {who_copy}…"),
                    })),
            )
            .child(
                radio_group()
                    .accessibility_label("Author deletion action")
                    .gap_3()
                    .child(choice_row(
                        AuthorDeleteMode::Merge,
                        "Merge into another author",
                        "Relink affected files to the selected author, then delete this author."
                            .to_owned(),
                    ))
                    .child(when(is_merge, move || {
                        let fetcher = (kind.picker_fetcher)(table.backend);
                        let show_reset = move || {
                            !deleting_fallback
                                && delete
                                    .target
                                    .with(|t| matches!(t, AuthorDeleteTarget::Picked(..)))
                        };
                        view()
                            .pl_6()
                            .gap_2()
                            .child(
                                view()
                                    .flex_row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(target_picker(
                                        "Target author".to_owned(),
                                        fetcher.clone(),
                                        selected_target_ids.clone(),
                                        shown_target,
                                        "Pick an author…".to_owned(),
                                        "Search authors…".to_owned(),
                                        "No authors defined".to_owned(),
                                        "No matching authors".to_owned(),
                                        move |item| {
                                            delete.target.set(AuthorDeleteTarget::Picked(
                                                item.id, item.name,
                                            ))
                                        },
                                    ))
                                    .child(when(show_reset, move || {
                                        ui::btn(Variant::Ghost, BtnSize::Sm)
                                            .on_press(move || {
                                                delete.target.set(AuthorDeleteTarget::Fallback)
                                            })
                                            .child(ui::btn_label(
                                                format!("Reset to {FALLBACK_AUTHOR_NAME}"),
                                                BtnSize::Sm,
                                            ))
                                    })),
                            )
                            .child(when(missing_merge_target, move || {
                                text(format!(
                                    "Cannot merge {FALLBACK_AUTHOR_NAME} into itself — pick \
                                     another author or delete with files."
                                ))
                                .text_xs()
                                .text_color(move || theme().destructive)
                            }))
                            .child(when(target_in_deleting, move || {
                                text("Target author cannot be one of the authors being deleted.")
                                    .text_xs()
                                    .text_color(move || theme().destructive)
                            }))
                    }))
                    .child(choice_row(
                        AuthorDeleteMode::DeleteWithFiles,
                        delete_files_label,
                        "Permanently removes the author(s) and all affected files from the \
                         library (including stored and remote copies). This cannot be undone."
                            .to_owned(),
                    )),
            )
            .child(
                ui::modal_footer()
                    .child(
                        ui::btn(Variant::Outline, BtnSize::Default)
                            .disabled(delete.busy)
                            .on_press(close)
                            .child(ui::btn_label("Cancel", BtnSize::Default)),
                    )
                    .child(
                        when(is_merge, move || {
                            ui::btn(Variant::Default, BtnSize::Default)
                                .disabled(move || !can_confirm())
                                .on_press(move || table.confirm_author_choice_delete())
                                .child(ui::btn_label(
                                    move || {
                                        if delete.busy.get() {
                                            "Merging..."
                                        } else {
                                            "Merge & Delete"
                                        }
                                    },
                                    BtnSize::Default,
                                ))
                        })
                        .otherwise(move || {
                            ui::btn(Variant::Destructive, BtnSize::Default)
                                .disabled(move || !can_confirm())
                                .on_press(move || table.confirm_author_choice_delete())
                                .child(ui::btn_label(
                                    move || {
                                        if delete.busy.get() {
                                            "Deleting..."
                                        } else {
                                            "Delete with files"
                                        }
                                    },
                                    BtnSize::Default,
                                ))
                        }),
                    ),
            )
            .into_element()
    })
}

/// `FilteredFileList` scoped by `conditions`, with the edit and delete
/// dialogs of `useFileActions`; the back chip clears `open`.
pub(super) fn drill_down(
    back_label: &'static str,
    conditions: Vec<Condition>,
    view_key: String,
    open: Signal<Option<Open>>,
) -> AnyElement {
    let actions = use_file_actions();
    view()
        .flex_1()
        .child(filtered_file_list(FilteredFileListProps {
            title: None,
            back_label: back_label.into(),
            on_back: Rc::new(move || open.set(None)),
            seeded_conditions: reader(move || conditions.clone()),
            view_key: reader(move || view_key.clone()),
            tags: reader(move || actions.tags.get()),
            authors: reader(move || actions.authors.get()),
            on_file_edit: callback(move |file| actions.edit_file(file)),
            on_file_delete: callback(move |file| actions.delete_file(file)),
        }))
        .child(actions.dialogs())
        .into_element()
}

/// The route's body: the drill-down while `open` holds, else the table.
pub(super) fn route(
    kind: Kind,
    back_label: &'static str,
    drill: fn(&Open) -> (Vec<Condition>, String),
) -> AnyElement {
    let open = signal(None::<Open>);
    view()
        .flex_1()
        .child(dynamic(move || {
            // The shape follows whether a target is open; a target only
            // changes through the table, after the back chip.
            open.with(Option::is_some);
            untracked(|| match open.get() {
                Some(target) => {
                    let (conditions, key) = drill(&target);
                    drill_down(back_label, conditions, key, open)
                }
                None => management(kind, open),
            })
        }))
        .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: i64, name: &str) -> Row {
        Row {
            id,
            name: name.into(),
            usage_count: 0,
        }
    }

    fn names(rows: &[Row]) -> Vec<&str> {
        rows.iter().map(|r| r.name.as_str()).collect()
    }

    #[test]
    fn a_created_row_lands_in_alphabetical_place() {
        let mut rows = vec![row(1, "alpha"), row(2, "Charlie"), row(3, "echo")];
        insert_sorted(&mut rows, row(4, "bravo"));
        insert_sorted(&mut rows, row(5, "Delta"));
        insert_sorted(&mut rows, row(6, "zulu"));
        insert_sorted(&mut rows, row(7, "Alpha"));
        assert_eq!(
            names(&rows),
            [
                "alpha", "Alpha", "bravo", "Charlie", "Delta", "echo", "zulu"
            ]
        );
    }

    #[test]
    fn more_rows_skip_ids_already_loaded() {
        let mut rows = vec![row(1, "a"), row(2, "b")];
        append_new(&mut rows, vec![row(2, "b"), row(3, "c")]);
        assert_eq!(names(&rows), ["a", "b", "c"]);
    }

    #[test]
    fn the_empty_state_tells_no_matches_from_none_yet() {
        let kind = Kind {
            title: "Tags",
            one: "tag",
            many: "tags",
            icon: Icon::Tag,
            add_label: "",
            create_title: "",
            placeholder: "",
            empty_message: "No tags yet.",
            search_placeholder: "",
            search_label: "",
            delete_title: "",
            delete_description: |_| String::new(),
            list: |_, _, _, _| Box::pin(async { Ok(Vec::new()) }),
            count: |_, _| Box::pin(async { Ok(0) }),
            unused_count: |_,| Box::pin(async { Ok(0) }),
            delete_unused: |_,| Box::pin(async { Ok(0) }),
            create: |_, _| Box::pin(async { Ok(0) }),
            rename: |_, _, _| Box::pin(async { Ok(()) }),
            merge: |_, _, _| Box::pin(async { Ok(0) }),
            picker_fetcher: crate::components::tag_page_fetcher,
            delete_mode: DeleteMode::Unlink {
                delete_one: |_, _| Box::pin(async { Ok(()) }),
                delete_many: |_, _| Box::pin(async { Ok(()) }),
            },
        };
        assert_eq!(empty_message(&kind, ""), "No tags yet.");
        assert_eq!(empty_message(&kind, "mys"), "No tags match \"mys\".");
    }

    #[test]
    fn the_tally_reads_as_v0_10_0() {
        assert_eq!(tally(true, 0, 0), "…");
        assert_eq!(tally(false, 200, 450), "200 of 450");
        assert_eq!(tally(false, 3, 3), "3");
    }
}
