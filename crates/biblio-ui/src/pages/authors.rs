//! The Authors page: v0.10.0's `routes/authors.tsx` with `AuthorManager`.

use crate::ui::{self, Icon};
use nsh_core::prelude::*;

/// The page.
pub fn page() -> AnyElement {
    view()
        .flex_1()
        .child(ui::page_header(Icon::User, "Authors", None, None))
        .into_element()
}
