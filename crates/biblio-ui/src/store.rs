//! App-wide state: v0.10.0's `appStore` (categories, the selected
//! category, whether Settings is open) and the route the TanStack router
//! held. One store per window, made by the root.

use crate::runtime::{Backend, backend, run_service};
use biblio_core::{
    Library,
    commands::{
        Category,
        category::{category_list, category_view_config_set},
        settings::{settings_get, settings_set},
    },
};
use nsh_core::prelude::*;
use std::{
    future::Future,
    sync::{Arc, Mutex},
};

/// The `app_settings` key for persisting Privacy Mode.
pub const PRIVACY_MODE_KEY: &str = "privacy_mode";

enum WriterMsg {
    Flush,
    Drain(std::sync::mpsc::Sender<()>),
}

async fn flush_pending<T, F, Fut>(pending: &Mutex<Option<T>>, write_one: &mut F)
where
    F: FnMut(T) -> Fut,
    Fut: Future<Output = ()>,
{
    loop {
        let next = pending.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(value) = next else { break };
        write_one(value).await;
    }
}

/// Single-flight worker that serializes writes and coalesces queued updates to the latest value.
struct CoalescingWriter<T: Send + 'static> {
    tx: tokio::sync::mpsc::UnboundedSender<WriterMsg>,
    pending: Arc<Mutex<Option<T>>>,
}

impl<T: Send + 'static> CoalescingWriter<T> {
    fn new<F, Fut>(mut write_one: F) -> Self
    where
        F: FnMut(T) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let pending = Arc::new(Mutex::new(None));
        let worker_pending = Arc::clone(&pending);
        let _worker = run_service(async move {
            while let Some(msg) = rx.recv().await {
                match msg {
                    WriterMsg::Flush => flush_pending(&worker_pending, &mut write_one).await,
                    WriterMsg::Drain(reply) => {
                        flush_pending(&worker_pending, &mut write_one).await;
                        drop(write_one);
                        let _ = reply.send(());
                        return;
                    }
                }
            }
        });
        Self { tx, pending }
    }

    fn push(&self, value: T) {
        let was_empty = {
            let mut guard = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            let was_empty = guard.is_none();
            *guard = Some(value);
            was_empty
        };
        if was_empty {
            let _ = self.tx.send(WriterMsg::Flush);
        }
    }
}

impl<T: Send + 'static> Drop for CoalescingWriter<T> {
    fn drop(&mut self) {
        let (tx, rx) = std::sync::mpsc::channel();
        if self.tx.send(WriterMsg::Drain(tx)).is_ok() {
            let _ = rx.recv();
        }
    }
}

/// The pages of the sidebar (v0.10.0's routes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Route {
    /// `/`: the library of the selected category.
    Library,
    Tags,
    Authors,
    Cleanup,
    Prompts,
}

/// The window's state. `Copy`: views capture it as they do a signal.
#[derive(Clone, Copy)]
pub struct AppState {
    pub categories: Signal<Vec<Category>>,
    pub selected_category_id: Signal<Option<i64>>,
    pub settings_open: Signal<bool>,
    pub route: Signal<Route>,
    /// Bumped by every sidebar navigation, so following a link to the
    /// current page opens it afresh, as a router link did.
    pub visit: Signal<u64>,
    /// Whether `categories` has loaded once (the Library's "No categories
    /// yet" waits for it).
    pub categories_loaded: Signal<bool>,
    /// Whether Privacy Mode is enabled (hides real grid card contents behind placeholders).
    pub privacy_mode: Signal<bool>,
    /// Whether `privacy_mode` has loaded once from settings.
    pub privacy_mode_loaded: Signal<bool>,
    privacy_mode_version: Signal<u64>,
    privacy_mode_writer: Stored<CoalescingWriter<(Library, bool)>>,
    /// Persists the categories' remembered views (every category's, so a
    /// coalesced write never drops another category's change).
    view_writer: Stored<CoalescingWriter<(Library, Vec<(i64, Option<String>)>)>>,
    owner: Owner,
    backend: Backend,
}

impl AppState {
    /// Makes the store; read the library from context, so call it while
    /// building under [`crate::runtime::with_library`].
    pub fn new() -> Self {
        Self {
            categories: signal_with(Vec::new(), SignalEquals::Never),
            selected_category_id: signal(None),
            settings_open: signal(false),
            route: signal(Route::Library),
            visit: signal(0),
            categories_loaded: signal(false),
            privacy_mode: signal(false),
            privacy_mode_loaded: signal(false),
            privacy_mode_version: signal(0),
            privacy_mode_writer: stored(CoalescingWriter::new(
                |(lib, enabled): (Library, bool)| async move {
                    let value = if enabled { "true" } else { "false" };
                    if let Err(error) =
                        settings_set(lib, PRIVACY_MODE_KEY.into(), value.into()).await
                    {
                        log::error!("settings_set({PRIVACY_MODE_KEY}) failed: {error}");
                    }
                },
            )),
            view_writer: stored(CoalescingWriter::new(
                |(lib, views): (Library, Vec<(i64, Option<String>)>)| async move {
                    for (id, view_config) in views {
                        if let Err(error) =
                            category_view_config_set(lib.clone(), id, view_config).await
                        {
                            log::error!("category_view_config_set({id}) failed: {error}");
                        }
                    }
                },
            )),
            owner: Owner::current(),
            backend: backend(),
        }
    }

    /// Loads the persisted `privacy_mode` setting into state.
    pub fn load_privacy_mode(self) {
        let version = self.privacy_mode_version.get_untracked();
        self.owner.run(|| {
            self.backend.run(
                |lib| settings_get(lib, PRIVACY_MODE_KEY.into()),
                move |value: Option<String>| {
                    batch(|| {
                        if self.privacy_mode_version.get_untracked() == version {
                            self.privacy_mode.set(value.as_deref() == Some("true"));
                        }
                        self.privacy_mode_loaded.set(true);
                    });
                },
                move |error| {
                    log::warn!("settings_get({PRIVACY_MODE_KEY}) failed: {error}");
                    self.privacy_mode_loaded.set(true);
                },
            );
        });
    }

    /// Updates and persists `privacy_mode`.
    pub fn set_privacy_mode(self, enabled: bool) {
        batch(|| {
            self.privacy_mode_version.update(|v| *v += 1);
            self.privacy_mode.set(enabled);
            self.privacy_mode_loaded.set(true);
        });
        let lib = self.backend.library();
        self.privacy_mode_writer
            .with(|writer| writer.push((lib, enabled)));
    }

    /// Remembers `view_config` as the view category `id` opens in, in the
    /// list now and in the library.
    pub fn remember_view(self, id: i64, view_config: Option<String>) {
        let changed = self.categories.with_untracked(|all| {
            all.iter()
                .any(|c| c.id == id && c.view_config != view_config)
        });
        if !changed {
            return;
        }
        self.categories.update(|all| {
            if let Some(c) = all.iter_mut().find(|c| c.id == id) {
                c.view_config = view_config;
            }
        });
        let views = self
            .categories
            .with_untracked(|all| all.iter().map(|c| (c.id, c.view_config.clone())).collect());
        let lib = self.backend.library();
        self.view_writer.with(|writer| writer.push((lib, views)));
    }

    /// `loadCategories`: reloads the list and snaps the selection to a
    /// category that still exists (the first one, or none).
    pub fn load_categories(self) {
        self.backend.run(
            category_list,
            move |categories: Vec<Category>| {
                let selected = self.selected_category_id.get_untracked();
                let next = if categories.is_empty() {
                    None
                } else if categories.iter().any(|c| Some(c.id) == selected) {
                    selected
                } else {
                    Some(categories[0].id)
                };
                batch(|| {
                    self.categories.set(categories);
                    self.selected_category_id.set(next);
                    self.categories_loaded.set(true);
                });
            },
            |error| log::error!("category_list failed: {error}"),
        );
    }

    /// The selected category (tracked where it is read).
    pub fn selected_category(self) -> Option<Category> {
        let id = self.selected_category_id.get()?;
        self.categories
            .with(|all| all.iter().find(|c| c.id == id).cloned())
    }

    /// Picks a category from the sidebar: selects it and shows the
    /// Library (`handleCategorySelect`).
    pub fn select_category(self, id: i64) {
        batch(|| {
            self.selected_category_id.set(Some(id));
            self.route.set(Route::Library);
        });
    }

    /// Opens a management page.
    pub fn navigate(self, route: Route) {
        batch(|| {
            self.route.set(route);
            self.visit.update(|n| *n += 1);
        });
    }

    /// Opens or closes Settings.
    pub fn set_settings_open(self, open: bool) {
        self.settings_open.set(open);
    }
}

/// The window's store. Read it while building a view.
pub fn app() -> AppState {
    use_context::<AppState>().expect("the shell provides the app state")
}

#[cfg(test)]
mod tests {
    use super::CoalescingWriter;
    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    #[test]
    fn coalescing_writer_serializes_and_coalesces_to_latest_value() {
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let written = Arc::new(Mutex::new(Vec::<bool>::new()));
        let (first_started_tx, first_started_rx) = std::sync::mpsc::channel();
        let first_started = Arc::new(Mutex::new(Some(first_started_tx)));
        let gate = Arc::new(tokio::sync::Notify::new());

        let in_flight_w = Arc::clone(&in_flight);
        let max_in_flight_w = Arc::clone(&max_in_flight);
        let written_w = Arc::clone(&written);
        let gate_w = Arc::clone(&gate);
        let mut call_count = 0usize;

        let writer = CoalescingWriter::new(move |value: bool| {
            call_count += 1;
            let run = call_count;
            let in_flight = Arc::clone(&in_flight_w);
            let max_in_flight = Arc::clone(&max_in_flight_w);
            let written = Arc::clone(&written_w);
            let first_started = Arc::clone(&first_started);
            let gate = Arc::clone(&gate_w);
            async move {
                let active = in_flight.fetch_add(1, Ordering::SeqCst) + 1;
                max_in_flight.fetch_max(active, Ordering::SeqCst);
                if run == 1 {
                    if let Some(tx) = first_started.lock().unwrap().take() {
                        let _ = tx.send(());
                    }
                    gate.notified().await;
                }
                written.lock().unwrap().push(value);
                in_flight.fetch_sub(1, Ordering::SeqCst);
            }
        });

        writer.push(false);
        first_started_rx.recv().expect("first write should start");

        // Rapid toggles while the first write is still in flight coalesce to the newest choice.
        writer.push(true);
        writer.push(false);
        writer.push(true);
        assert_eq!(in_flight.load(Ordering::SeqCst), 1);

        gate.notify_one();
        drop(writer);

        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
        assert_eq!(*written.lock().unwrap(), vec![false, true]);
    }

    #[test]
    fn coalescing_writer_handles_sequential_bursts_after_idle() {
        let written = Arc::new(Mutex::new(Vec::<bool>::new()));
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let written_w = Arc::clone(&written);

        let writer = CoalescingWriter::new(move |value: bool| {
            let written = Arc::clone(&written_w);
            let done_tx = done_tx.clone();
            async move {
                written.lock().unwrap().push(value);
                let _ = done_tx.send(());
            }
        });

        writer.push(true);
        done_rx.recv().expect("first write should finish");
        writer.push(false);
        done_rx.recv().expect("second write should finish");
        drop(writer);

        assert_eq!(*written.lock().unwrap(), vec![true, false]);
    }
}
