//! Rule surveys, the committed outline and its virtualized list.

use super::{
    kit::{counted, note},
    lane::Lane,
    session::ReaderSession,
};
use biblio_core::text_reader::{
    CancellationToken,
    book::{ReadingPosition, TextBook},
    rules::{self, ChapterRule, ContentKind, Contents, RuleDraft, Title},
    store::DefaultRule,
};
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use std::{rc::Rc, sync::Arc};

type OutlineFn =
    dyn Fn(&TextBook, &RuleDraft, &CancellationToken) -> Result<Contents, String> + Send + Sync;

/// Builds an outline (tests replace it to hold a scan).
#[derive(Clone)]
pub struct Outliner(pub Arc<OutlineFn>);

impl Default for Outliner {
    fn default() -> Self {
        Self(Arc::new(|book, draft, stop| {
            let compiled = ChapterRule::compile(draft).map_err(|e| e.to_string())?;
            rules::outline(book, &compiled, stop).map_err(|e| e.to_string())
        }))
    }
}

impl ReaderSession {
    /// Counts every rule over the book, then builds the outline of the
    /// book's rule.
    pub(super) fn scan(self) {
        self.scanning.cancel();
        self.survey.set(None);
        self.scan_status.set("Scanning chapters…".into());
        let book = self.book.get();
        let rules = self.state.get_untracked().rules.clone();
        let scanner = self.scanner.get();
        self.scanning_rules.run(
            move |stop| (scanner.0)(&book, &rules, stop),
            move |result| match result {
                Ok(survey) => {
                    self.survey.set(Some(Rc::new(survey)));
                    self.rebuild_contents();
                }
                Err(e) => self.scan_status.set(e),
            },
        );
    }

    pub(super) fn rebuild_contents(self) {
        self.scanning.cancel();
        let state = self.state.get_untracked();
        let Some(survey) = self.survey.get_untracked() else {
            return;
        };
        let id = match state.effective_rule() {
            DefaultRule::Auto => survey.detected.clone(),
            DefaultRule::Fixed(id) => Some(id),
        };
        let Some(rule) = state.rules.iter().find(|r| Some(&r.id) == id.as_ref()) else {
            self.publish(Rc::new(Contents::default()));
            return;
        };
        let book = self.book.get();
        let draft = rule.draft.clone();
        let scan = self.outliner.get();
        self.scan_status.set("Scanning chapters…".into());
        self.scanning.run(
            move |stop| (scan.0)(&book, &draft, stop),
            move |r| match r {
                Ok(contents) => self.publish(Rc::new(contents)),
                Err(e) => self.scan_status.set(e),
            },
        );
    }

    pub(super) fn publish(self, contents: Rc<Contents>) {
        self.scanning.cancel();
        self.scan_status
            .set(counted(contents.chapters, "chapter", "chapters"));
        self.contents.set(Some(contents));
    }
}

/// A heading's title: at once when the scan kept its text, else read from
/// the book off the engine thread.
pub(super) fn title_text(
    session: ReaderSession,
    title: Title,
    display: impl Fn(String) -> AnyElement + 'static,
) -> AnyElement {
    match title {
        Title::Text(s) => display(s),
        title => {
            let book = session.book.get();
            let name = signal("Loading title…".to_owned());
            Lane::new().run(
                move |stop| {
                    title
                        .resolve(&book, stop)
                        .map(|s| s.into_owned())
                        .map_err(|e| e.to_string())
                },
                move |r| name.set(r.unwrap_or_else(|e| e)),
            );
            dynamic(move || display(name.get()))
        }
    }
}

/// The entries of `contents`: buttons that jump to their heading and close
/// `navigate` when given, else a plain preview.
pub(super) fn list(
    session: ReaderSession,
    contents: Signal<Option<Rc<Contents>>>,
    navigate: Option<Signal<bool>>,
) -> List {
    let current = computed(move || {
        let at = session.anchor.get().unwrap_or_default().paragraph;
        contents.with(|c| {
            c.as_ref()?
                .entries
                .partition_point(|entry| entry.anchor.paragraph <= at)
                .checked_sub(1)
        })
    });
    nsh_core::prelude::list(
        move || contents.with(|c| c.as_ref().map_or(0, |c| c.entries.len())),
        move |pos| {
            dynamic(move || {
                let item = contents.with(|c| c.as_ref()?.entries.get(pos.index()).cloned());
                let Some(item) = item else {
                    return view().into_element();
                };
                let at: ReadingPosition = item.anchor;
                let volume = item.kind == ContentKind::Volume;
                untracked(|| {
                    title_text(session, item.title, move |name| {
                        let label = format!("{name} · {}", item.words);
                        let Some(open) = navigate else {
                            return text(label).text_sm().py_1().into_element();
                        };
                        let active = move || current.get() == Some(pos.index());
                        view()
                            .w_full()
                            .pl_2()
                            // Leave room past macOS's 12pt scrollbar grab strip on the right edge.
                            .pr(px(14.0))
                            .py(px(1.0))
                            .child(
                                button()
                                    .flex_row()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .w_full()
                                    .rounded_lg()
                                    .px_3()
                                    .py_1p5()
                                    .pl(px(if volume { 12.0 } else { 24.0 }))
                                    .accessibility_label(label)
                                    .selected(active)
                                    .transition_colors()
                                    .duration(120.0)
                                    .ease_out()
                                    .text_color(move || crate::ui::token("on-surface-variant"))
                                    .hover(move |s| {
                                        s.bg(move || {
                                            if active() {
                                                theme().primary
                                            } else {
                                                theme().secondary
                                            }
                                        })
                                        .text_color(move || {
                                            if active() {
                                                theme().primary_foreground
                                            } else {
                                                theme().foreground
                                            }
                                        })
                                    })
                                    .style_when(active, |s| {
                                        s.bg(move || theme().primary)
                                            .text_color(move || theme().primary_foreground)
                                    })
                                    .on_press(move || {
                                        if super::kit::compact() {
                                            open.set(false);
                                        }
                                        session.reveal(at.into());
                                    })
                                    .child(
                                        text(name)
                                            .text_sm()
                                            .font_weight(if volume {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .number_of_lines(2)
                                            .flex_1()
                                            .min_w(px(0.0)),
                                    )
                                    .child(
                                        crate::ui::mono(item.words.to_string())
                                            .text_xs()
                                            .text_color(move || {
                                                if active() {
                                                    theme().primary_foreground.opacity(0.85)
                                                } else {
                                                    theme().muted_foreground
                                                }
                                            }),
                                    ),
                            )
                            .into_element()
                    })
                })
            })
        },
    )
    .initial_scroll_index(if navigate.is_some() {
        current.get_untracked().unwrap_or(0)
    } else {
        0
    })
    .empty(view().px_4().py_3().child(note(move || {
        SharedString::from(if navigate.is_some() {
            session.scan_status.get()
        } else {
            "No chapters".to_owned()
        })
    })))
    .label(if navigate.is_some() {
        "Table of contents"
    } else {
        "Preview contents"
    })
}
