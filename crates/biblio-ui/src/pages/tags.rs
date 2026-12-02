//! The Tags page: v0.10.0's `routes/tags.tsx` with `TagManager`.

use crate::ui::{self, Icon};
use nsh_core::prelude::*;

/// The page.
pub fn page() -> AnyElement {
    view()
        .flex_1()
        .child(ui::page_header(Icon::Tag, "Tags", None, None))
        .into_element()
}
