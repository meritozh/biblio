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

/// The editorial serif (`Newsreader` with `Cormorant Garamond` / `Noto Serif SC` fallbacks)
/// for mastheads, display titles and long-form reading.
pub fn serif() -> SharedString {
    theme()
        .font("font-serif")
        .map(SharedString::from)
        .unwrap_or_else(|| {
            SharedString::from("Newsreader, Cormorant Garamond, Noto Serif SC, serif")
        })
}

/// Text in the editorial serif, matching the design system's medium-weight headings.
pub fn serif_text(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .font_family(move || serif())
        .font_weight(FontWeight::MEDIUM)
}

/// The accent color of the category stored as `slug` (its `Look::accent`
/// token), `on-surface-variant` for a slug no category has.
pub fn schema_color(slug: &str) -> AdaptiveColor {
    match biblio_core::category::by_slug(slug) {
        Some(category) => token(category.look.accent),
        None => token("on-surface-variant"),
    }
}

/// The sidebar icon of the category stored as `slug` (its `Look::icon`),
/// a folder for a slug no category has or an icon the set lacks.
pub fn schema_icon(slug: &str) -> Icon {
    biblio_core::category::by_slug(slug)
        .and_then(|c| Icon::named(c.look.icon))
        .unwrap_or(Icon::Folder)
}

/// Whether the category stored as `slug` draws typeset covers.
pub fn typeset_covers(slug: &str) -> bool {
    biblio_core::category::for_slug(slug).look.cover == biblio_core::category::CoverStyle::Typeset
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

#[cfg(test)]
mod look_tests {
    use super::{Icon, schema_icon, typeset_covers};

    #[test]
    fn every_category_look_names_an_icon_and_a_theme_token() {
        let theme = include_str!("../../resources/theme.json");
        for category in biblio_core::category::ALL {
            let look = category.look;
            assert!(
                Icon::named(look.icon).is_some(),
                "{}: icon {}",
                category.slug,
                look.icon
            );
            // Both the light and the dark palette define the accent.
            let key = format!("\"{}\":", look.accent);
            assert_eq!(
                theme.matches(&key).count(),
                2,
                "{}: token {}",
                category.slug,
                look.accent
            );
        }
        assert_eq!(schema_icon("novel"), Icon::BookOpen);
        assert_eq!(schema_icon("podcast"), Icon::Folder);
        assert!(typeset_covers("novel"));
        assert!(!typeset_covers("comic"));
    }
}
