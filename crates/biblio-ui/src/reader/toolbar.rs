//! The reader's top bar and its two side panels.

use super::{
    kit::{compact, toggle_tool, tool},
    navigation::ReaderNav,
};
use crate::ui::{self, BtnSize, Icon, Variant, btn, btn_label, icon};
use nsh_base::theme;
use nsh_core::prelude::*;

/// What the bar shows and opens. `Copy`.
#[derive(Clone, Copy)]
pub(super) struct Toolbar {
    pub contents: Signal<bool>,
    pub settings: Signal<bool>,
    /// The book is showing: its tools appear.
    pub ready: Signal<bool>,
    /// The outline's progress ("Scanning chapters…", "12 chapters").
    pub status: Signal<String>,
    /// Normalized reading position (`0.0..=1.0`) for the top progress hairline.
    pub progress: Signal<f32>,
}

impl Toolbar {
    pub fn new() -> Self {
        Self {
            contents: signal(false),
            settings: signal(false),
            ready: signal(false),
            status: signal(String::new()),
            progress: signal(0.0),
        }
    }

    pub fn header(self, nav: ReaderNav, title: String) -> View {
        let toggle = move |panel: Signal<bool>, other: Signal<bool>| {
            other.set(false);
            panel.update(|v| *v = !*v);
        };
        view()
            .test_id("reader-toolbar")
            .flex_col()
            .flex_shrink_0()
            .bg(move || theme().background)
            .child(
                nsh_base::title_bar()
                    .h(px(ui::TITLE_BAR_HEIGHT))
                    .w_full()
                    .child(
                        view()
                            .flex_1()
                            .h_full()
                            .flex_row()
                            .items_center()
                            .gap_3()
                            // Extra breathing room inside TitleBar's dynamic window-control
                            // insets (or full 16px edge padding when controls are hidden).
                            .pl(move || {
                                if nsh_core::element::desktop::title_bar().left.0 > 0.0 {
                                    px(8.0)
                                } else {
                                    px(16.0)
                                }
                            })
                            .pr(move || {
                                if nsh_core::element::desktop::title_bar().right.0 > 0.0 {
                                    px(8.0)
                                } else {
                                    px(16.0)
                                }
                            })
                            .child(
                                view().window_drag(false).child(
                                    btn(Variant::Outline, BtnSize::Sm)
                                        .h_8()
                                        .rounded_lg()
                                        .gap_1p5()
                                        .accessibility_label("Back to library")
                                        .on_press(move || nav.back())
                                        .child(icon(Icon::ArrowLeft))
                                        .child(when(
                                            move || !compact(),
                                            move || btn_label("Library", BtnSize::Sm),
                                        )),
                                ),
                            )
                            .child(view().w(px(1.0)).h_4().bg(move || theme().border))
                            .child(
                                ui::serif_text(title)
                                    .text_size(px(16.0))
                                    .line_height(px(22.0))
                                    .number_of_lines(1)
                                    .min_w(px(0.0))
                                    .flex_1()
                                    .role(AccessibilityRole::Header),
                            )
                            .child(when(
                                move || self.ready.get(),
                                move || {
                                    view()
                                        .flex_row()
                                        .items_center()
                                        .gap_1p5()
                                        .window_drag(false)
                                        .child(when(
                                            move || !compact(),
                                            move || {
                                                ui::mono_label(move || {
                                                    SharedString::from(self.status.get())
                                                })
                                                .text_color(move || theme().muted_foreground)
                                                .max_w(px(180.0))
                                                .number_of_lines(1)
                                                .mr_2()
                                            },
                                        ))
                                        .child(toggle_tool(
                                            "Contents",
                                            Icon::List,
                                            move || self.contents.get(),
                                            move || toggle(self.contents, self.settings),
                                        ))
                                        .child(tool("Find in book", Icon::Search, move || {
                                            nav.find.update(|n| *n += 1)
                                        }))
                                        .child(toggle_tool(
                                            "Reading settings",
                                            Icon::Type,
                                            move || self.settings.get(),
                                            move || toggle(self.settings, self.contents),
                                        ))
                                },
                            )),
                    ),
            )
            .child(
                // Minimalist 2px reading progress hairline along the toolbar bottom edge.
                view()
                    .h(px(2.0))
                    .w_full()
                    .bg(move || theme().border.opacity(0.55))
                    .child(
                        view()
                            .h_full()
                            .w(move || percentage(self.progress.get().clamp(0.0, 1.0)))
                            .bg(move || theme().primary),
                    ),
            )
    }
}

/// A panel beside the book: its title, a close button and `content`.
pub(super) fn side_panel(
    name: &'static str,
    open: Signal<bool>,
    width: f32,
    content: impl IntoElement,
) -> View {
    view()
        .w(px(width))
        .min_h(px(0.0))
        .flex_shrink_0()
        .bg(move || theme().card)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .px_4()
                .py_3()
                .border_b_1()
                .border_color(move || theme().border)
                .child(
                    ui::mono_label(name.to_uppercase())
                        .text_size(px(11.0))
                        .letter_spacing(px(0.9))
                        .text_color(move || theme().muted_foreground),
                )
                .child(tool(format!("Close {name}"), Icon::X, move || {
                    open.set(false)
                })),
        )
        .child(content)
}
