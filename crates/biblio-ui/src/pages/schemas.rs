//! The Schemas page: v0.10.0's `routes/schemas.tsx` with `schemas/SchemaEditorForm`.

use crate::ui::{self, Icon};
use nsh_core::prelude::*;

/// The page.
pub fn page() -> AnyElement {
    view()
        .flex_1()
        .child(ui::page_header(Icon::Shapes, "Schemas", None, None))
        .into_element()
}
