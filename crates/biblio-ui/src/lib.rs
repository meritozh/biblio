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
    desktop::{QuitMode, TitleBarOptions, TitleBarStyle, WindowAttributes},
    element::{
        Root,
        desktop::{
            WindowRef, current_window, on_app_quit, on_reopen, set_quit_mode, window as app_window,
        },
    },
    prelude::*,
};

/// The app's identity: its profile directory under the platform's
/// configuration directory, its window and its bundle, as the installed
/// app has them.
pub const APP_ID: &str = "io.augite.biblio";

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

/// The files of `assets/` (the fonts), which the app's UI set ships: `nsh
/// package` copies them into the app and the engine registers the fonts.
pub fn assets() -> &'static [nsh_core::element::AssetFile] {
    assets!()
}

#[derive(Debug, Clone, PartialEq, Props)]
struct AppInProps {
    directory: Prop<SharedString>,
}

/// The app's root (`nsh.json` `"root"`): the main window over the library
/// in `BIBLIO_CONFIG_DIR`, or else in the app's data directory
/// (`~/Library/Application Support/io.augite.biblio` on macOS).
#[component]
pub fn App() -> impl IntoElement {
    let directory = std::env::var_os("BIBLIO_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(data_dir);
    app_shell(directory)
}

#[component]
fn AppIn(props: AppInProps) -> impl IntoElement {
    let directory = std::path::PathBuf::from(props.directory.get_untracked().as_ref());
    app_shell(Some(directory))
}

fn app_shell(directory: Option<std::path::PathBuf>) -> impl IntoElement {
    // Quit when the last window closes instead of leaving a windowless
    // process sitting in the macOS Dock.
    set_quit_mode(QuitMode::LastWindowClosed);

    // Keep a handle to the live main window so clicking the Dock icon while
    // it is minimized or behind other apps restores and focuses it.
    let main_window: Stored<Option<WindowRef>> = stored(None);
    on_reopen(move || {
        if let Some(window) = main_window.try_with(|w| w.clone()).flatten() {
            window.focus();
        }
    });

    // The reader's write lane, drained as the app quits so the last reading
    // position is saved.
    let writes = reader::ReaderWrites::new();
    provide_context(writes.clone());
    on_app_quit(move || {
        if let Err(error) = writes.drain() {
            log::warn!("Reader save: {error}");
        }
        async {}
    });
    // Check for newer releases quietly in the background on packaged desktop
    // builds; no-op in dev runs where no updater host is installed.
    spawn(nsh_core::runtime::prompt_for_update(
        nsh_core::runtime::UpdatePromptOptions::default().quiet(true),
    ));
    // Unified 52pt hidden title bar: the app draws up to the top edge, and
    // macOS traffic lights sit at (16, 18) inside the 52pt band.
    let mut bar = TitleBarOptions::default();
    bar.style = TitleBarStyle::Hidden;
    bar.height = Some(px(ui::TITLE_BAR_HEIGHT));
    bar.controls_offset = Some(Point::new(
        px(ui::TRAFFIC_LIGHT_OFFSET.0),
        px(ui::TRAFFIC_LIGHT_OFFSET.1),
    ));
    let mut attributes = WindowAttributes::default();
    attributes.title = Some("Biblio".to_owned());
    attributes.title_bar = Some(bar);
    app_window()
        .id("main")
        .default_size(Size::new(px(1280.0), px(800.0)))
        .attributes(attributes)
        .content(move || {
            let window = current_window();
            main_window.replace(Some(window));
            cleanup(move || {
                let _ = main_window.try_with(|w| *w = None);
            });
            match &directory {
                Some(directory) => library_window(directory),
                None => view()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .child(ui::muted("Cannot locate the application data directory"))
                    .into_element(),
            }
        })
}

fn library_window(directory: &std::path::Path) -> AnyElement {
    let path = directory.to_string_lossy().into_owned();
    Desktop::element(DesktopProps {
        directory: SharedString::from(path).into(),
        setup: SharedString::default().into(),
    })
    .into_element()
}

#[component]
fn Desktop(props: DesktopProps) -> impl IntoElement {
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

/// [`root`], with the reader's write lane [`App`] drains as the app quits:
/// a test drains it as `on_app_quit` does. For tests.
#[doc(hidden)]
pub fn root_with_reader_writes(
    directory: &std::path::Path,
) -> Result<(Root, reader::ReaderWrites), &'static str> {
    let writes = reader::ReaderWrites::new();
    let window = writes.clone();
    let root = root_with(directory, move || provide_context(window.clone()))?;
    Ok((root, writes))
}

/// [`App`] on its own, as `cargo run` starts it: what `nsh package`'s
/// runner adds from `nsh.json` (the app id, the theme) and its UI set (the
/// fonts), given here.
pub fn app_root() -> Result<Root, &'static str> {
    with_theme(Root::of::<App>())
}

/// [`App`] pointed at a specific library directory without mutating process
/// environment variables. For headless lifecycle tests.
#[doc(hidden)]
pub fn app_root_in(directory: &std::path::Path) -> Result<Root, &'static str> {
    let path: SharedString = directory
        .to_str()
        .ok_or("The configuration path is not valid UTF-8")?
        .to_owned()
        .into();
    with_theme(Root::new::<AppIn>(move || AppInProps {
        directory: path.clone().into(),
    }))
}

fn build_root(directory: &std::path::Path, setup: SharedString) -> Result<Root, &'static str> {
    let path: SharedString = directory
        .to_str()
        .ok_or("The configuration path is not valid UTF-8")?
        .to_owned()
        .into();
    with_theme(Root::new::<Desktop>(move || DesktopProps {
        directory: path.clone().into(),
        setup: setup.clone().into(),
    }))
}

fn with_theme(root: Root) -> Result<Root, &'static str> {
    let tokens = nsh_base::tokens_of(Some(include_str!("../resources/theme.json")))
        .map_err(|_| "The theme file is invalid")?;
    Ok(root
        .app_id(APP_ID)
        .tokens(tokens)
        .font(&include_bytes!("../assets/fonts/NunitoSans.ttf")[..])
        .font(&include_bytes!("../assets/fonts/CormorantGaramond.ttf")[..])
        .font(&include_bytes!("../assets/fonts/CormorantGaramond-Italic.ttf")[..]))
}
