//! General: v0.10.0's `ThemeSetting` and Privacy Mode.

use super::heading;
use crate::{
    appearance::{ThemeChoice, set_theme_choice, theme_choice},
    store::app,
    ui::{self, BtnSize, Icon, Variant},
};
use nsh_core::prelude::*;

/// The theme choices: value, segment key, label, icon and accessible name.
const CHOICES: [(ThemeChoice, &str, &str, Icon, &str); 3] = [
    (
        ThemeChoice::Light,
        "light",
        "Light",
        Icon::Sun,
        "Set theme to Light",
    ),
    (
        ThemeChoice::Dark,
        "dark",
        "Dark",
        Icon::Moon,
        "Set theme to Dark",
    ),
    (
        ThemeChoice::System,
        "system",
        "System",
        Icon::Monitor,
        "Set theme to System",
    ),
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
        .child(ui::segmented(
            "Theme",
            CHOICES
                .iter()
                .map(|&(_, key, label, glyph, name)| {
                    ui::Segment::new(key, label).icon(glyph).named(name)
                })
                .collect(),
            move || {
                let chosen = current.get();
                CHOICES
                    .iter()
                    .find(|c| c.0 == chosen)
                    .map_or("system", |c| c.1)
            },
            |key| {
                if let Some(&(choice, ..)) = CHOICES.iter().find(|c| c.1 == key) {
                    set_theme_choice(choice);
                }
            },
        ))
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
