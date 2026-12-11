//! General: v0.10.0's `ThemeSetting` and Privacy Mode.

use super::heading;
use crate::{
    appearance::{ThemeChoice, set_theme_choice, theme_choice},
    store::app,
    ui::{self, BtnSize, Icon, Variant},
};
use nsh_base::{button, theme};
use nsh_core::prelude::*;

const CHOICES: [(ThemeChoice, &str, Icon); 3] = [
    (ThemeChoice::Light, "Light", Icon::Sun),
    (ThemeChoice::Dark, "Dark", Icon::Moon),
    (ThemeChoice::System, "System", Icon::Monitor),
];

/// General settings: Appearance, Privacy Mode, and Software Updates.
pub fn section() -> AnyElement {
    view()
        .gap_6()
        .child(appearance_block())
        .child(ui::separator())
        .child(privacy_block())
        .child(ui::separator())
        .child(updates_block())
        .into_element()
}

/// Appearance: Light, Dark or System.
fn appearance_block() -> View {
    let current = theme_choice();
    view()
        .gap_3()
        .child(heading("Appearance", "Choose your preferred theme"))
        .child(
            view()
                .flex_row()
                .self_start()
                .p_1()
                .gap_1()
                .rounded_lg()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().secondary)
                .children(CHOICES.into_iter().map(move |(choice, label, glyph)| {
                    let active = move || current.get() == choice;
                    button()
                        .flex_row()
                        .items_center()
                        .gap_1p5()
                        .px_3()
                        .py_1p5()
                        .rounded_md()
                        .transition_colors()
                        .duration(120.0)
                        .ease_out()
                        .accessibility_label(format!("Set theme to {label}"))
                        .selected(active)
                        .text_color(move || ui::token("on-surface-variant"))
                        .hover(move |s| {
                            s.text_color(move || {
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
                        .on_press(move || set_theme_choice(choice))
                        .child(ui::icon_sized(glyph, 15.0))
                        .child(
                            text(label)
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD),
                        )
                })),
        )
}

/// Privacy Mode: replace grid items with placeholder views.
fn privacy_block() -> View {
    let state = app();
    let enabled = move || state.privacy_mode.get();
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .child(view().flex_1().min_w(px(0.0)).child(heading(
            "Privacy Mode",
            "Show placeholder cards instead of real covers and details in the grid",
        )))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(
                    ui::mono_label(move || if enabled() { "Enabled" } else { "Disabled" })
                        .text_color(move || ui::token("on-surface-variant")),
                )
                .child(
                    ui::toggle_switch(enabled)
                        .accessibility_label("Privacy Mode")
                        .on_change(move |on: &bool| state.set_privacy_mode(*on)),
                ),
        )
}

/// Software Updates: current version and manual update check via nsh-updater.
fn updates_block() -> View {
    const VERSION_HINT: &str = concat!(
        "Biblio v",
        env!("CARGO_PKG_VERSION"),
        " · Check GitHub Releases for newer versions"
    );
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_4()
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(heading("Updates", VERSION_HINT)),
        )
        .child(
            ui::button_with(
                Variant::Outline,
                BtnSize::Sm,
                Some(Icon::RefreshCw),
                "Check for Updates…",
            )
            .flex_shrink_0()
            .on_press(|| {
                spawn(nsh_core::runtime::prompt_for_update(
                    nsh_core::runtime::UpdatePromptOptions::default(),
                ));
            }),
        )
}
