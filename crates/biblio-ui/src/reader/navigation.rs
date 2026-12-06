//! One open request from the press on a card to the last side effect: the
//! reader over the window, or one launch of the external application.

use super::{
    kit::{note, outline},
    session,
    toolbar::Toolbar,
    writes::{ReaderWrites, WindowWriter},
};
use crate::{
    runtime::{Backend, backend, run_service},
    ui::{self, spinner},
};
use biblio_core::{
    Library,
    commands::{
        cache::cache_open,
        text_open::{self, CopyState, Entry, ExternalOpener, OpenTarget, SystemOpener},
    },
};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::{future::Future, path::PathBuf, pin::Pin, rc::Rc};
use tokio::sync::watch;

type CopyFuture = Pin<Box<dyn Future<Output = Result<watch::Receiver<CopyState>, String>> + Send>>;

/// How an open reaches the file and the external application. Provide one
/// above the shell to replace them (tests).
#[derive(Clone)]
pub struct OpenServices {
    /// `text_open::readable_copy`.
    pub readable: Rc<dyn Fn(Library, i64) -> CopyFuture>,
    /// Launches the external application on a ready copy.
    pub launcher: Rc<dyn ExternalOpener>,
}

impl Default for OpenServices {
    fn default() -> Self {
        Self {
            readable: Rc::new(|db, id| {
                Box::pin(async move { text_open::readable_copy(&db, id).await })
            }),
            launcher: Rc::new(SystemOpener),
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
    /// The external application to launch once a download is ready; the
    /// layer only waits for the copy then.
    pub program: Option<String>,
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

    /// Opens file `id` as `entry` asks: the reader or the external
    /// application for a TXT, the old behavior for anything else. A later
    /// open or [`ReaderNav::back`] abandons this one.
    pub fn activate(self, id: i64, title: String, entry: Entry) {
        if self.open.with_untracked(Option::is_some) {
            return;
        }
        let serial = self.next_serial();
        let db = self.library();
        // Behind every accepted preference edit, the opener included.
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
                        program: None,
                    })),
                    Ok(OpenTarget::ExternalTxt { id, program }) => {
                        self.external(serial, id, title, ReaderKind::Text, program)
                    }
                    Ok(OpenTarget::MangaReader(id)) => self.open.set(Some(Opened {
                        serial,
                        id,
                        title,
                        kind: ReaderKind::Manga,
                        program: None,
                    })),
                    Ok(OpenTarget::ExternalManga { id, program }) => {
                        self.external(serial, id, title, ReaderKind::Manga, program)
                    }
                    Err(error) => ui::alert(format!("Failed to open: {error}")),
                }
            });
        });
    }

    /// A ready copy launches at once; a download waits over the window.
    fn external(
        self,
        serial: u64,
        id: i64,
        title: String,
        kind: ReaderKind,
        program: String,
    ) {
        let services = self.services.get();
        let copy = run_service((services.readable)(self.library(), id));
        self.owner.run(|| {
            spawn(async move {
                let state = copy.await.and_then(|r| r).map(|rx| rx.borrow().clone());
                if !self.is_current(serial) {
                    return;
                }
                match state {
                    Ok(CopyState::Ready(path)) => {
                        if let Err(error) = services.launcher.launch(&path, Some(&program)) {
                            ui::alert(format!("Failed to open: {error}"));
                        }
                    }
                    _ => self.open.set(Some(Opened {
                        serial,
                        id,
                        title,
                        kind,
                        program: Some(program),
                    })),
                }
            })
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
    let task = run_service((services.readable)(nav.library(), id));
    let program = opened.program.clone();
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
                        if let Some(program) = &program {
                            services.launcher.launch(&path, Some(program))?;
                            nav.back();
                        } else {
                            status.set(Rc::new(OpenStatus::Ready(path)));
                        }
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
