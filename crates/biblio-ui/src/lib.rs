//! Biblio's native interface: the v0.10.0 screens on NSH.

pub mod appearance;
pub mod components;
pub mod errors;
pub mod file_list;
pub mod import;
pub mod model;
pub mod pages;
pub mod reader;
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

/// The window and bundle identity of this build, apart from the
/// installed app's so the two never share window state.
pub const APP_ID: &str = "io.augite.biblio-nsh";

/// The library's profile directory under the platform's configuration
/// directory: the installed app's, which this build opens too (their
/// migration ledgers match).
pub const PROFILE_ID: &str = "io.augite.biblio";

type Setup = std::sync::Arc<dyn Fn() + Send + Sync>;

/// The setups of [`root_with`], by the key its props carry (props cross to
/// JS, so they hold the key and not the closure).
fn setups() -> &'static std::sync::Mutex<std::collections::HashMap<String, Setup>> {
    static SETUPS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, Setup>>> =
        std::sync::OnceLock::new();
    SETUPS.get_or_init(Default::default)
}

#[derive(Debug, Clone, PartialEq, Props)]
struct DesktopProps {
    directory: Prop<SharedString>,
    /// A key of [`setups`], or empty.
    setup: Prop<SharedString>,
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
    let setup = setups()
        .lock()
        .ok()
        .and_then(|all| all.get(props.setup.get_untracked().as_ref()).cloned());
    if let Some(setup) = setup {
        setup();
    }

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
    build_root(directory, SharedString::default())
}

/// [`root`] with `setup` run inside the window first, where it may
/// `provide_context` the services views look up (a fake
/// [`reader::OpenServices`], [`reader::FontFamilies`], ...). For tests.
#[doc(hidden)]
pub fn root_with(
    directory: &std::path::Path,
    setup: impl Fn() + Send + Sync + 'static,
) -> Result<Root, &'static str> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let key = format!(
        "setup-{}",
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    );
    setups()
        .lock()
        .map_err(|_| "The setup registry is poisoned")?
        .insert(key.clone(), std::sync::Arc::new(setup));
    build_root(directory, key.into())
}

/// [`root`], with the reader's write lane the launcher keeps until the
/// native event loop returns: [`reader::ReaderWrites::drain`] then saves the
/// last reading position before the process exits.
pub fn root_with_reader_writes(
    directory: &std::path::Path,
) -> Result<(Root, reader::ReaderWrites), &'static str> {
    let writes = reader::ReaderWrites::new();
    let window = writes.clone();
    let root = root_with(directory, move || provide_context(window.clone()))?;
    Ok((root, writes))
}

fn build_root(directory: &std::path::Path, setup: SharedString) -> Result<Root, &'static str> {
    let path: SharedString = directory
        .to_str()
        .ok_or("The configuration path is not valid UTF-8")?
        .to_owned()
        .into();
    let tokens = nsh_base::tokens_of(Some(include_str!("../resources/theme.json")))
        .map_err(|_| "The theme file is invalid")?;
    Ok(Root::new::<Desktop>(move || DesktopProps {
        directory: path.clone().into(),
        setup: setup.clone().into(),
    })
    .app_id(APP_ID)
    .tokens(tokens)
    .font(&include_bytes!("../resources/fonts/NunitoSans.ttf")[..])
    .font(&include_bytes!("../resources/fonts/CormorantGaramond.ttf")[..])
    .font(&include_bytes!("../resources/fonts/CormorantGaramond-Italic.ttf")[..]))
}
