//! The reader's top bar and its two side panels.

use super::{
    kit::{caption, compact, toggle_tool, tool},
    navigation::ReaderNav,
};
use crate::ui::{self, Icon};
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
}

impl Toolbar {
    pub fn new() -> Self {
        Self {
            contents: signal(false),
            settings: signal(false),
            ready: signal(false),
            status: signal(String::new()),
        }
    }

    pub fn header(self, nav: ReaderNav, title: String) -> View {
        let toggle = move |panel: Signal<bool>, other: Signal<bool>| {
            other.set(false);
            panel.update(|v| *v = !*v);
        };
        view()
            .test_id("reader-toolbar")
            .flex_row()
            .items_center()
            .gap_2()
            .h_12()
            // Room for the traffic lights over the hidden title bar.
            .pl(px(78.0))
            .pr_4()
            .flex_shrink_0()
            .border_b_1()
            .border_color(move || theme().border)
            .window_drag(true)
            .child(tool("Back to library", Icon::ArrowLeft, move || nav.back()))
            .child(
                ui::serif_text(title)
                    .text_xl()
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
                        .gap_1()
                        .window_drag(false)
                        .child(when(
                            move || !compact(),
                            move || {
                                caption(move || SharedString::from(self.status.get()))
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
            ))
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
        .bg(move || theme().sidebar)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .px_4()
                .py_3()
                .child(
                    ui::serif_italic(name)
                        .text_size(px(17.0))
                        .text_color(move || theme().muted_foreground),
                )
                .child(tool(format!("Close {name}"), Icon::X, move || {
                    open.set(false)
                })),
        )
        .child(content)
}
