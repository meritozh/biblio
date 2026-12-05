//! The Settings dialog's sections against a temp profile: each section's
//! controls, and what they save read back through `biblio_core`.

use biblio_core::{Library, commands};
use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::{
    future::Future,
    io::{Read, Write},
    path::Path,
    time::{Duration, Instant},
};

fn start(dir: &Path) -> Headless {
    Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        ..EngineConfig::new(biblio_ui::root(dir).unwrap())
    })
    .unwrap()
}

/// Starts the app and opens Settings on `section`.
fn open_settings(dir: &Path, section: &str) -> Result<Headless, String> {
    let mut app = start(dir);
    app.wait_for_within("text:Library", Duration::from_secs(20))?;
    app.press("label:Settings")?;
    app.wait_for("text:Appearance")?;
    app.press(&format!("role:button[{section}]"))?;
    Ok(app)
}

/// Waits until `content` shows (for texts a `text:` selector would read as
/// a regex).
fn wait_shows(app: &mut Headless, content: &str) -> Result<(), String> {
    let content = content.to_owned();
    app.wait_until(&content.clone(), Duration::from_secs(5), move |screen| {
        screen.shows(&content)
    })
}

/// Runs `f` on the profile's library once the app has let it go (the
/// profile lock frees when its workers stop).
fn with_library<T, F>(dir: &Path, f: impl FnOnce(Library) -> F) -> T
where
    F: Future<Output = Result<T, String>>,
{
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let deadline = Instant::now() + Duration::from_secs(20);
        let library = loop {
            match Library::open(dir.to_owned(), |_, _| {}).await {
                Ok(library) => break library,
                Err(e) if Instant::now() < deadline => {
                    let _ = e;
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                Err(e) => panic!("reopen the profile: {e}"),
            }
        };
        f(library).await.unwrap()
    })
}

#[test]
fn switches_between_the_sections() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "Storage")?;
    app.wait_for("text:Storage Path")?;
    app.wait_for("text:Select a storage folder to start adding files")?;
    app.wait_for("text:Remote Storage (Baidu Pan)")?;
    app.wait_for("text:AppKey")?;
    app.press("role:button[AI]")?;
    app.wait_for("text:AI Assistant")?;
    app.wait_for("text:Disabled")?;
    assert!(app.screen().matches("text:Storage Path").map(|m| !m)?);
    app.press("role:button[Debug]")?;
    app.wait_for("text:Import Behavior")?;
    app.wait_for("text:Files are moved into storage. The original is removed.")?;
    app.press("role:button[General]")?;
    app.wait_for("text:Appearance")?;
    Ok(())
}

#[test]
fn picks_and_saves_the_storage_path() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let chosen = storage.path().to_str().unwrap().to_owned();
    let mut app = open_settings(dir.path(), "Storage")?;
    app.wait_for("text:Storage Path")?;

    // A folder that does not exist is refused with v0.10.0's message.
    app.on_pick_paths(vec![storage.path().join("missing")])?;
    app.press("role:button[Select Folder]")?;
    app.wait_for("text:The selected folder does not exist.")?;
    assert!(
        app.screen()
            .matches("text:Select a storage folder to start adding files")?
    );

    app.on_pick_paths(vec![storage.path().to_owned()])?;
    app.press("role:button[Select Folder]")?;
    app.wait_for("role:button[Change]")?;
    assert_eq!(
        app.screen().input_text("label:Storage path")?,
        Some(chosen.as_str())
    );
    assert!(!app.screen().shows("The selected folder does not exist."));

    // Reopening the dialog loads it again.
    app.press("label:Close")?;
    app.wait_for_gone("text:Storage Path", Duration::from_secs(5))?;
    app.press("label:Settings")?;
    app.press("role:button[Storage]")?;
    app.wait_for("role:button[Change]")?;
    assert_eq!(
        app.screen().input_text("label:Storage path")?,
        Some(chosen.as_str())
    );
    drop(app);

    let saved = with_library(dir.path(), |lib| {
        commands::settings::settings_get(lib, "storage_path".into())
    });
    assert_eq!(saved.as_deref(), Some(chosen.as_str()));
    Ok(())
}

/// Answers one OpenAI-style chat completion with "OK", on a free port.
fn fake_llm() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut request = Vec::new();
            let mut buf = [0u8; 4096];
            // Headers, then as many body bytes as Content-Length says.
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                request.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&request);
                if let Some(end) = text.find("\r\n\r\n") {
                    let length = text[..end]
                        .lines()
                        .find_map(|l| {
                            let (name, value) = l.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())?
                        })
                        .unwrap_or(0);
                    if request.len() >= end + 4 + length {
                        break;
                    }
                }
            }
            let body = r#"{"id":"c1","object":"chat.completion","created":0,"model":"test-model","choices":[{"index":0,"message":{"role":"assistant","content":"OK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://127.0.0.1:{port}/v1")
}

#[test]
fn edits_tests_and_saves_the_ai_config() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let base_url = fake_llm();
    let mut app = open_settings(dir.path(), "AI")?;
    app.wait_for("text:AI Assistant")?;

    // Off: the fields and Test Connection are disabled.
    assert!(!app.screen().enabled("label:Test Connection")?);
    app.press("label:AI Assistant")?;
    app.wait_for("text:Enabled")?;
    assert!(app.screen().enabled("label:Test Connection")?);

    app.clear("label:Base URL")?;
    app.type_text("label:Base URL", &base_url)?;
    app.clear("label:Model Name")?;
    app.type_text("label:Model Name", "test-model")?;
    app.type_text("label:API Key", "sk-test")?;
    app.press("label:Show API key")?;
    app.wait_for("label:Hide API key")?;
    app.press("label:Analyze file content")?;

    app.press("label:Test Connection")?;
    app.wait_for_within("text:Connected", Duration::from_secs(30))?;
    // An edit clears the result.
    app.type_text("label:Model Name", "-2")?;
    app.wait_for_gone("text:Connected", Duration::from_secs(5))?;

    app.press("label:Save")?;
    app.wait_for("text:Saved")?;
    drop(app);

    let saved = with_library(dir.path(), commands::llm::llm_config_get);
    assert_eq!(
        saved,
        commands::llm::LlmConfig {
            enabled: true,
            base_url,
            api_key: "sk-test".into(),
            model: "test-model-2".into(),
            analyze_content: false,
        }
    );
    Ok(())
}

#[test]
fn a_failed_connection_test_shows_its_error() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    // A port nothing listens on.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let mut app = open_settings(dir.path(), "AI")?;
    app.wait_for("text:AI Assistant")?;
    app.press("label:AI Assistant")?;
    app.clear("label:Base URL")?;
    app.type_text("label:Base URL", &format!("http://127.0.0.1:{port}/v1"))?;
    app.press("label:Test Connection")?;
    app.wait_for_within(
        "text:/^LLM connection test failed/",
        Duration::from_secs(40),
    )?;
    assert!(!app.screen().shows("Connected"));
    Ok(())
}

#[test]
fn switches_the_import_mode_in_debug() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "Debug")?;
    app.wait_for("text:Import Behavior")?;
    assert!(app.screen().selected("label:Move")?);
    app.press("label:Copy")?;
    app.wait_for("text:Files are copied into storage. The original stays in place.")?;
    assert!(app.screen().selected("label:Copy")?);

    // Reopened, it shows the saved mode.
    app.press("role:button[General]")?;
    app.press("role:button[Debug]")?;
    app.wait_for("text:Files are copied into storage. The original stays in place.")?;
    drop(app);

    let saved = with_library(dir.path(), |lib| {
        commands::settings::settings_get(lib, "import_mode".into())
    });
    assert_eq!(saved.as_deref(), Some("copy"));
    Ok(())
}

#[test]
fn signs_in_to_baidu_shows_the_recovery_key_and_signs_out() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "Storage")?;
    app.wait_for("text:Remote Storage (Baidu Pan)")?;

    assert!(
        !app.screen()
            .enabled("role:button[Open Authorization Page]")?
    );
    assert!(!app.screen().enabled("label:Connect")?);
    app.press("role:button[How to get your AppKey and Access Token]")?;
    app.wait_for("text:Copy the AppKey from your app's settings")?;

    app.type_text("label:AppKey", "appkey-0123456789")?;
    app.press("role:button[Open Authorization Page]")?;
    app.wait_until("the authorization page", Duration::from_secs(5), |screen| {
        !screen.opened_urls().is_empty()
    })?;
    let opened = app.screen().opened_urls().to_vec();
    assert_eq!(opened.len(), 1, "{opened:?}");
    assert!(opened[0].contains("appkey-0123456789"), "{opened:?}");

    app.type_text(
        "label:Access Token",
        "https://x/cb#expires_in=3600&access_token=tok-1",
    )?;
    app.clear("label:Upload directory")?;
    app.type_text("label:Upload directory", "/data")?;
    app.wait_for("text:Baidu OpenAPI requires paths under /apps/ — uploads may fail")?;
    app.clear("label:Upload directory")?;
    app.type_text("label:Upload directory", "/apps/biblio-test")?;
    app.wait_for_gone(
        "text:Baidu OpenAPI requires paths under /apps/ — uploads may fail",
        Duration::from_secs(5),
    )?;
    app.press("label:Connect")?;
    app.wait_for("text:Connected — access token stored.")?;
    wait_shows(&mut app, "/apps/biblio-test")?;
    app.wait_for("text:appkey-0...")?;
    app.wait_for("text:Expires soon")?;
    app.wait_for("text:All cloud files are encrypted.")?;

    // The recovery key: shown, hidden, copied.
    app.press("role:button[Show recovery key]")?;
    app.wait_for("role:button[Hide recovery key]")?;
    app.press("role:button[Copy]")?;
    app.wait_for("role:button[Copied]")?;
    let copied = app
        .screen()
        .clipboard()
        .map(str::to_owned)
        .expect("copied the key");
    assert!(app.screen().shows(&copied));
    app.press("role:button[Hide recovery key]")?;
    // `shows` compares literally: a `text:` selector would read a key
    // that starts with `/` as a pattern.
    let key = copied.clone();
    app.wait_until("the key hidden", Duration::from_secs(5), move |screen| {
        !screen.shows(&key)
    })?;

    app.press("role:button[Sign out]")?;
    app.wait_for("text:Signed out of Baidu Pan.")?;
    app.wait_for("label:AppKey")?;
    assert_eq!(
        app.screen().input_text("label:AppKey")?,
        Some("appkey-0123456789")
    );
    drop(app);

    let (config, key) = with_library(dir.path(), |lib| async move {
        let config = commands::remote::remote_config_get(lib.clone()).await?;
        let key = commands::remote::remote_recovery_key(lib).await?;
        Ok((config, key))
    });
    assert_eq!(key, copied);
    assert!(!config.enabled);
    assert!(config.access_token.is_empty());
    assert_eq!(config.app_key, "appkey-0123456789");
    assert_eq!(config.app_root, "/apps/biblio-test");
    Ok(())
}

#[test]
fn shows_a_stored_session_as_connected() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    with_library(dir.path(), |lib| {
        commands::remote::remote_login(
            lib,
            "appkey-stored".into(),
            "token".into(),
            30 * 86_400,
            None,
        )
    });
    let mut app = open_settings(dir.path(), "Storage")?;
    wait_shows(&mut app, "/apps/biblio")?;
    app.wait_for("text:/^Access token: (29d 23h|30d 0h)$/")?;
    app.wait_for("text:All cloud files are encrypted.")?;
    assert!(!app.screen().shows("Expires soon"));
    assert!(!app.screen().matches("label:AppKey")?);
    Ok(())
}

#[test]
fn toggles_privacy_mode_in_general() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "General")?;
    app.wait_for("text:Privacy Mode")?;
    app.wait_for("text:Disabled")?;

    app.press("label:Privacy Mode")?;
    app.wait_for("text:Enabled")?;

    // Switching away and back keeps the setting.
    app.press("role:button[Debug]")?;
    app.wait_for("text:Import Behavior")?;
    app.press("role:button[General]")?;
    app.wait_for("text:Privacy Mode")?;
    app.wait_for("text:Enabled")?;

    app.press("label:Close")?;
    app.wait_for_gone("text:Privacy Mode", Duration::from_secs(5))?;
    drop(app);

    let saved = with_library(dir.path(), |lib| {
        commands::settings::settings_get(lib, "privacy_mode".into())
    });
    assert_eq!(saved.as_deref(), Some("true"));

    // Restarting loads the saved setting, and toggling it off persists false.
    let mut app = open_settings(dir.path(), "General")?;
    app.wait_for("text:Privacy Mode")?;
    app.wait_for("text:Enabled")?;
    app.press("label:Privacy Mode")?;
    app.wait_for("text:Disabled")?;
    app.press("label:Close")?;
    app.wait_for_gone("text:Privacy Mode", Duration::from_secs(5))?;
    drop(app);

    let saved = with_library(dir.path(), |lib| {
        commands::settings::settings_get(lib, "privacy_mode".into())
    });
    assert_eq!(saved.as_deref(), Some("false"));
    Ok(())
}

#[test]
fn rapid_privacy_mode_toggles_persist_latest_choice() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "General")?;
    app.wait_for("text:Privacy Mode")?;
    app.wait_for("text:Disabled")?;

    // Three rapid toggles leave Privacy Mode enabled (`false -> true -> false -> true`).
    app.press("label:Privacy Mode")?;
    app.press("label:Privacy Mode")?;
    app.press("label:Privacy Mode")?;
    app.wait_for("text:Enabled")?;
    drop(app);

    let saved = with_library(dir.path(), |lib| {
        commands::settings::settings_get(lib, "privacy_mode".into())
    });
    assert_eq!(saved.as_deref(), Some("true"));

    // Three rapid toggles from enabled leave Privacy Mode disabled (`true -> false -> true -> false`).
    let mut app = open_settings(dir.path(), "General")?;
    app.wait_for("text:Privacy Mode")?;
    app.wait_for("text:Enabled")?;
    app.press("label:Privacy Mode")?;
    app.press("label:Privacy Mode")?;
    app.press("label:Privacy Mode")?;
    app.wait_for("text:Disabled")?;
    drop(app);

    let saved = with_library(dir.path(), |lib| {
        commands::settings::settings_get(lib, "privacy_mode".into())
    });
    assert_eq!(saved.as_deref(), Some("false"));
    Ok(())
}
