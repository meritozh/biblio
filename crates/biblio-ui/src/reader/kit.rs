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

/// A heading (`13px semibold`) with a `text-xs` hint underneath.
pub(super) fn section_heading(
    title: &'static str,
    hint: impl IntoReactive<SharedString>,
) -> View {
    view()
        .gap(px(2.0))
        .child(
            text(title)
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || theme().foreground),
        )
        .child(
            text(hint)
                .text_xs()
                .text_color(move || ui::token("on-surface-variant")),
        )
}

/// A grouped `[- | value | +]` stepper pill.
pub(super) fn stepper(
    value: impl Fn() -> String + 'static,
    dec_label: String,
    on_dec: impl Fn() + 'static,
    inc_label: String,
    on_inc: impl Fn() + 'static,
    card_surface: bool,
) -> View {
    let step_btn = |label: String, glyph: Icon, on_press: Box<dyn Fn()>| {
        nsh_base::button()
            .size_7()
            .items_center()
            .justify_center()
            .rounded_md()
            .cursor_pointer()
            .transition_colors()
            .duration(120.0)
            .ease_out()
            .text_color(move || ui::token("on-surface-variant"))
            .hover(|s| {
                s.bg(move || theme().secondary)
                    .text_color(move || theme().foreground)
            })
            .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
            .accessibility_label(label)
            .on_press(move || on_press())
            .child(ui::icon_sized(glyph, 14.0))
    };
    let divider = || view().w(px(1.0)).h(px(14.0)).bg(move || theme().border);
    view()
        .flex_row()
        .items_center()
        .h_8()
        .px(px(1.0))
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || {
            if card_surface {
                theme().card
            } else {
                theme().background
            }
        })
        .flex_shrink_0()
        .child(step_btn(dec_label, Icon::Minus, Box::new(on_dec)))
        .child(divider())
        .child(
            ui::mono(move || SharedString::from(value()))
                .text_xs()
                .font_weight(FontWeight::MEDIUM)
                .tabular_nums()
                .min_w(px(54.0))
                .px_1()
                .text_center()
                .text_color(move || theme().foreground),
        )
        .child(divider())
        .child(step_btn(inc_label, Icon::Plus, Box::new(on_inc)))
}

/// An error line in the destructive color; empty text takes no room.
pub(super) fn error_line(content: impl Fn() -> String + 'static) -> Text {
    text(move || SharedString::from(content()))
        .text_sm()
        .text_color(move || theme().destructive)
}

/// An error banner that takes zero space when `content` is empty.
pub(super) fn error_banner(content: impl Fn() -> String + Copy + 'static) -> AnyElement {
    when(
        move || !content().is_empty(),
        move || {
            view()
                .flex_row()
                .items_start()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_lg()
                .border_1()
                .border_color(move || theme().destructive.opacity(0.3))
                .bg(move || theme().destructive.opacity(0.06))
                .text_color(move || theme().destructive)
                .child(ui::icon_sized(Icon::AlertCircle, 14.0).mt(px(1.0)))
                .child(
                    text(move || SharedString::from(content()))
                        .text_xs()
                        .flex_1()
                        .min_w(px(0.0)),
                )
        },
    )
    .into_element()
}

/// A labelled button with an explicit accessible name and optional icon.
pub(super) fn action_labelled(
    variant: Variant,
    size: BtnSize,
    label: impl Into<SharedString>,
    accessibility_label: impl Into<SharedString>,
    leading: Option<Icon>,
    on_press: impl Fn() + 'static,
) -> ButtonElement {
    let icon_size = if size == BtnSize::Sm { 14.0 } else { 15.0 };
    btn(variant, size)
        .accessibility_label(accessibility_label.into())
        .on_press(on_press)
        .child(leading.map(|glyph| ui::icon_sized(glyph, icon_size)))
        .child(btn_label(label.into(), size))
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
                .pb_4()
                .pr_14()
                .border_b_1()
                .border_color(move || theme().border)
                .child(ui::modal_title(title)),
        )
        .child(
            scroll()
                .flex_shrink(1.0)
                .child(view().px_6().py_5().gap_4().child(content)),
        )
        .child(
            btn(Variant::Outline, BtnSize::Icon)
                .size_8()
                .absolute()
                .top_4()
                .right_4()
                .accessibility_label(format!("Close {}", title.to_lowercase()))
                .on_press(close)
                .child(icon(Icon::X)),
        )
        .into_element()
}
