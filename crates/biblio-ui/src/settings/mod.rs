//! The Settings dialog: v0.10.0's `SettingsDialog` with its sections.

mod ai;
mod debug;
mod general;
mod import_mode;
mod remote;
mod storage_path;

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
    Reader,
    Ai,
    Debug,
}

const SECTIONS: [(Section, &str, Icon); 5] = [
    (Section::General, "General", Icon::Palette),
    (Section::Storage, "Storage", Icon::FolderCog),
    (Section::Reader, "Reader", Icon::BookOpen),
    (Section::Ai, "AI", Icon::Sparkles),
    (Section::Debug, "Debug", Icon::Bug),
];

/// The dialog, shown while the app state says Settings is open.
pub fn settings_dialog() -> impl IntoElement {
    let state = app();
    let close = move || state.set_settings_open(false);
    ui::modal(
        move || state.settings_open.get(),
        768.0,
        close,
        move || {
            let section = signal(Section::General);
            view()
                .flex_row()
                .h(move || window().height * 0.85)
                .flex_shrink(1.0)
                .min_h(px(0.0))
                .overflow_hidden()
                .rounded_2xl()
                .child(nav(section))
                .child(
                    view()
                        .flex_1()
                        .min_h(px(0.0))
                        .child(
                            view()
                                .px_8()
                                .pt_5()
                                .pb_4()
                                .pr_14()
                                .border_b_1()
                                .border_color(move || theme().border)
                                .child(ui::modal_title(move || {
                                    let current = section.get();
                                    SECTIONS
                                        .iter()
                                        .find(|(s, _, _)| *s == current)
                                        .map(|(_, label, _)| SharedString::from(*label))
                                        .unwrap_or_else(|| "Settings".into())
                                })),
                        )
                        .child(scroll().flex_1().child(view().px_8().py_6().gap_6().child(
                            dynamic(move || match section.get() {
                                Section::General => untracked(general::section),
                                Section::Storage => untracked(|| {
                                    view()
                                        .gap_6()
                                        .child(storage_path::section())
                                        .child(ui::separator())
                                        .child(remote::section())
                                        .into_element()
                                }),
                                Section::Reader => untracked(crate::reader::settings_section),
                                Section::Ai => untracked(ai::section),
                                Section::Debug => untracked(debug::section),
                            }),
                        ))),
                )
                .child(ui::modal_close(close))
                .into_element()
        },
    )
}

/// A setting's title (`13px font-semibold`) over its `text-xs` hint.
fn heading(title: &'static str, hint: &'static str) -> View {
    view()
        .gap(px(2.0))
        .child(text(title).text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD))
        .child(
            text(hint)
                .text_xs()
                .text_color(move || ui::token("on-surface-variant")),
        )
}

/// A section's "Loading..." while its values load.
fn loading(min_height: f32) -> View {
    view()
        .min_h(px(min_height))
        .child(ui::muted("Loading...").text_sm())
}

/// A `text-xs` field label (`Label className="text-xs"`).
fn small_label(content: &'static str) -> Text {
    text(content).text_xs().font_weight(FontWeight::MEDIUM)
}

/// A hidden-by-default input with the eye button that shows it.
fn secret_field(
    value: impl Fn() -> String + 'static,
    on_change: impl Fn(String) + 'static,
    label: &'static str,
    shown: Signal<bool>,
    placeholder: &'static str,
    names: (&'static str, &'static str),
    disabled: impl Fn() -> bool + Copy + 'static,
) -> View {
    let (show_name, hide_name) = names;
    view()
        .flex_row()
        .items_center()
        .child(
            ui::field_style(nsh_base::input())
                .label(label)
                .value(value)
                .on_change(move |next: &str| on_change(next.to_owned()))
                .flex_1()
                .pr_10()
                .placeholder(placeholder)
                .masked(move || !shown.get())
                .disabled(disabled),
        )
        .child(
            view()
                .absolute()
                .top_0()
                .bottom_0()
                .right_2()
                .justify_center()
                .child(
                    button()
                        .accessibility_label(move || {
                            Some(SharedString::from(if shown.get() {
                                hide_name
                            } else {
                                show_name
                            }))
                        })
                        .text_color(move || theme().muted_foreground)
                        .hover(|s| s.text_color(move || theme().foreground))
                        .disabled_style(|s| s.opacity(0.5))
                        .disabled(disabled)
                        .on_press(move || shown.update(|s| *s = !*s))
                        .child(dynamic(move || {
                            icon(if shown.get() { Icon::EyeOff } else { Icon::Eye }).into_element()
                        })),
                ),
        )
}

/// An error line in a `destructive/5` box, with an optional dismiss.
fn error_box(message: impl Fn() -> String + 'static, dismiss: Option<Box<dyn Fn()>>) -> View {
    view()
        .flex_row()
        .items_start()
        .gap_2()
        .p_2()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().destructive.opacity(0.3))
        .bg(move || theme().destructive.opacity(0.06))
        .text_color(move || theme().destructive)
        .child(ui::icon_sized(Icon::AlertCircle, 12.0).mt(px(2.0)))
        .child(text(message).text_xs().flex_1().min_w(px(0.0)))
        .child(dismiss.map(|dismiss| {
            button()
                .flex_shrink_0()
                .accessibility_label("Dismiss")
                .hover(|s| s.opacity(0.8))
                .on_press(dismiss)
                .child(ui::icon_sized(Icon::X, 12.0))
        }))
}

fn nav(section: Signal<Section>) -> impl IntoElement {
    view()
        .w(px(196.0))
        .p_4()
        .justify_between()
        .border_r_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .child(
            view()
                .gap_3()
                .child(
                    ui::serif_text("Settings")
                        .px_2()
                        .text_size(px(20.0))
                        .line_height(px(28.0)),
                )
                .child(view().gap_1().children(SECTIONS.into_iter().map(
                    move |(id, label, glyph)| {
                        let active = move || section.get() == id;
                        button()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .rounded_lg()
                            .transition_colors()
                            .duration(120.0)
                            .ease_out()
                            .selected(active)
                            .text_color(move || ui::token("on-surface-variant"))
                            .hover(|s| {
                                s.bg(move || theme().secondary)
                                    .text_color(move || theme().foreground)
                            })
                            .style_when(active, |s| {
                                s.bg(move || ui::token("primary-container"))
                                    .text_color(move || ui::token("on-primary-container"))
                            })
                            .on_press(move || section.set(id))
                            .child(icon(glyph))
                            .child(text(label).text_sm().font_weight(FontWeight::MEDIUM))
                    },
                ))),
        )
        .child(
            view()
                .pt_3()
                .px_2()
                .border_t_1()
                .border_color(move || theme().border)
                .child(
                    ui::mono_label(concat!("Biblio v", env!("CARGO_PKG_VERSION")))
                        .text_size(px(11.0))
                        .text_color(move || theme().muted_foreground),
                ),
        )
}
