//! `TokenSearchBar.tsx`: the Library's Photos-style search. Field
//! keywords (`tag`, `author`, `cache`…) turn into filter chips through
//! autocomplete; what is left in the box is free-text search.
//!
//! The combobox logic lives in [`crate::model::token_search`]; this is
//! its view over `nsh_base`'s input, with the suggestions in an overlay
//! below it. `nsh_base::combobox` is not used: it filters rows by their
//! title and owns Return and Tab, while this bar commits free text on
//! Return, opens field rows without filtering by the keyword, and lets
//! Tab leave unless the user chose a row.

use super::{Callback, Reader};
use crate::{
    model::{
        filters::{Condition, describe_condition},
        search_tokens::SearchSuggestion,
        token_search::{SearchEffect, SearchInputs, SearchKey, TokenSearch},
    },
    ui::{BtnSize, Icon, Variant, btn, icon_sized, token},
};
use biblio_core::commands::{Author, Tag};
use nsh_base::{button, input, theme};
use nsh_core::{AutoFill, keymap::When, prelude::*};
use std::{collections::HashMap, rc::Rc, time::Duration};

/// How long typing must pause before the text commits.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// What the bar reads and reports. The conditions are the ones the filter
/// popover edits; the bar adds and removes chips through
/// `on_conditions_change`.
#[derive(Clone)]
pub struct TokenSearchBarProps {
    /// The live text of the box.
    pub text: Signal<String>,
    /// Hears the text to search: 300 ms after the last edit, at once on
    /// Return, with each new chip, and `""` from the clear button.
    pub on_commit: Callback<String>,
    pub conditions: Reader<Vec<Condition>>,
    pub on_conditions_change: Callback<Vec<Condition>>,
    pub tags: Reader<Vec<Tag>>,
    pub authors: Reader<Vec<Author>>,
    pub placeholder: &'static str,
}

/// The bar's handles, `Copy` for the closures.
#[derive(Clone, Copy)]
struct Bar {
    state: Signal<TokenSearch>,
    text: Signal<String>,
    props: Stored<TokenSearchBarProps>,
    field: ElementRef,
    composing: Signal<bool>,
}

impl Bar {
    /// Runs `f` on the bar's state with what it reads, untracked, and does
    /// what it asks of the owner.
    fn act(self, f: impl FnOnce(&mut TokenSearch, SearchInputs) -> Vec<SearchEffect>) {
        let props = self.props.get();
        let text = self.text.get_untracked();
        let conditions = untracked(|| (props.conditions)());
        let tags = untracked(|| (props.tags)());
        let authors = untracked(|| (props.authors)());
        let mut state = self.state.get_untracked();
        let effects = f(
            &mut state,
            SearchInputs {
                text: &text,
                conditions: &conditions,
                tags: &tags,
                authors: &authors,
            },
        );
        batch(|| {
            self.state.set(state);
            for effect in effects {
                match effect {
                    SearchEffect::SetConditions(next) => (props.on_conditions_change)(next),
                    SearchEffect::Commit(query) => (props.on_commit)(query),
                    SearchEffect::SetText(next) => self.text.set(next),
                }
            }
        });
    }

    /// A key: true when the bar took it.
    fn key(self, key: SearchKey) -> bool {
        if self.composing.get_untracked() {
            return false;
        }
        let mut taken = false;
        self.act(|state, inputs| {
            let effects = state.key(key, inputs);
            taken = effects.is_some();
            effects.unwrap_or_default()
        });
        taken
    }

    /// A row chosen with the pointer: the box keeps the keyboard.
    fn choose(self, row: SearchSuggestion) {
        self.act(|state, inputs| state.choose(&row, inputs));
        self.field.focus();
    }

    /// The suggestion rows (tracked).
    fn rows(self) -> Vec<SearchSuggestion> {
        let props = self.props.get();
        let conditions = (props.conditions)();
        let tags = (props.tags)();
        let authors = (props.authors)();
        self.text.with(|text| {
            self.state.with(|state| {
                state.suggestions(SearchInputs {
                    text,
                    conditions: &conditions,
                    tags: &tags,
                    authors: &authors,
                })
            })
        })
    }
}

/// `TokenSearchBar`.
pub fn token_search_bar(props: TokenSearchBarProps) -> View {
    let bar = Bar {
        state: signal(TokenSearch::default()),
        text: props.text,
        props: stored(props.clone()),
        field: element_ref(),
        composing: signal(false),
    };
    follow_debounce(props.text, props.on_commit.clone());

    let anchor = element_ref();
    let width = signal(None::<Points>);
    let focused = signal(false);
    let rows = computed(move || bar.rows());
    let highlighted = computed(move || {
        let len = rows.with(Vec::len);
        bar.state.with(|s| s.highlighted(len))
    });
    bind_keys(bar, focused, rows);
    on_key("mod+k", move |_| {
        let settings_open =
            use_context::<crate::store::AppState>().is_some_and(|s| s.settings_open.get_untracked());
        let reader_open =
            use_context::<crate::reader::ReaderNav>().is_some_and(|r| r.is_open());
        if !settings_open && !reader_open {
            bar.field.focus();
        }
    });

    let conditions = props.conditions.clone();
    let tags = props.tags.clone();
    let authors = props.authors.clone();
    let describe = Rc::new(move |c: &Condition| {
        let tags: HashMap<i64, Tag> = untracked(|| (tags)())
            .into_iter()
            .map(|t| (t.id, t))
            .collect();
        let authors: HashMap<i64, Author> = untracked(|| (authors)())
            .into_iter()
            .map(|a| (a.id, a))
            .collect();
        describe_condition(c, &tags, &authors)
    });
    let placeholder = props.placeholder;
    let has_conditions = {
        let conditions = conditions.clone();
        move || !conditions().is_empty()
    };
    let shows_clear = {
        let has_conditions = has_conditions.clone();
        move || {
            bar.text.with(|t| !t.is_empty())
                || has_conditions()
                || bar.state.with(|s| s.pending_field.is_some())
        }
    };

    view()
        .w_full()
        .child(
            view()
                .element_ref(&anchor)
                .on_layout(move |frame: &Bounds<Points>| width.set(Some(frame.size.width)))
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(6.0))
                .min_h(px(36.0))
                .w_full()
                .px_2p5()
                .py_1()
                .rounded_lg()
                .border_1()
                .border_color(move || {
                    if focused.get() {
                        theme().ring
                    } else {
                        theme().border
                    }
                })
                .bg(move || theme().card)
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .child(
                    icon_sized(Icon::Search, 16.0)
                        .ml_1()
                        .text_color(move || theme().muted_foreground),
                )
                .child(each(
                    move || conditions(),
                    |c: &Condition| c.id.clone(),
                    move |c, _| chip(bar, c, describe.clone()),
                ))
                .child(when(
                    move || bar.state.with(|s| s.pending_field.is_some()),
                    move || pending_chip(bar),
                ))
                .child(
                    input()
                        .element_ref(&bar.field)
                        .flex_1()
                        .min_w(px(128.0))
                        .py_1()
                        .text_size(px(13.0))
                        .text_color(move || theme().foreground)
                        .placeholder_color(|| color(theme().muted_foreground.opacity(0.8)))
                        .caret_color(|| color(theme().primary))
                        .selection_color(|| color(token("selection")))
                        // The platform's spelling tip takes ArrowDown before
                        // the list sees it (macOS), so corrections are off.
                        .auto_correct(false)
                        .auto_capitalize(AutoCapitalize::None)
                        .auto_fill(AutoFill::Off)
                        .role(AccessibilityRole::Combobox)
                        .label("Search files and filters")
                        .accessibility_state(move || AccessibilityState {
                            expanded: Some(rows.with(|r| !r.is_empty())),
                            has_popup: true,
                            ..AccessibilityState::default()
                        })
                        .placeholder(move || {
                            let has = has_conditions();
                            bar.state.with(|s| s.placeholder(has, placeholder))
                        })
                        .value(move || bar.text.get())
                        .on_change(move |next: &str| {
                            let next = next.to_owned();
                            batch(|| {
                                bar.text.set(next.clone());
                                bar.state.update(|s| s.text_changed(&next));
                            });
                        })
                        .on_focus(move || {
                            focused.set(true);
                            bar.state.update(TokenSearch::focus);
                        })
                        .on_blur(move || focused.set(false))
                        .on_composition_change(move |c: &Composition| {
                            bar.composing.set(c.composing)
                        })
                        .on_key_press(move |key: &str| {
                            if key == "Backspace" {
                                bar.key(SearchKey::Backspace);
                            }
                        })
                        .submit_behavior(SubmitBehavior::Submit)
                        .on_submit(move |_: &str| {
                            bar.key(SearchKey::Enter);
                        }),
                )
                .child(
                    when(shows_clear, move || {
                        btn(Variant::Ghost, BtnSize::Icon)
                            .size_7()
                            .flex_shrink_0()
                            .accessibility_label("Clear search")
                            .on_press(move || {
                                bar.act(|state, _| state.clear());
                                bar.field.focus();
                            })
                            .child(icon_sized(Icon::X, 16.0))
                    })
                    .otherwise(|| {
                        view()
                            .px(px(6.0))
                            .py(px(2.0))
                            .flex_shrink_0()
                            .rounded_md()
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().secondary)
                            .child(
                                crate::ui::mono_label("⌘K")
                                    .text_size(px(11.0))
                                    .text_color(move || theme().muted_foreground),
                            )
                    }),
                ),
        )
        .child(when(
            move || rows.with(|r| !r.is_empty()),
            move || {
                overlay()
                    .anchor(&anchor)
                    .placement(Placement::Bottom)
                    .align(Align::Start)
                    .offset(px(4.0))
                    .on_press_outside(move |_: &Point<Points>| {
                        bar.state.update(TokenSearch::press_outside)
                    })
                    .child(list(bar, rows, highlighted, width))
            },
        ))
}

/// Commits the text 300 ms after the last edit (not on mount).
fn follow_debounce(text: Signal<String>, on_commit: Callback<String>) {
    let first_run = stored(true);
    effect(move || {
        let query = text.get();
        if first_run.replace(false) {
            return;
        }
        let commit = on_commit.clone();
        // Owned by this effect: the next edit drops the pending commit.
        spawn(async move {
            timer(DEBOUNCE).await;
            commit(query);
        });
    });
}

/// The arrows, Escape and Tab while the box has the keyboard. Return and
/// Backspace come through the input itself. Tab is bound only while it
/// accepts a row, so otherwise it moves the focus on.
fn bind_keys(bar: Bar, focused: Signal<bool>, rows: Memo<Vec<SearchSuggestion>>) {
    effect(move || {
        if !focused.get() {
            return;
        }
        let has_rows = rows.with(|r| !r.is_empty());
        let (open, pending) = bar.state.with(|s| (s.open, s.pending_field.is_some()));
        let tab = bar
            .state
            .with(|s| s.open && s.highlight_chosen && s.highlighted(rows.with(Vec::len)).is_some());
        let options = || KeyOptions {
            when: When::Always,
            repeat: true,
            ..Default::default()
        };
        if has_rows {
            on_key_with("down", options(), move |_| {
                bar.key(SearchKey::ArrowDown);
            });
            on_key_with("up", options(), move |_| {
                bar.key(SearchKey::ArrowUp);
            });
        }
        if open || pending {
            on_key_with("escape", options(), move |_| {
                bar.key(SearchKey::Escape);
            });
        }
        if tab {
            on_key_with("tab", options(), move |_| {
                bar.key(SearchKey::Tab);
            });
        }
    });
}

/// A condition chip with its remove button.
fn chip(bar: Bar, c: ReadSignal<Condition>, describe: Rc<dyn Fn(&Condition) -> String>) -> View {
    let label = move || c.with(|c| describe(c));
    let remove_label = {
        let label = label.clone();
        move || -> Option<SharedString> { Some(format!("Remove {}", label()).into()) }
    };
    view()
        .flex_row()
        .items_center()
        .gap_1()
        .h_6()
        .max_w(px(180.0))
        .px(px(6.0))
        .rounded_md()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || token("primary-container"))
        .child(
            crate::ui::mono(label)
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .number_of_lines(1u32)
                .text_color(move || token("on-primary-container")),
        )
        .child(
            button()
                .p(px(2.0))
                .rounded_sm()
                .text_color(move || theme().muted_foreground)
                .hover(|s| s.text_color(move || theme().foreground))
                .accessibility_label(remove_label)
                .on_press(move || {
                    let id = c.with_untracked(|c| c.id.clone());
                    bar.act(|state, inputs| state.remove(&id, inputs));
                })
                .child(icon_sized(Icon::X, 12.0)),
        )
}

/// The chip of the field whose values the list shows.
fn pending_chip(bar: Bar) -> View {
    view()
        .flex_row()
        .items_center()
        .h_6()
        .px(px(6.0))
        .rounded_md()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || token("primary-container"))
        .child(
            crate::ui::mono(move || bar.state.with(|s| s.pending_label().unwrap_or_default()))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || token("on-primary-container")),
        )
}

/// The suggestion list, as wide as the bar.
fn list(
    bar: Bar,
    rows: Memo<Vec<SearchSuggestion>>,
    highlighted: Memo<Option<usize>>,
    width: Signal<Option<Points>>,
) -> View {
    view()
        .test_id("token-search-list")
        .role(AccessibilityRole::List)
        .w(move || width.get().map_or(px(320.0), |w| w))
        .max_h(px(280.0))
        .rounded_xl()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().popover)
        .text_color(move || theme().popover_foreground)
        .shadow_lg()
        .overflow_hidden()
        .child(
            scroll()
                .flex_shrink(1.0)
                .min_h(px(0.0))
                .max_h(px(240.0))
                .child(view().p_1().child(each(
                    move || rows.get().into_iter().enumerate().collect::<Vec<_>>(),
                    |(index, row): &(usize, SearchSuggestion)| format!("{index}:{}", row.label()),
                    move |row, _| {
                        let (index, suggestion) = row.get_untracked();
                        let selected = move || highlighted.get() == Some(index);
                        let hint = suggestion.hint();
                        let label: SharedString = suggestion.label().to_owned().into();
                        button()
                            .flex_row()
                            .items_center()
                            .justify_between()
                            .w_full()
                            .px(px(10.0))
                            .py_1p5()
                            .rounded_lg()
                            .transition_colors()
                            .duration(120.0)
                            .ease_out()
                            .style_when(selected, |s| {
                                s.bg(move || theme().secondary)
                                    .text_color(move || theme().foreground)
                            })
                            .hover(|s| s.bg(move || theme().secondary.opacity(0.7)))
                            .accessibility_label(label.clone())
                            .selected(selected)
                            .on_mouse_enter(move |_: &MouseEvent| {
                                bar.state.update(|s| s.hover(index))
                            })
                            .on_press(move || bar.choose(suggestion.clone()))
                            .child(
                                text(label)
                                    .text_sm()
                                    .font_weight(FontWeight::MEDIUM)
                                    .number_of_lines(1u32),
                            )
                            .child(hint.map(|hint| {
                                crate::ui::mono(hint)
                                    .ml_2()
                                    .flex_shrink_0()
                                    .text_size(px(11.0))
                                    .text_color(move || theme().muted_foreground)
                            }))
                    },
                ))),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .px_3()
                .py_1p5()
                .border_t_1()
                .border_color(move || theme().border)
                .bg(move || theme().secondary)
                .child(
                    crate::ui::mono_label("↑↓ Navigate · ↵ Select · Esc Dismiss")
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
}
