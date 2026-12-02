//! v0.10.0's `TagBadge`: a secondary badge in the tag's color, with an
//! optional remove button, pressable when it filters.

use crate::ui::{self, BadgeVariant, Icon};
use biblio_core::commands::Tag;
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use std::rc::Rc;

/// A tag's chip. `on_click` makes it a button ("Filter by tag …");
/// `on_remove` adds the X ("Remove tag …").
pub fn tag_badge(
    tag: Tag,
    on_remove: Option<Rc<dyn Fn(Tag)>>,
    on_click: Option<Rc<dyn Fn(Tag)>>,
) -> View {
    let color = tag
        .color
        .as_deref()
        .and_then(super::paginated_picker::swatch);
    let mut chip = ui::badge_box(BadgeVariant::Secondary).child(
        text(tag.name.clone())
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .number_of_lines(1),
    );
    if let Some(color) = color {
        chip = chip
            .bg(color)
            .text_color(move || theme().primary_foreground);
    }
    if let Some(on_remove) = on_remove {
        let removed = tag.clone();
        chip = chip.child(remove_button(
            format!("Remove tag {}", tag.name),
            move || on_remove(removed.clone()),
        ));
    }
    if let Some(on_click) = on_click {
        let clicked = tag.clone();
        chip = chip
            .cursor_pointer()
            .hover(|s| s.opacity(0.8))
            .role(AccessibilityRole::Button)
            .focusable(true)
            .label(format!("Filter by tag {}", tag.name))
            .on_press(move || on_click(clicked.clone()));
    }
    chip
}

/// The chip's X: `ml-1 rounded-full p-0.5 hover:bg-black/10`.
pub(crate) fn remove_button(name: String, on_press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .ml_1()
        .p(px(2.0))
        .rounded_full()
        .hover(|s| s.bg(move || theme().foreground.opacity(0.1)))
        .accessibility_label(name)
        .on_press(on_press)
        .child(ui::icon_sized(Icon::X, 12.0))
}
