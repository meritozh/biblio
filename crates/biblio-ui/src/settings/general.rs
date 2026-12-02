//! General: v0.10.0's `ThemeSetting`.

use crate::{
    appearance::{ThemeChoice, set_theme_choice, theme_choice},
    ui::{Icon, icon},
};
use nsh_base::{button, theme};
use nsh_core::prelude::*;

const CHOICES: [(ThemeChoice, &str, Icon); 3] = [
    (ThemeChoice::Light, "Light", Icon::Sun),
    (ThemeChoice::Dark, "Dark", Icon::Moon),
    (ThemeChoice::System, "System", Icon::Monitor),
];

/// Appearance: Light, Dark or System.
pub fn section() -> AnyElement {
    let current = theme_choice();
    view()
        .gap_3()
        .child(
            view()
                .child(
                    text("Appearance")
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    text("Choose your preferred theme")
                        .text_xs()
                        .text_color(move || theme().muted_foreground),
                ),
        )
        .child(view().flex_row().gap_2().children(CHOICES.into_iter().map(
            move |(choice, label, glyph)| {
                let active = move || current.get() == choice;
                button()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_xl()
                    .transition_colors()
                    .duration(200.0)
                    .accessibility_label(format!("Set theme to {label}"))
                    .selected(active)
                    .bg(move || theme().secondary)
                    .text_color(move || theme().secondary_foreground)
                    .hover(|s| s.bg(move || theme().secondary.opacity(0.8)))
                    .style_when(active, |s| {
                        s.bg(move || theme().primary)
                            .text_color(move || theme().primary_foreground)
                    })
                    .on_press(move || set_theme_choice(choice))
                    .child(icon(glyph))
                    .child(text(label).text_sm().font_weight(FontWeight::MEDIUM))
            },
        )))
        .into_element()
}
