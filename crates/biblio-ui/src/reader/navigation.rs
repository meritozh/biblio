//! One open request from the press on a card to opening the reader or the
//! catalog file handler.

use super::{
    kit::{note, outline},
    session,
    toolbar::Toolbar,
    writes::{ReaderWrites, WindowWriter},
};
use crate::{
    runtime::{Backend, backend},
    ui::{self, spinner},
};
use biblio_core::{
    Library,
    commands::{
        cache::cache_open,
        text_open::{self, CopyState, Entry, OpenTarget},
    },
};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::{future::Future, path::PathBuf, pin::Pin, rc::Rc};
use tokio::sync::watch;

type CopyFuture = Pin<Box<dyn Future<Output = Result<watch::Receiver<CopyState>, String>> + Send>>;

/// How an open reaches the file copy. Provide one above the shell to replace it
/// (tests).
#[derive(Clone)]
pub struct OpenServices {
    /// `text_open::readable_copy`.
    pub readable: Rc<dyn Fn(Library, i64) -> CopyFuture>,
}

impl Default for OpenServices {
    fn default() -> Self {
        Self {
            readable: Rc::new(|db, id| {
                Box::pin(async move { text_open::readable_copy(&db, id).await })
            }),
        }
    }
}

/// Which built-in reader handles the opened catalog item.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReaderKind {
    Text,
    Manga,
}

/// The book over the window, if one is open.
#[derive(Clone, PartialEq)]
pub(super) struct Opened {
    pub serial: u64,
    pub id: i64,
    pub title: String,
    pub kind: ReaderKind,
}

/// The window's reader: what is open over the window, the serial number
/// of the latest open request, and the ordered writer every reader screen
/// and the Settings section share.
#[derive(Clone, Copy)]
pub struct ReaderNav {
    pub(super) open: Signal<Option<Opened>>,
    serial: Stored<u64>,
    pub(super) writes: Stored<ReaderWrites>,
    pub(super) backend: Backend,
    services: Stored<OpenServices>,
    owner: Owner,
    /// Bumped by the find shortcut and the toolbar's Find.
    pub(super) find: Signal<u64>,
}

impl ReaderNav {
    pub(super) fn new() -> Self {
        // The launcher's writer when it gave one, so it can drain the last
        // position after the event loop returns; else the window's own.
        let writes = use_context::<ReaderWrites>().unwrap_or_else(ReaderWrites::new);
        // Dropped with the window's state: the last position reaches the
        // database before the window is gone.
        let _ = stored(WindowWriter(writes.clone()));
        Self {
            open: signal(None),
            serial: stored(0),
            writes: stored(writes),
            backend: backend(),
            services: stored(use_context::<OpenServices>().unwrap_or_default()),
            owner: Owner::current(),
            find: signal(0),
        }
    }

    pub(super) fn library(self) -> Library {
        self.backend.library()
    }

    pub(super) fn writes(self) -> ReaderWrites {
        self.writes.get()
    }

    fn next_serial(self) -> u64 {
        self.serial.with(|n| {
            *n += 1;
            *n
        })
    }

    fn is_current(self, serial: u64) -> bool {
        self.serial.with(|n| *n == serial)
    }

    /// Whether a book (or a wait for one) covers the window.
    pub fn is_open(self) -> bool {
        self.open.with(Option::is_some)
    }

    /// Opens file `id` as `entry` asks: the built-in reader for TXT or comic
    /// archives, and the catalog behavior for anything else. A later open or
    /// [`ReaderNav::back`] abandons this one.
    pub fn activate(self, id: i64, title: String, entry: Entry) {
        if self.open.with_untracked(Option::is_some) {
            return;
        }
        let serial = self.next_serial();
        let db = self.library();
        let target = self
            .writes()
            .ordered(async move { text_open::target(&db, id, entry).await });
        self.owner.run(|| {
            spawn(async move {
                let result = target.await.map_err(|e| e.to_string()).and_then(|r| r);
                if !self.is_current(serial) || self.open.with_untracked(Option::is_some) {
                    return;
                }
                match result {
                    // v0.10.0's handleFileClick.
                    Ok(OpenTarget::Details(id)) => log::info!("File clicked: {title} ({id})"),
                    Ok(OpenTarget::CategoryFile(id)) => self.backend.run(
                        move |lib| cache_open(lib, id),
                        |_| {},
                        |error| {
                            log::error!("Failed to open file: {error}");
                            ui::alert(format!("Failed to open: {error}"));
                        },
                    ),
                    Ok(OpenTarget::Reader(id)) => self.open.set(Some(Opened {
                        serial,
                        id,
                        title,
                        kind: ReaderKind::Text,
                    })),
                    Ok(OpenTarget::MangaReader(id)) => self.open.set(Some(Opened {
                        serial,
                        id,
                        title,
                        kind: ReaderKind::Manga,
                    })),
                    Err(error) => ui::alert(format!("Failed to open: {error}")),
                }
            });
        });
    }

    /// Back to the library: the reader goes, and any open still on its way
    /// is abandoned.
    pub fn back(self) {
        self.next_serial();
        self.open.set(None);
    }
}

/// The window's reader. Read it while building under the shell.
pub fn reader_nav() -> ReaderNav {
    use_context::<ReaderNav>().expect("the shell provides the reader")
}

/// Provides the window's reader to the shell's views.
pub fn provide_reader() -> ReaderNav {
    let nav = ReaderNav::new();
    provide_context(nav);
    nav
}

/// The open book over the whole window, or nothing.
pub fn layer() -> AnyElement {
    let nav = reader_nav();
    dynamic(move || {
        let opened = nav.open.get();
        untracked(|| match opened {
            None => view().into_element(),
            Some(opened) => screen(nav, opened),
        })
    })
}

fn screen(nav: ReaderNav, opened: Opened) -> AnyElement {
    let retry = signal(0_u64);
    let serial = opened.serial;
    on_key("mod+[", move |_| {
        if nav.is_current(serial) {
            nav.back();
        }
    });
    let body = match opened.kind {
        ReaderKind::Text => {
            let toolbar = Toolbar::new();
            // Find pressed while the book still loads opens the bar once it shows.
            nav.find.set(0);
            on_key("mod+f", move |_| nav.find.update(|n| *n += 1));
            let title = opened.title.clone();
            view()
                .flex_1()
                .min_h(px(0.0))
                .child(toolbar.header(nav, title))
                .child(dynamic(move || {
                    retry.get();
                    let opened = opened.clone();
                    untracked(move || copy_screen(nav, opened, retry, toolbar))
                }))
                .into_element()
        }
        ReaderKind::Manga => super::manga::screen(nav, opened, retry),
    };
    view()
        .key(format!("reader-{serial}"))
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .bottom_0()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .test_id("reader")
        .child(body)
        .into_element()
}

pub(super) enum OpenStatus {
    Waiting(&'static str),
    Ready(PathBuf),
    Failed(String),
}

pub(super) fn watch_copy(
    nav: ReaderNav,
    opened: &Opened,
    retry: Signal<u64>,
) -> Signal<Rc<OpenStatus>> {
    let services = nav.services.get();
    let status = signal_with(
        Rc::new(OpenStatus::Waiting("Opening file…")),
        SignalEquals::Never,
    );
    let attempt = retry.get_untracked();
    let serial = opened.serial;
    let id = opened.id;
    let active = move || nav.is_current(serial) && retry.get_untracked() == attempt;
    let task = crate::runtime::run_service((services.readable)(nav.library(), id));
    spawn(async move {
        let result = async {
            let mut watch = task.await??;
            loop {
                if !active() {
                    return Ok(());
                }
                let state = watch.borrow_and_update().clone();
                match state {
                    CopyState::Ready(path) => {
                        status.set(Rc::new(OpenStatus::Ready(path)));
                        return Ok(());
                    }
                    CopyState::Failed(error) => return Err(error),
                    CopyState::Queued => {
                        status.set(Rc::new(OpenStatus::Waiting("Download queued…")))
                    }
                    CopyState::Downloading => {
                        status.set(Rc::new(OpenStatus::Waiting("Downloading file…")))
                    }
                }
                watch
                    .changed()
                    .await
                    .map_err(|_| "Download stopped".to_owned())?;
            }
        }
        .await;
        if let Err(error) = result
            && active()
        {
            status.set(Rc::new(OpenStatus::Failed(error)));
        }
    });
    status
}

fn copy_screen(nav: ReaderNav, opened: Opened, retry: Signal<u64>, toolbar: Toolbar) -> AnyElement {
    let id = opened.id;
    let status = watch_copy(nav, &opened, retry);
    dynamic(move || match &*status.get() {
        OpenStatus::Waiting(stage) => waiting(stage),
        OpenStatus::Failed(error) => failed(error.clone(), nav, retry),
        OpenStatus::Ready(path) => {
            let path = path.clone();
            untracked(|| session::screen(nav, id, path, retry, toolbar))
        }
    })
}

pub(super) fn waiting(stage: &'static str) -> AnyElement {
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_3()
        .child(spinner().text_color(move || theme().muted_foreground))
        .child(note(stage))
        .into_element()
}

pub(super) fn failed(error: String, nav: ReaderNav, retry: Signal<u64>) -> AnyElement {
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap_4()
        .p_8()
        .child(
            view()
                .max_w(px(480.0))
                .gap_1()
                .items_center()
                .child(ui::serif_text("Could not open this book").text_2xl())
                .child(note(error).text_center()),
        )
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(outline("Back to library", move || nav.back()))
                .child(super::kit::primary("Retry", move || {
                    retry.update(|n| *n += 1)
                })),
        )
        .into_element()
}
