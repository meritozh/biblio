//! One open book: the decoded source shared by independent, cancellable
//! lanes (viewport windows, find, outline). A slow outline scan never holds
//! up the text or the way back.

use super::{
    controls::{self, Controls},
    encoding,
    kit::{compact, dialog_frame, error_line, ghost, note, outline, tool},
    lane::Lane,
    navigation::ReaderNav,
    toolbar::{Toolbar, side_panel},
    viewport::{self, Pages},
};
use crate::ui::{self, Icon};
use biblio_core::text_reader::{
    CancellationToken,
    book::{Cursor, Direction, Hit, ReadFrom, ReadingPosition, TextBook, TextPoint, Window},
    rules::{self, Contents, RuleSurvey},
    store::{ReaderState, ReaderStore},
};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::{fs::File, path::PathBuf, rc::Rc, sync::Arc};

/// Reads from `from` and skips windows whose rows all collapsed away, so the
/// first answer has something to show.
fn visible_window(
    book: &TextBook,
    mut from: ReadFrom,
    collapse: bool,
    stop: &CancellationToken,
) -> Result<Window, String> {
    let jump = matches!(from, ReadFrom::Resume(_) | ReadFrom::Around(_));
    let backwards = matches!(from, ReadFrom::Before(_));
    let mut first = None;
    loop {
        let mut window = book
            .window(from, collapse, stop)
            .map_err(|e| e.to_string())?;
        let next = if backwards {
            window.before.map(ReadFrom::Before)
        } else {
            window.after.map(ReadFrom::After)
        };
        let leading = if backwards {
            &mut window.after
        } else {
            &mut window.before
        };
        let original = *first.get_or_insert(*leading);
        if window.rows.is_empty()
            && let Some(next) = next
        {
            from = next;
            continue;
        }
        *leading = original;
        if window.rows.is_empty()
            && jump
            && let Some(before) = window.before
        {
            let mut fallback = visible_window(book, ReadFrom::Before(before), collapse, stop)?;
            fallback.after = None;
            return Ok(fallback);
        }
        return Ok(window);
    }
}

/// The book at `path`, read from its saved position.
pub(super) fn screen(
    nav: ReaderNav,
    id: i64,
    path: PathBuf,
    retry: Signal<u64>,
    toolbar: Toolbar,
) -> AnyElement {
    // A confirmed encoding re-decodes the same held source, even when the
    // cache file was replaced while the book was open.
    let reopen = signal_with(None::<Arc<TextBook>>, SignalEquals::Never);
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(dynamic(move || {
            let previous = reopen.get();
            let path = path.clone();
            untracked(|| load_document(nav, id, path, previous, reopen, retry, toolbar))
        }))
        .into_element()
}

fn load_document(
    nav: ReaderNav,
    id: i64,
    path: PathBuf,
    previous: Option<Arc<TextBook>>,
    reopen: Signal<Option<Arc<TextBook>>>,
    retry: Signal<u64>,
    toolbar: Toolbar,
) -> AnyElement {
    let store = ReaderStore::new(nav.library());
    let saved = nav
        .writes()
        .ordered(async move { store.load(Some(id)).await.map_err(|e| e.to_string()) });
    let loaded = signal_with(None, SignalEquals::Never);
    let open = Lane::new();
    spawn(async move {
        match saved.await.map_err(|e| e.to_string()).and_then(|r| r) {
            Err(e) => loaded.set(Some(Err(e))),
            Ok(mut state) => {
                controls::resolve_font(&mut state);
                let saved = state.book.clone().unwrap_or_default();
                let resume = saved.checkpoint.as_ref().map(|c| c.at.into());
                open.run(
                    move |cancel| {
                        let book = match previous {
                            Some(source) => source.with_encoding(saved.encoding, cancel),
                            None => TextBook::open(
                                File::open(path).map_err(|e| e.to_string())?,
                                saved.encoding,
                                cancel,
                            ),
                        }
                        .map_err(|e| e.to_string())?;
                        let window = visible_window(
                            &book,
                            ReadFrom::Resume(saved.checkpoint),
                            state.collapse_blanks,
                            cancel,
                        )?;
                        Ok((Arc::new(book), state, window, resume))
                    },
                    move |r| {
                        loaded.set(Some(r.map(|(book, state, window, resume)| {
                            ReaderSession::new(
                                nav,
                                id,
                                book,
                                state,
                                Pages::new(window),
                                resume,
                                reopen,
                                toolbar.status,
                                toolbar.progress,
                            )
                        })))
                    },
                );
            }
        }
    });
    dynamic(move || {
        loaded.with(|r| match r {
            None => view()
                .flex_1()
                .items_center()
                .justify_center()
                .child(note("Loading text…"))
                .into_element(),
            Some(Err(e)) => {
                let e = e.clone();
                view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .child(error_line(move || e.clone()))
                    .child(outline("Retry", move || retry.update(|n| *n += 1)))
                    .into_element()
            }
            Some(Ok(session)) => {
                let session = *session;
                untracked(|| session.body(toolbar))
            }
        })
    })
}

/// The open book and its lanes. `Copy`; lives as long as the document.
#[derive(Clone, Copy)]
pub struct ReaderSession {
    pub(super) nav: ReaderNav,
    pub id: i64,
    pub(super) book: Stored<Arc<TextBook>>,
    pub(super) state: Signal<Rc<ReaderState>>,
    pub(super) pages: Signal<Pages>,
    /// The first visible paragraph, as last saved.
    pub(super) anchor: Signal<Option<ReadingPosition>>,
    /// The exact in-row point last recorded or jumped to.
    pub(super) anchor_point: Stored<Option<TextPoint>>,
    /// Where the viewport must go next (a resume, a jump, a reflow).
    pub(super) destination: Signal<Option<TextPoint>>,
    pub(super) hit: Signal<Option<Hit>>,
    pub(super) read_error: Signal<String>,
    reading: Lane,
    looking: Lane,
    positioning_match: Stored<bool>,
    pub(super) scanning: Lane,
    pub(super) loading: Signal<bool>,
    last_query: Stored<String>,
    find_status: Signal<String>,
    pub(super) contents: Signal<Option<Rc<Contents>>>,
    pub(super) survey: Signal<Option<Rc<RuleSurvey>>>,
    pub(super) scan_status: Signal<String>,
    pub(super) progress: Signal<f32>,
    pub(super) scanning_rules: Lane,
    pub(super) scanner: Stored<Scanner>,
    pub(super) outliner: Stored<super::contents::Outliner>,
    pub(super) reopen: Signal<Option<Arc<TextBook>>>,
    /// Reader dialogs open over the book; they keep the keyboard.
    pub(super) dialogs: Signal<u32>,
}

impl ReaderSession {
    #[allow(clippy::too_many_arguments)]
    fn new(
        nav: ReaderNav,
        id: i64,
        book: Arc<TextBook>,
        state: ReaderState,
        pages: Pages,
        resume: Option<TextPoint>,
        reopen: Signal<Option<Arc<TextBook>>>,
        scan_status: Signal<String>,
        progress: Signal<f32>,
    ) -> Self {
        let book_len = book.source().len.max(1) as f32;
        progress.set(resume.map_or(0.0, |p| (p.restart.paragraph as f32 / book_len).clamp(0.0, 1.0)));
        let session = Self {
            nav,
            id,
            book: stored(book),
            state: signal_with(Rc::new(state), SignalEquals::Never),
            pages: signal_with(pages, SignalEquals::Never),
            anchor: signal(resume.map(|p| p.restart)),
            anchor_point: stored(resume),
            destination: signal_with(resume, SignalEquals::Never),
            hit: signal(None),
            read_error: signal(String::new()),
            reading: Lane::new(),
            looking: Lane::new(),
            positioning_match: stored(false),
            scanning: Lane::new(),
            loading: signal(false),
            last_query: stored(String::new()),
            find_status: signal(String::new()),
            contents: signal_with(None, SignalEquals::Never),
            survey: signal_with(None, SignalEquals::Never),
            scanning_rules: Lane::new(),
            scanner: stored(use_context::<Scanner>().unwrap_or_default()),
            outliner: stored(use_context::<super::contents::Outliner>().unwrap_or_default()),
            reopen,
            scan_status,
            progress,
            dialogs: signal(0),
        };
        let writes = nav.writes();
        cleanup(move || writes.finish_session());
        session.scan();
        session
    }

    /// Marks a dialog over the book until the current owner goes.
    pub(super) fn hold_keys(self) {
        self.dialogs.update(|n| *n += 1);
        cleanup(move || self.dialogs.update(|n| *n = n.saturating_sub(1)));
    }

    /// Records the first visible paragraph and saves it as the position.
    pub(super) fn visible(self, at: ReadingPosition) {
        if self.anchor.get_untracked() != Some(at) {
            self.anchor.set(Some(at));
            self.anchor_point.replace(Some(at.into()));
            let ratio = self.book.with(|b| {
                let len = b.source().len.max(1) as f32;
                (at.paragraph as f32 / len).clamp(0.0, 1.0)
            });
            self.progress.set(ratio);
            let checkpoint = self.book.with(|b| b.checkpoint(at));
            self.nav
                .writes()
                .position(ReaderStore::new(self.nav.library()), self.id, checkpoint);
        }
    }

    fn jumped(self, point: TextPoint) {
        self.visible(point.restart);
        self.anchor_point.replace(Some(point));
    }

    pub(super) fn extend(self, cursor: Cursor, backwards: bool) {
        if !self.loading.get_untracked() && self.read_error.get_untracked().is_empty() {
            let from = if backwards {
                ReadFrom::Before(cursor)
            } else {
                ReadFrom::After(cursor)
            };
            self.read(from, None);
        }
    }

    /// Shows the paragraph holding `point` at the top.
    pub fn reveal(self, point: TextPoint) {
        self.positioning_match.with(|pending| *pending = false);
        self.read(ReadFrom::Around(point), Some(point));
    }

    fn read(self, from: ReadFrom, destination: Option<TextPoint>) {
        let book = self.book.get();
        let before = matches!(from, ReadFrom::Before(_));
        let collapse = self.state.get_untracked().collapse_blanks;
        self.loading.set(true);
        self.read_error.set(String::new());
        self.reading.run(
            move |stop| visible_window(&book, from, collapse, stop),
            move |r| {
                self.loading.set(false);
                self.positioning_match.with(|pending| *pending = false);
                match r {
                    Ok(window) => {
                        if let Some(point) = destination {
                            self.jumped(point);
                            self.destination.set(Some(point));
                            self.pages.set(Pages::new(window));
                        } else {
                            let anchor = self
                                .anchor_point
                                .get()
                                .or_else(|| self.anchor.get_untracked().map(Into::into));
                            self.pages.update(|p| {
                                let changed = p.extend(window, before);
                                if self.destination.get_untracked().is_none()
                                    && let Some(a) = anchor
                                    && changed == Some(a.restart.paragraph)
                                {
                                    self.destination.set(Some(a));
                                }
                            });
                        }
                    }
                    Err(e) => self.read_error.set(e),
                }
            },
        );
    }

    /// Finds `query` from the current hit (or the visible paragraph) and
    /// shows the hit. An empty query clears the highlight.
    pub fn find(self, query: String, direction: Direction) {
        self.looking.cancel();
        if self.positioning_match.with(std::mem::take) {
            self.reading.cancel();
            self.loading.set(false);
        }
        let same = self.last_query.with(|q| *q == query);
        self.last_query.with(|q| q.clone_from(&query));
        let old = self.hit.get_untracked().filter(|_| same);
        if !same || query.is_empty() {
            self.hit.set(None);
        }
        if query.is_empty() {
            self.find_status.set(String::new());
            return;
        }
        let from = old
            .map(|h| match direction {
                Direction::Previous => h.start,
                Direction::Next => h.end,
            })
            .unwrap_or_else(|| {
                self.anchor_point
                    .get()
                    .or_else(|| self.anchor.get_untracked().map(Into::into))
                    .unwrap_or_default()
            });
        let book = self.book.get();
        self.find_status.set("Searching…".into());
        self.looking.run(
            move |stop| {
                book.find(&query, &from, direction, stop)
                    .map_err(|e| e.to_string())
            },
            move |r| match r {
                Ok(hit) => {
                    self.hit.set(hit);
                    self.find_status.set(if hit.is_none() {
                        "No matches".into()
                    } else {
                        String::new()
                    });
                    if let Some(hit) = hit {
                        self.positioning_match.with(|p| *p = true);
                        self.read(ReadFrom::Around(hit.start), Some(hit.start));
                    }
                }
                Err(e) => self.find_status.set(e),
            },
        );
    }

    fn find_bar(self, query: Signal<String>, open: Signal<bool>, input: ElementRef) -> View {
        let search = move |dir| self.find(query.get_untracked(), dir);
        view()
            .flex_row()
            .items_center()
            .gap_1()
            .px_4()
            .py_1p5()
            .border_b_1()
            .border_color(move || theme().border)
            .child(
                ui::field_style(nsh_base::input())
                    .h_8()
                    .label("Find text")
                    .placeholder("Find in book")
                    .element_ref(&input)
                    .auto_focus(true)
                    .value(move || query.get())
                    .on_change(move |s: &str| {
                        query.set(s.to_owned());
                        self.find(s.to_owned(), Direction::Next);
                    })
                    .on_submit(move |_: &str| search(Direction::Next))
                    .flex_1()
                    .max_w(px(420.0)),
            )
            .child(
                ui::muted(move || SharedString::from(self.find_status.get()))
                    .text_xs()
                    .px_2()
                    .number_of_lines(1),
            )
            .child(view().flex_1())
            .child(tool("Previous match", Icon::ArrowUp, move || {
                search(Direction::Previous)
            }))
            .child(tool("Next match", Icon::ArrowDown, move || {
                search(Direction::Next)
            }))
            .child(tool("Close find", Icon::X, move || {
                open.set(false);
                query.set(String::new());
                self.find(String::new(), Direction::Next);
            }))
    }

    fn body(self, toolbar: Toolbar) -> AnyElement {
        let query = signal(String::new());
        let input_ref = element_ref();
        let open_find = signal(false);
        let open_contents = toolbar.contents;
        let open_settings = toolbar.settings;
        toolbar.ready.set(true);
        cleanup(move || toolbar.ready.set(false));
        let open_encoding = signal(false);
        let book_text = element_ref();
        spawn(async move {
            next_frame().await;
            if !open_find.get_untracked()
                && !open_contents.get_untracked()
                && !open_settings.get_untracked()
                && !open_encoding.get_untracked()
            {
                book_text.focus();
            }
        });
        let controls = Controls::new(self.nav, self.state, Some(self));
        let nav = self.nav;
        let focus = move || {
            if compact() {
                open_contents.set(false);
                open_settings.set(false);
            }
            if open_find.get_untracked() {
                input_ref.focus();
            } else {
                open_find.set(true);
            }
        };
        // Find pressed before the book showed still opens the bar.
        let seen = stored(0);
        effect(move || {
            let n = nav.find.get();
            if seen.with(|v| std::mem::replace(v, n) != n) {
                focus();
            }
        });
        let encoding_summary = move || {
            let auto = self
                .state
                .get()
                .book
                .as_ref()
                .is_none_or(|b| b.encoding.is_none());
            let name = encoding::label(self.book.with(|b| b.encoding()));
            if auto {
                SharedString::from(format!("Auto · {name}"))
            } else {
                SharedString::from(name)
            }
        };
        let settings = move || {
            view()
                .gap_5()
                .child(controls.panel())
                .child(ui::separator())
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_4()
                        .child(
                            view().flex_1().min_w(px(0.0)).child(
                                super::kit::section_heading("Text encoding", encoding_summary),
                            ),
                        )
                        .child(
                            super::kit::action_labelled(
                                ui::Variant::Outline,
                                ui::BtnSize::Sm,
                                "Change",
                                "Book encoding",
                                None,
                                move || {
                                    if compact() {
                                        open_settings.set(false);
                                    }
                                    open_encoding.set(true);
                                },
                            )
                            .flex_shrink_0(),
                        ),
                )
        };
        let contents = move || super::contents::list(self, self.contents, Some(open_contents));
        view()
            .flex_1()
            .min_h(px(0.0))
            .child(ui::modal(
                move || open_encoding.get(),
                560.0,
                move || open_encoding.set(false),
                move || {
                    self.hold_keys();
                    dialog_frame(
                        "Book encoding",
                        move || open_encoding.set(false),
                        encoding::panel(controls, self, open_encoding),
                    )
                },
            ))
            .child(when(
                move || self.book.with(|b| b.encoding_uncertain()),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_1()
                        .bg(move || ui::token("warning-muted"))
                        .child(note("The text encoding is uncertain."))
                        .child(ghost("Preview book encoding", move || {
                            open_encoding.set(true)
                        }))
                },
            ))
            .child(when(
                move || open_find.get(),
                move || self.find_bar(query, open_find, input_ref),
            ))
            .child(when(
                move || !self.read_error.get().is_empty(),
                move || {
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .px_4()
                        .py_1()
                        .child(error_line(move || self.read_error.get()))
                        .child(ghost("Retry reading", move || {
                            self.reveal(
                                self.anchor_point
                                    .get()
                                    .or_else(|| self.anchor.get_untracked().map(Into::into))
                                    .unwrap_or_default(),
                            );
                        }))
                },
            ))
            .child(
                view()
                    .flex_row()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(when(
                        move || open_contents.get() && !compact(),
                        move || {
                            side_panel(
                                "Contents",
                                open_contents,
                                288.0,
                                contents().flex_1().min_h(px(0.0)),
                            )
                            .border_r_1()
                            .border_color(move || theme().border)
                        },
                    ))
                    .child(viewport::viewport(self, book_text))
                    .child(when(
                        move || open_settings.get() && !compact(),
                        move || {
                            side_panel(
                                "Reading settings",
                                open_settings,
                                320.0,
                                scroll()
                                    .flex_1()
                                    .min_h(px(0.0))
                                    .child(view().px_4().pt_5().pb_6().child(settings())),
                            )
                            .border_l_1()
                            .border_color(move || theme().border)
                        },
                    )),
            )
            .child(ui::modal(
                move || open_contents.get() && compact(),
                440.0,
                move || open_contents.set(false),
                move || {
                    self.hold_keys();
                    dialog_frame(
                        "Contents",
                        move || open_contents.set(false),
                        view()
                            .gap_2()
                            .child(note(move || SharedString::from(self.scan_status.get())))
                            .child(contents().h(move || window().height * 0.5)),
                    )
                },
            ))
            .child(ui::modal(
                move || open_settings.get() && compact(),
                400.0,
                move || open_settings.set(false),
                move || {
                    self.hold_keys();
                    dialog_frame(
                        "Reading settings",
                        move || open_settings.set(false),
                        settings(),
                    )
                },
            ))
            .into_element()
    }
}

type SurveyFn = dyn Fn(&TextBook, &[rules::SavedRule], &CancellationToken) -> Result<RuleSurvey, String>
    + Send
    + Sync;

/// Counts every rule over the book (tests replace it to hold a scan).
#[derive(Clone)]
pub struct Scanner(pub Arc<SurveyFn>);

impl Default for Scanner {
    fn default() -> Self {
        Self(Arc::new(|book, rules, stop| {
            rules::survey(book, rules, stop).map_err(|e| e.to_string())
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::visible_window;
    use biblio_core::text_reader::{
        CancellationToken,
        book::{Encoding, ReadFrom, ReadingPosition, TextBook, TextPoint},
    };
    use std::{fs::File, io::Write};
    use tempfile::NamedTempFile;

    fn open_text(text: &[u8]) -> (NamedTempFile, TextBook, CancellationToken) {
        let mut file = NamedTempFile::new().unwrap();
        file.write_all(text).unwrap();
        let stop = CancellationToken::new();
        let book =
            TextBook::open(File::open(file.path()).unwrap(), Some(Encoding::Utf8), &stop).unwrap();
        (file, book, stop)
    }

    #[test]
    fn visible_window_falls_back_when_jumping_into_trailing_blanks() {
        let head = "head\nbody\n";
        let text = format!("{head}{}", " \t\n".repeat(2500));
        let (_file, book, stop) = open_text(text.as_bytes());
        let pos = ReadingPosition {
            paragraph: head.len() as u64,
            restart: head.len() as u64,
        };

        let around = visible_window(&book, ReadFrom::Around(TextPoint::from(pos)), true, &stop)
            .unwrap();
        assert_eq!(
            around.rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
            ["head", "body"]
        );
        assert!(around.after.is_none());

        let resumed = visible_window(
            &book,
            ReadFrom::Resume(Some(book.checkpoint(pos))),
            true,
            &stop,
        )
        .unwrap();
        assert_eq!(
            resumed
                .rows
                .iter()
                .map(|r| r.text.as_str())
                .collect::<Vec<_>>(),
            ["head", "body"]
        );
        assert!(resumed.after.is_none());
    }

    #[test]
    fn visible_window_returns_empty_for_all_blank_book() {
        let (_file, book, stop) = open_text(b"\n  \t\r\n");
        let w = visible_window(&book, ReadFrom::Resume(None), true, &stop).unwrap();
        assert!(w.rows.is_empty());
        assert!(w.before.is_none());
        assert!(w.after.is_none());

        let at = ReadingPosition {
            paragraph: 1,
            restart: 1,
        };
        let around =
            visible_window(&book, ReadFrom::Around(TextPoint::from(at)), true, &stop).unwrap();
        assert!(around.rows.is_empty());
        assert!(around.before.is_none());
        assert!(around.after.is_none());
    }

    #[test]
    fn visible_window_does_not_walk_backward_on_after_into_trailing_blanks() {
        let text = format!("{}{}", "line\n".repeat(2048), "\n \t\n\n");
        let (_file, book, stop) = open_text(text.as_bytes());
        let first = visible_window(&book, ReadFrom::Resume(None), true, &stop).unwrap();
        assert_eq!(first.rows.len(), 2048);
        let after = first.after.unwrap();

        let tail = visible_window(&book, ReadFrom::After(after), true, &stop).unwrap();
        assert!(tail.rows.is_empty());
        assert!(tail.after.is_none());
    }

    #[test]
    fn visible_window_skips_leading_blank_windows_with_no_before_cursor() {
        let text = format!("{}body", "\n".repeat(2500));
        let (_file, book, stop) = open_text(text.as_bytes());
        let first = visible_window(&book, ReadFrom::Resume(None), true, &stop).unwrap();
        assert_eq!(
            first.rows.iter().map(|r| r.text.as_str()).collect::<Vec<_>>(),
            ["body"]
        );
        assert!(first.before.is_none());
        assert!(first.after.is_none());
    }
}
