//! The bridge between the engine thread and `biblio-core`.
//!
//! The core is async Rust on tokio: SQLx, reqwest and the transfer workers
//! need a runtime that outlives any one screen. Every call runs there, and
//! the engine awaits the result in a task that writes signals. Core events
//! arrive on a channel and reach the listeners the views registered with
//! [`listen`].

use biblio_core::Library;
use nsh_core::prelude::*;
use serde_json::Value;
use std::{cell::RefCell, future::Future, rc::Rc};

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: std::sync::OnceLock<tokio::runtime::Runtime> = std::sync::OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .thread_name("biblio-service")
            .build()
            .expect("start the service runtime")
    })
}

/// Runs `future` on the service runtime; awaiting the result works on the
/// engine thread.
pub fn run_service<T: Send + 'static>(
    future: impl Future<Output = T> + Send + 'static,
) -> impl Future<Output = Result<T, String>> {
    let task = runtime().spawn(future);
    async move { task.await.map_err(|e| e.to_string()) }
}

/// The open library, as views reach it.
#[derive(Clone, Copy)]
pub struct Backend {
    library: Stored<Library>,
}

impl Backend {
    /// A handle to the library for one call.
    pub fn library(self) -> Library {
        self.library.with(|l| l.clone())
    }

    /// Runs one core command on the service runtime and returns its result
    /// to the engine thread. The command's own error and a runtime failure
    /// both come back as the error string.
    pub fn call<T, F, C>(self, command: C) -> impl Future<Output = Result<T, String>> + use<T, F, C>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
        C: FnOnce(Library) -> F + 'static,
    {
        let future = command(self.library());
        let result = run_service(future);
        async move { result.await.and_then(|r| r) }
    }

    /// Runs `command` and hands a success to `done`, an error to `failed`,
    /// on the engine thread. The task belongs to the current owner.
    pub fn run<T, F, C>(
        self,
        command: C,
        done: impl FnOnce(T) + 'static,
        failed: impl FnOnce(String) + 'static,
    ) where
        T: Send + 'static,
        F: Future<Output = Result<T, String>> + Send + 'static,
        C: FnOnce(Library) -> F + 'static,
    {
        let result = self.call(command);
        spawn(async move {
            match result.await {
                Ok(value) => done(value),
                Err(error) => failed(error),
            }
        });
    }
}

/// The library the root opened. Read it while building a view.
pub fn backend() -> Backend {
    use_context::<Backend>().expect("the root provides the library")
}

type Listener = Rc<dyn Fn(&Value)>;

#[derive(Default)]
struct Listeners {
    next: u64,
    all: Vec<(u64, &'static str, Listener)>,
}

thread_local! {
    static LISTENERS: RefCell<Listeners> = RefCell::default();
}

/// Calls `f` with the payload of each core event named `name` (the Tauri
/// event names: `file-prepared`, `processing-progress`,
/// `remote-upload-progress`, `tag-updated`, ...) until the current owner
/// goes.
pub fn listen(name: &'static str, f: impl Fn(&Value) + 'static) {
    let id = LISTENERS.with_borrow_mut(|l| {
        l.next += 1;
        let id = l.next;
        l.all.push((id, name, Rc::new(f)));
        id
    });
    cleanup(move || {
        LISTENERS.with_borrow_mut(|l| l.all.retain(|(other, _, _)| *other != id));
    });
}

/// Delivers a core event to the listeners as if a worker had emitted it.
/// For headless tests; call it on the engine thread.
#[doc(hidden)]
pub fn emit_for_test(name: &str, payload: &Value) {
    dispatch(name, payload);
}

fn dispatch(name: &str, payload: &Value) {
    let matching: Vec<Listener> = LISTENERS.with_borrow(|l| {
        l.all
            .iter()
            .filter(|(_, n, _)| *n == name)
            .map(|(_, _, f)| f.clone())
            .collect()
    });
    for f in matching {
        f(payload);
    }
}

/// Opens the library at `directory`, then shows `ready` with it provided
/// as context; a failure shows the error.
pub fn with_library(
    directory: std::path::PathBuf,
    loading: impl Fn() -> AnyElement + 'static,
    failed: impl Fn(String) -> AnyElement + 'static,
    ready: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(&'static str, Value)>();
    let open = run_service(async move {
        Library::open(directory, move |name, payload| {
            let _ = tx.send((name, payload));
        })
        .await
    });
    let state = signal_with(None::<Result<Library, String>>, SignalEquals::Never);
    spawn(async move {
        state.set(Some(open.await.and_then(|r| r)));
    });
    spawn(async move {
        while let Some((name, payload)) = rx.recv().await {
            dispatch(name, &payload);
        }
    });
    let ready = Rc::new(ready);
    dynamic(move || {
        let ready = ready.clone();
        state.with(|state| match state {
            None => untracked(&loading),
            Some(Err(error)) => {
                let error = error.clone();
                untracked(|| failed(error))
            }
            Some(Ok(library)) => {
                let library = library.clone();
                untracked(move || {
                    provide_context(Backend {
                        library: stored(library),
                    });
                    ready()
                })
            }
        })
    })
}
