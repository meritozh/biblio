use biblio_ui::{APP_ID, root_with_reader_writes};
use nsh_platform_macos as platform;

fn main() -> Result<std::process::ExitCode, Box<dyn std::error::Error>> {
    let dir = std::env::var_os("BIBLIO_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| dirs::config_dir().map(|base| base.join(APP_ID)))
        .ok_or("Cannot locate the application configuration directory")?;
    let (root, writes) = root_with_reader_writes(&dir)?;
    let status = platform::run_app(
        platform::AppSource::Rust(root),
        platform::AppOptions {
            app_id: APP_ID.into(),
            title: "Biblio".into(),
            size: (1200, 800),
            data_dir: Some(dir.join("desktop")),
            ..Default::default()
        },
    );
    writes.drain()?;
    Ok(std::process::Termination::report(status))
}
