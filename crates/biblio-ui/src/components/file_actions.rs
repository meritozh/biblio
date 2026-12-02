//! v0.10.0's `hooks/useFileActions.ts`: what the file lists, the edit
//! dialog and the delete dialog share. The categories, tags and authors
//! the dialogs offer; the create handlers; the edit and delete dialogs'
//! state; and the save and delete flows, which write through the window's
//! [`FileStore`] (`replace_file` after a save, `remove_file` after a
//! delete).
//!
//! A screen makes one with [`use_file_actions`] (or [`provide_file_actions`]
//! to share it with its subtree), mounts [`FileActions::dialogs`] once, and
//! opens them with [`FileActions::edit_file`] / [`FileActions::delete_file`]
//! (or by id with [`FileActions::edit_file_id`] /
//! [`FileActions::delete_file_id`]).

use super::{
    ConfirmDeleteDialogProps, CreateFn, EditFileDialogProps, LocalFuture, MetadataFormValues,
    SaveFn, confirm_delete_dialog, edit_file_dialog,
};
use crate::model::FileEntry;
use crate::model::file_store::{FileStore, file_store, listen_tag_author_changes};
use crate::runtime::{Backend, backend, run_service};
use crate::ui;
use biblio_core::{
    Library,
    commands::{
        Author, Category, Tag,
        author::{author_create, author_list, author_set},
        category::category_list,
        cover::{cover_delete, cover_set},
        file::{create_replace::file_get, delete_move::file_delete, update_favorite::file_update},
        metadata::{metadata_delete, metadata_set},
        tag::{tag_assign, tag_create, tag_list, tag_unassign},
    },
};
use nsh_core::prelude::*;
use std::{future::Future, rc::Rc};

/// Runs one core call on the service runtime.
async fn core<T: Send + 'static>(
    future: impl Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, String> {
    run_service(future).await.and_then(|r| r)
}

/// `new Date().toISOString()`.
fn now_iso() -> String {
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let (days, rest) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        rest / 3_600_000,
        rest / 60_000 % 60,
        rest / 1000 % 60,
        rest % 1000
    )
}

/// `useFileActions()`'s state. `Copy`; capture it like a signal.
#[derive(Clone, Copy)]
pub struct FileActions {
    /// Every category, loaded once.
    pub categories: Signal<Vec<Category>>,
    /// Every tag, reloaded when one is renamed or deleted.
    pub tags: Signal<Vec<Tag>>,
    /// Every author, reloaded when one is renamed or deleted.
    pub authors: Signal<Vec<Author>>,
    pub editing_file: Signal<Option<FileEntry>>,
    pub edit_dialog_open: Signal<bool>,
    pub deleting_file: Signal<Option<FileEntry>>,
    pub delete_dialog_open: Signal<bool>,
    backend: Backend,
    store: FileStore,
}

impl FileActions {
    fn load_tags(self) {
        self.backend.run(
            |lib| tag_list(lib, Some(true), None, None, None),
            move |r| {
                self.tags.set(
                    r.tags
                        .into_iter()
                        .map(|t| Tag {
                            id: t.id,
                            name: t.name,
                            color: t.color,
                            created_at: t.created_at,
                        })
                        .collect(),
                )
            },
            |e| log::error!("tag_list failed: {e}"),
        );
    }

    fn load_authors(self) {
        self.backend.run(
            |lib| author_list(lib, Some(true), None, None, None),
            move |r| {
                self.authors.set(
                    r.authors
                        .into_iter()
                        .map(|a| Author {
                            id: a.id,
                            name: a.name,
                            created_at: a.created_at,
                        })
                        .collect(),
                )
            },
            |e| log::error!("author_list failed: {e}"),
        );
    }

    fn library(self) -> Library {
        self.backend.library()
    }

    /// `handleTagCreate`: creates the tag and adds it to [`Self::tags`].
    pub fn handle_tag_create(self, name: String) -> LocalFuture<Result<Tag, String>> {
        let lib = self.library();
        Box::pin(async move {
            let created = core(tag_create(lib, name.clone(), None)).await?;
            let tag = Tag {
                id: created.id,
                name,
                color: None,
                created_at: now_iso(),
            };
            self.tags.update(|all| all.push(tag.clone()));
            Ok(tag)
        })
    }

    /// `handleAuthorCreate`: creates the author and adds it to
    /// [`Self::authors`].
    pub fn handle_author_create(self, name: String) -> LocalFuture<Result<Author, String>> {
        let lib = self.library();
        Box::pin(async move {
            let created = core(author_create(lib, name.clone())).await?;
            let author = Author {
                id: created.id,
                name,
                created_at: now_iso(),
            };
            self.authors.update(|all| all.push(author.clone()));
            Ok(author)
        })
    }

    /// `handleFileEdit`: opens the edit dialog on `file`.
    pub fn edit_file(self, file: FileEntry) {
        batch(|| {
            self.editing_file.set(Some(file));
            self.edit_dialog_open.set(true);
        });
    }

    /// Opens the edit dialog on a file by id: the cached row, else the
    /// row `file_get` returns.
    pub fn edit_file_id(self, id: i64) {
        self.with_file(id, move |file| self.edit_file(file));
    }

    /// `setEditDialogOpen`.
    pub fn set_edit_dialog_open(self, open: bool) {
        self.edit_dialog_open.set(open);
    }

    /// `handleFileSave`: writes the form to the file, diffing tags against
    /// what the file had when the dialog opened, replacing authors and
    /// metadata, and writing or deleting the cover only when the user
    /// changed it; then refreshes the row in the file store.
    pub fn handle_file_save(
        self,
        file_id: i64,
        values: MetadataFormValues,
    ) -> LocalFuture<Result<(), String>> {
        let lib = self.library();
        let editing = self.editing_file.get_untracked();
        let store = self.store;
        Box::pin(async move {
            core(file_update(
                lib.clone(),
                file_id,
                Some(values.display_name.clone()),
                values.category_id,
                values.progress.clone(),
            ))
            .await?;

            let current_tags: Vec<i64> = editing
                .as_ref()
                .map(|f| f.tags.iter().map(|t| t.id).collect())
                .unwrap_or_default();
            let removed: Vec<i64> = current_tags
                .into_iter()
                .filter(|id| !values.tag_ids.contains(id))
                .collect();
            if !removed.is_empty() {
                core(tag_unassign(lib.clone(), file_id, removed)).await?;
            }
            core(tag_assign(lib.clone(), file_id, values.tag_ids.clone())).await?;

            core(author_set(lib.clone(), file_id, values.author_ids.clone())).await?;

            if let Some(old) = editing.as_ref().and_then(|f| f.metadata.clone()) {
                for m in old {
                    core(metadata_delete(lib.clone(), file_id, m.key)).await?;
                }
            }
            for m in &values.metadata {
                core(metadata_set(
                    lib.clone(),
                    file_id,
                    m.key.clone(),
                    m.value.clone(),
                    Some(m.data_type.clone()),
                ))
                .await?;
            }

            if let Some(data) = &values.cover_data {
                use base64::Engine;
                let bytes = base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .map_err(|e| e.to_string())?;
                core(cover_set(
                    lib.clone(),
                    file_id,
                    bytes,
                    values.cover_mime_type.clone(),
                ))
                .await?;
            } else if values.cover_removed {
                core(cover_delete(lib.clone(), file_id)).await?;
            }

            let updated = core(file_get(lib, file_id)).await?;
            store.replace_file(FileEntry::from(updated));
            Ok(())
        })
    }

    /// `handleFileDeleteClick`: asks to delete `file`.
    pub fn delete_file(self, file: FileEntry) {
        batch(|| {
            self.deleting_file.set(Some(file));
            self.delete_dialog_open.set(true);
        });
    }

    /// Asks to delete a file by id (the cached row, else `file_get`'s).
    pub fn delete_file_id(self, id: i64) {
        self.with_file(id, move |file| self.delete_file(file));
    }

    /// `setDeleteDialogOpen`.
    pub fn set_delete_dialog_open(self, open: bool) {
        self.delete_dialog_open.set(open);
    }

    /// `handleFileDeleteConfirm`: deletes the file and drops it from the
    /// file store. A failure is shown here and the dialog then closes, as
    /// v0.10.0 did.
    pub fn handle_file_delete_confirm(self) -> LocalFuture<Result<(), String>> {
        let deleting = self.deleting_file.get_untracked();
        let lib = self.library();
        let store = self.store;
        Box::pin(async move {
            let Some(file) = deleting else {
                return Ok(());
            };
            match core(file_delete(lib, file.id)).await {
                Ok(_) => batch(|| {
                    self.delete_dialog_open.set(false);
                    store.remove_file(file.id);
                    self.deleting_file.set(None);
                }),
                Err(error) => {
                    log::error!("Failed to delete: {error}");
                    ui::alert(format!("Failed to delete: {error}"));
                }
            }
            Ok(())
        })
    }

    fn with_file(self, id: i64, then: impl FnOnce(FileEntry) + 'static) {
        if let Some(file) = self.store.file_untracked(id) {
            then(file);
            return;
        }
        self.backend.run(
            move |lib| file_get(lib, id),
            move |details| then(FileEntry::from(details)),
            move |e| log::error!("file_get {id} failed: {e}"),
        );
    }

    /// The edit and delete dialogs, mounted once by the screen
    /// (`HomeOverlays`' `EditFileDialog` and `ConfirmDeleteDialog`).
    pub fn dialogs(self) -> impl IntoElement {
        let on_tag_create: CreateFn<Tag> = Rc::new(move |name| self.handle_tag_create(name));
        let on_author_create: CreateFn<Author> =
            Rc::new(move |name| self.handle_author_create(name));
        let on_save: SaveFn = Rc::new(move |(id, values)| self.handle_file_save(id, values));
        view()
            .child(edit_file_dialog(EditFileDialogProps {
                open: Rc::new(move || self.edit_dialog_open.get()),
                on_open_change: Rc::new(move |open| self.set_edit_dialog_open(open)),
                file: Rc::new(move || self.editing_file.get()),
                categories: Rc::new(move || self.categories.get()),
                tags: Rc::new(move || self.tags.get()),
                authors: Rc::new(move || self.authors.get()),
                on_tag_create,
                on_author_create,
                on_save,
                on_category_change: None,
            }))
            .child(confirm_delete_dialog(ConfirmDeleteDialogProps {
                open: Rc::new(move || self.delete_dialog_open.get()),
                on_open_change: Rc::new(move |open| self.set_delete_dialog_open(open)),
                file_name: Rc::new(move || {
                    self.deleting_file.with(|f| {
                        f.as_ref()
                            .map(|f| f.display_name.clone())
                            .unwrap_or_default()
                    })
                }),
                on_confirm: Rc::new(move || self.handle_file_delete_confirm()),
            }))
    }
}

/// `useFileActions()`: loads the categories, tags and authors, and keeps
/// the tags and authors current while the calling owner lives (a rename
/// also refreshes the active view, whose chips carry the names). Call it
/// while building, under the library and the file store.
pub fn use_file_actions() -> FileActions {
    let actions = FileActions {
        categories: signal(Vec::new()),
        tags: signal(Vec::new()),
        authors: signal(Vec::new()),
        editing_file: signal(None),
        edit_dialog_open: signal(false),
        deleting_file: signal(None),
        delete_dialog_open: signal(false),
        backend: backend(),
        store: file_store(),
    };
    actions.backend.run(
        category_list,
        move |categories| actions.categories.set(categories),
        |e| log::error!("category_list failed: {e}"),
    );
    actions.load_tags();
    actions.load_authors();
    listen_tag_author_changes(move || {
        actions.load_tags();
        actions.load_authors();
        actions.store.refresh_active_view();
    });
    actions
}

/// Makes a [`FileActions`] and provides it to what the current owner
/// builds next.
pub fn provide_file_actions() -> FileActions {
    let actions = use_file_actions();
    provide_context(actions);
    actions
}

/// The [`FileActions`] an ancestor provided. Read it while building.
pub fn file_actions() -> FileActions {
    use_context::<FileActions>().expect("an ancestor provides the file actions")
}

#[cfg(test)]
mod tests {
    #[test]
    fn iso_dates_look_like_javascripts() {
        let now = super::now_iso();
        assert_eq!(now.len(), 24);
        assert!(now.ends_with('Z'));
        assert_eq!(&now[4..5], "-");
        assert_eq!(&now[10..11], "T");
    }
}
