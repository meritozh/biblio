//! `DropdownMenu`, `ContextMenu`, `Popover` and `Tooltip` in v0.10.0's
//! look: `rounded-xl border bg-popover p-1 shadow-lg`, items
//! `rounded-xl px-2 py-1.5 text-sm` washed with the accent on focus.

use super::{Icon, icon};
use nsh_base::{
    ContextMenuElement, MenuElement, MenuItemElement, PopoverElement, TooltipElement, context_menu,
    menu, menu_item, menu_separator, popover, theme, tooltip,
};
use nsh_core::{element::StyleRefinement, prelude::*};

fn popup(s: StyleRefinement) -> StyleRefinement {
    s.p_1()
        .min_w(px(128.0))
        .rounded_xl()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().popover)
        .text_color(move || theme().popover_foreground)
        .shadow_lg()
}

/// A dropdown menu opened by `trigger`.
pub fn dropdown(trigger: impl IntoElement) -> MenuElement {
    menu().offset(px(4.0)).popup_style(popup).trigger(trigger)
}

/// A menu opened by a right-click on `target`.
pub fn right_click_menu(target: impl IntoElement) -> ContextMenuElement {
    context_menu().popup_style(popup).trigger(target)
}

/// One menu row: an optional icon and a label.
pub fn menu_row(leading: Option<Icon>, label: impl IntoReactive<SharedString>) -> MenuItemElement {
    menu_item()
        .flex_row()
        .items_center()
        .gap_2()
        .px_2()
        .py_1p5()
        .rounded_lg()
        .transition_colors()
        .duration(120.0)
        .ease_out()
        .hover(|s| {
            s.bg(move || theme().secondary)
                .text_color(move || theme().foreground)
        })
        .focus(|s| {
            s.bg(move || theme().secondary)
                .text_color(move || theme().foreground)
        })
        .disabled_style(|s| s.opacity(0.5))
        .child(leading.map(icon))
        .child(text(label).text_sm())
}

/// A destructive menu row (`text-destructive`).
pub fn menu_row_destructive(
    leading: Option<Icon>,
    label: impl IntoReactive<SharedString>,
) -> MenuItemElement {
    menu_row(leading, label).text_color(move || theme().destructive)
}

/// A menu's hairline (`-mx-1 my-1 h-px bg-muted`).
pub fn menu_rule() -> impl IntoElement {
    menu_separator()
        .h(px(1.0))
        .my_1()
        .mx(px(-4.0))
        .bg(move || theme().muted)
}

/// A popover panel opened by `trigger`: `w-72 rounded-xl border
/// bg-popover p-4 shadow-md` unless the content sizes itself.
pub fn popover_panel(trigger: impl IntoElement) -> PopoverElement {
    popover().offset(px(4.0)).trigger(trigger)
}

/// The panel inside a [`popover_panel`].
pub fn popover_body() -> View {
    view()
        .p_4()
        .rounded_2xl()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().popover)
        .text_color(move || theme().popover_foreground)
        .shadow_md()
}

/// A hint on hover, for `.tooltip(..)` on the anchor: `rounded-lg
/// bg-foreground px-3 py-1.5 text-xs text-background`.
pub fn hint(content: impl IntoReactive<SharedString>) -> TooltipElement {
    tooltip()
        .px_3()
        .py_1p5()
        .rounded_lg()
        .bg(move || theme().foreground)
        .shadow_md()
        .child(
            text(content)
                .text_xs()
                .text_color(move || theme().background),
        )
}
