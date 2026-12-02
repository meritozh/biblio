//! v0.10.0's `CategorySelect`: a select over the seeded categories.

use crate::ui::{self, Choice};
use biblio_core::commands::Category;
use nsh_base::SelectElement;
use nsh_core::prelude::*;
use std::rc::Rc;

/// The categories (tracked) with their icon before the name; `value` is
/// the chosen id (tracked), and `on_value_change` hears a new choice.
/// `placeholder` defaults to "Select category".
pub fn category_select(
    categories: Rc<dyn Fn() -> Vec<Category>>,
    value: Rc<dyn Fn() -> Option<i64>>,
    on_value_change: Rc<dyn Fn(Option<i64>)>,
    placeholder: Option<&'static str>,
) -> SelectElement {
    let choices = computed(move || {
        categories()
            .into_iter()
            .map(|c| {
                let label = match c.icon.as_deref().filter(|i| !i.is_empty()) {
                    Some(icon) => format!("{icon}  {}", c.name),
                    None => c.name.clone(),
                };
                Choice::new(c.id.to_string(), label)
            })
            .collect::<Vec<_>>()
    });
    let chosen = computed(move || value().map(|id| SharedString::from(id.to_string())));
    ui::select_field(
        move || choices.get(),
        move || chosen.get(),
        placeholder.unwrap_or("Select category"),
    )
    .accessibility_label("Category")
    .on_change(move |next: &Option<SharedString>| {
        if let Some(id) = next.as_deref().and_then(|v| v.parse::<i64>().ok()) {
            on_value_change(Some(id));
        }
    })
}
