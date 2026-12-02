//! Biblio's native interface: the v0.10.0 screens on NSH.

pub mod appearance;
pub mod components;
pub mod errors;
pub mod file_list;
pub mod import;
pub mod model;
pub mod pages;
pub mod runtime;
pub mod settings;
pub mod shell;
pub mod store;
pub mod transfers;
pub mod ui;

use nsh_base::theme;
use nsh_core::{
    desktop::{TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::{Root, desktop::current_window},
    prelude::*,
};

/// The profile and window identity of this port. It stays apart from the
/// installed app's `io.augite.biblio` until the libraries are compatible.
pub const APP_ID: &str = "io.augite.biblio-nsh";

#[derive(Debug, Clone, PartialEq, Props)]
struct DesktopProps {
    directory: Prop<SharedString>,
}

#[component]
fn Desktop(props: DesktopProps) -> impl IntoElement {
    // The Tauri window's overlay title bar: the app draws up to the top
    // edge and the traffic lights sit over the sidebar.
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    let mut attributes = WindowAttributes::default();
    attributes.title_bar = Some(bar);
    current_window().set(attributes);
    appearance::init_theme();

    let directory = std::path::PathBuf::from(props.directory.get_untracked().as_ref());
    view()
        .flex_1()
        .bg(move || theme().background)
        .text_color(move || theme().foreground)
        .font_family(move || theme().font_sans.clone().unwrap_or_default())
        .child(runtime::with_library(
            directory,
            || {
                view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(ui::muted("Opening Biblio…"))
                    .into_element()
            },
            |error| {
                view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .p_8()
                    .child(ui::serif_text("Could not open the library").text_2xl())
                    .child(ui::muted(error).text_sm())
                    .into_element()
            },
            || shell::shell().into_element(),
        ))
}

/// Builds the desktop window the launcher and the headless tests open.
pub fn root(directory: &std::path::Path) -> Result<Root, &'static str> {
    let path: SharedString = directory
        .to_str()
        .ok_or("The configuration path is not valid UTF-8")?
        .to_owned()
        .into();
    let tokens = nsh_base::tokens_of(Some(include_str!("../resources/theme.json")))
        .map_err(|_| "The theme file is invalid")?;
    Ok(Root::new::<Desktop>(move || DesktopProps {
        directory: path.clone().into(),
    })
    .app_id(APP_ID)
    .tokens(tokens)
    .font(&include_bytes!("../resources/fonts/NunitoSans.ttf")[..])
    .font(&include_bytes!("../resources/fonts/CormorantGaramond.ttf")[..])
    .font(&include_bytes!("../resources/fonts/CormorantGaramond-Italic.ttf")[..]))
}
