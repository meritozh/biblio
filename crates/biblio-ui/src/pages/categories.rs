//! The Categories page: v0.10.0's `routes/categories.tsx` with `CategoryManager`, `CategoryDetailPage`.

use crate::ui::{self, Icon};
use nsh_core::prelude::*;

/// The page.
pub fn page() -> AnyElement {
    view()
        .flex_1()
        .child(ui::page_header(Icon::LayoutGrid, "Categories", None, None))
        .into_element()
}
