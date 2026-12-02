//! A row of mutually exclusive choices in shadcn's `TabsList` look: a
//! `bg-muted rounded-xl p-1` track with the chosen item raised on the
//! background.

use nsh_base::{button, theme};
use nsh_core::prelude::*;
use std::rc::Rc;

/// One choice of a [`segmented`] control: its key and its label (also its
/// accessible name).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub key: &'static str,
    pub label: &'static str,
}

impl Segment {
    pub const fn new(key: &'static str, label: &'static str) -> Self {
        Self { key, label }
    }
}

/// The choices of `segments`, `current` marked, `on_change` hearing the key
/// of a press on another one. `name` labels the group.
pub fn segmented(
    name: &'static str,
    segments: Vec<Segment>,
    current: impl Fn() -> &'static str + 'static,
    on_change: impl Fn(&'static str) + 'static,
) -> View {
    let current = Rc::new(current);
    let on_change = Rc::new(on_change);
    view()
        .flex_row()
        .flex_wrap()
        .self_start()
        .gap_1()
        .p_1()
        .rounded_xl()
        .bg(move || theme().muted)
        .label(name)
        .children(segments.into_iter().map(move |segment| {
            let active = {
                let current = current.clone();
                move || current() == segment.key
            };
            let change = on_change.clone();
            button()
                .flex_row()
                .items_center()
                .justify_center()
                .h_7()
                .px_3()
                .rounded_lg()
                .transition_colors()
                .accessibility_label(segment.label)
                .selected(active.clone())
                .text_color(move || theme().muted_foreground)
                .hover(|s| s.text_color(move || theme().foreground))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
                .style_when(active, |s| {
                    s.bg(move || theme().background)
                        .text_color(move || theme().foreground)
                        .shadow_sm()
                })
                .on_press(move || change(segment.key))
                .child(
                    text(segment.label)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .whitespace_nowrap(),
                )
        }))
}
