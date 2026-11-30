use crate::{
    admin,
    app::{App, Page, run_service},
    ui::*,
};
use biblio_core::{
    commands::{Category, category::category_list, settings},
    imports::{
        EntryTarget,
        batches::{AnalysisState, Attempt, BatchAction, BatchId, ItemId},
    },
};
use nsh_core::prelude::*;
use std::{path::PathBuf, rc::Rc, sync::Arc};

pub(super) enum SourceAction {
    Files,
    Folders,
    Drop(Vec<PathBuf>, Option<String>),
    OpenImport,
}

type Picker = Arc<dyn Fn(bool) -> Option<Vec<PathBuf>> + Send + Sync>;
type BeforeCompletion = Arc<dyn Fn(&[PathBuf]) + Send + Sync>;

/// Platform boundaries used by the desktop harness.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct ImportOptions {
    pub pick_sources: Option<Picker>,
    pub before_completion: Option<BeforeCompletion>,
    pub vndb_endpoint: Option<String>,
    #[cfg(feature = "native-import-acceptance")]
    pub acceptance: Option<biblio_core::imports::acceptance::NativeImportAcceptance>,
}

#[derive(Clone, Copy)]
pub struct State {
    pub changes: Signal<u64>,
    pub sequence: Stored<u64>,
    pub setup: Signal<bool>,
    pub returning: Signal<bool>,
    pub focus_add: Stored<bool>,
    pub error: Signal<String>,
    pub checking: Signal<bool>,
    pub options: Stored<ImportOptions>,
    pub category: Signal<Option<i64>>,
    pub pinned_batch: Signal<Option<BatchId>>,
    pub(super) submitted: Stored<std::collections::HashMap<BatchId, u64>>,
    transfer: Signal<Option<Transfer>>,
    pub selected: Signal<std::collections::HashMap<BatchId, ItemId>>,
    configuration: Signal<Option<Rc<Configuration>>>,
    opened_target: Stored<Option<(u64, EntryTarget)>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Transfer {
    from: Attempt,
    to: i64,
    intent: u64,
}

struct Configuration {
    category: Option<i64>,
    revision: u64,
    categories: Vec<Category>,
    storage: Option<String>,
    writable: bool,
    target: Result<EntryTarget, String>,
}

impl State {
    pub fn new(changes: Signal<u64>, options: ImportOptions) -> Self {
        Self {
            changes,
            sequence: stored(0),
            setup: signal(false),
            returning: signal(false),
            focus_add: stored(false),
            error: signal(String::new()),
            checking: signal(false),
            options: stored(options),
            category: signal(None),
            pinned_batch: signal(None),
            submitted: stored(Default::default()),
            transfer: signal(None),
            selected: signal(Default::default()),
            configuration: signal_with(None, SignalEquals::Never),
            opened_target: stored(None),
        }
    }

    pub fn track_configuration(self, app: App) {
        let category = computed(move || self.target_category(app));
        effect(move || {
            let category = category.get();
            let revision = app.revision.get();
            let db = app.db();
            let task = run_service(async move {
                let categories = category_list(db.clone()).await?;
                let storage = settings::storage_get_path(db.clone())
                    .await?
                    .filter(|p| !p.is_empty());
                let target = match category {
                    Some(id) => db.imports().capture_target(id).await,
                    None => Err("Choose a category".into()),
                };
                let writable = match (&target, &storage) {
                    (Ok(_), _) => true,
                    (Err(_), Some(path)) => settings::probe_storage_path(path.into()).await.is_ok(),
                    _ => false,
                };
                Ok::<_, String>(Configuration {
                    category,
                    revision,
                    categories,
                    storage,
                    writable,
                    target,
                })
            });
            let abort = task.abort_handle();
            cleanup(move || abort.abort());
            spawn(async move {
                let result = task.await;
                if category != untracked(|| self.target_category(app))
                    || revision != app.revision.get_untracked()
                {
                    return;
                }
                match result {
                    Ok(Ok(config)) => self.configuration.set(Some(Rc::new(config))),
                    Ok(Err(error)) => self.error.set(error),
                    Err(_) => {}
                }
            });
        });
    }

    pub fn track_transfer(self, app: App) {
        effect(move || {
            let Some(transfer) = self.transfer.get() else {
                return;
            };
            self.changes.get();
            untracked(|| {
                if !self.current(transfer.intent) {
                    self.transfer.set(None);
                    return;
                }
                let imports = app.db().imports();
                if let Some(id) = imports.latest_batch(transfer.to)
                    && imports.snapshot(id).is_some_and(|batch| {
                        batch
                            .items
                            .iter()
                            .any(|item| item.attempt.item == transfer.from.item)
                    })
                {
                    self.transfer.set(None);
                    self.selected.update(|selected| {
                        selected.insert(id, transfer.from.item);
                    });
                    choose_batch(app, transfer.to, None);
                } else if !imports.snapshot(transfer.from.batch).is_some_and(|batch| {
                    batch.items.iter().any(|item| {
                        item.attempt == transfer.from && item.state == AnalysisState::Transferring
                    })
                }) {
                    self.transfer.set(None);
                }
            });
        });
    }

    pub fn next_intent(self) -> u64 {
        self.sequence.with(|serial| {
            *serial += 1;
            *serial
        })
    }

    pub(crate) fn intent(self) -> u64 {
        self.sequence.get()
    }

    pub(crate) fn current(self, intent: u64) -> bool {
        self.intent() == intent
    }

    fn target_category(self, app: App) -> Option<i64> {
        if app.page.get() == Page::Import {
            self.category.get()
        } else {
            app.category.get()
        }
    }

    pub(super) fn batch(self, app: App) -> Option<BatchId> {
        self.changes.get();
        let category = self.category.get()?;
        let imports = app.db().imports();
        self.pinned_batch
            .get()
            .filter(|id| imports.snapshot(*id).is_some())
            .or_else(|| imports.latest_batch(category))
    }

    fn target(self, app: App) -> Option<Result<EntryTarget, String>> {
        let category = untracked(|| self.target_category(app))?;
        let revision = app.revision.get_untracked();
        if let Some(target) = self.opened_target.with(|opened| {
            opened
                .as_ref()
                .filter(|(version, target)| *version == revision && target.category() == category)
                .map(|(_, target)| target.clone())
        }) {
            return Some(Ok(target));
        }
        self.configuration.with_untracked(|config| {
            config
                .as_ref()
                .filter(|c| c.category == Some(category) && c.revision == revision)
                .map(|c| c.target.clone())
        })
    }
}

pub(super) fn choose_batch(app: App, category: i64, pinned: Option<BatchId>) {
    let state = app.import_entry;
    state.next_intent();
    state.error.set(String::new());
    state.checking.set(false);
    state.category.set(Some(category));
    state.pinned_batch.set(pinned);
    if app.page.get_untracked() != Page::Import {
        app.navigate(Page::Import);
    }
}

pub(super) fn transfer(app: App, from: Attempt, to: i64) {
    let state = app.import_entry;
    let intent = state.next_intent();
    state.error.set(String::new());
    let imports = app.db().imports();
    let task = run_service(async move {
        imports
            .action(from.batch, BatchAction::Transfer(from.item, to))
            .await
    });
    app.owner.run(|| {
        spawn(async move {
            let result = task
                .await
                .map_err(|e| e.to_string())
                .and_then(|result| result);
            if state.current(intent) {
                match result {
                    Ok(()) => state.transfer.set(Some(Transfer { from, to, intent })),
                    Err(error) => state.error.set(error),
                }
            }
        })
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AddAvailability {
    Checking,
    NeedsSetup,
    Ready,
}

pub fn add_menu(app: App) -> AnyElement {
    let available = computed(move || {
        let current = app.category.get();
        if current.is_none() {
            return AddAvailability::NeedsSetup;
        }
        let revision = app.revision.get();
        app.import_entry.configuration.with(|config| {
            match config
                .as_ref()
                .filter(|c| c.category == current && c.revision == revision)
            {
                Some(config) if config.target.is_ok() => AddAvailability::Ready,
                Some(_) => AddAvailability::NeedsSetup,
                None => AddAvailability::Checking,
            }
        })
    });
    dynamic(move || {
        let availability = available.get();
        if availability == AddAvailability::Ready {
            let focus = element_ref();
            if app
                .import_entry
                .focus_add
                .with(|pending| std::mem::take(pending))
            {
                spawn(async move {
                    focus.focus();
                });
            }
            menu(
                primary_trigger("Add", Icon::Plus)
                    .element_ref(&focus)
                    .label("Add files"),
            )
            .child(menu_item("Choose files…", None, move || {
                begin_import(app, SourceAction::Files)
            }))
            .child(menu_item("Choose folders…", None, move || {
                begin_import(app, SourceAction::Folders)
            }))
            .into_element()
        } else {
            control(
                "Add",
                Variant::Default,
                ButtonSize::Md,
                Some(Icon::Plus),
                move || begin_import(app, SourceAction::OpenImport),
            )
            .accessibility_label("Add files")
            .disabled(availability == AddAvailability::Checking)
            .into_element()
        }
    })
    .into_element()
}

pub fn open(app: App) {
    begin_import(app, SourceAction::OpenImport)
}

pub fn drop_urls(app: App, urls: &[String]) {
    let mut paths = Vec::new();
    let mut unreadable = Vec::new();
    for uri in urls {
        match dropped_file_path(uri) {
            Some(path) => paths.push(path),
            None => unreadable.push(uri.as_str()),
        }
    }
    let warning =
        (!unreadable.is_empty()).then(|| format!("Cannot read source · {}", unreadable.join(", ")));
    if !paths.is_empty() {
        begin_import(app, SourceAction::Drop(paths, warning));
    } else if let Some(warning) = warning {
        app.import_entry.error.set(warning);
    }
}

fn dropped_file_path(uri: &str) -> Option<PathBuf> {
    let url = url::Url::parse(uri).ok()?;
    let path = url.to_file_path().ok()?;
    #[cfg(target_os = "macos")]
    if url.path().starts_with("/.file/id=") {
        use objc2_foundation::{NSString, NSURL};

        // Finder can put a file reference URL on the drag pasteboard.
        let resolved = NSURL::URLWithString(&NSString::from_str(url.as_str()))?.filePathURL()?;
        let uri = resolved.absoluteString()?.to_string();
        return url::Url::parse(&uri).ok()?.to_file_path().ok();
    }
    Some(path)
}

pub(super) fn begin_import(app: App, action: SourceAction) {
    let state = app.import_entry;
    let intent = state.next_intent();
    state.error.set(String::new());
    state.checking.set(false);
    let Some(category) = untracked(|| state.target_category(app)) else {
        show_setup(app, "Choose a target category, then add the sources again.");
        return;
    };
    if let SourceAction::Drop(paths, warning) = action {
        match state.target(app) {
            Some(Ok(target)) => register(app, intent, target, paths, warning, false),
            Some(Err(reason)) => show_setup(
                app,
                &format!("{} Add the sources again.", explanation(&reason)),
            ),
            None => state.error.set(
                "Checking the import configuration. Add the sources again when it is ready.".into(),
            ),
        }
        return;
    }

    let imports = app.db().imports();
    let revision = app.revision.get_untracked();
    let from_shelf = app.page.get_untracked() == Page::Library;
    let task = run_service(async move { imports.capture_target(category).await });
    app.owner.run(|| {
        spawn(async move {
            let target = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            if !state.current(intent) {
                return;
            }
            let target = match target {
                Ok(target) => target,
                Err(reason) => {
                    show_setup(app, explanation(&reason));
                    return;
                }
            };
            let folders = match action {
                SourceAction::OpenImport => {
                    state
                        .opened_target
                        .with(|opened| *opened = Some((revision, target)));
                    if app.page.get_untracked() != Page::Import {
                        choose_batch(app, category, None);
                    }
                    return;
                }
                SourceAction::Folders => true,
                SourceAction::Files => false,
                SourceAction::Drop(..) => unreachable!(),
            };
            let pick = state.options.with(|options| options.pick_sources.clone());
            let paths = match pick {
                Some(pick) => pick(folders),
                None if folders => rfd::FileDialog::new().pick_folders(),
                None => rfd::FileDialog::new().pick_files(),
            };
            if let Some(paths) = paths.filter(|p| !p.is_empty()) {
                register(app, intent, target, paths, None, from_shelf);
            }
        })
    });
}

fn register(
    app: App,
    intent: u64,
    target: EntryTarget,
    paths: Vec<PathBuf>,
    warning: Option<String>,
    from_shelf_picker: bool,
) {
    let state = app.import_entry;
    if !state.current(intent) {
        return;
    }
    let imports = app.db().imports();
    let before = state
        .options
        .with(|options| options.before_completion.clone());
    let fixture_paths = before.as_ref().map(|_| paths.clone());
    let category = target.category();
    let ticket = imports.register(target, paths);
    let show_batch = move || {
        let pinned = state.pinned_batch.get_untracked();
        if app.page.get_untracked() != Page::Import
            || state.category.get_untracked() != Some(category)
            || pinned.is_some_and(|pinned| Some(pinned) != app.db().imports().active_batch(category))
        {
            choose_batch(app, category, None);
        }
        state.checking.set(true);
    };
    let (ready, validated) = if from_shelf_picker {
        state.checking.set(true);
        let (send, receive) = tokio::sync::oneshot::channel();
        (Some(send), Some(receive))
    } else {
        show_batch();
        (None, None)
    };
    let intent = state.intent();
    let task = run_service(async move {
        let checked = imports
            .validate_with_target_ready(&ticket, move || {
                if let Some(ready) = ready {
                    let _ = ready.send(());
                }
            })
            .await;
        if let Some((before, paths)) = before.zip(fixture_paths) {
            if let Err(e) = tokio::task::spawn_blocking(move || before(&paths)).await {
                imports.cancel_gesture(&ticket);
                return Err(e.to_string());
            }
        }
        imports.complete_validation(ticket, checked)
    });
    app.owner.run(|| {
        spawn(async move {
            let mut intent = intent;
            if let Some(validated) = validated
                && validated.await.is_ok()
                && state.current(intent)
            {
                show_batch();
                intent = state.intent();
            }
            let result = task.await.map_err(|e| e.to_string()).and_then(|r| r);
            if result.is_ok() {
                state.changes.update(|n| *n += 1);
            }
            if !state.current(intent) {
                return;
            }
            state.checking.set(false);
            match result {
                Ok(_) => {
                    if let Some(warning) = warning {
                        state.error.set(warning);
                    }
                }
                Err(reason) => {
                    app.refresh();
                    state
                        .error
                        .set(format!("{} Add the sources again.", explanation(&reason)));
                }
            }
        })
    });
}

fn explanation(reason: &str) -> &str {
    match reason {
        "IMPORT_STORAGE_UNCONFIGURED" => "Choose a writable storage folder in Settings.",
        "IMPORT_CATEGORY_UNAVAILABLE" | "IMPORT_RULES_CHANGED" | "IMPORT_GESTURE_SETTLED" => {
            "The target category or its schema changed. Check the target category."
        }
        "STORAGE_ROOT_CHANGED" | "IMPORT_TARGET_CHANGED" => {
            "The storage folder or its volume changed. Check the storage folder in Settings."
        }
        _ => reason,
    }
}

fn show_setup(app: App, feedback: &str) {
    app.navigate(Page::Library);
    app.import_entry.setup.set(true);
    app.import_entry.error.set(feedback.to_owned());
}

fn open_settings(app: App) {
    app.navigate(Page::Settings);
    app.import_entry.returning.set(true);
}

pub fn return_from_settings(app: App) {
    app.refresh();
    app.navigate(Page::Library);
    app.import_entry
        .setup
        .set(app.category.get_untracked().is_none());
    app.import_entry.focus_add.with(|pending| *pending = true);
}

pub fn feedback(app: App) -> AnyElement {
    dynamic(move || {
        let message = app.import_entry.error.get();
        if app.import_entry.checking.get() {
            caption("Checking sources…").into_element()
        } else if message.is_empty() {
            view().into_element()
        } else {
            notice(message).into_element()
        }
    })
    .into_element()
}

pub fn setup(app: App, empty_library: bool) -> AnyElement {
    let create = signal(false);
    let config = dynamic(move || {
        let Some(config) = app.import_entry.configuration.get() else {
            return caption("Checking import settings…").into_element();
        };
        let category = app.category.get();
        let selected = config.categories.iter().find(|c| Some(c.id) == category);
        let category_label = match selected {
            Some(category) => &category.name,
            None if config.categories.is_empty() => "No categories yet",
            None => "Choose an existing category or create a shelf.",
        };
        let storage_label = match (&config.storage, config.writable) {
            (None, _) => "No folder selected".into(),
            (Some(path), true) => path.clone(),
            (Some(path), false) => format!("Storage folder unavailable · {path}"),
        };
        let writable = config.writable;
        let mut categories = wrap().justify_end().gap_2();
        if !config.categories.is_empty() {
            categories = categories.child(select(
                "Category",
                config
                    .categories
                    .iter()
                    .map(|c| (c.id.to_string(), c.name.clone()))
                    .collect(),
                move || app.category.get().map(|id| id.to_string()),
                move |value| {
                    if let Ok(id) = value.parse() {
                        choose_category(app, id, writable);
                    }
                },
            ));
        }
        categories = categories.child(control(
            "New category",
            if config.writable && selected.is_none() {
                Variant::Primary
            } else {
                Variant::Default
            },
            ButtonSize::Md,
            Some(Icon::Plus),
            move || create.set(true),
        ));
        view()
            .gap_2()
            .child(setup_row(
                "Storage folder",
                storage_label,
                control(
                    if config.writable {
                        "Change storage folder…"
                    } else {
                        "Choose storage folder…"
                    },
                    if config.writable {
                        Variant::Default
                    } else {
                        Variant::Primary
                    },
                    ButtonSize::Md,
                    None,
                    move || open_settings(app),
                ),
            ))
            .child(setup_row("Category", category_label.to_owned(), categories))
            .into_element()
    });
    let dialog = admin::new_import_category(app, create, move |id| {
        let writable = app
            .import_entry
            .configuration
            .get_untracked()
            .is_some_and(|c| c.writable);
        choose_category(app, id, writable);
    });
    page_scroll(
        740.,
        view()
            .items_center()
            .gap_4()
            .pt_5()
            .child(empty_intro(
                if empty_library {
                    "Your library is empty"
                } else {
                    "Set up import"
                },
                "Choose where to store your files and which category to import them into.",
            ))
            .child(view().w_full().max_w(px(560.)).child(config))
            .child(dialog),
    )
    .into_element()
}

fn setup_row(title: &str, value: String, action: impl IntoElement) -> View {
    wrap()
        .justify_between()
        .gap_x(px(16.))
        .child(
            view()
                .flex_1()
                .min_w(px(176.))
                .gap_1()
                .child(label(title.to_owned()))
                .child(
                    view()
                        .tooltip(hint(value.clone()))
                        .child(caption(value).number_of_lines(2).selectable(true)),
                ),
        )
        .child(action)
}

fn choose_category(app: App, category: i64, writable: bool) {
    app.open_shelf(Some(category));
    app.import_entry.setup.set(!writable);
    app.import_entry.focus_add.with(|pending| *pending = true);
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::dropped_file_path;
    use objc2_foundation::{NSString, NSURL};

    #[test]
    fn dropped_finder_file_reference_resolves_to_the_local_path() {
        let fixture = tempfile::tempdir().unwrap();
        let file = fixture.path().canonicalize().unwrap().join("雨の庭 #1.txt");
        std::fs::write(&file, "Indigo Orchard").unwrap();
        let url = NSURL::fileURLWithPath(&NSString::from_str(file.to_str().unwrap()));
        let reference = url
            .fileReferenceURL()
            .unwrap()
            .absoluteString()
            .unwrap()
            .to_string();

        assert!(reference.starts_with("file:///.file/id="));
        assert_eq!(
            dropped_file_path(&reference).as_deref(),
            Some(file.as_path())
        );

        std::fs::remove_file(&file).unwrap();
        assert_eq!(dropped_file_path(&reference), None);
    }
}
