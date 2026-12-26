use nsh_core::{
    Command,
    desktop::{DesktopCommand, WindowRequest},
    platform::Os,
};
use nsh_engine::{EngineConfig, Environment, Points, Size};
use nsh_testing::Headless;
use std::time::Duration;

fn start(dir: &std::path::Path) -> Headless {
    Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        ..EngineConfig::new(biblio_ui::root(dir).unwrap())
    })
    .unwrap()
}

fn start_macos_app(dir: &std::path::Path) -> Headless {
    Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        environment: Environment {
            os: Os::MacOs,
            ..Environment::default()
        },
        ..EngineConfig::new(biblio_ui::app_root_in(dir).unwrap())
    })
    .unwrap()
}

#[test]
fn opens_the_library_with_its_sidebar() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = start(dir.path());
    app.wait_for_within("text:Library", Duration::from_secs(20))?;
    for link in ["Novel", "Comic", "Galgame", "Tags", "Authors", "Cleanup", "Prompts"] {
        app.wait_for(&format!("role:button[{link}]"))?;
    }
    for gone in ["Categories", "Schemas"] {
        assert!(
            !app.screen().matches(&format!("role:button[{gone}]"))?,
            "{gone}"
        );
    }
    Ok(())
}

#[test]
fn the_sidebar_switches_pages_and_opens_settings() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = start(dir.path());
    app.wait_for_within("text:Library", Duration::from_secs(20))?;
    app.press("role:button[Tags]")?;
    app.wait_for_gone("text:Library", Duration::from_secs(5))?;
    app.press("label:Settings")?;
    app.wait_for("text:Appearance")?;
    app.press("label:Set theme to Dark")?;
    app.press("label:Close")?;
    app.wait_for_gone("text:Appearance", Duration::from_secs(5))?;
    Ok(())
}

#[test]
fn macos_reopen_focuses_the_main_window_and_closing_it_quits() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = start_macos_app(dir.path());
    app.wait_for_within("text:Library", Duration::from_secs(20))?;
    assert_eq!(app.window_ids()?, vec!["main".to_owned()]);
    assert!(!app.quit());

    app.clear_commands();
    app.reopen()?;
    assert!(
        app.screen().commands().iter().any(|(node, command)| {
            *node != nsh_core::ROOT_ID
                && matches!(
                    command,
                    Command::Desktop(cmd)
                        if matches!(**cmd, DesktopCommand::Request(WindowRequest::Focus))
                )
        }),
        "reopen should send Focus to the live main window"
    );

    app.press_window_close("main")?;
    assert!(
        app.quit(),
        "closing the main window should quit the app on macOS"
    );
    // Reopen after the main window has closed must not panic.
    app.reopen()?;
    Ok(())
}
