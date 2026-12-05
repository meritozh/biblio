//! The header's compact `Select` (`SelectTrigger className="h-8 w-auto
//! text-xs gap-1.5"`): an optional icon and a muted prefix before the
//! chosen label.

use super::{Choice, Icon, icon_sized};
use nsh_base::{SelectElement, SelectEntry, SelectItem, select, theme};
use nsh_core::prelude::*;

/// A select whose trigger reads `[icon] prefix label ⌄`. `name` names it
/// for screen readers and tests; `on_change` hears the chosen value.
pub fn select_chip(
    choices: impl Fn() -> Vec<Choice> + 'static,
    value: impl Fn() -> SharedString + 'static,
    leading: Option<Icon>,
    prefix: &'static str,
    name: &'static str,
) -> SelectElement {
    let choices = std::rc::Rc::new(choices);
    let value = std::rc::Rc::new(value);
    let items = {
        let choices = choices.clone();
        move || {
            choices()
                .into_iter()
                .map(|c| SelectItem::new(c.value, c.label))
                .collect::<Vec<_>>()
        }
    };
    let chosen = {
        let value = value.clone();
        move || Some(value())
    };
    let label = move || {
        let v = value();
        choices()
            .into_iter()
            .find(|c| c.value == v)
            .map(|c| c.label)
            .unwrap_or(v)
    };
    select()
        .items(items)
        .value(chosen)
        .accessibility_label(name)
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
        .item_class("rounded-lg px-2 py-1.5 text-xs focus:bg-secondary selected:font-medium disabled:opacity-50")
        .render_item(|item: &SelectEntry| {
            view()
                .flex_row()
                .items_center()
                .child(text(item.title.clone()).text_xs())
        })
        .trigger(
            view()
                .h_8()
                .px_3()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .rounded_lg()
                .border_1()
                .border_color(move || theme().border)
                .bg(move || theme().card)
                .hover(|s| s.bg(move || theme().secondary))
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .child(leading.map(|glyph| {
                    icon_sized(glyph, 14.0).text_color(move || theme().muted_foreground)
                }))
                .child(
                    text(prefix)
                        .text_xs()
                        .text_color(move || theme().muted_foreground),
                )
                .child(text(label).text_xs().number_of_lines(1u32))
                .child(icon_sized(Icon::ChevronDown, 16.0).opacity(0.5)),
        )
}
