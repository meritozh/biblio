//! Components several screens share: v0.10.0's `components/*.tsx` that are
//! neither a route nor part of the file list.
//!
//! Like the TS props they port, their props are plain structs of
//! callbacks: a `Rc<dyn Fn() -> T>` is a value the component reads in its
//! bindings (tracked, so pass a closure over the owner's signals), a
//! `Rc<dyn Fn(T)>` is an event, and a [`CreateFn`] is an async callback
//! that answers with a result, as the TS `Promise`-returning props did.

mod author_badge;
mod author_manager;
mod category_select;
mod confirm_delete_dialog;
mod cover_preview;
mod edit_file_dialog;
mod file_actions;
mod filter_editor;
mod metadata_form;
mod paginated_picker;
mod saved_filters_section;
mod suggested_tag_chip;
mod tag_badge;
mod tag_manager;

pub use author_badge::author_badge;
pub use author_manager::{AuthorManagerProps, author_manager};
pub use category_select::category_select;
pub use confirm_delete_dialog::{ConfirmDeleteDialogProps, confirm_delete_dialog};
pub use cover_preview::{
    cover_placeholder, existing_cover_preview, inline_cover_preview, staged_cover_preview,
};
pub use edit_file_dialog::{EditFileDialogProps, SaveFn, edit_file_dialog};
pub use file_actions::{FileActions, file_actions, provide_file_actions, use_file_actions};
pub use filter_editor::{FilterEditorProps, filter_editor};
pub use metadata_form::{
    CategoryChangeFn, MetadataFormProps, MetadataFormValues, MetadataValue, metadata_form,
};
pub use paginated_picker::{
    PaginatedPickerProps, PickerFetcher, PickerItem, PickerMode, PickerPage, PickerQuery,
    author_page_fetcher, paginated_picker, tag_page_fetcher,
};
pub use suggested_tag_chip::suggested_tag_chip;
pub use tag_badge::tag_badge;
pub(crate) use tag_manager::picker_panel;
pub use tag_manager::{TagManagerProps, tag_manager};

use nsh_core::prelude::*;
use std::{future::Future, pin::Pin, rc::Rc};

/// A future on the engine thread (`Promise<T>` of a TS prop).
pub type LocalFuture<T> = Pin<Box<dyn Future<Output = T>>>;

/// An async callback taking a name and answering the created record
/// (`onTagCreate`, `onAuthorCreate`, `onCreate`).
pub type CreateFn<T> = Rc<dyn Fn(String) -> LocalFuture<Result<T, String>>>;

/// A `Copy` handle to a callback, for the many `move` closures of a view.
/// It belongs to the current owner.
pub(crate) struct Handler<T: 'static>(Stored<Rc<dyn Fn(T)>>);

impl<T: 'static> Clone for Handler<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T: 'static> Copy for Handler<T> {}

impl<T: 'static> Handler<T> {
    pub(crate) fn new(f: Rc<dyn Fn(T)>) -> Self {
        Self(stored(f))
    }

    /// The callback, to call after the handle's owner may be gone.
    pub(crate) fn get(self) -> Rc<dyn Fn(T)> {
        self.0.with(|f| f.clone())
    }

    /// Calls the callback outside the handle's borrow, so the callback may
    /// use the handle again.
    pub(crate) fn call(self, value: T) {
        let f = self.0.with(|f| f.clone());
        f(value);
    }
}

/// A `Copy` handle to a value the owner gives as a closure (tracked where
/// it is read).
pub(crate) fn reader<T: Clone + PartialEq + 'static>(f: Rc<dyn Fn() -> T>) -> Memo<T> {
    computed(move || f())
}
