//! v0.10.0's file list (`components/FileList.tsx`, `file-list/*`,
//! `FileListHeader.tsx`, `FileListContent.tsx`, `VirtualGrid.tsx`, the
//! cards, `FileContextMenu.tsx`, `SearchBar.tsx` and
//! `FilteredFileList.tsx`), as modules other screens embed.
//!
//! [`file_list`] takes [`FileListProps`], the props `routes/index.tsx`
//! passed to `<FileList>`: closures read in bindings for what changes, and
//! callbacks for what the caller does (edit, delete, bulk actions). Build
//! it under the shell, which provides [`crate::store::AppState`], the
//! [`crate::model::file_store::FileStore`] and the
//! [`crate::transfers::Transfers`] it reads.

mod cards;
mod content;
mod context_menu;
mod controller;
mod filtered;
mod header;
mod search_bar;
mod token_search_bar;

pub use cards::{
    CARD_HEIGHT, CARD_WIDTH, FileCardProps, card_status, collection_card,
    collection_card_placeholder, file_card, file_card_placeholder, middle_ellipsis, novel_cover,
};
pub use context_menu::file_context_menu;
pub use controller::{Visible, compare_files, visible_entries_from_inputs};
pub use filtered::{FilteredFileListProps, derive_title, filtered_file_list};
pub use header::{SORT_OPTIONS, VIEW_MODE_OPTIONS};
pub use search_bar::search_bar;
pub use token_search_bar::{TokenSearchBarProps, token_search_bar};

use crate::model::{FileEntry, SortKey, ViewMode, filters::Condition};
use biblio_core::commands::{Author, Tag, file::collections::Collection};
use nsh_core::prelude::*;
use std::rc::Rc;

/// A value read in a binding (tracked where it is called).
pub type Reader<T> = Rc<dyn Fn() -> T>;
/// A callback the caller wires.
pub type Callback<T> = Rc<dyn Fn(T)>;

/// Wraps a closure as a [`Reader`].
pub fn reader<T>(f: impl Fn() -> T + 'static) -> Reader<T> {
    Rc::new(f)
}

/// Wraps a closure as a [`Callback`] for an optional prop.
pub fn callback<T>(f: impl Fn(T) + 'static) -> Option<Callback<T>> {
    Some(Rc::new(f))
}

/// `FileListProps`. Start from `FileListProps::default()` and set what the
/// screen has; the defaults are v0.10.0's (`applySort` and
/// `applyConditionsClientSide` true, flat view, remote off, no
/// breadcrumb).
#[derive(Clone)]
pub struct FileListProps {
    /// The ordered ids of the rows to show (rows come from the file
    /// store).
    pub ids: Reader<Vec<i64>>,
    /// The server-side total; with fewer `ids` loaded, scrolling near the
    /// end calls `on_load_more`.
    pub total: Reader<Option<i64>>,
    pub loading_more: Reader<bool>,
    pub on_load_more: Option<Rc<dyn Fn()>>,
    /// A change scrolls to the top, closes the filter, leaves selection
    /// mode and clears the conditions (through `on_conditions_change` when
    /// controlled).
    pub filter_key: Reader<String>,
    pub on_file_click: Option<Callback<FileEntry>>,
    pub on_file_edit: Option<Callback<FileEntry>>,
    pub on_file_delete: Option<Callback<FileEntry>>,
    pub on_bulk_upload: Option<Callback<Vec<i64>>>,
    /// Pull selected remote files to the local cache. Without it the
    /// Download button is disabled.
    pub on_bulk_download: Option<Callback<Vec<i64>>>,
    /// Delete the selected files through the worker. Without it Delete is
    /// disabled.
    pub on_bulk_delete: Option<Callback<Vec<i64>>>,
    /// Clear the local cache copies of the selected rows that have one.
    pub on_bulk_clear_cache: Option<Callback<Vec<i64>>>,
    pub remote_enabled: Reader<bool>,
    pub available_tags: Reader<Vec<Tag>>,
    pub available_authors: Reader<Vec<Author>>,
    /// Controlled sort: with `on_sort_change` the caller owns it.
    pub sort_by: Option<Reader<SortKey>>,
    pub sort_desc: Option<Reader<bool>>,
    pub on_sort_change: Option<Rc<dyn Fn(SortKey, bool)>>,
    /// False when the caller feeds rows already sorted.
    pub apply_sort: Reader<bool>,
    /// Controlled conditions: with `on_conditions_change` the caller owns
    /// them.
    pub conditions: Option<Reader<Vec<Condition>>>,
    pub on_conditions_change: Option<Callback<Vec<Condition>>>,
    /// False when the caller feeds rows already filtered.
    pub apply_conditions_client_side: Reader<bool>,
    /// The header shows a chip per condition (false where a token search
    /// shows them instead).
    pub show_condition_chips: Reader<bool>,
    pub view_mode: Reader<ViewMode>,
    pub on_view_mode_change: Option<Callback<ViewMode>>,
    /// Shows the View select (with `on_view_mode_change`).
    pub view_mode_available: Reader<bool>,
    /// Told after the user changes the sort, the conditions or the view
    /// mode, not after the list's own reset on a new `filter_key`.
    pub on_view_edited: Option<Rc<dyn Fn()>>,
    /// The collection cards of a grouped view; `None` shows files.
    pub collections: Reader<Option<Vec<Collection>>>,
    pub on_open_collection: Option<Callback<Collection>>,
    /// The back chip's label while drilled into a collection.
    pub breadcrumb: Reader<Option<SharedString>>,
    /// The back chip's action.
    pub on_back: Option<Rc<dyn Fn()>>,
    /// Horizontal outer gutter shared between the header and card covers.
    pub gutter_x: f32,
}

impl Default for FileListProps {
    fn default() -> Self {
        Self {
            ids: reader(Vec::new),
            total: reader(|| None),
            loading_more: reader(|| false),
            on_load_more: None,
            filter_key: reader(String::new),
            on_file_click: None,
            on_file_edit: None,
            on_file_delete: None,
            on_bulk_upload: None,
            on_bulk_download: None,
            on_bulk_delete: None,
            on_bulk_clear_cache: None,
            remote_enabled: reader(|| false),
            available_tags: reader(Vec::new),
            available_authors: reader(Vec::new),
            sort_by: None,
            sort_desc: None,
            on_sort_change: None,
            apply_sort: reader(|| true),
            conditions: None,
            on_conditions_change: None,
            apply_conditions_client_side: reader(|| true),
            show_condition_chips: reader(|| true),
            view_mode: reader(|| ViewMode::Flat),
            on_view_mode_change: None,
            view_mode_available: reader(|| false),
            on_view_edited: None,
            collections: reader(|| None),
            on_open_collection: None,
            breadcrumb: reader(|| None),
            on_back: None,
            gutter_x: 0.0,
        }
    }
}

/// `FileList`: the header (view, sort, favorites, filter chips, selection
/// and bulk actions) over the virtualized card grid.
pub fn file_list(props: FileListProps) -> AnyElement {
    let controller = controller::Controller::new(props);
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(header::header(controller))
        .child(content::content(controller))
        .into_element()
}
