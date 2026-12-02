//! A cancellable lane of blocking book work. Starting a request cancels the
//! previous one, and only the latest request may deliver its result, so a
//! slow scan never replaces what a newer request showed.

use crate::runtime::run_service;
use biblio_core::text_reader::CancellationToken;
use nsh_core::prelude::*;
use std::sync::Arc;
use tokio::sync::Semaphore;

struct CurrentRequest(CancellationToken);

impl Drop for CurrentRequest {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

/// One kind of book work (reading windows, find, outline, ...). `Copy`;
/// its results reach the owner it was made under, and its last request is
/// cancelled when that owner goes.
#[derive(Clone, Copy)]
pub(super) struct Lane {
    owner: Owner,
    token: Stored<CurrentRequest>,
    permit: Stored<Arc<Semaphore>>,
}

impl Lane {
    pub(super) fn new() -> Self {
        Self::with_parallelism(1)
    }

    /// A lane where up to `n` blocking calls may still be finishing after
    /// their cancellation, so a new request need not wait for them.
    pub(super) fn with_parallelism(n: usize) -> Self {
        Self {
            owner: Owner::current(),
            token: stored(CurrentRequest(CancellationToken::new())),
            permit: stored(Arc::new(Semaphore::new(n))),
        }
    }

    pub(super) fn cancel(self) {
        self.token.try_with(|s| s.0.cancel());
    }

    /// Runs `work` on a blocking thread of the service runtime, then `done`
    /// with its result on the engine thread, unless a later request or
    /// [`Lane::cancel`] came first.
    pub(super) fn run<T: Send + 'static>(
        self,
        work: impl FnOnce(&CancellationToken) -> Result<T, String> + Send + 'static,
        done: impl FnOnce(Result<T, String>) + 'static,
    ) {
        self.cancel();
        let stop = CancellationToken::new();
        if self.token.try_with(|s| s.0 = stop.clone()).is_none() {
            return;
        }
        let permit = self.permit.get();
        let worker_stop = stop.clone();
        let task = run_service(async move {
            let permit = tokio::select! {
                _ = worker_stop.cancelled() => return Err("Cancelled".to_owned()),
                p = permit.acquire_owned() => p.map_err(|e| e.to_string())?,
            };
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                work(&worker_stop)
            })
            .await
            .map_err(|e| e.to_string())?
        });
        self.owner.run(|| {
            spawn(async move {
                let result = task.await.and_then(|r| r);
                if !stop.is_cancelled() {
                    done(result);
                }
            })
        });
    }
}
