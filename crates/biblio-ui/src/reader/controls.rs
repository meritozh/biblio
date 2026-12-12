//! The global reading preferences, shown in the reader's side panel and in
//! Settings › Reader. Both publish committed snapshots from the window's
//! ordered writer, so an open reader and Settings never disagree.

use super::{
    fonts,
    kit::{
        action_labelled, counted, dialog_frame, error_banner, error_line, note, section_heading,
        stepper,
    },
    navigation::ReaderNav,
    rule_manager,
    session::ReaderSession,
};
use crate::ui::{self, BtnSize, Choice, Icon, Segment, Variant};
use biblio_core::text_reader::{
    book::{Encoding, TextBook},
    rules::{Contents, SavedRule},
    store::{
        BookEdit, BookRule, Preference, ReaderState, ReaderStore, RuleEdit, TxtOpener, Typography,
    },
};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::{rc::Rc, sync::Arc};

#[derive(Clone, Copy)]
pub(super) enum Metric {
    Size,
    Leading,
    Spacing,
}

impl Metric {
    fn name(self) -> &'static str {
        match self {
            Self::Size => "Font size",
            Self::Leading => "Line height",
            Self::Spacing => "Letter spacing",
        }
    }

    fn value(self, ty: &mut Typography) -> &mut f32 {
        match self {
            Self::Size => &mut ty.size,
            Self::Leading => &mut ty.leading,
            Self::Spacing => &mut ty.spacing,
        }
    }

    /// One step from `value`, inside the stored range.
    fn adjust(self, value: f32, direction: f32) -> f32 {
        let (step, min, max) = match self {
            Self::Size => (1., 8., 72.),
            Self::Leading => (0.1, 1., 3.),
            Self::Spacing => (0.25, -1., 8.),
        };
        (((value + step * direction) * 100.).round() / 100.).clamp(min, max)
    }

    fn shown(self, value: f32) -> String {
        match self {
            Self::Size => format!("{value} pt"),
            Self::Leading => format!("{value:.1}×"),
            Self::Spacing => format!("{value} pt"),
        }
    }
}

/// One edit the controls send to the store.
pub(super) enum Change {
    Preference(Preference),
    Family(Option<String>),
    Metric(Metric, f32),
    Rule(RuleEdit),
    Apply {
        id: i64,
        selection: BookRule,
        expected: Option<SavedRule>,
        encoding: Option<Encoding>,
        book: Arc<TextBook>,
    },
    Encoding(i64, Option<Encoding>, Arc<TextBook>),
}

impl Change {
    async fn save(self, store: &ReaderStore) -> Result<Option<String>, String> {
        let r = match self {
            Self::Preference(p) => store.preference(p).await,
            Self::Family(_) | Self::Metric(_, _) => {
                let mut ty = store
                    .load(None)
                    .await
                    .map_err(|e| e.to_string())?
                    .typography;
                match self {
                    Self::Family(name) => ty.family = name,
                    Self::Metric(metric, value) => *metric.value(&mut ty) = value,
                    _ => unreachable!(),
                }
                store.preference(Preference::Type(ty)).await
            }
            Self::Rule(edit) => return store.edit_rule(edit).await.map_err(|e| e.to_string()),
            Self::Apply {
                id,
                selection,
                expected,
                encoding,
                book,
            } => {
                book.verify(&Default::default())
                    .map_err(|e| e.to_string())?;
                let state = store.load(Some(id)).await.map_err(|e| e.to_string())?;
                if state.book.as_ref().and_then(|b| b.encoding) != encoding
                    || expected.is_some_and(|rule| !state.rules.contains(&rule))
                {
                    return Err("The book encoding or rule has changed. Preview it again.".into());
                }
                store.edit_book(id, BookEdit::Rule(selection)).await
            }
            Self::Encoding(id, codec, source) => {
                source
                    .verify(&Default::default())
                    .map_err(|e| e.to_string())?;
                store.edit_book(id, BookEdit::Encoding(codec)).await
            }
        };
        r.map(|_| None).map_err(|e| e.to_string())
    }
}

/// A saved family that is no longer installed reads as the system font.
pub(super) fn resolve_font(state: &mut ReaderState) {
    if let Some(name) = &state.typography.family
        && !fonts::installed().is_ok_and(|names| names.contains(name))
    {
        state.typography.family = None;
    }
}

/// The controls over one snapshot of the preferences: the reader's
/// (`session` set) or Settings'.
#[derive(Clone, Copy)]
pub(super) struct Controls {
    pub session: Option<ReaderSession>,
    pub state: Signal<Rc<ReaderState>>,
    pub error: Signal<String>,
    nav: ReaderNav,
    owner: Owner,
    /// What the steppers last asked for, ahead of the committed snapshot.
    desired: Stored<Typography>,
    collapse: Signal<bool>,
    sent: Stored<u64>,
    published: Stored<u64>,
}

impl Controls {
    pub(super) fn new(
        nav: ReaderNav,
        state: Signal<Rc<ReaderState>>,
        session: Option<ReaderSession>,
    ) -> Self {
        Self {
            nav,
            session,
            state,
            owner: Owner::current(),
            desired: stored(state.get_untracked().typography.clone()),
            collapse: signal(state.get_untracked().collapse_blanks),
            sent: stored(0),
            published: stored(0),
            error: signal(String::new()),
        }
    }

    /// Saves `change` behind every earlier edit, then publishes the stored
    /// state (and `preview`, the outline the change was made from) and
    /// calls `done` with a saved rule's ID, if its owner still lives.
    pub(super) fn commit(
        self,
        change: Change,
        preview: Option<Rc<Contents>>,
        done: impl FnOnce(Option<String>) + 'static,
    ) {
        let coalesce = match &change {
            Change::Family(_) => Some("Font family"),
            Change::Metric(m, _) => Some(m.name()),
            _ => None,
        };
        let owner = Owner::current();
        let seq = self.sent.with(|n| {
            *n += 1;
            *n
        });
        let file = self.session.map(|s| s.id);
        let store = ReaderStore::new(self.nav.library());
        let edit = async move {
            let id = change.save(&store).await?;
            store
                .load(file)
                .await
                .map(|state| (state, id))
                .map_err(|e| e.to_string())
        };
        let writes = self.nav.writes();
        let rx = match coalesce {
            Some(field) => writes.typography(field, edit),
            None => writes.ordered(edit),
        };
        self.error.set(String::new());
        self.owner.run(|| {
            spawn(async move {
                let result = match rx.await {
                    // A later edit of the same field replaced this one.
                    Err(_) if coalesce.is_some() => return,
                    other => other.map_err(|e| e.to_string()).and_then(|v| v),
                };
                if self.published.get() > seq {
                    return;
                }
                self.published.replace(seq);
                match result {
                    Err(e) => {
                        if self.sent.get() == seq {
                            self.collapse
                                .set(self.state.get_untracked().collapse_blanks);
                            self.desired
                                .replace(self.state.get_untracked().typography.clone());
                        }
                        self.error.set(e);
                    }
                    Ok((mut state, id)) => {
                        resolve_font(&mut state);
                        let old = self.state.get_untracked();
                        let new = Rc::new(state);
                        if self.sent.get() == seq {
                            self.desired.replace(new.typography.clone());
                            self.collapse.set(new.collapse_blanks);
                        }
                        self.state.set(new.clone());
                        if let Some(s) = self.session {
                            if old.book.as_ref().map(|b| b.encoding)
                                != new.book.as_ref().map(|b| b.encoding)
                            {
                                s.reopen.set(Some(s.book.get()));
                                return;
                            }
                            if old.collapse_blanks != new.collapse_blanks {
                                s.reveal(s.anchor.get_untracked().unwrap_or_default().into());
                            }
                            if old.rules != new.rules {
                                s.scan();
                            } else if let Some(contents) = preview {
                                s.publish(contents);
                            } else if old.effective_rule() != new.effective_rule() {
                                s.rebuild_contents();
                            }
                        }
                        if owner.is_live() {
                            owner.run(|| done(id));
                        }
                    }
                }
            })
        });
    }

    fn prefer(self, p: Preference) {
        self.commit(Change::Preference(p), None, |_| {});
    }

    fn metric_row(self, metric: Metric, card_surface: bool) -> View {
        let adjust = move |dir| {
            let value = self.desired.with(|ty| {
                let v = metric.value(ty);
                *v = metric.adjust(*v, dir);
                *v
            });
            self.commit(Change::Metric(metric, value), None, |_| {});
        };
        let name = metric.name();
        let lower = name.to_lowercase();
        view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_3()
            .px(px(14.0))
            .py(px(10.0))
            .child(
                text(name)
                    .text_size(px(13.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(move || theme().foreground),
            )
            .child(stepper(
                move || {
                    metric.shown(*metric.value(&mut self.state.get().typography.clone()))
                },
                format!("Decrease {lower}"),
                move || adjust(-1.),
                format!("Increase {lower}"),
                move || adjust(1.),
                card_surface,
            ))
    }

    /// The typography, Refine paragraphs and the chapter rules; Settings
    /// also shows how TXT files open.
    pub(super) fn panel(self) -> AnyElement {
        let in_panel = self.session.is_some();
        let fonts = fonts::installed();
        let mut choices = vec![Choice::new("", "System font")];
        if let Ok(families) = &fonts {
            choices.extend(families.iter().map(|f| Choice::new(f.clone(), f.clone())));
        }
        let fonts_err = fonts.err();
        let manager = signal(false);
        let mut panel = if in_panel {
            view().gap_5()
        } else {
            view().gap_6()
        };
        if !in_panel {
            panel = panel.child(self.opening()).child(ui::separator());
        }
        let family = ui::select_field(
            move || choices.clone(),
            move || {
                Some(SharedString::from(
                    self.state
                        .get()
                        .typography
                        .family
                        .clone()
                        .unwrap_or_default(),
                ))
            },
            "System font",
        )
        .accessibility_label("Font family")
        .on_change(move |value: &Option<SharedString>| {
            let value = value.as_deref().unwrap_or_default().to_owned();
            self.commit(
                Change::Family((!value.is_empty()).then_some(value)),
                None,
                |_| {},
            )
        });
        let typo_header = view()
            .flex_row()
            .items_center()
            .justify_between()
            .gap_2()
            .child(if in_panel {
                section_title("Typography").into_element()
            } else {
                section_heading(
                    "Typography",
                    "Font family, size, line height, and letter spacing.",
                )
                .flex_1()
                .min_w(px(0.0))
                .into_element()
            })
            .child(action_labelled(
                Variant::Ghost,
                BtnSize::Sm,
                "Reset",
                "Reset typography",
                Some(Icon::RefreshCw),
                move || {
                    self.desired.replace(Typography::default());
                    self.prefer(Preference::ResetType);
                },
            ));
        let typo_card = view()
            .rounded_xl()
            .border_1()
            .border_color(move || theme().border)
            .bg(move || {
                if in_panel {
                    theme().background
                } else {
                    theme().card
                }
            })
            .overflow_hidden()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px(px(14.0))
                    .py(px(10.0))
                    .child(
                        text("Font family")
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    )
                    .child(
                        view()
                            .w(px(if in_panel { 154.0 } else { 220.0 }))
                            .flex_shrink_0()
                            .child(family),
                    ),
            )
            .child(fonts_err.map(|e| view().px(px(14.0)).pb_2().child(note(e))))
            .child(ui::separator())
            .child(self.metric_row(Metric::Size, in_panel))
            .child(ui::separator())
            .child(self.metric_row(Metric::Leading, in_panel))
            .child(ui::separator())
            .child(self.metric_row(Metric::Spacing, in_panel));
        panel = panel.child(view().gap_3().child(typo_header).child(typo_card));
        panel
            .child(ui::separator())
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        view().flex_1().min_w(px(0.0)).child(section_heading(
                            "Refine paragraphs",
                            "Merge blank lines and indent each paragraph by two characters.",
                        )),
                    )
                    .child(
                        ui::toggle_switch(move || self.collapse.get())
                            .accessibility_label("Refine paragraphs")
                            .flex_shrink_0()
                            .on_change(move |on: &bool| {
                                let next = *on;
                                self.collapse.set(next);
                                self.prefer(Preference::Collapse(next))
                            }),
                    ),
            )
            .child(ui::separator())
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(section_heading("Chapter rules", move || {
                                SharedString::from(self.rule_summary())
                            })),
                    )
                    .child(
                        action_labelled(
                            Variant::Outline,
                            BtnSize::Sm,
                            "Manage",
                            "Chapter rules",
                            None,
                            move || manager.set(true),
                        )
                        .flex_shrink_0(),
                    ),
            )
            .child(error_banner(move || self.error.get()))
            .child(ui::modal(
                move || manager.get(),
                680.0,
                move || manager.set(false),
                move || {
                    if let Some(session) = self.session {
                        session.hold_keys();
                    }
                    dialog_frame(
                        "Chapter rules",
                        move || manager.set(false),
                        rule_manager::manager(self),
                    )
                },
            ))
            .into_element()
    }

    fn rule_summary(self) -> String {
        let s = self.state.get();
        let name = |id: &str| {
            s.rules
                .iter()
                .find(|r| r.id == id)
                .map(|r| r.draft.name.clone())
                .unwrap_or_default()
        };
        let default = match &s.default_rule {
            biblio_core::text_reader::store::DefaultRule::Auto => "Auto-detect".to_owned(),
            biblio_core::text_reader::store::DefaultRule::Fixed(id) => name(id),
        };
        let custom = s
            .rules
            .iter()
            .filter(|r| biblio_core::text_reader::rules::preset_example(&r.id).is_none())
            .count() as u64;
        format!(
            "Default · {default} · {}",
            counted(custom, "custom rule", "custom rules")
        )
    }

    fn opening(self) -> AnyElement {
        let saved = match &self.state.get_untracked().opener {
            TxtOpener::BuiltIn => None,
            TxtOpener::External(s) => Some(s.clone()),
        };
        let program = signal(saved.clone().unwrap_or_default());
        let external = signal(saved.is_some());
        view()
            .gap_3()
            .child(section_heading(
                "Open TXT files",
                "Clicking a TXT file in the library opens it here.",
            ))
            .child(ui::segmented(
                "TXT opening preference",
                vec![
                    Segment::new("reader", "Text Reader"),
                    Segment::new("external", "External application"),
                ],
                move || if external.get() { "external" } else { "reader" },
                move |key| {
                    external.set(key == "external");
                    if key == "reader" {
                        self.prefer(Preference::Opener(TxtOpener::BuiltIn));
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
                                .label("Application name or path")
                                .placeholder("Application name or path")
                                .flex_1(),
                        )
                        .child(action_labelled(
                            Variant::Default,
                            BtnSize::Default,
                            "Save",
                            "Save external application",
                            None,
                            move || {
                                self.prefer(Preference::Opener(TxtOpener::External(
                                    program.get_untracked(),
                                )))
                            },
                        ))
                },
            ))
            .into_element()
    }
}

fn section_title(title: &'static str) -> Text {
    text(title)
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(move || theme().foreground)
}

/// Settings › Reader: Text Reader and Manga Reader sections.
pub(crate) fn settings_section() -> AnyElement {
    let tab = signal("text");
    view()
        .gap_5()
        .child(
            view()
                .pb_4()
                .border_b_1()
                .border_color(move || theme().border)
                .child(ui::segmented(
                    "Reader type",
                    vec![
                        Segment::new("text", "Text"),
                        Segment::new("manga", "Manga"),
                    ],
                    move || tab.get(),
                    move |key| tab.set(key),
                )),
        )
        .child(dynamic(move || match tab.get() {
            "manga" => untracked(super::manga::settings_section),
            _ => untracked(text_settings_section),
        }))
        .into_element()
}

fn text_settings_section() -> AnyElement {
    let nav = super::reader_nav();
    let store = ReaderStore::new(nav.library());
    let rx = nav
        .writes()
        .ordered(async move { store.load(None).await.map_err(|e| e.to_string()) });
    let loaded = signal_with(None::<Result<ReaderState, String>>, SignalEquals::Never);
    spawn(async move {
        loaded.set(Some(rx.await.map_err(|e| e.to_string()).and_then(|r| r)));
    });
    dynamic(move || match loaded.get() {
        None => note("Loading...").into_element(),
        Some(Err(e)) => error_line(move || e.clone()).into_element(),
        Some(Ok(mut state)) => {
            resolve_font(&mut state);
            untracked(|| {
                Controls::new(nav, signal_with(Rc::new(state), SignalEquals::Never), None).panel()
            })
        }
    })
}
