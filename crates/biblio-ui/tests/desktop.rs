use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::time::Duration;

fn start(dir: &std::path::Path) -> Headless {
    Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        ..EngineConfig::new(biblio_ui::root(dir).unwrap())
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
