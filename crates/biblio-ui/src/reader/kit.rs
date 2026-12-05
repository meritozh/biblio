//! The reader's small building blocks in the v0.10.0 look, over `crate::ui`.

use crate::ui::{self, BtnSize, Icon, Variant, btn, btn_label, icon};
use nsh_base::{ButtonElement, theme};
use nsh_core::prelude::*;

/// A muted `text-sm` line.
pub(super) fn note(content: impl IntoReactive<SharedString>) -> Text {
    ui::muted(content).text_sm()
}

/// A muted `text-xs` line.
pub(super) fn caption(content: impl IntoReactive<SharedString>) -> Text {
    ui::muted(content).text_xs()
}

/// An error line in the destructive color; empty text takes no room.
pub(super) fn error_line(content: impl Fn() -> String + 'static) -> Text {
    text(move || SharedString::from(content()))
        .text_sm()
        .text_color(move || theme().destructive)
}

/// A labelled button of `variant`, named by its label.
pub(super) fn action(
    variant: Variant,
    label: impl Into<SharedString>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let label: SharedString = label.into();
    btn(variant, BtnSize::Sm)
        .accessibility_label(label.clone())
        .on_press(on_press)
        .child(btn_label(label, BtnSize::Sm))
}

pub(super) fn outline(
    label: impl Into<SharedString>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    action(Variant::Outline, label, on_press)
}

pub(super) fn primary(
    label: impl Into<SharedString>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    action(Variant::Default, label, on_press)
}

pub(super) fn ghost(
    label: impl Into<SharedString>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    action(Variant::Ghost, label, on_press)
}

/// An outline icon button named `name`.
pub(super) fn tool(
    name: impl Into<SharedString>,
    glyph: Icon,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    btn(Variant::Outline, BtnSize::Icon)
        .size_8()
        .rounded_lg()
        .accessibility_label(name.into())
        .on_press(on_press)
        .child(icon(glyph))
}

/// A toolbar toggle: a [`tool`] tinted while `on`.
pub(super) fn toggle_tool(
    name: &'static str,
    glyph: Icon,
    on: impl Fn() -> bool + Copy + 'static,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    tool(name, glyph, on_press)
        .selected(on)
        .style_when(on, |s| {
            s.bg(move || theme().primary)
                .border_color(move || theme().primary)
                .text_color(move || theme().primary_foreground)
        })
}

/// A wrapping row of controls.
pub(super) fn wrap_row() -> View {
    view().flex_row().flex_wrap().items_center().gap_2()
}

/// A setting's label over its control.
pub(super) fn setting(name: &'static str, control: impl IntoElement) -> View {
    view().gap_1p5().child(ui::field_label(name)).child(control)
}

/// "1 chapter", "3 chapters".
pub(super) fn counted(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The window is too narrow for the side panels next to the book.
pub(super) fn compact() -> bool {
    window().width.0 < 760.0
}

/// A dialog's frame: its title, `content` scrolling below it, and the
/// close button (named "Close <title>", as dialogs can stack).
pub(super) fn dialog_frame(
    title: &'static str,
    close: impl Fn() + 'static,
    content: impl IntoElement,
) -> AnyElement {
    view()
        .max_h(move || window().height * 0.85)
        .child(
            view()
                .px_6()
                .pt_5()
                .pb_3()
                .pr_14()
                .child(ui::modal_title(title)),
        )
        .child(
            scroll()
                .flex_shrink(1.0)
                .child(view().px_6().pb_6().gap_4().child(content)),
        )
        .child(
            btn(Variant::Ghost, BtnSize::Icon)
                .size_7()
                .absolute()
                .top_4()
                .right_4()
                .accessibility_label(format!("Close {}", title.to_lowercase()))
                .on_press(close)
                .child(icon(Icon::X).opacity(0.7)),
        )
        .into_element()
}
