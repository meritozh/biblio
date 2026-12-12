//! `SearchBar.tsx`: a search field that commits its text after a pause,
//! on Return, and on its clear button.

use super::Callback;
use crate::ui::{BtnSize, Icon, Variant, btn, field_style, icon_sized};
use nsh_base::{input, theme};
use nsh_core::prelude::*;
use std::time::Duration;

/// How long typing must pause before the text commits.
const DEBOUNCE: Duration = Duration::from_millis(300);

/// `SearchBar`: `value` is the caller's draft; `on_search` hears the text
/// to search, 300 ms after the last edit (not on mount), at once on
/// Return, and `""` from the clear button, which also empties the draft.
/// `label` names the field for assistive technology.
pub fn search_bar(
    value: Signal<String>,
    on_search: Callback<String>,
    placeholder: &'static str,
    label: &'static str,
) -> View {
    let first_run = stored(true);
    let debounced = on_search.clone();
    effect(move || {
        let text = value.get();
        if first_run.replace(false) {
            return;
        }
        let search = debounced.clone();
        spawn(async move {
            timer(DEBOUNCE).await;
            search(text);
        });
    });
    let submit = on_search.clone();
    view()
        .relative()
        .flex_row()
        .items_center()
        .child(
            field_style(input())
                .pl_9()
                .pr_9()
                .value(move || value.get())
                .on_change(move |next: &str| value.set(next.to_owned()))
                .submit_behavior(SubmitBehavior::Submit)
                .on_submit(move |_: &str| submit(value.get_untracked()))
                .placeholder(placeholder)
                .label(label),
        )
        // After the field, which paints its card background over anything
        // drawn before it; clicks pass through to the field.
        .child(
            icon_sized(Icon::Search, 16.0)
                .absolute()
                .left_3()
                .pointer_events(PointerEvents::None)
                .text_color(move || theme().muted_foreground),
        )
        .child(when(
            move || value.with(|v| !v.is_empty()),
            move || {
                let clear = on_search.clone();
                btn(Variant::Ghost, BtnSize::Icon)
                    .size_7()
                    .absolute()
                    .right_1()
                    .accessibility_label("Clear search")
                    .on_press(move || {
                        value.set(String::new());
                        clear(String::new());
                    })
                    .child(icon_sized(Icon::X, 16.0))
            },
        ))
}
