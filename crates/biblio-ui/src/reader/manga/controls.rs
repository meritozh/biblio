//! Manga Reading Settings panel shared between the active manga reader and
//! Settings › Reader › Manga.

use super::session::MangaSession;
use crate::{
    reader::{
        kit::{error_line, note, primary, setting, tool},
        navigation::reader_nav,
    },
    ui::{self, Icon, Segment},
};
use biblio_core::manga_reader::{
    layout::{FitMode, PageMode, ReadingDirection, StageBackground},
    store::{MangaBookEdit, MangaOpener, MangaPreferenceEdit, MangaReaderState, MangaStore},
};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::rc::Rc;

/// Settings › Reader › Manga: loads global manga preferences.
pub(in crate::reader) fn settings_section() -> AnyElement {
    let nav = reader_nav();
    let store = MangaStore::new(nav.library());
    let rx = nav
        .writes()
        .ordered(async move { store.load(None).await.map_err(|e| e.to_string()) });
    let loaded = signal_with(
        None::<Result<MangaReaderState, String>>,
        SignalEquals::Never,
    );
    spawn(async move {
        loaded.set(Some(rx.await.map_err(|e| e.to_string()).and_then(|r| r)));
    });
    dynamic(move || match loaded.get() {
        None => note("Loading...").into_element(),
        Some(Err(e)) => error_line(move || e.clone()).into_element(),
        Some(Ok(state)) => untracked(|| {
            let state_sig = signal_with(Rc::new(state), SignalEquals::Never);
            let error_sig = signal(String::new());
            settings_panel(nav, state_sig, error_sig)
        }),
    })
}

/// Active reader right-hand Reading settings panel.
pub(super) fn session_panel(session: MangaSession) -> AnyElement {
    let mut panel = view().gap_4();
    panel = panel
        .child(shared_controls(
            move || session.state.get(),
            Some(session),
            move |edit| session.commit_pref(edit),
            move |book_edit| session.commit_book(book_edit),
        ))
        .child(ui::separator())
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(ui::field_label("Zoom"))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(tool("Decrease zoom", Icon::Minus, move || {
                            session.zoom_out()
                        }))
                        .child(
                            ui::mono_label(move || {
                                SharedString::from(format!(
                                    "{}%",
                                    (session.zoom.get() * 100.0).round() as u32
                                ))
                            })
                            .min_w(px(52.0))
                            .text_center()
                            .tabular_nums(),
                        )
                        .child(tool("Increase zoom", Icon::Plus, move || {
                            session.zoom_in()
                        })),
                ),
        )
        .child(ui::separator())
        .child(shortcuts_hint())
        .child(error_line(move || session.error.get()));

    panel.into_element()
}

fn settings_panel(
    nav: crate::reader::navigation::ReaderNav,
    state: Signal<Rc<MangaReaderState>>,
    error: Signal<String>,
) -> AnyElement {
    let owner = Owner::current();
    let commit = move |edit: MangaPreferenceEdit| {
        let store = MangaStore::new(nav.library());
        let rx = nav.writes().ordered(async move {
            store.edit_preference(edit).await.map_err(|e| e.to_string())?;
            store.load(None).await.map_err(|e| e.to_string())
        });
        error.set(String::new());
        owner.run(|| {
            spawn(async move {
                match rx.await.map_err(|e| e.to_string()).and_then(|r| r) {
                    Ok(next) => state.set(Rc::new(next)),
                    Err(e) => error.set(e),
                }
            });
        });
    };

    view()
        .gap_4()
        .child(opening_section(state, commit))
        .child(ui::separator())
        .child(shared_controls(
            move || state.get(),
            None,
            commit,
            |_| {},
        ))
        .child(error_line(move || error.get()))
        .into_element()
}

fn opening_section(
    state: Signal<Rc<MangaReaderState>>,
    commit: impl Fn(MangaPreferenceEdit) + Copy + 'static,
) -> AnyElement {
    let saved = match &state.get_untracked().prefs.opener {
        MangaOpener::BuiltIn => None,
        MangaOpener::External(s) => Some(s.clone()),
    };
    let program = signal(saved.clone().unwrap_or_default());
    let external = signal(saved.is_some());

    view()
        .gap_3()
        .child(
            view()
                .child(section_title("Open comic archives"))
                .child(
                    ui::muted("Clicking a comic archive in the library opens it in Manga Reader.")
                        .text_xs(),
                ),
        )
        .child(ui::segmented(
            "Comic opening preference",
            vec![
                Segment::new("reader", "Manga Reader"),
                Segment::new("external", "External comic app"),
            ],
            move || if external.get() { "external" } else { "reader" },
            move |key| {
                external.set(key == "external");
                if key == "reader" {
                    commit(MangaPreferenceEdit::Opener(MangaOpener::BuiltIn));
                }
            },
        ))
        .child(when(
            move || external.get(),
            move || {
                view()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .child(
                        ui::text_field(program)
                            .label("Comic application name or path")
                            .placeholder("Comic application name or path")
                            .flex_1(),
                    )
                    .child(primary("Save external comic application", move || {
                        commit(MangaPreferenceEdit::Opener(MangaOpener::External(
                            program.get_untracked(),
                        )))
                    }))
            },
        ))
        .into_element()
}

fn shared_controls(
    get_state: impl Fn() -> Rc<MangaReaderState> + Copy + 'static,
    session: Option<MangaSession>,
    commit_pref: impl Fn(MangaPreferenceEdit) + Copy + 'static,
    commit_book: impl Fn(MangaBookEdit) + Copy + 'static,
) -> View {
    let is_session = session.is_some();
    view()
        .gap_4()
        .child(setting(
            "Layout",
            ui::segmented(
                "Layout",
                vec![
                    Segment::new("single", "Single"),
                    Segment::new("double", "Double"),
                    Segment::new("vertical", "Vertical"),
                ],
                move || get_state().effective_page_mode().as_str(),
                move |k| {
                    let mode = PageMode::parse(k).unwrap_or_default();
                    if let Some(s) = session {
                        s.set_page_mode(mode);
                    } else {
                        commit_pref(MangaPreferenceEdit::PageMode(mode));
                    }
                },
            ),
        ))
        .child(setting(
            "Reading direction",
            ui::segmented(
                "Reading direction",
                vec![
                    Segment::new("rtl", "Right to Left"),
                    Segment::new("ltr", "Left to Right"),
                ],
                move || get_state().effective_direction().as_str(),
                move |k| {
                    let dir = ReadingDirection::parse(k).unwrap_or_default();
                    if is_session {
                        commit_book(MangaBookEdit::Direction(Some(dir)));
                    } else {
                        commit_pref(MangaPreferenceEdit::Direction(dir));
                    }
                },
            ),
        ))
        .child(
            view()
                .flex_row()
                .items_start()
                .justify_between()
                .gap_4()
                .child(
                    view()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(ui::field_label("First page as cover"))
                        .child(
                            ui::muted("Display page 1 alone so spreads align properly.")
                                .text_xs(),
                        ),
                )
                .child(
                    ui::toggle_switch(move || get_state().effective_first_page_single())
                        .accessibility_label("First page as cover")
                        .on_change(move |on: &bool| {
                            if is_session {
                                commit_book(MangaBookEdit::FirstPageSingle(Some(*on)));
                            } else {
                                commit_pref(MangaPreferenceEdit::FirstPageSingle(*on));
                            }
                        }),
                ),
        )
        .child(setting(
            "Fit mode",
            ui::segmented(
                "Fit mode",
                vec![
                    Segment::new("contain", "Fit Screen"),
                    Segment::new("width", "Fit Width"),
                    Segment::new("height", "Fit Height"),
                    Segment::new("original", "Original"),
                ],
                move || get_state().prefs.fit_mode.as_str(),
                move |k| {
                    let fit = FitMode::parse(k).unwrap_or_default();
                    if let Some(s) = session {
                        s.zoom_reset();
                    }
                    commit_pref(MangaPreferenceEdit::FitMode(fit));
                },
            ),
        ))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(ui::field_label("Page gap"))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .child(tool("Decrease page gap", Icon::Minus, move || {
                            let cur = get_state().prefs.page_gap;
                            commit_pref(MangaPreferenceEdit::PageGap(cur.saturating_sub(4)));
                        }))
                        .child(
                            ui::mono_label(move || {
                                SharedString::from(format!("{} px", get_state().prefs.page_gap))
                            })
                            .min_w(px(52.0))
                            .text_center()
                            .tabular_nums(),
                        )
                        .child(tool("Increase page gap", Icon::Plus, move || {
                            let cur = get_state().prefs.page_gap;
                            commit_pref(MangaPreferenceEdit::PageGap((cur + 4).min(48)));
                        })),
                ),
        )
        .child(setting(
            "Background",
            ui::segmented(
                "Background",
                vec![
                    Segment::new("theme", "Theme"),
                    Segment::new("black", "Black"),
                    Segment::new("paper", "Paper"),
                ],
                move || get_state().prefs.background.as_str(),
                move |k| {
                    let bg = StageBackground::parse(k).unwrap_or_default();
                    commit_pref(MangaPreferenceEdit::Background(bg));
                },
            ),
        ))
}

fn shortcuts_hint() -> View {
    view()
        .gap_1p5()
        .child(section_title("Shortcuts"))
        .child(
            ui::mono_label("← / →   Turn page (RTL/LTR)")
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            ui::mono_label("1 / 2 / 3   Single / Double / Vertical")
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            ui::mono_label("R   Toggle RTL/LTR   ·   O   Cover offset")
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground),
        )
        .child(
            ui::mono_label("F   Fit mode   ·   T   Pages   ·   H   Hide UI")
                .text_size(px(11.0))
                .text_color(move || theme().muted_foreground),
        )
}

fn section_title(title: &'static str) -> Text {
    text(title)
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().foreground)
}
