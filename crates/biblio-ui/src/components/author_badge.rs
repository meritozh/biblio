//! v0.10.0's `AuthorBadge`: an outline badge with an optional remove
//! button, pressable when it filters.

use super::tag_badge::remove_button;
use crate::ui::{self, BadgeVariant};
use biblio_core::commands::Author;
use nsh_base::theme;
use nsh_core::prelude::*;
use std::rc::Rc;

/// An author's chip. `on_click` makes it a button ("Filter by author …");
/// `on_remove` adds the X ("Remove author …").
pub fn author_badge(
    author: Author,
    on_remove: Option<Rc<dyn Fn(Author)>>,
    on_click: Option<Rc<dyn Fn(Author)>>,
) -> View {
    let mut chip = ui::badge_box(BadgeVariant::Outline).child(
        text(author.name.clone())
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .number_of_lines(1),
    );
    if let Some(on_remove) = on_remove {
        let removed = author.clone();
        chip = chip.child(remove_button(
            format!("Remove author {}", author.name),
            move || on_remove(removed.clone()),
        ));
    }
    if let Some(on_click) = on_click {
        let clicked = author.clone();
        chip = chip
            .cursor_pointer()
            .hover(|s| s.bg(move || theme().secondary.opacity(0.8)))
            .role(AccessibilityRole::Button)
            .focusable(true)
            .label(format!("Filter by author {}", author.name))
            .on_press(move || on_click(clicked.clone()));
    }
    chip
}
