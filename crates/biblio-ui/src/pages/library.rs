//! The Library page: v0.10.0's `routes/index.tsx` and the file list, cards, filters, Lucky, import pipeline and remote transfer overlays.

use crate::ui::{self, Icon};
use nsh_core::prelude::*;

/// The page.
pub fn page() -> AnyElement {
    view()
        .flex_1()
        .child(ui::page_header(Icon::Library, "Library", None, None))
        .into_element()
}
