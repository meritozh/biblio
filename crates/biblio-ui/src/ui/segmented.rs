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
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().secondary)
        .label(name)
        .children(segments.into_iter().map(move |segment| {
            let active = {
                let current = current.clone();
                move || current() == segment.key
            };
            let hover_active = active.clone();
            let change = on_change.clone();
            button()
                .flex_row()
                .items_center()
                .justify_center()
                .h_7()
                .px_3()
                .rounded_md()
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .accessibility_label(segment.label)
                .selected(active.clone())
                .text_color(move || super::token("on-surface-variant"))
                .hover(move |s| {
                    s.text_color(move || {
                        if hover_active() {
                            theme().primary_foreground
                        } else {
                            theme().foreground
                        }
                    })
                })
                .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
                .style_when(active, |s| {
                    s.bg(move || theme().primary)
                        .text_color(move || theme().primary_foreground)
                })
                .on_press(move || change(segment.key))
                .child(
                    text(segment.label)
                        .text_size(px(13.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .whitespace_nowrap(),
                )
        }))
}
