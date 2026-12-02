//! The app's styled controls over `nsh_base`: the v0.10.0 shadcn/ui
//! primitives (`src/components/ui/*.tsx`) and its shared pieces
//! (`PageHeader`, `EmptyState`, `LoadingState`), drawn with the theme's
//! tokens. Pages compose these and never restyle a control in place.

mod action_dialog;
mod controls;
mod dialogs;
mod icon_set;
mod layout;
mod menus;
mod mono;
mod radio_option;
mod segmented;
mod select_chip;

pub use action_dialog::*;
pub use controls::*;
pub use dialogs::*;
pub use icon_set::Icon;
pub use layout::*;
pub use menus::*;
pub use mono::*;
pub use radio_option::*;
pub use segmented::*;
pub use select_chip::select_chip;

use nsh_base::theme;
use nsh_core::prelude::*;

/// A token of the app's theme beyond shadcn's (`success`, `warning-muted`,
/// `notion-blue`, ...). A misspelled name shows the foreground.
pub fn token(name: &'static str) -> AdaptiveColor {
    let theme = theme();
    theme.color(name).unwrap_or(theme.foreground)
}

/// The editorial serif (Cormorant Garamond) for mastheads and titles.
pub fn serif() -> SharedString {
    theme()
        .font("font-serif")
        .map(SharedString::from)
        .unwrap_or_else(|| SharedString::from("Cormorant Garamond"))
}

/// Text in the editorial serif, as `font-serif-display` set headings.
pub fn serif_text(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .font_family(move || serif())
        .font_weight(FontWeight::SEMIBOLD)
}

/// Serif italic, as `.font-serif-italic` set hints and counts.
pub fn serif_italic(content: impl IntoReactive<SharedString>) -> Text {
    text(content).font_family(move || serif()).italic()
}

/// Muted secondary text.
pub fn muted(content: impl IntoReactive<SharedString>) -> Text {
    text(content).text_color(move || theme().muted_foreground)
}

/// An icon in the surrounding text color, 16 points (`h-4 w-4`).
pub fn icon(icon: Icon) -> Svg {
    use base64::Engine;
    let data = base64::engine::general_purpose::STANDARD.encode(icon.svg());
    svg(format!("data:image/svg+xml;base64,{data}"))
        .size(px(16.0))
        .flex_shrink_0()
}

/// An icon of `size` points.
pub fn icon_sized(icon_name: Icon, size: f32) -> Svg {
    icon(icon_name).size(px(size))
}
