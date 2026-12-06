//! v0.10.0's remote transfer stores (`remoteUploadStore.ts`,
//! `remoteDownloadStore.ts`, `remoteDeleteStore.ts`) and their floating
//! progress panels (`RemoteUploadProgress.tsx`,
//! `RemoteDownloadProgress.tsx`, `RemoteDeleteProgress.tsx`).
//!
//! The shell makes one [`Transfers`] per window with
//! [`provide_transfers`]; it lives for the session, as the TS module
//! stores did, and listens to the workers' `remote-*-progress` events.
//! [`crate::model::file_store`] applies the same events' successes to the
//! cached rows; this module only keeps the panels' queues.

mod panel;
mod state;

pub use panel::transfer_panels;
pub use state::{
    TransferCounts, TransferKind, TransferRow, TransferState, TransferStatus, format_bytes,
};

use crate::{
    errors::translate_error,
    runtime::{Backend, backend, listen},
};
use biblio_core::commands::remote::{
    file_cancel_download, file_cancel_upload, file_delete_via_worker, file_download_from_remote,
    file_upload_to_remote,
};
use nsh_core::prelude::*;
use std::collections::{HashMap, HashSet};

/// One worker's queue. `Copy`; capture it like a signal.
#[derive(Clone, Copy)]
pub struct TransferQueue {
    kind: TransferKind,
    state: Signal<TransferState>,
    backend: Backend,
}

impl TransferQueue {
    fn new(kind: TransferKind, backend: Backend) -> Self {
        Self {
            kind,
            state: signal(TransferState::default()),
            backend,
        }
    }

    /// Which worker this queue feeds.
    pub fn kind(self) -> TransferKind {
        self.kind
    }

    /// The whole state, tracked (`useRemote*Store`).
    pub fn state(self) -> TransferState {
        self.state.get()
    }

    /// Reads the state, tracked.
    pub fn with<R>(self, f: impl FnOnce(&TransferState) -> R) -> R {
        self.state.with(f)
    }

    /// The ids queued or running, tracked (`useInFlight*Ids`).
    pub fn in_flight_ids(self) -> HashSet<i64> {
        self.state.with(TransferState::in_flight_ids)
    }

    /// Whether `file_id` is queued or running, tracked.
    pub fn is_in_flight(self, file_id: i64) -> bool {
        self.state.with(|s| {
            s.rows
                .iter()
                .any(|r| r.file_id == file_id && r.status.in_flight())
        })
    }

    /// `enqueueUpload` / `enqueueDownload` / `enqueueDelete`: queues the
    /// ids not already in flight, named from `names` (`File <id>`
    /// otherwise), opens the panel, and hands them to the worker. A
    /// rejected hand-off fails those rows with the translated error.
    pub fn enqueue(self, file_ids: Vec<i64>, names: HashMap<i64, String>) {
        let mut ids = Vec::new();
        self.state.update(|s| ids = s.enqueue(&file_ids, &names));
        if ids.is_empty() {
            return;
        }
        let kind = self.kind;
        let sent = ids.clone();
        let state = self.state;
        self.backend.run(
            move |lib| async move {
                match kind {
                    TransferKind::Upload => file_upload_to_remote(lib, sent).await,
                    TransferKind::Download => file_download_from_remote(lib, sent).await,
                    TransferKind::Delete => file_delete_via_worker(lib, sent).await,
                }
            },
            |()| {},
            move |error| {
                let message = translate_error(&error);
                if let Some(mut next) = state.try_get() {
                    next.fail_pending(&ids, &message);
                    state.try_set(next);
                }
            },
        );
    }

    /// `minimizePanel`: tucks the panel into its one-line strip.
    pub fn minimize(self) {
        self.state.update(TransferState::minimize);
    }

    /// `expandPanel`.
    pub fn expand(self) {
        self.state.update(TransferState::expand);
    }

    /// `dismissPanel`: hides the panel unless work is in flight.
    pub fn dismiss(self) {
        self.state.update(TransferState::dismiss);
    }

    /// `clearCompleted`.
    pub fn clear_completed(self) {
        self.state.update(TransferState::clear_completed);
    }

    /// Cancels an active or queued upload/download. No-op for deletes.
    pub fn cancel(self, file_id: i64) {
        let kind = self.kind;
        if kind == TransferKind::Delete {
            return;
        }
        self.backend.run(
            move |lib| async move {
                match kind {
                    TransferKind::Upload => file_cancel_upload(lib, file_id).await.map(|_| ()),
                    TransferKind::Download => file_cancel_download(lib, file_id).await.map(|_| ()),
                    TransferKind::Delete => Ok(()),
                }
            },
            |()| {},
            |_| {},
        );
    }

    fn apply(self, event: &serde_json::Value) {
        let now = nsh_core::time::unix_ms();
        let mut next = self.state.get_untracked();
        if next.apply_event(self.kind, event, now) {
            self.state.set(next);
        }
    }
}

/// The window's three queues.
#[derive(Clone, Copy)]
pub struct Transfers {
    pub uploads: TransferQueue,
    pub downloads: TransferQueue,
    pub deletes: TransferQueue,
}

impl Transfers {
    /// The queue of `kind`.
    pub fn queue(self, kind: TransferKind) -> TransferQueue {
        match kind {
            TransferKind::Upload => self.uploads,
            TransferKind::Download => self.downloads,
            TransferKind::Delete => self.deletes,
        }
    }

    /// `useInFlightAnyIds`: ids queued or running in any queue, tracked.
    pub fn in_flight_any_ids(self) -> HashSet<i64> {
        let mut ids = self.uploads.in_flight_ids();
        ids.extend(self.downloads.in_flight_ids());
        ids.extend(self.deletes.in_flight_ids());
        ids
    }
}

/// Makes the window's queues, provides them to what the current owner
/// builds next, and listens to the workers' progress events for as long
/// as the owner lives. The shell calls it once, under the library.
pub fn provide_transfers() -> Transfers {
    let backend = backend();
    let transfers = Transfers {
        uploads: TransferQueue::new(TransferKind::Upload, backend),
        downloads: TransferQueue::new(TransferKind::Download, backend),
        deletes: TransferQueue::new(TransferKind::Delete, backend),
    };
    provide_context(transfers);
    for kind in [
        TransferKind::Upload,
        TransferKind::Download,
        TransferKind::Delete,
    ] {
        let queue = transfers.queue(kind);
        listen(kind.event(), move |event| queue.apply(event));
    }
    transfers
}

/// The window's queues. Read it while building a view.
pub fn transfers() -> Transfers {
    use_context::<Transfers>().expect("the shell provides the transfer queues")
}
