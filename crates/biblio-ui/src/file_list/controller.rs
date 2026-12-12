//! `file-list/controller.ts`: the list's own state (sort and conditions
//! when uncontrolled, the filter popover, selection) and the derivations
//! the header and the grid share.

use super::FileListProps;
use crate::{
    model::{
        FileEntry, SortKey, ViewMode,
        category_schema::is_importable,
        file_store::{FileStore, file_store},
        filters::{Condition, matches},
    },
    store::{AppState, app},
    transfers::{Transfers, transfers},
};
use nsh_core::prelude::*;
use std::{cmp::Ordering, collections::HashMap};

/// The rows the grid shows: how many of the incoming ids are importable
/// (for the empty-state copy) and the ids after the client-side filter
/// and sort.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Visible {
    pub importable: usize,
    pub ids: Vec<i64>,
}

/// JS `localeCompare`, approximated: case-insensitive first, then exact.
fn locale_cmp(a: &str, b: &str) -> Ordering {
    a.to_lowercase()
        .cmp(&b.to_lowercase())
        .then_with(|| a.cmp(b))
}

/// `compareFiles`: by name, date added, or (for every other key) last
/// update.
pub fn compare_files(a: &FileEntry, b: &FileEntry, key: &SortKey) -> Ordering {
    match key {
        SortKey::Name => locale_cmp(&a.display_name, &b.display_name),
        SortKey::Created => a.created_at.cmp(&b.created_at),
        _ => a.updated_at.cmp(&b.updated_at),
    }
}

/// `visibleEntriesFromInputs`: resolves `ids` through the cache, keeps
/// importable rows (remote rows always: their stored path is opaque),
/// then applies the conditions and the sort when asked to.
#[allow(clippy::too_many_arguments)]
pub fn visible_entries_from_inputs(
    ids: &[i64],
    apply_conditions_client_side: bool,
    conditions: &[Condition],
    apply_sort: bool,
    sort_by: &SortKey,
    sort_desc: bool,
    by_id: &HashMap<i64, FileEntry>,
) -> Visible {
    let importable: Vec<&FileEntry> = ids
        .iter()
        .filter_map(|id| by_id.get(id))
        .filter(|f| f.storage_kind.as_deref() == Some("remote") || is_importable(Some(&f.path)))
        .collect();
    let mut shown: Vec<&FileEntry> = if apply_conditions_client_side {
        importable
            .iter()
            .copied()
            .filter(|f| conditions.iter().all(|c| matches(c, f)))
            .collect()
    } else {
        importable.clone()
    };
    if apply_sort {
        shown.sort_by(|a, b| {
            let cmp = compare_files(a, b, sort_by);
            if sort_desc { cmp.reverse() } else { cmp }
        });
    }
    Visible {
        importable: importable.len(),
        ids: shown.iter().map(|f| f.id).collect(),
    }
}

/// The list's controller. `Copy`.
#[derive(Clone, Copy)]
pub(crate) struct Controller {
    props: Stored<FileListProps>,
    internal_sort_by: Signal<SortKey>,
    internal_sort_desc: Signal<bool>,
    internal_conditions: Signal<Vec<Condition>>,
    pub filter_open: Signal<bool>,
    pub selection_mode: Signal<bool>,
    /// In the order picked (JS `Set` order).
    pub selected: Signal<Vec<i64>>,
    pub visible: Memo<Visible>,
    /// The visible ids no transfer holds (`eligibleIds`).
    pub eligible: Memo<Vec<i64>>,
    pub files: FileStore,
    pub queues: Transfers,
    pub app: AppState,
    /// The file grid and the collection grid, for the scroll resets.
    pub files_list: ElementRef,
    pub collections_list: ElementRef,
}

impl Controller {
    pub fn new(props: FileListProps) -> Self {
        let files = file_store();
        let queues = transfers();
        let app = app();
        let props = stored(props);
        let internal_sort_by = signal(SortKey::Name);
        let internal_sort_desc = signal(false);
        let internal_conditions = signal(Vec::<Condition>::new());
        let mut this = Self {
            props,
            internal_sort_by,
            internal_sort_desc,
            internal_conditions,
            filter_open: signal(false),
            selection_mode: signal(false),
            selected: signal(Vec::new()),
            visible: computed(Visible::default),
            eligible: computed(Vec::new),
            files,
            queues,
            app,
            files_list: element_ref(),
            collections_list: element_ref(),
        };
        let c = this;
        this.visible = computed(move || {
            let ids = c.read(|p| &p.ids);
            let apply_conditions = c.read(|p| &p.apply_conditions_client_side);
            let conditions = c.conditions();
            let apply_sort = c.read(|p| &p.apply_sort);
            let sort_by = c.sort_by();
            let sort_desc = c.sort_desc();
            files.with_by_id(|by_id| {
                visible_entries_from_inputs(
                    &ids,
                    apply_conditions,
                    &conditions,
                    apply_sort,
                    &sort_by,
                    sort_desc,
                    by_id,
                )
            })
        });
        let visible = this.visible;
        this.eligible = computed(move || {
            let held = queues.in_flight_any_ids();
            visible.with(|v| {
                v.ids
                    .iter()
                    .copied()
                    .filter(|id| !held.contains(id))
                    .collect()
            })
        });
        this.follow_filter_key();
        effect(move || {
            if c.app.privacy_mode.get() && untracked(|| c.selection_mode.get()) {
                c.exit_selection_mode();
            }
        });
        this
    }

    /// Calls a reader prop (tracked).
    pub fn read<T: 'static>(self, field: impl FnOnce(&FileListProps) -> &super::Reader<T>) -> T {
        let f = self.props.with(|p| field(p).clone());
        f()
    }

    /// Clones a prop out.
    pub fn prop<T>(self, field: impl FnOnce(&FileListProps) -> T) -> T {
        self.props.with(|p| field(p))
    }

    /// `sortByOf`, tracked.
    pub fn sort_by(self) -> SortKey {
        match self.prop(|p| p.sort_by.clone()) {
            Some(f) => f(),
            None => self.internal_sort_by.get(),
        }
    }

    /// `sortDescOf`, tracked.
    pub fn sort_desc(self) -> bool {
        match self.prop(|p| p.sort_desc.clone()) {
            Some(f) => f(),
            None => self.internal_sort_desc.get(),
        }
    }

    /// `conditionsOf`, tracked.
    pub fn conditions(self) -> Vec<Condition> {
        match self.prop(|p| p.conditions.clone()) {
            Some(f) => f(),
            None => self.internal_conditions.get(),
        }
    }

    /// `showCollectionsOf`, tracked.
    pub fn show_collections(self) -> bool {
        self.read(|p| &p.view_mode) != ViewMode::Flat
            && self.read(|p| &p.breadcrumb).is_none()
            && self.read(|p| &p.collections).is_some()
    }

    /// The `updateInput` resets: a new filter key scrolls both grids to
    /// the top, clears the conditions, closes the filter and leaves
    /// selection mode; entering or leaving a collection leaves selection
    /// mode and shows the file grid from its top (the collection grid
    /// keeps its own scroll).
    fn follow_filter_key(self) {
        let last = stored(None::<(String, bool)>);
        effect(move || {
            let key = self.read(|p| &p.filter_key);
            let drilled = self.read(|p| &p.breadcrumb).is_some();
            untracked(|| {
                let previous = last.replace(Some((key.clone(), drilled)));
                let Some((previous_key, was_drilled)) = previous else {
                    return;
                };
                if previous_key != key {
                    self.files_list.scroll_to_offset(px(0.0), false);
                    self.collections_list.scroll_to_offset(px(0.0), false);
                    if let Some(change) = self.prop(|p| p.on_conditions_change.clone()) {
                        change(Vec::new());
                    }
                    batch(|| {
                        self.internal_conditions.set(Vec::new());
                        self.filter_open.set(false);
                        self.selection_mode.set(false);
                        self.selected.set(Vec::new());
                    });
                } else if was_drilled != drilled {
                    if drilled {
                        self.files_list.scroll_to_offset(px(0.0), false);
                    }
                    batch(|| {
                        self.selection_mode.set(false);
                        self.selected.set(Vec::new());
                    });
                }
            });
        });
    }

    /// Applies a user edit of the view, then tells the caller. The
    /// callback is read first: the edit may unmount the list.
    fn edit_view(self, apply: impl FnOnce()) {
        let edited = self.prop(|p| p.on_view_edited.clone());
        apply();
        if let Some(edited) = edited {
            edited();
        }
    }

    pub fn set_sort_by(self, key: SortKey) {
        self.edit_view(|| match self.prop(|p| p.on_sort_change.clone()) {
            Some(change) => change(key, untracked(|| self.sort_desc())),
            None => self.internal_sort_by.set(key),
        });
    }

    pub fn set_sort_desc(self, desc: bool) {
        self.edit_view(|| match self.prop(|p| p.on_sort_change.clone()) {
            Some(change) => change(untracked(|| self.sort_by()), desc),
            None => self.internal_sort_desc.set(desc),
        });
    }

    pub fn set_conditions(self, next: Vec<Condition>) {
        self.edit_view(|| match self.prop(|p| p.on_conditions_change.clone()) {
            Some(change) => change(next),
            None => self.internal_conditions.set(next),
        });
    }

    pub fn remove_condition(self, id: &str) {
        let mut next = untracked(|| self.conditions());
        next.retain(|c| c.id != id);
        self.set_conditions(next);
    }

    pub fn set_view_mode(self, mode: ViewMode) {
        self.edit_view(|| {
            if let Some(change) = self.prop(|p| p.on_view_mode_change.clone()) {
                change(mode);
            }
        });
    }

    pub fn enter_selection_mode(self) {
        self.selection_mode.set(true);
    }

    pub fn exit_selection_mode(self) {
        batch(|| {
            self.selection_mode.set(false);
            self.selected.set(Vec::new());
        });
    }

    pub fn clear_selection(self) {
        self.selected.set(Vec::new());
    }

    pub fn select_first_n(self, n: usize) {
        let ids = self
            .eligible
            .with_untracked(|e| e.iter().take(n).copied().collect());
        self.selected.set(ids);
    }

    pub fn toggle_selection(self, id: i64) {
        self.selected.update(|s| {
            if let Some(at) = s.iter().position(|x| *x == id) {
                s.remove(at);
            } else {
                s.push(id);
            }
        });
    }

    pub fn is_selected(self, id: i64) -> bool {
        self.selected.with(|s| s.contains(&id))
    }

    /// `handleCardClick`: toggles the row in selection mode (unless a
    /// transfer holds it), else reports the click.
    pub fn card_click(self, file: FileEntry) {
        if self.selection_mode.get_untracked() {
            let held = untracked(|| self.queues.in_flight_any_ids());
            if !held.contains(&file.id) {
                self.toggle_selection(file.id);
            }
        } else if let Some(click) = self.prop(|p| p.on_file_click.clone()) {
            click(file);
        }
    }

    /// The selected ids whose cached row passes `keep`.
    fn selected_where(self, keep: impl Fn(&FileEntry) -> bool) -> Vec<i64> {
        let selected = self.selected.get_untracked();
        self.files.with_by_id_untracked(|by_id| {
            selected
                .into_iter()
                .filter(|id| by_id.get(id).is_some_and(&keep))
                .collect()
        })
    }

    fn send(
        self,
        ids: Vec<i64>,
        field: impl FnOnce(&FileListProps) -> Option<super::Callback<Vec<i64>>>,
    ) {
        if !ids.is_empty()
            && let Some(f) = self.prop(field)
        {
            f(ids);
        }
        self.exit_selection_mode();
    }

    /// `handleBulkUpload`: the selected local rows not uploading already.
    pub fn bulk_upload(self) {
        let held = untracked(|| self.queues.uploads.in_flight_ids());
        let ids = self.selected_where(|f| {
            f.storage_kind.as_deref() != Some("remote") && !held.contains(&f.id)
        });
        self.send(ids, |p| p.on_bulk_upload.clone());
    }

    /// `handleBulkDownload`: the selected remote rows not downloading
    /// already.
    pub fn bulk_download(self) {
        let held = untracked(|| self.queues.downloads.in_flight_ids());
        let ids = self.selected_where(|f| {
            f.storage_kind.as_deref() == Some("remote") && !held.contains(&f.id)
        });
        self.send(ids, |p| p.on_bulk_download.clone());
    }

    /// `handleBulkDelete`: the selected rows not being deleted already.
    pub fn bulk_delete(self) {
        let held = untracked(|| self.queues.deletes.in_flight_ids());
        let ids = self
            .selected
            .get_untracked()
            .into_iter()
            .filter(|id| !held.contains(id))
            .collect();
        self.send(ids, |p| p.on_bulk_delete.clone());
    }

    /// `handleBulkClearCache`: the selected rows with a cache copy.
    pub fn bulk_clear_cache(self) {
        let ids =
            self.selected_where(|f| f.local_cache_path.as_deref().is_some_and(|p| !p.is_empty()));
        self.send(ids, |p| p.on_bulk_clear_cache.clone());
    }

    /// `hasCacheableSelection`, tracked.
    pub fn has_cacheable_selection(self) -> bool {
        let selected = self.selected.get();
        self.files.with_by_id(|by_id| {
            selected.iter().any(|id| {
                by_id
                    .get(id)
                    .and_then(|f| f.local_cache_path.as_deref())
                    .is_some_and(|p| !p.is_empty())
            })
        })
    }

    pub fn load_more(self) {
        if let Some(f) = self.prop(|p| p.on_load_more.clone()) {
            f();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::filters::{ConditionValue, Field, Op};

    fn row(id: i64, name: &str, path: &str, created: &str) -> FileEntry {
        FileEntry {
            id,
            path: path.into(),
            display_name: name.into(),
            file_status: "available".into(),
            created_at: created.into(),
            updated_at: created.into(),
            ..FileEntry::default()
        }
    }

    fn by_id(rows: Vec<FileEntry>) -> HashMap<i64, FileEntry> {
        rows.into_iter().map(|f| (f.id, f)).collect()
    }

    #[test]
    fn keeps_importable_and_remote_rows_then_filters_and_sorts() {
        let mut remote = row(4, "delta", "/opaque/abc", "2026-01-04");
        remote.storage_kind = Some("remote".into());
        let mut fav = row(2, "Bravo", "/l/b.txt", "2026-01-02");
        fav.is_favorite = true;
        let rows = by_id(vec![
            row(1, "alpha", "/l/a.txt", "2026-01-03"),
            fav,
            row(3, "charlie", "/l/c.unknown", "2026-01-01"),
            remote,
        ]);
        let v = visible_entries_from_inputs(
            &[3, 2, 1, 4, 9],
            true,
            &[],
            true,
            &SortKey::Name,
            false,
            &rows,
        );
        assert_eq!(
            v,
            Visible {
                importable: 3,
                ids: vec![1, 2, 4]
            }
        );
        let v = visible_entries_from_inputs(
            &[2, 1, 4],
            true,
            &[],
            true,
            &SortKey::Created,
            true,
            &rows,
        );
        assert_eq!(v.ids, vec![4, 1, 2]);
        let favorites = Condition {
            value: Some(ConditionValue::Bool(true)),
            ..Condition::bare("f", Field::Favorite, Op::Is)
        };
        let v = visible_entries_from_inputs(
            &[1, 2, 4],
            true,
            std::slice::from_ref(&favorites),
            false,
            &SortKey::Name,
            false,
            &rows,
        );
        assert_eq!(
            v,
            Visible {
                importable: 3,
                ids: vec![2]
            }
        );
        // The caller filtered and sorted already: order and rows stay.
        let v = visible_entries_from_inputs(
            &[4, 2, 1],
            false,
            &[favorites],
            false,
            &SortKey::Name,
            false,
            &rows,
        );
        assert_eq!(v.ids, vec![4, 2, 1]);
    }

    #[test]
    fn compares_names_case_insensitively() {
        let a = row(1, "apple", "", "");
        let b = row(2, "Banana", "", "");
        assert_eq!(compare_files(&a, &b, &SortKey::Name), Ordering::Less);
        assert_eq!(
            compare_files(&a, &b, &SortKey::Field("x".into())),
            Ordering::Equal
        );
    }
}
