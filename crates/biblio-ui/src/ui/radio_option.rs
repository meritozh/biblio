//! A browser `<input type="radio" class="accent-primary">` with its label,
//! as v0.10.0's forms drew radio choices.

use nsh_base::{RadioElement, radio, theme};
use nsh_core::prelude::*;

/// One radio choice: a 16-point ring with a primary dot while `checked`,
/// and `label` in `text-sm`. Put it in a `nsh_base::radio_group()`; its
/// `on_change` hears the press that asks to check it.
pub fn radio_option(
    checked: impl Fn() -> bool + Clone + 'static,
    label: impl Into<SharedString>,
) -> RadioElement {
    let label: SharedString = label.into();
    let ring = checked.clone();
    let dot = checked.clone();
    radio()
        .checked(checked)
        .accessibility_label(label.clone())
        .flex_row()
        .items_center()
        .gap_2()
        .cursor_pointer()
        .child(
            view()
                .size_4()
                .rounded_full()
                .border_1()
                .items_center()
                .justify_center()
                .border_color(move || {
                    if ring() {
                        theme().primary
                    } else {
                        theme().input
                    }
                })
                .child(
                    view()
                        .size_2()
                        .rounded_full()
                        .bg(move || theme().primary)
                        .style_when(move || !dot(), |s| s.hidden()),
                ),
        )
        .child(text(label).text_sm())
}
