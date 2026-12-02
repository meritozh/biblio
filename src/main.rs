//! `cargo run`: the app's root on this machine's desktop backend, as
//! `nsh run` and `nsh package` start it from `nsh.json`.

#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
use biblio_ui::{APP_ID, app_root};
#[cfg(target_os = "linux")]
use nsh_platform_linux as platform;
#[cfg(target_os = "macos")]
use nsh_platform_macos as platform;
#[cfg(target_os = "windows")]
use nsh_platform_windows as platform;

fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    env_logger::init();
    Ok(std::process::Termination::report(platform::run_app(
        platform::AppSource::Rust(app_root()?),
        platform::AppOptions {
            app_id: APP_ID.into(),
            title: "Biblio".into(),
            size: (1280, 800),
            // A disposable profile keeps the window's own storage too.
            data_dir: std::env::var_os("BIBLIO_CONFIG_DIR")
                .map(|dir| std::path::PathBuf::from(dir).join("desktop")),
            ..Default::default()
        },
    )))
}
