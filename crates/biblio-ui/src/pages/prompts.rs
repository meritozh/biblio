//! The Prompts page: v0.10.0's `routes/prompts.tsx`.

use crate::ui::{self, Icon};
use nsh_core::prelude::*;

/// The page.
pub fn page() -> AnyElement {
    view()
        .flex_1()
        .child(ui::page_header(Icon::MessageSquare, "Prompts", None, None))
        .into_element()
}
