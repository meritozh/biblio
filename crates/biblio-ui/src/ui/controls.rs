//! Buttons, inputs, badges and the other small controls of v0.10.0's
//! `components/ui/`.

use super::{Icon, icon, icon_sized, token};
use nsh_base::{
    ButtonElement, CheckboxElement, ProgressElement, SelectElement, SelectEntry, SelectItem,
    SwitchElement, button, checkbox, input, progress, select, switch, theme,
};
use nsh_core::{element::Input, prelude::*};

/// `buttonVariants`' `variant`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variant {
    Default,
    Destructive,
    Outline,
    Secondary,
    Ghost,
    Link,
}

/// `buttonVariants`' `size`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BtnSize {
    Default,
    Sm,
    Lg,
    Icon,
}

/// A button of v0.10.0's `Button`: `rounded-xl text-sm font-medium`, its
/// variant's colors and its size's box. Its children (icons, text) take
/// its text color.
pub fn btn(variant: Variant, size: BtnSize) -> ButtonElement {
    let base = button()
        .flex_row()
        .items_center()
        .justify_center()
        .gap_2()
        .rounded_lg()
        .flex_shrink_0()
        .transition_colors()
        .duration(120.0)
        .ease_out()
        .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
        .disabled_style(|s| s.opacity(0.4))
        .cursor_pointer();
    let base = match size {
        BtnSize::Default => base.h_9().px_3(),
        BtnSize::Sm => base.h_8().px(px(10.0)),
        BtnSize::Lg => base.h_10().px_4(),
        BtnSize::Icon => base.size_9(),
    };
    match variant {
        Variant::Default => base
            .bg(move || theme().primary)
            .text_color(move || theme().primary_foreground)
            .hover(|s| s.opacity(0.9)),
        Variant::Destructive => base
            .bg(move || theme().destructive)
            .text_color(move || token("destructive-foreground"))
            .hover(|s| s.opacity(0.9)),
        Variant::Outline => base
            .bg(move || theme().card)
            .border_1()
            .border_color(move || theme().border)
            .text_color(move || token("on-surface-variant"))
            .hover(|s| {
                s.bg(move || theme().secondary)
                    .text_color(move || theme().foreground)
            }),
        Variant::Secondary => base
            .bg(move || theme().secondary)
            .text_color(move || theme().secondary_foreground)
            .hover(|s| s.bg(move || token("surface-hover"))),
        Variant::Ghost => base
            .text_color(move || token("on-surface-variant"))
            .hover(|s| {
                s.bg(move || theme().secondary)
                    .text_color(move || theme().foreground)
            }),
        Variant::Link => base.text_color(move || theme().primary),
    }
}

/// The label of a button: `13px font-semibold` (`text-xs` for `sm`).
pub fn btn_label(content: impl IntoReactive<SharedString>, size: BtnSize) -> Text {
    let label = text(content)
        .font_weight(FontWeight::SEMIBOLD)
        .whitespace_nowrap();
    if size == BtnSize::Sm {
        label.text_xs()
    } else {
        label.text_size(px(13.0))
    }
}

/// A button with an optional leading icon and a label.
pub fn button_with(
    variant: Variant,
    size: BtnSize,
    leading: Option<Icon>,
    label: impl IntoReactive<SharedString>,
) -> ButtonElement {
    btn(variant, size)
        .child(leading.map(icon))
        .child(btn_label(label, size))
}

/// An icon-only button, named for screen readers and tests.
pub fn icon_button(variant: Variant, glyph: Icon, name: &'static str) -> ButtonElement {
    btn(variant, BtnSize::Icon)
        .accessibility_label(name)
        .child(icon(glyph))
}

/// `Badge`'s `variant`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadgeVariant {
    Default,
    Secondary,
    Destructive,
    Outline,
    Blue,
    Purple,
    Pink,
    Green,
    Orange,
    Yellow,
    Gray,
}

/// The box of a `Badge`: `rounded-xl px-2.5 py-1 text-xs font-medium` in
/// its variant's colors. Children take its text color.
pub fn badge_box(variant: BadgeVariant) -> View {
    let base = view()
        .flex_row()
        .items_center()
        .gap_1()
        .rounded_md()
        .px_2()
        .py(px(2.0));
    let tinted = |bg: &'static str, fg: &'static str| (bg, fg);
    let (bg, fg) = match variant {
        BadgeVariant::Default => {
            return base
                .bg(move || token("primary-container"))
                .text_color(move || token("on-primary-container"));
        }
        BadgeVariant::Secondary => {
            return base
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().secondary)
                .text_color(move || theme().secondary_foreground);
        }
        BadgeVariant::Destructive => {
            return base
                .bg(move || theme().destructive.opacity(0.12))
                .text_color(move || theme().destructive);
        }
        BadgeVariant::Outline => {
            return base
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().card)
                .text_color(move || theme().foreground);
        }
        BadgeVariant::Blue => tinted("notion-blue-muted", "notion-blue"),
        BadgeVariant::Purple => tinted("notion-purple-muted", "notion-purple"),
        BadgeVariant::Pink => tinted("notion-pink-muted", "notion-pink"),
        BadgeVariant::Green => tinted("notion-green-muted", "notion-green"),
        BadgeVariant::Orange => tinted("notion-orange-muted", "notion-orange"),
        BadgeVariant::Yellow => tinted("notion-yellow-muted", "notion-yellow"),
        BadgeVariant::Gray => {
            return base
                .bg(move || token("notion-gray-muted"))
                .text_color(move || theme().muted_foreground);
        }
    };
    base.bg(move || token(bg)).text_color(move || token(fg))
}

/// A `Badge` with a label.
pub fn badge(variant: BadgeVariant, label: impl IntoReactive<SharedString>) -> View {
    badge_box(variant).child(
        text(label)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .number_of_lines(1),
    )
}

/// v0.10.0's `Input`: `h-9 rounded-xl border border-input px-3 text-sm`,
/// with the ring's border on focus. Controlled by `value`.
pub fn text_field(value: Signal<String>) -> Input {
    field_style(input())
        .value(move || value.get())
        .on_change(move |next: &str| value.set(next.to_owned()))
}

/// The look of an `Input` on any `input()`.
pub fn field_style(field: Input) -> Input {
    field
        .h_9()
        .w_full()
        .px_3()
        .text_sm()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .text_color(move || theme().foreground)
        .placeholder_color(|| color(theme().muted_foreground))
        .caret_color(|| color(theme().primary))
        .selection_color(|| color(token("selection")))
        .transition_colors()
        .duration(120.0)
        .ease_out()
        .focus(|s| s.border_color(move || theme().ring))
        .disabled_style(|s| s.opacity(0.5))
}

/// A multi-line `textarea` with the `Input` look.
pub fn text_area(value: Signal<String>) -> Input {
    field_style(input())
        .multiline(true)
        .min_h(px(80.0))
        .py_2()
        .value(move || value.get())
        .on_change(move |next: &str| value.set(next.to_owned()))
}

/// `Label`: `text-sm font-medium leading-none`.
pub fn field_label(content: impl IntoReactive<SharedString>) -> Text {
    text(content).text_sm().font_weight(FontWeight::MEDIUM)
}

/// `Separator`: a one-point line in the border color.
pub fn separator() -> View {
    view()
        .h(px(1.0))
        .w_full()
        .flex_shrink_0()
        .bg(move || theme().border)
}

/// A vertical `Separator`.
pub fn separator_vertical() -> View {
    view()
        .w(px(1.0))
        .h_full()
        .flex_shrink_0()
        .bg(move || theme().border)
}

/// `Switch`: a 44×24 track, primary when checked, with a sliding thumb.
pub fn toggle_switch(checked: impl Fn() -> bool + 'static) -> SwitchElement {
    switch()
        .checked(checked)
        .flex_row()
        .items_center()
        .gap_2()
        .track_class("h-6 w-11 rounded-full bg-input p-0.5 transition-colors checked:bg-primary")
        .thumb_class("size-5 rounded-full bg-card shadow-sm transition-transform checked:translate-x-5")
}

/// A checkbox in the shadcn look.
pub fn check_box(checked: impl Fn() -> bool + 'static) -> CheckboxElement {
    let checked = std::rc::Rc::new(checked);
    let mark = checked.clone();
    checkbox()
        .checked(move || checked())
        .flex_row()
        .items_center()
        .gap_2()
        .indicator_class(
            "size-4 items-center justify-center rounded-sm border border-primary checked:bg-primary checked:text-primary-foreground",
        )
        .indicator(
            icon_sized(Icon::Check, 12.0)
                .text_color(move || theme().primary_foreground)
                .style_when(move || !mark(), |s| s.hidden()),
        )
}

/// `Progress`: `h-2 rounded-full bg-secondary` with a primary bar; `value`
/// from 0 to 100.
pub fn progress_bar(value: impl Fn() -> f32 + 'static) -> ProgressElement {
    progress()
        .value(value)
        .h_2()
        .w_full()
        .rounded_full()
        .overflow_hidden()
        .bg(move || theme().secondary)
        .indicator_class("h-full rounded-full bg-primary transition-all")
}

/// A spinning `Loader2`.
pub fn spinner() -> Svg {
    icon(Icon::Loader2).animate_spin()
}

/// One option of [`select_field`].
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub value: SharedString,
    pub label: SharedString,
}

impl Choice {
    pub fn new(value: impl Into<SharedString>, label: impl Into<SharedString>) -> Self {
        Self {
            value: value.into(),
            label: label.into(),
        }
    }
}

/// v0.10.0's `Select`: an `Input`-looking trigger with the chosen label and
/// a chevron, opening a popover list. `on_change` hears the chosen value.
pub fn select_field(
    choices: impl IntoReactive<Vec<Choice>>,
    value: impl IntoReactive<Option<SharedString>> + Copy + 'static,
    placeholder: &'static str,
) -> SelectElement {
    sized_select(choices, value, placeholder, false)
}

/// A [`select_field`] at `h-8 text-xs`, for rows of `BtnSize::Sm`
/// buttons and `h-8` inputs.
pub fn select_field_sm(
    choices: impl IntoReactive<Vec<Choice>>,
    value: impl IntoReactive<Option<SharedString>> + Copy + 'static,
    placeholder: &'static str,
) -> SelectElement {
    sized_select(choices, value, placeholder, true)
}

fn sized_select(
    choices: impl IntoReactive<Vec<Choice>>,
    value: impl IntoReactive<Option<SharedString>> + Copy + 'static,
    placeholder: &'static str,
    small: bool,
) -> SelectElement {
    let choices = choices.into_reactive();
    let items = {
        let choices = choices.clone();
        move || {
            choices
                .get()
                .into_iter()
                .map(|c| SelectItem::new(c.value, c.label))
                .collect::<Vec<_>>()
        }
    };
    let value = value.into_reactive();
    let shown = {
        let value = value.clone();
        move || {
            let chosen = value.get();
            chosen
                .and_then(|v| choices.get().into_iter().find(|c| c.value == v))
                .map(|c| c.label)
        }
    };
    let placeholder_shown = {
        let shown = shown.clone();
        move || shown().is_none()
    };
    let label = text(move || shown().unwrap_or_else(|| placeholder.into()));
    let label = if small { label.text_xs() } else { label.text_sm() };
    select()
        .items(items)
        .value(move || value.get())
        .offset(px(4.0))
        .popup_style(|s| {
            s.p_1()
                .min_w(px(128.0))
                .rounded_xl()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().popover)
                .shadow_md()
        })
        .item_class("rounded-lg px-2 py-1.5 text-sm focus:bg-secondary selected:font-medium disabled:opacity-50")
        .render_item(|item: &SelectEntry| {
            view()
                .flex_row()
                .items_center()
                .child(text(item.title.clone()).text_sm())
        })
        .trigger(
            view()
                .h(px(if small { 32.0 } else { 36.0 }))
                .w_full()
                .px_3()
                .flex_row()
                .items_center()
                .justify_between()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().card)
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .child(
                    label
                        .number_of_lines(1)
                        .flex_1()
                        .text_color(move || {
                            if placeholder_shown() {
                                theme().muted_foreground
                            } else {
                                theme().foreground
                            }
                        }),
                )
                .child(icon(Icon::ChevronDown).opacity(0.5)),
        )
}

/// `Card`: `rounded-xl border bg-card text-card-foreground`, a subtle shadow on hover.
pub fn card() -> View {
    view()
        .rounded_xl()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .text_color(move || theme().card_foreground)
        .hover(|s| s.shadow_sm())
}
