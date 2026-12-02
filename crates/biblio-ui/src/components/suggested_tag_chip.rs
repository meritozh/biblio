//! v0.10.0's `SuggestedTagChip`: a dashed chip for an AI-suggested tag or
//! author, with Approve (+) and Dismiss (x).

use crate::ui::{self, Icon};
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use std::rc::Rc;

/// A suggestion chip. `noun` names what Approve adds ("tag" by default,
/// "author" for authors).
pub fn suggested_tag_chip(
    name: String,
    on_approve: Rc<dyn Fn(String)>,
    on_dismiss: Rc<dyn Fn(String)>,
    noun: Option<&'static str>,
) -> View {
    let noun = noun.unwrap_or("tag");
    let approve_name = name.clone();
    let dismiss_name = name.clone();
    let approve_hint = format!("Add \"{name}\" as a new {noun}");
    view()
        .flex_row()
        .items_center()
        .gap_1()
        .rounded_full()
        .border_1()
        .border_dashed()
        .border_color(move || theme().primary.opacity(0.4))
        .bg(move || theme().primary.opacity(0.05))
        .px(px(10.0))
        .py(px(2.0))
        .text_color(move || theme().primary.opacity(0.7))
        .child(text(name).text_xs().font_weight(FontWeight::MEDIUM))
        .child(
            view().tooltip(ui::hint(approve_hint.clone())).child(
                button()
                    .p(px(2.0))
                    .rounded_full()
                    .hover(|s| s.bg(move || theme().primary.opacity(0.1)))
                    .accessibility_label(approve_hint)
                    .on_press(move || on_approve(approve_name.clone()))
                    .child(ui::icon_sized(Icon::Plus, 12.0)),
            ),
        )
        .child(
            view().tooltip(ui::hint("Dismiss suggestion")).child(
                button()
                    .p(px(2.0))
                    .rounded_full()
                    .hover(|s| s.bg(move || theme().destructive.opacity(0.1)))
                    .accessibility_label("Dismiss suggestion")
                    .on_press(move || on_dismiss(dismiss_name.clone()))
                    .child(
                        ui::icon_sized(Icon::X, 12.0).text_color(move || theme().muted_foreground),
                    ),
            ),
        )
}
