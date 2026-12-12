use super::*;
use biblio_core::text_reader::rules::{ChapterRule, Heading, PatternMode};
use nsh_core::{
    element::Input,
    text_edit::{byte_to_utf16, utf16_to_byte},
};

pub(super) fn blank() -> RuleDraft {
    RuleDraft {
        name: String::new(),
        mode: PatternMode::Template,
        chapter: String::new(),
        volume: None,
    }
}

/// An expression input that remembers its selection, so a placeholder
/// button inserts at the caret.
#[derive(Clone, Copy)]
struct Expression {
    value: Signal<String>,
    selection: Stored<Selection>,
    element: ElementRef,
}

impl Expression {
    fn new(value: String) -> Self {
        let end = value.encode_utf16().count() as u32;
        Self {
            value: signal(value),
            selection: stored(Selection { start: end, end }),
            element: element_ref(),
        }
    }

    fn input(self, name: &'static str, target: Stored<Self>) -> Input {
        ui::text_field(self.value)
            .label(name)
            .element_ref(&self.element)
            .on_focus(move || {
                target.replace(self);
            })
            .on_selection_change(move |range: &Selection| {
                self.selection.replace(*range);
            })
    }

    fn insert(self, token: &str) {
        let range = self.selection.get();
        let mut text = self.value.get_untracked();
        let a = utf16_to_byte(&text, range.start.min(range.end));
        let b = utf16_to_byte(&text, range.start.max(range.end));
        text.replace_range(a..b, token);
        let at = byte_to_utf16(&text, a + token.len());
        self.value.set(text);
        self.selection.replace(Selection { start: at, end: at });
        self.element.focus();
        self.element.set_selection(at, at);
    }
}

pub(super) fn form(m: Manager, id: Option<String>, draft: RuleDraft) -> AnyElement {
    let editing = id.is_some();
    let id = stored(id);
    let name = signal(draft.name);
    let mode = signal(draft.mode);
    let chapter = Expression::new(draft.chapter);
    let volume = Expression::new(draft.volume.unwrap_or_default());
    let target = stored(chapter);
    let sample = signal(String::new());
    let result = signal(String::new());
    let draft = move || RuleDraft {
        name: name.get_untracked().trim().to_owned(),
        mode: mode.get_untracked(),
        chapter: chapter.value.get_untracked(),
        volume: Some(volume.value.get_untracked()).filter(|s| !s.trim().is_empty()),
    };
    let saving = signal(false);
    effect(move || {
        if !m.controls.error.get().is_empty() {
            saving.set(false);
        }
    });
    let save = move |make_default| {
        if saving.get_untracked() {
            return;
        }
        let draft = draft();
        if draft.name.is_empty() {
            result.set("Enter a rule name".into());
            return;
        }
        if let Err(e) = ChapterRule::compile(&draft) {
            result.set(e.to_string());
            return;
        }
        saving.set(true);
        m.commit(
            Change::Rule(RuleEdit::Save {
                id: id.get(),
                draft,
                make_default,
            }),
            None,
            move |id| {
                m.selected.set(id);
                m.editing.set(None);
            },
        );
    };
    let field = |label: &'static str, control: Input| {
        view()
            .gap_1p5()
            .child(ui::field_label(label))
            .child(control)
    };
    view()
        .gap_4()
        .child(
            ui::serif_text(if editing { "Edit rule" } else { "New rule" })
                .text_xl()
                .role(AccessibilityRole::Header),
        )
        .child(field("Rule name", ui::text_field(name).label("Rule name")))
        .child(ui::segmented(
            "Pattern mode",
            vec![
                ui::Segment::new("template", "Template"),
                ui::Segment::new("regex", "Regular expression"),
            ],
            move || {
                if mode.get() == PatternMode::Template {
                    "template"
                } else {
                    "regex"
                }
            },
            move |key| {
                mode.set(if key == "template" {
                    PatternMode::Template
                } else {
                    PatternMode::Regex
                })
            },
        ))
        .child(field(
            "Chapter expression",
            chapter.input("Chapter expression", target),
        ))
        .child(field(
            "Volume expression (optional)",
            volume.input("Volume expression", target),
        ))
        .child(when(
            move || mode.get() == PatternMode::Template,
            move || {
                wrap_row()
                    .child(caption("Insert placeholder"))
                    .children(["{序号}", "{标题}"].map(|token| {
                        super::super::kit::action(ui::Variant::Secondary, token, move || {
                            target.get().insert(token)
                        })
                    }))
            },
        ))
        .child(ui::separator())
        .child(
            view()
                .flex_row()
                .items_end()
                .gap_2()
                .child(view().flex_1().child(field(
                    "Example heading",
                    ui::text_field(sample).label("Example heading"),
                )))
                .child(action_labelled(
                    Variant::Outline,
                    BtnSize::Default,
                    "Test example",
                    "Test example",
                    None,
                    move || {
                        let answer = ChapterRule::compile(&draft())
                            .and_then(|r| r.probe(&sample.get_untracked()));
                        result.set(match answer {
                            Ok(Some(Heading::Volume)) => "Example · Volume".into(),
                            Ok(Some(Heading::Chapter)) => "Example · Chapter".into(),
                            Ok(None) => "Example · No match".into(),
                            Err(e) => e.to_string(),
                        })
                    },
                )),
        )
        .child(when(
            move || !result.get().is_empty(),
            move || note(move || SharedString::from(result.get())),
        ))
        .child(
            view()
                .pt_3()
                .border_t_1()
                .border_color(move || theme().border)
                .child(
                    wrap_row()
                        .justify_end()
                        .child(
                            action_labelled(
                                Variant::Ghost,
                                BtnSize::Default,
                                "Cancel",
                                "Cancel edit",
                                None,
                                move || m.editing.set(None),
                            )
                            .disabled(saving),
                        )
                        .child(
                            action_labelled(
                                Variant::Outline,
                                BtnSize::Default,
                                "Save and set default",
                                "Save and set default",
                                None,
                                move || save(true),
                            )
                            .disabled(saving),
                        )
                        .child(
                            action_labelled(
                                Variant::Default,
                                BtnSize::Default,
                                "Save rule",
                                "Save rule",
                                None,
                                move || save(false),
                            )
                            .disabled(saving),
                        ),
                ),
        )
        .child(error_banner(move || m.controls.error.get()))
        .into_element()
}
