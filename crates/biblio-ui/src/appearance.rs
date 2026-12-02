//! The theme preference (v0.10.0's `useTheme`): light, dark or the
//! system's, kept in the app's storage under `theme` as `localStorage`
//! kept it.

use nsh_core::{platform::Appearance, prelude::*, storage::Storage};

const KEY: &str = "theme";

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeChoice {
    Light,
    Dark,
    #[default]
    System,
}

impl ThemeChoice {
    fn stored() -> Self {
        match Storage::get_item(KEY).as_deref() {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::System,
        }
    }

    fn key(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    fn appearance(self) -> Appearance {
        match self {
            Self::Light => Appearance::Light,
            Self::Dark => Appearance::Dark,
            Self::System => Appearance::System,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
struct Choice(Option<ThemeChoice>);

/// The current choice (tracked where it is read).
pub fn theme_choice() -> Signal<ThemeChoice> {
    let choice = signal(current());
    let global = global::<Choice>();
    effect(move || {
        if let Some(next) = global.get().0 {
            choice.set(next);
        }
    });
    choice
}

fn current() -> ThemeChoice {
    global::<Choice>()
        .get_untracked()
        .0
        .unwrap_or_else(ThemeChoice::stored)
}

/// Applies the stored choice (`initTheme`).
pub fn init_theme() {
    set_color_scheme(current().appearance());
}

/// Chooses, applies and stores a theme (`setTheme`).
pub fn set_theme_choice(choice: ThemeChoice) {
    global::<Choice>().set(Choice(Some(choice)));
    set_color_scheme(choice.appearance());
    if let Err(error) = Storage::set_item(KEY, choice.key()) {
        log::warn!("theme not saved: {error:?}");
    }
}
