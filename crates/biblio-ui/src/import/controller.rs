//! The import queue's state and handlers: `routes/index.tsx`'s import
//! state (`handleFilesSelected`, the pipeline's open and minimized flags)
//! merged with `ProcessingPipeline.tsx`'s per-file state, its
//! `processing-progress` / `file-prepared` listeners and its handlers.

use super::state::{
    Counts, DuplicateAction, FileItem, TabKey, filter_importable, finalize_roots, find_existing_id,
    normalize_catalog_name, settled_tab, skipped_alert, status, to_process,
};
use crate::components::{FileActions, Handler, MetadataFormValues, reader};
use crate::model::category_schema::{
    default_category_id_for_schema, folder_schema, schema_for_path,
};
use crate::runtime::{Backend, backend, listen, run_service};
use crate::store::{AppState, app};
use crate::ui;
use biblio_core::{
    Library,
    commands::{
        Author, MetadataInput,
        author::{FALLBACK_AUTHOR_NAME, author_get_or_create, author_list},
        cover::cover_get,
        file::{
            create_replace::{FileCreateParams, file_create, file_get},
            delete_move::file_delete_source,
            folder_import::import_finalize,
            search_lucky_status::file_replace,
        },
        processing::{FilePreparedImport, cancel_processing, enqueue_import, prepared_cover_clear},
        tag::tag_list,
    },
};
use nsh_core::prelude::*;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    rc::Rc,
};

/// What the Library page gives the import flow.
#[derive(Clone)]
pub struct ImportProps {
    /// The category being imported into (tracked): new files default to
    /// it, and folder scans follow its schema.
    pub category_id: Rc<dyn Fn() -> Option<i64>>,
    /// The storage folder is configured (tracked). Drops are ignored and
    /// the drop overlay stays hidden without it, as v0.10.0's
    /// `storageReadyRef`.
    pub storage_ready: Rc<dyn Fn() -> bool>,
    /// The categories, tags and authors the review forms offer, and their
    /// create handlers (`useFileActions` in v0.10.0).
    pub actions: FileActions,
    /// The import committed every selected file (the page reloads).
    pub on_import_complete: Rc<dyn Fn()>,
}

/// The import flow of the Library page. `Copy`: capture it like a signal.
/// Make it with [`ImportController::new`] while building the page; it
/// lives as long as the page.
#[derive(Clone, Copy)]
pub struct ImportController {
    /// The page's owner: commits and core calls outlive the dialog.
    pub(super) owner: Owner,
    pub(super) backend: Backend,
    pub(super) app: AppState,
    pub(super) actions: FileActions,
    pub(super) category_id: Memo<Option<i64>>,
    pub(super) storage_ready: Memo<bool>,
    on_complete: Handler<()>,
    /// `pipelineOpen`.
    pub(super) open: Signal<bool>,
    /// `pipelineMinimized`.
    pub(super) minimized: Signal<bool>,
    /// `fileItems`, in the order the paths came.
    pub(super) items: Signal<Vec<FileItem>>,
    /// `selectedPathFolderRoots`.
    folder_roots: Signal<HashMap<String, String>>,
    /// `expandedIds`.
    pub(super) expanded: Signal<HashSet<String>>,
    pub(super) active_tab: Signal<TabKey>,
    /// The re-entrancy guard of the Import button.
    pub(super) importing: Signal<bool>,
    /// The Add button is scanning picked folders.
    pub(super) scanning: Signal<bool>,
    /// A file drag is over the drop target.
    pub(super) dragging: Signal<bool>,
    pub(super) counts: Memo<Counts>,
}

/// Runs one core call on the service runtime.
pub(super) async fn core<T: Send + 'static>(
    future: impl Future<Output = Result<T, String>> + Send + 'static,
) -> Result<T, String> {
    run_service(future).await.and_then(|r| r)
}

async fn resolve_fallback_author_id(
    cache: &mut Option<i64>,
    lib: &Library,
    authors: Signal<Vec<Author>>,
) -> Result<i64, String> {
    if let Some(id) = *cache {
        return Ok(id);
    }
    let author = core(author_get_or_create(
        lib.clone(),
        FALLBACK_AUTHOR_NAME.to_owned(),
    ))
    .await?;
    authors.update(|all| {
        if !all.iter().any(|a| a.id == author.id) {
            all.push(author.clone());
        }
    });
    *cache = Some(author.id);
    Ok(author.id)
}

/// `FileCreateRequest` as the commit sends it.
#[derive(Clone, Debug, Default)]
struct CreateParams {
    path: String,
    display_name: String,
    category_id: Option<i64>,
    tag_ids: Vec<i64>,
    author_ids: Vec<i64>,
    metadata: Vec<MetadataInput>,
    progress: Option<String>,
    is_favorite: Option<bool>,
    /// Base64, as the form holds it.
    cover_data: Option<String>,
    cover_mime_type: Option<String>,
    staged_cover_path: Option<String>,
    cover_removed: bool,
}

impl CreateParams {
    fn of(path: &str, v: &MetadataFormValues) -> Self {
        Self {
            path: path.to_owned(),
            display_name: v.display_name.clone(),
            category_id: v.category_id,
            tag_ids: v.tag_ids.clone(),
            author_ids: v.author_ids.clone(),
            metadata: v
                .metadata
                .iter()
                .map(|m| MetadataInput {
                    key: m.key.clone(),
                    value: m.value.clone(),
                    data_type: Some(m.data_type.clone()),
                })
                .collect(),
            progress: v.progress.clone(),
            is_favorite: None,
            cover_data: v.cover_data.clone(),
            cover_mime_type: v.cover_mime_type.clone(),
            staged_cover_path: v.staged_cover_path.clone(),
            cover_removed: v.cover_removed,
        }
    }

    /// The cover bytes and type as `fileCreate` sent them (an empty type
    /// is none).
    fn cover(&self) -> Result<(Option<Vec<u8>>, Option<String>), String> {
        use base64::Engine;
        let data = match &self.cover_data {
            Some(d) => Some(
                base64::engine::general_purpose::STANDARD
                    .decode(d)
                    .map_err(|e| e.to_string())?,
            ),
            None => None,
        };
        let mime = self.cover_mime_type.clone().filter(|m| !m.is_empty());
        Ok((data, mime))
    }

    async fn create(self, lib: Library) -> Result<(), String> {
        let (cover_data, cover_mime_type) = self.cover()?;
        core(file_create(
            lib,
            FileCreateParams {
                path: self.path,
                display_name: self.display_name,
                category_id: self.category_id,
                tag_ids: Some(self.tag_ids),
                author_ids: Some(self.author_ids),
                metadata: Some(self.metadata),
                progress: self.progress,
                is_favorite: self.is_favorite,
                cover_data,
                cover_mime_type,
                staged_cover_path: self.staged_cover_path,
            },
        ))
        .await
        .map(|_| ())
    }

    async fn replace(self, lib: Library, existing_id: i64) -> Result<(), String> {
        let (cover_data, cover_mime_type) = self.cover()?;
        core(file_replace(
            lib,
            existing_id,
            self.path,
            self.display_name,
            self.category_id,
            Some(self.tag_ids),
            Some(self.author_ids),
            Some(self.metadata),
            self.progress,
            self.is_favorite,
            cover_data,
            cover_mime_type,
            self.staged_cover_path,
        ))
        .await
        .map(|_| ())
    }

    /// `mergeReplaceParams`: every field the new file left empty takes
    /// the existing row's value, and the existing cover carries over
    /// unless the user removed it or the new file brings one.
    async fn merge_existing(mut self, lib: Library, existing_id: i64) -> Result<Self, String> {
        let existing = core(file_get(lib.clone(), existing_id)).await?;
        if self.display_name.trim().is_empty() {
            self.display_name = existing.display_name;
        }
        if self.category_id.is_none() {
            self.category_id = existing.category_id;
        }
        if self.tag_ids.is_empty() {
            self.tag_ids = existing.tags.iter().map(|t| t.id).collect();
        }
        if self.author_ids.is_empty() {
            self.author_ids = existing.authors.iter().map(|a| a.id).collect();
        }
        if self.metadata.is_empty() {
            self.metadata = existing
                .metadata
                .into_iter()
                .map(|m| MetadataInput {
                    key: m.key,
                    value: m.value,
                    data_type: Some(m.data_type),
                })
                .collect();
        }
        if self.progress.as_deref().is_none_or(|p| p.trim().is_empty()) {
            self.progress = existing.progress;
        }
        if self.is_favorite.is_none() {
            self.is_favorite = Some(existing.is_favorite);
        }
        if !self.cover_removed && self.cover_data.is_none() && self.staged_cover_path.is_none() {
            // No existing cover: the new row has none either.
            if let Ok(cover) = core(cover_get(lib, existing_id)).await {
                self.cover_data = Some(cover.data);
                self.cover_mime_type = Some(cover.mime_type);
            }
        }
        Ok(self)
    }
}

impl ImportController {
    /// Makes the import flow and starts listening to the import worker's
    /// events. Call it while building the page, under the library, the
    /// app store and the file store.
    pub fn new(props: ImportProps) -> Self {
        let items = signal(Vec::<FileItem>::new());
        let counts = computed(move || items.with(|i| Counts::of(i)));
        let this = Self {
            owner: Owner::current(),
            backend: backend(),
            app: app(),
            actions: props.actions,
            category_id: reader(props.category_id.clone()),
            storage_ready: reader(props.storage_ready.clone()),
            on_complete: Handler::new(Rc::new({
                let f = props.on_import_complete.clone();
                move |()| f()
            })),
            open: signal(false),
            minimized: signal(false),
            items,
            folder_roots: signal(HashMap::new()),
            expanded: signal(HashSet::new()),
            active_tab: signal(TabKey::Review),
            importing: signal(false),
            scanning: signal(false),
            dragging: signal(false),
            counts,
        };

        // The worker reports every path it was given; a path no item has
        // (the dialog is closed) changes nothing.
        listen("processing-progress", move |payload| {
            let (Some(path), Some(next)) = (
                payload.get("current_file").and_then(|v| v.as_str()),
                payload.get("status").and_then(|v| v.as_str()),
            ) else {
                return;
            };
            this.update_item(path, |item| {
                item.status = next.to_owned();
                // An errored item is never left checked.
                if next == status::ERROR {
                    item.selected = false;
                }
            });
        });
        listen(
            "file-prepared",
            move |payload| match serde_json::from_value::<FilePreparedImport>(payload.clone()) {
                Ok(result) => this.on_prepared(result),
                Err(error) => log::error!("Failed to read file-prepared: {error}"),
            },
        );

        // Once nothing is analyzing, show the first tab with files.
        let settle = computed(move || {
            let c = counts.get();
            (c.processing > 0, c.review, c.ready, c.failed)
        });
        effect(move || {
            let (analyzing, ..) = settle.get();
            if analyzing {
                return;
            }
            if let Some(tab) = settled_tab(&counts.get_untracked()) {
                this.active_tab.set(tab);
            }
        });
        this
    }

    fn update_item(self, path: &str, f: impl FnOnce(&mut FileItem)) {
        if !self
            .items
            .with_untracked(|i| i.iter().any(|i| i.path == path))
        {
            return;
        }
        self.items.update(|items| {
            if let Some(item) = items.iter_mut().find(|i| i.path == path) {
                f(item);
            }
        });
    }

    /// A `file-prepared` result: the form defaults to the result's
    /// category, else the one being imported into, else the first
    /// category of the schema the path suggests.
    fn on_prepared(self, result: FilePreparedImport) {
        let path = result.path.clone();
        let Some(item_path) = self
            .items
            .with_untracked(|i| i.iter().find(|i| i.path == path).map(|i| i.path.clone()))
        else {
            return;
        };
        let category = result
            .category_id
            .or_else(|| self.category_id.get_untracked())
            .or_else(|| {
                let slug = if result.source_is_directory {
                    Some(folder_schema().slug)
                } else {
                    schema_for_path(Some(&item_path)).map(|s| s.slug)
                }?;
                self.actions
                    .categories
                    .with_untracked(|c| default_category_id_for_schema(&slug, c))
            });
        let duplicate = result.duplicate_of.is_some();
        batch(|| {
            self.update_item(&path, |item| item.apply_prepared(result, category));
            if duplicate {
                self.expanded.update(|e| {
                    e.insert(path.clone());
                });
            }
        });
    }

    /// Runs `f` as a task of the page, so it outlives the dialog.
    pub(super) fn spawn_task(self, f: impl Future<Output = ()> + 'static) {
        self.owner.run(|| spawn(f));
    }

    /// `handleFilesSelected`: keeps the folder-scanned paths and the
    /// importable files (an alert names how many were skipped), appends
    /// the new ones to the queue, opens the dialog, and hands the paths to
    /// the import worker. `folder_roots` maps each scanned path to the
    /// folder the user picked; empty for files.
    pub fn files_selected(self, paths: Vec<String>, folder_roots: HashMap<String, String>) {
        let (kept, kept_roots, skipped) = filter_importable(paths, &folder_roots);
        if skipped > 0 {
            ui::alert(skipped_alert(skipped));
        }
        if kept.is_empty() {
            return;
        }
        let fresh_open = !self.open.get_untracked();
        batch(|| {
            let known: HashSet<String> = self
                .items
                .with_untracked(|i| i.iter().map(|i| i.path.clone()).collect());
            let mut seen = HashSet::new();
            let additions: Vec<FileItem> = kept
                .iter()
                .filter(|p| !known.contains(*p) && seen.insert((*p).clone()))
                .map(|p| FileItem::pending(p.clone()))
                .collect();
            if !additions.is_empty() {
                self.items.update(|i| i.extend(additions));
            }
            if !kept_roots.is_empty() {
                let roots = kept_roots.clone();
                self.folder_roots.update(|r| r.extend(roots));
            }
            self.minimized.set(false);
            self.open.set(true);
            // A fresh open clears the guard; files added while an import
            // runs leave it set.
            if fresh_open {
                self.importing.set(false);
            }
        });
        let category_id = self.category_id.get_untracked();
        let enqueued = self
            .backend
            .call(move |lib| enqueue_import(lib, kept, Some(kept_roots), category_id));
        self.spawn_task(async move {
            if let Err(error) = enqueued.await {
                log::error!("enqueue_import failed: {error}");
            }
        });
    }

    /// The dialog is open (minimized or not).
    pub fn is_open(self) -> bool {
        self.open.get()
    }

    /// `onPipelineOpenChange(false)`: closes the dialog, drops the queue,
    /// stops the analysis still queued and the covers it staged.
    pub fn close(self) {
        batch(|| {
            self.open.set(false);
            self.minimized.set(false);
            self.items.set(Vec::new());
            self.folder_roots.set(HashMap::new());
            self.expanded.set(HashSet::new());
        });
        let lib = self.backend.library();
        self.spawn_task(async move {
            let _ = run_service(cancel_processing(lib.clone())).await;
            let _ = run_service(prepared_cover_clear(lib)).await;
        });
    }

    /// Collapses the dialog into the corner pill; the analysis goes on.
    pub fn minimize(self) {
        self.minimized.set(true);
    }

    /// Opens the dialog from the pill.
    pub fn expand(self) {
        self.minimized.set(false);
    }

    /// `handleCancelAnalysis`: stops the analysis and closes the dialog.
    pub(super) fn cancel_analysis(self) {
        self.close();
    }

    pub(super) fn toggle_expand(self, path: &str) {
        self.expanded.update(|e| {
            if !e.remove(path) {
                e.insert(path.to_owned());
            }
        });
    }

    pub(super) fn toggle_selected(self, path: &str) {
        self.update_item(path, |item| item.selected = !item.selected);
    }

    /// `handleToggleAllInTab`: Failed files are never selected again.
    pub(super) fn toggle_all_in_tab(self, tab: TabKey, value: bool) {
        if tab == TabKey::Failed {
            return;
        }
        self.items.update(|items| {
            for item in items.iter_mut().filter(|i| i.bucket() == tab.bucket()) {
                item.selected = value;
            }
        });
    }

    /// `handleFormChange`.
    pub(super) fn form_change(self, path: &str, values: MetadataFormValues) {
        self.update_item(path, |item| {
            item.form_values = values;
            item.user_edited = true;
        });
    }

    pub(super) fn set_duplicate_action(self, path: &str, action: DuplicateAction) {
        self.update_item(path, |item| item.duplicate_action = Some(action));
    }

    pub(super) fn dismiss_suggested_tag(self, path: &str, name: &str) {
        self.update_item(path, |item| item.suggested_tags.retain(|t| t != name));
    }

    pub(super) fn dismiss_suggested_author(self, path: &str, name: &str) {
        self.update_item(path, |item| item.suggested_authors.retain(|a| a != name));
    }

    async fn ensure_fallback_author(self) -> Result<Author, String> {
        let key = normalize_catalog_name(FALLBACK_AUTHOR_NAME);
        if let Some(existing) = self.actions.authors.with_untracked(|all| {
            all.iter()
                .find(|a| normalize_catalog_name(&a.name) == key)
                .cloned()
        }) {
            return Ok(existing);
        }
        let lib = self.backend.library();
        let author = core(author_get_or_create(lib, FALLBACK_AUTHOR_NAME.to_owned())).await?;
        self.actions.authors.update(|all| {
            if !all.iter().any(|a| a.id == author.id) {
                all.push(author.clone());
            }
        });
        Ok(author)
    }

    /// Assigns the fallback author (`佚名`) to every analyzed item that
    /// still lacks an author.
    pub(super) fn assign_fallback_author_to_missing(self) {
        self.spawn_task(async move {
            let author = match self.ensure_fallback_author().await {
                Ok(a) => a,
                Err(error) => {
                    log::error!("Failed to resolve fallback author: {error}");
                    ui::alert(format!("Failed to resolve fallback author: {error}"));
                    return;
                }
            };
            self.items.update(|items| {
                for item in items.iter_mut() {
                    if item.needs_author() {
                        item.user_edited = true;
                        if !item.form_values.author_ids.contains(&author.id) {
                            item.form_values.author_ids.push(author.id);
                        }
                    }
                }
            });
        });
    }

    /// Assigns the fallback author (`佚名`) to one item in the Review queue.
    pub(super) fn assign_fallback_author_to_item(self, path: String) {
        self.spawn_task(async move {
            let author = match self.ensure_fallback_author().await {
                Ok(a) => a,
                Err(error) => {
                    log::error!("Failed to resolve fallback author: {error}");
                    ui::alert(format!("Failed to resolve fallback author: {error}"));
                    return;
                }
            };
            self.update_item(&path, |item| {
                item.user_edited = true;
                if !item.form_values.author_ids.contains(&author.id) {
                    item.form_values.author_ids.push(author.id);
                }
            });
        });
    }

    /// `handleApproveSuggestedTag`: reuses a tag of the same name, else
    /// creates it (on `TAG_EXISTS`, finds it in a fresh list), then adds
    /// it to the file.
    pub(super) fn approve_suggested_tag(self, path: String, name: String) {
        let actions = self.actions;
        let existing = actions.tags.with_untracked(|tags| {
            find_existing_id(&name, tags.iter().map(|t| (t.id, t.name.as_str())))
        });
        let lib = self.backend.library();
        self.spawn_task(async move {
            let id = match existing {
                Some(id) => id,
                None => match actions.handle_tag_create(name.clone()).await {
                    Ok(tag) => tag.id,
                    Err(error) => {
                        let mut found = None;
                        if error.contains("TAG_EXISTS") {
                            match core(tag_list(lib, Some(true), None, None, None)).await {
                                Ok(fresh) => {
                                    found = find_existing_id(
                                        &name,
                                        fresh.tags.iter().map(|t| (t.id, t.name.as_str())),
                                    )
                                }
                                Err(e) => log::error!("Failed to refetch tags: {e}"),
                            }
                        }
                        match found {
                            Some(id) => id,
                            None => {
                                log::error!("Failed to adopt tag: {error}");
                                return;
                            }
                        }
                    }
                },
            };
            self.update_item(&path, |item| {
                item.suggested_tags.retain(|t| *t != name);
                if !item.form_values.tag_ids.contains(&id) {
                    item.form_values.tag_ids.push(id);
                }
            });
        });
    }

    /// `handleApproveSuggestedAuthor`: as for tags, and the author goes
    /// to every file suggesting the same name.
    pub(super) fn approve_suggested_author(self, path: String, name: String) {
        let key = normalize_catalog_name(&name);
        if key.is_empty() {
            return;
        }
        let actions = self.actions;
        let existing = actions.authors.with_untracked(|authors| {
            find_existing_id(&name, authors.iter().map(|a| (a.id, a.name.as_str())))
        });
        let lib = self.backend.library();
        self.spawn_task(async move {
            let id = match existing {
                Some(id) => id,
                None => match actions.handle_author_create(name.clone()).await {
                    Ok(author) => author.id,
                    Err(error) => {
                        let mut found = None;
                        if error.contains("AUTHOR_EXISTS") {
                            match core(author_list(lib, Some(true), None, None, None)).await {
                                Ok(fresh) => {
                                    found = find_existing_id(
                                        &name,
                                        fresh.authors.iter().map(|a| (a.id, a.name.as_str())),
                                    )
                                }
                                Err(e) => log::error!("Failed to refetch authors: {e}"),
                            }
                        }
                        match found {
                            Some(id) => id,
                            None => {
                                log::error!("Failed to adopt author: {error}");
                                return;
                            }
                        }
                    }
                },
            };
            self.items.update(|items| {
                for item in items.iter_mut() {
                    let hinted = item
                        .suggested_authors
                        .iter()
                        .any(|n| normalize_catalog_name(n) == key);
                    if item.path != path && !hinted {
                        continue;
                    }
                    item.user_edited = true;
                    item.suggested_authors
                        .retain(|n| normalize_catalog_name(n) != key);
                    if !item.form_values.author_ids.contains(&id) {
                        item.form_values.author_ids.push(id);
                    }
                }
            });
        });
    }

    /// `handleImport`: stops the queued analysis, then commits each
    /// selected file in order (Delete moves the source to the Trash,
    /// Replace merges the existing row in first). With no error it tidies
    /// the picked folders, closes the dialog and reports completion;
    /// otherwise the failed files move to Failed and an alert lists them.
    pub(super) fn import(self) {
        if self.importing.get_untracked() {
            return;
        }
        let items = self.items.get_untracked();
        let Some(to_process) = to_process(&items) else {
            return;
        };
        if to_process.is_empty() {
            return;
        }
        let analyzing = items.iter().any(FileItem::in_flight);
        let roots = self.folder_roots.get_untracked();
        let lib = self.backend.library();
        self.importing.set(true);
        self.spawn_task(async move {
            if analyzing {
                if let Err(error) = run_service(cancel_processing(lib.clone())).await {
                    log::error!("Failed to cancel queued analysis: {error}");
                }
            }
            let mut errors = Vec::new();
            let mut fallback_author_id: Option<i64> = None;
            for item in &to_process {
                if item.duplicate_action == Some(DuplicateAction::Delete) {
                    if let Err(error) = core(file_delete_source(item.path.clone())).await {
                        log::error!("Failed to delete source {}: {error}", item.file_name);
                        errors.push(format!("{} (delete): {error}", item.file_name));
                    }
                    continue;
                }
                let params = CreateParams::of(&item.path, &item.form_values);
                let existing = item
                    .duplicate_of()
                    .filter(|_| item.duplicate_action == Some(DuplicateAction::Replace))
                    .map(|d| d.existing_file_id);
                let prepared_params = match existing {
                    Some(id) => params.merge_existing(lib.clone(), id).await,
                    None => Ok(params),
                };
                let result = match prepared_params {
                    Ok(mut p) => {
                        let fallback_res = if p.author_ids.is_empty() {
                            resolve_fallback_author_id(
                                &mut fallback_author_id,
                                &lib,
                                self.actions.authors,
                            )
                            .await
                            .map(|fid| p.author_ids.push(fid))
                        } else {
                            Ok(())
                        };
                        match fallback_res {
                            Ok(()) => match existing {
                                Some(id) => p.replace(lib.clone(), id).await,
                                None => p.create(lib.clone()).await,
                            },
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    log::error!("Failed to import {}: {error}", item.file_name);
                    errors.push(format!("{}: {error}", item.file_name));
                    self.update_item(&item.path, |f| {
                        f.status = status::ERROR.to_owned();
                        f.error = Some(error.clone());
                        f.selected = false;
                    });
                }
            }
            if errors.is_empty() {
                for (root, had_folder_imports) in finalize_roots(&to_process, &roots) {
                    let shown = root.clone();
                    if let Err(error) =
                        core(import_finalize(lib.clone(), root, had_folder_imports)).await
                    {
                        log::error!("Import finalize failed for {shown}: {error}");
                    }
                }
                self.close();
                self.on_complete.call(());
            } else {
                ui::alert(format!(
                    "Some files failed to import:\n{}",
                    errors.join("\n")
                ));
            }
            self.importing.set(false);
        });
    }
}
