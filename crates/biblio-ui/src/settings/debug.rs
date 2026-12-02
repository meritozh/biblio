//! Debug: v0.10.0's `DebugSetting`, which holds the Import Behavior block.

use super::import_mode;
use nsh_core::prelude::*;

/// The Debug section.
pub fn section() -> AnyElement {
    view().gap_6().child(import_mode::block()).into_element()
}
