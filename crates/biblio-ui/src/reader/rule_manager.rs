//! The chapter rule manager. Selecting a card owns a disposable outline
//! preview; only Apply publishes that exact outline, after the book's
//! selection reached the ordered writer. Setting the default is separate.

mod editor;

use super::{
    contents,
    controls::{Change, Controls},
    kit::{action_labelled, caption, counted, error_banner, error_line, note, outline, primary, wrap_row},
    lane::Lane,
    session::ReaderSession,
};
use crate::ui::{self, BadgeVariant, BtnSize, Icon, Variant};
use biblio_core::text_reader::{
    rules::{AUTO_ID, Contents, PatternMode, RuleDraft, SavedRule, builtin_rule, preset_example},
    store::{BookRule, DefaultRule, Preference, RuleEdit},
};
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use std::rc::Rc;

const AUTO_NAME: &str = "Auto-detect";

fn default_for(id: &str) -> DefaultRule {
    if id == AUTO_ID {
        DefaultRule::Auto
    } else {
        DefaultRule::Fixed(id.into())
    }
}

#[derive(Clone, Copy)]
struct Manager {
    controls: Controls,
    selected: Signal<Option<String>>,
    editing: Signal<Option<(Option<String>, RuleDraft)>>,
    owner: Owner,
    previews: Lane,
}

pub(super) fn manager(controls: Controls) -> AnyElement {
    let m = Manager {
        controls,
        selected: signal(None),
        editing: signal(None),
        owner: Owner::current(),
        previews: Lane::with_parallelism(2),
    };
    dynamic(move || {
        if let Some((id, draft)) = m.editing.get() {
            untracked(|| editor::form(m, id, draft))
        } else {
            untracked(|| m.browse())
        }
    })
}

impl Manager {
    /// Commits under the manager's owner, so a result outlives an inspector
    /// or editor that closed meanwhile.
    fn commit(
        self,
        change: Change,
        preview: Option<Rc<Contents>>,
        done: impl FnOnce(Option<String>) + 'static,
    ) {
        self.owner
            .run(|| self.controls.commit(change, preview, done));
    }

    fn browse(self) -> AnyElement {
        let state = self.controls.state;
        let selected_rule = computed(move || {
            let id = self.selected.get()?;
            if id == AUTO_ID {
                Some((id, None))
            } else {
                state
                    .with(|s| s.rules.iter().find(|r| r.id == id).cloned())
                    .map(|r| (id, Some(r)))
            }
        });
        let rules = computed(move || state.get().rules.clone());
        let active_id = computed(move || {
            let s = state.get();
            let rule = if self.controls.session.is_some() {
                s.effective_rule()
            } else {
                s.default_rule.clone()
            };
            match rule {
                DefaultRule::Auto => AUTO_ID.to_owned(),
                DefaultRule::Fixed(id) => id,
            }
        });
        view()
            .gap_4()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        view()
                            .flex_1()
                            .min_w(px(0.0))
                            .px_3()
                            .py_1p5()
                            .rounded_lg()
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().card)
                            .child(
                                text(move || {
                                    let s = state.get();
                                    let name = |r: &DefaultRule| match r {
                                        DefaultRule::Auto => AUTO_NAME.into(),
                                        DefaultRule::Fixed(id) => s
                                            .rules
                                            .iter()
                                            .find(|r| &r.id == id)
                                            .map(|r| r.draft.name.clone())
                                            .unwrap_or_default(),
                                    };
                                    SharedString::from(if self.controls.session.is_some() {
                                        format!(
                                            "Default · {}   This book · {}",
                                            name(&s.default_rule),
                                            name(&s.effective_rule())
                                        )
                                    } else {
                                        format!("Default · {}", name(&s.default_rule))
                                    })
                                })
                                .text_xs()
                                .text_color(move || ui::token("on-surface-variant"))
                                .number_of_lines(1),
                            ),
                    )
                    .child(action_labelled(
                        Variant::Default,
                        BtnSize::Sm,
                        "New rule",
                        "New rule",
                        Some(Icon::Plus),
                        move || self.editing.set(Some((None, editor::blank()))),
                    )),
            )
            .child(when(
                move || selected_rule.with(|r| r.is_some()),
                move || {
                    dynamic(move || {
                        selected_rule.get().map_or_else(
                            || view().into_element(),
                            |(id, rule)| untracked(|| self.inspector(id, rule)),
                        )
                    })
                },
            ))
            .child(error_banner(move || self.controls.error.get()))
            .child(dynamic(move || {
                let rules = rules.get();
                untracked(|| {
                    let mut items: Vec<(String, String, Option<SavedRule>)> =
                        vec![(AUTO_ID.into(), AUTO_NAME.into(), None)];
                    items.extend(
                        rules
                            .into_iter()
                            .map(|r| (r.id.clone(), r.draft.name.clone(), Some(r))),
                    );
                    let rows = items
                        .chunks(3)
                        .map(|chunk| {
                            let mut row = view().flex_row().gap_3().w_full();
                            for (id, name, rule) in chunk {
                                row = row.child(self.card(id, name, rule.as_ref(), active_id));
                            }
                            for _ in chunk.len()..3 {
                                row = row.child(view().flex_1().min_w(px(0.0)));
                            }
                            row
                        })
                        .collect::<Vec<_>>();
                    view().gap_3().children(rows)
                })
            }))
            .into_element()
    }

    fn card(
        self,
        id: &str,
        name: &str,
        rule: Option<&SavedRule>,
        active_id: Memo<String>,
    ) -> AnyElement {
        let is_modified = rule
            .is_some_and(|r| builtin_rule(&r.id).is_some_and(|base| base.draft != r.draft));
        let show_preset_example = rule.is_some_and(|r| {
            builtin_rule(&r.id).is_some_and(|base| {
                base.draft.mode == r.draft.mode && base.draft.chapter == r.draft.chapter
            })
        });
        let id = stored(id.to_owned());
        let on = move || self.selected.get().as_ref() == Some(&id.get());
        let is_active = move || active_id.get() == id.get();
        let header = view()
            .w_full()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .justify_between()
            .gap_1p5()
            .child(
                ui::field_label(name.to_owned())
                    .text_left()
                    .number_of_lines(1)
                    .flex_1()
                    .min_w(px(0.0)),
            )
            .child(is_modified.then(|| {
                ui::mono("Modified")
                    .text_size(px(10.0))
                    .text_color(move || theme().muted_foreground)
            }))
            .child(when(is_active, move || {
                view()
                    .size(px(6.0))
                    .rounded_full()
                    .bg(move || theme().primary)
                    .flex_shrink_0()
            }));
        let mut card = button()
            .flex_1()
            .min_w(px(0.0))
            .min_h(px(if self.controls.session.is_some() {
                96.0
            } else {
                72.0
            }))
            .items_start()
            .justify_between()
            .gap_2()
            .p(px(14.0))
            .rounded_xl()
            .border_1()
            .overflow_hidden()
            .accessibility_label(name.to_owned())
            .selected(on)
            .border_color(move || theme().border)
            .bg(move || theme().card)
            .hover(|s| s.bg(move || theme().secondary.opacity(0.6)))
            .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
            .style_when(on, |s| {
                s.border_color(move || theme().primary)
                    .bg(move || theme().primary.opacity(0.08))
            })
            .on_press(move || self.selected.set(Some(id.get())));
        if let Some(s) = self.controls.session {
            card = card.child(dynamic(move || {
                let Some(survey) = s.survey.get() else {
                    return view()
                        .w_full()
                        .min_w(px(0.0))
                        .gap_1p5()
                        .child(header.clone())
                        .child(
                            caption(move || SharedString::from(s.scan_status.get()))
                                .text_left()
                                .w_full()
                                .min_w(px(0.0)),
                        )
                        .into_element();
                };
                let Some(card) = survey.cards.iter().find(|c| c.id == id.get()) else {
                    return view()
                        .w_full()
                        .min_w(px(0.0))
                        .gap_1p5()
                        .child(header.clone())
                        .child(caption("Scanning chapters…").text_left().w_full().min_w(px(0.0)))
                        .into_element();
                };
                let stats = match &card.stats {
                    Ok(stats) => stats,
                    Err(e) => {
                        let e = e.to_string();
                        return view()
                            .w_full()
                            .min_w(px(0.0))
                            .gap_1p5()
                            .child(header.clone())
                            .child(
                                error_line(move || e.clone())
                                    .text_xs()
                                    .text_left()
                                    .w_full()
                                    .min_w(px(0.0)),
                            )
                            .into_element();
                    }
                };
                let counts = view()
                    .w_full()
                    .min_w(px(0.0))
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(caption(counted(stats.chapters, "chapter", "chapters")))
                    .child((stats.volumes > 0).then(|| {
                        caption(format!("· {}", counted(stats.volumes, "volume", "volumes")))
                    }));
                let mut top = view()
                    .w_full()
                    .min_w(px(0.0))
                    .items_start()
                    .gap_1()
                    .child(header.clone())
                    .child(counts);
                if card.id == AUTO_ID {
                    let detected = survey
                        .cards
                        .iter()
                        .find(|r| Some(&r.id) == survey.detected.as_ref())
                        .map_or("No matching preset", |r| r.name.as_str());
                    top = top.child(
                        caption(format!("Detected · {detected}"))
                            .text_left()
                            .w_full()
                            .min_w(px(0.0))
                            .number_of_lines(1),
                    );
                }
                let example = match stats.example.clone() {
                    Some(example) => untracked(|| {
                        contents::title_text(s, example, |s| {
                            caption(s)
                                .italic()
                                .text_left()
                                .w_full()
                                .min_w(px(0.0))
                                .number_of_lines(1)
                                .into_element()
                        })
                    }),
                    None => caption("No matching example")
                        .text_left()
                        .w_full()
                        .min_w(px(0.0))
                        .number_of_lines(1)
                        .into_element(),
                };
                view()
                    .w_full()
                    .flex_1()
                    .min_w(px(0.0))
                    .justify_between()
                    .gap_2()
                    .child(top)
                    .child(
                        view()
                            .w_full()
                            .min_w(px(0.0))
                            .overflow_hidden()
                            .child(example),
                    )
                    .into_element()
            }));
        } else {
            card = card.child(header);
            if show_preset_example && let Some(example) = preset_example(&id.get()) {
                card = card.child(
                    view()
                        .w_full()
                        .min_w(px(0.0))
                        .overflow_hidden()
                        .child(
                            caption(example)
                                .italic()
                                .text_left()
                                .w_full()
                                .min_w(px(0.0))
                                .number_of_lines(1),
                        ),
                );
            }
        }
        card.into_element()
    }

    fn inspector(self, id: String, rule: Option<SavedRule>) -> AnyElement {
        let name = rule
            .as_ref()
            .map_or(AUTO_NAME, |r| r.draft.name.as_str())
            .to_owned();
        let selected = stored(id);
        let mut actions = wrap_row().child(outline("Set as default", move || {
            self.commit(
                Change::Preference(Preference::Default(default_for(&selected.get()))),
                None,
                |_| {},
            )
        }));
        let mut header_badge: Option<View> = None;
        let summary: View;
        if let Some(rule) = rule {
            let base = builtin_rule(&rule.id);
            let is_builtin = base.is_some();
            let is_modified = base.as_ref().is_some_and(|b| b.draft != rule.draft);
            if is_builtin {
                header_badge = Some(if is_modified {
                    ui::badge(BadgeVariant::Default, "Built-in · Modified")
                } else {
                    ui::badge(BadgeVariant::Secondary, "Built-in")
                });
            }
            let mode_label = match rule.draft.mode {
                PatternMode::Template => "TEMPLATE",
                PatternMode::Regex => "REGEX",
            };
            summary = view()
                .gap_2()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().background)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(
                            ui::mono_label(mode_label)
                                .text_size(px(10.0))
                                .text_color(move || theme().muted_foreground),
                        ),
                )
                .child(expression_row("Chapter", Some(rule.draft.chapter.clone())))
                .child(expression_row("Volume", rule.draft.volume.clone()));
            let draft = stored(rule.draft);
            actions = actions
                .child(outline("Edit rule", move || {
                    self.editing.set(Some((Some(selected.get()), draft.get())))
                }))
                .child(outline("Duplicate rule", move || {
                    let mut copy = draft.get();
                    copy.name = format!("{} copy", copy.name);
                    self.editing.set(Some((None, copy)));
                }));
            if is_modified {
                actions = actions.child(outline("Reset to default", move || {
                    self.commit(Change::Rule(RuleEdit::Reset(selected.get())), None, |_| {})
                }));
            }
            if !is_builtin {
                actions = actions.child(super::kit::action(
                    ui::Variant::Destructive,
                    "Delete rule",
                    move || {
                        self.commit(
                            Change::Rule(RuleEdit::Remove(selected.get())),
                            None,
                            move |_| self.selected.set(None),
                        )
                    },
                ));
            }
        } else {
            summary = view().child(caption(
                "Automatically selects the best-matching built-in preset for this book.",
            ));
        }
        let mut panel = view()
            .gap_3()
            .p_4()
            .rounded_xl()
            .border_1()
            .border_color(move || theme().border)
            .bg(move || theme().card)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .flex_1()
                            .min_w(px(0.0))
                            .child(ui::serif_text(name).text_xl().number_of_lines(1))
                            .child(header_badge),
                    )
                    .child(action_labelled(
                        Variant::Ghost,
                        BtnSize::Sm,
                        "Close",
                        "Cancel selection",
                        None,
                        move || self.selected.set(None),
                    )),
            )
            .child(summary)
            .child(actions);
        if let Some(s) = self.controls.session {
            panel = panel.child(self.preview(s, selected.get()));
        }
        panel.into_element()
    }

    fn preview(self, session: ReaderSession, id: String) -> AnyElement {
        let result = signal_with(None::<Rc<Contents>>, SignalEquals::Never);
        let status = signal(String::new());
        let volumes = signal(0_u64);
        let expected = stored(None::<SavedRule>);
        let lane = self.previews;
        cleanup(move || lane.cancel());
        let key = stored(id);
        let candidate = computed(move || {
            let id = key.get();
            let state = self.controls.state.get();
            let selected = if id == AUTO_ID {
                let Some(survey) = session.survey.get() else {
                    return Err(session.scan_status.get());
                };
                survey.detected.clone()
            } else {
                Some(id)
            };
            Ok(selected.and_then(|id| state.rules.iter().find(|r| r.id == id).cloned()))
        });
        effect(move || {
            let draft = match candidate.get() {
                Ok(rule) => rule,
                Err(message) => {
                    lane.cancel();
                    result.set(None);
                    volumes.set(0);
                    status.set(message);
                    return;
                }
            };
            expected.replace(draft.clone());
            lane.cancel();
            result.set(None);
            volumes.set(0);
            let Some(rule) = draft else {
                status.set("0 chapters".into());
                result.set(Some(Rc::new(Contents::default())));
                return;
            };
            status.set("Preparing preview…".into());
            let book = session.book.get();
            let scan = session.outliner.get();
            lane.run(
                move |stop| (scan.0)(&book, &rule.draft, stop),
                move |r| match r {
                    Err(e) => {
                        volumes.set(0);
                        status.set(e);
                    }
                    Ok(c) => {
                        volumes.set(c.volumes);
                        status.set(counted(c.chapters, "chapter", "chapters"));
                        result.set(Some(Rc::new(c)));
                    }
                },
            );
        });
        view()
            .gap_2()
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap_1p5()
                    .child(note(move || {
                        SharedString::from(format!("Preview · {}", status.get()))
                    }))
                    .child(when(
                        move || volumes.get() > 0,
                        move || {
                            note(move || {
                                SharedString::from(format!(
                                    "· {}",
                                    counted(volumes.get(), "volume", "volumes")
                                ))
                            })
                        },
                    )),
            )
            .child(when(
                move || result.with(|r| r.is_some()),
                move || {
                    view()
                        .gap_3()
                        .child(
                            contents::list(session, result, None)
                                .h(px(168.0))
                                .px_3()
                                .py_1()
                                .rounded_lg()
                                .border_1()
                                .border_color(move || theme().border)
                                .bg(move || theme().background),
                        )
                        .child(
                            view()
                                .flex_row()
                                .child(primary("Apply to this book", move || {
                                    let id = key.get();
                                    let submitted = id.clone();
                                    let selection = if id == AUTO_ID {
                                        BookRule::Auto
                                    } else {
                                        BookRule::Fixed(id)
                                    };
                                    self.commit(
                                        Change::Apply {
                                            id: session.id,
                                            selection,
                                            expected: expected.get(),
                                            encoding: self
                                                .controls
                                                .state
                                                .get_untracked()
                                                .book
                                                .as_ref()
                                                .and_then(|b| b.encoding),
                                            book: session.book.get(),
                                        },
                                        result.get_untracked(),
                                        move |_| {
                                            if self.selected.get_untracked().as_ref()
                                                == Some(&submitted)
                                            {
                                                self.selected.set(None);
                                            }
                                        },
                                    );
                                })),
                        )
                },
            ))
            .into_element()
    }
}

fn expression_row(label: &'static str, expr: Option<String>) -> View {
    let value = match expr {
        Some(pattern) => ui::mono(pattern)
            .text_xs()
            .text_color(move || theme().foreground)
            .number_of_lines(2)
            .flex_1()
            .min_w(px(0.0)),
        None => caption("None").italic().flex_1().min_w(px(0.0)),
    };
    view()
        .flex_row()
        .items_start()
        .gap_3()
        .child(caption(label).w(px(56.0)).flex_shrink_0())
        .child(value)
}
