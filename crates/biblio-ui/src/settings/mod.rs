//! The Settings dialog: v0.10.0's `SettingsDialog` with its sections.

mod general;

use crate::{
    store::app,
    ui::{self, Icon, icon},
};
use nsh_base::{button, theme};
use nsh_core::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    General,
    Storage,
    Ai,
    Debug,
}

const SECTIONS: [(Section, &str, Icon); 4] = [
    (Section::General, "General", Icon::Palette),
    (Section::Storage, "Storage", Icon::FolderCog),
    (Section::Ai, "AI", Icon::Sparkles),
    (Section::Debug, "Debug", Icon::Bug),
];

/// The dialog, shown while the app state says Settings is open.
pub fn settings_dialog() -> impl IntoElement {
    let state = app();
    let close = move || state.set_settings_open(false);
    ui::modal(move || state.settings_open.get(), 768.0, close, move || {
        let section = signal(Section::General);
        view()
            .flex_row()
            .h(move || window().height * 0.85)
            .overflow_hidden()
            .rounded_xl()
            .child(nav(section))
            .child(
                view()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(
                        view().px_6().pt_5().pb_3().pr_14().child(ui::modal_title(move || {
                            let current = section.get();
                            SECTIONS
                                .iter()
                                .find(|(s, _, _)| *s == current)
                                .map(|(_, label, _)| SharedString::from(*label))
                                .unwrap_or_else(|| "Settings".into())
                        })),
                    )
                    .child(scroll().flex_1().child(view().px_6().pb_6().gap_6().child(
                        dynamic(move || match section.get() {
                            Section::General => untracked(general::section),
                            Section::Storage => untracked(|| ui::muted("Storage").into_element()),
                            Section::Ai => untracked(|| ui::muted("AI").into_element()),
                            Section::Debug => untracked(|| ui::muted("Debug").into_element()),
                        }),
                    ))),
            )
            .child(ui::modal_close(close))
            .into_element()
    })
}

fn nav(section: Signal<Section>) -> impl IntoElement {
    view()
        .w(px(180.0))
        .py_4()
        .border_r_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted.opacity(0.4))
        .child(
            text("Settings")
                .px_4()
                .pb_3()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD),
        )
        .child(view().gap_1().px_2().children(SECTIONS.into_iter().map(
            move |(id, label, glyph)| {
                let active = move || section.get() == id;
                button()
                    .flex_row()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_xl()
                    .transition_colors()
                    .duration(200.0)
                    .selected(active)
                    .text_color(move || theme().muted_foreground)
                    .hover(|s| {
                        s.bg(move || theme().secondary)
                            .text_color(move || theme().foreground)
                    })
                    .style_when(active, |s| {
                        s.bg(move || theme().primary.opacity(0.1))
                            .text_color(move || theme().primary)
                    })
                    .on_press(move || section.set(id))
                    .child(icon(glyph))
                    .child(text(label).text_sm().font_weight(FontWeight::MEDIUM))
            },
        )))
}
