//! `font-mono` text.

use nsh_base::theme;
use nsh_core::prelude::*;

/// The family of `font-mono`: the theme's mono font, else Menlo.
pub fn mono_family() -> SharedString {
    theme()
        .font_mono
        .clone()
        .unwrap_or_else(|| SharedString::from("Menlo"))
}

/// Text in `font-mono`.
pub fn mono(content: impl IntoReactive<SharedString>) -> Text {
    text(content).font_family(mono_family)
}
