//! The Cleanup page: v0.10.0's `routes/cleanup.tsx` with `components/cleanup/*`.

use crate::ui::{self, Icon};
use nsh_core::prelude::*;

/// The page.
pub fn page() -> AnyElement {
    view()
        .flex_1()
        .child(ui::page_header(Icon::Sparkles, "Cleanup", None, None))
        .into_element()
}
