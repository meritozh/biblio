//! The Settings dialog's sections against a temp profile: each section's
//! controls, and what they save read back through `biblio_core`.

use biblio_core::{Library, commands};
use nsh_engine::{EngineConfig, Points, Size};
use nsh_testing::Headless;
use std::{
    future::Future,
    io::{Read, Write},
    net::TcpStream,
    path::Path,
    sync::OnceLock,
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
    app.wait_for("text:Updates")?;
    app.wait_for("role:button[Check for Updates…]")?;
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
fn fake_llm(mut gate: Option<std::sync::mpsc::Receiver<()>>) -> String {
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
            if let Some(gate) = gate.take() {
                let _ = gate.recv_timeout(Duration::from_secs(30));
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
    let base_url = fake_llm(None);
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
fn editing_during_a_connection_test_discards_its_feedback() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let (release, gate) = std::sync::mpsc::channel();
    let base_url = fake_llm(Some(gate));
    let mut app = open_settings(dir.path(), "AI")?;
    app.wait_for("text:AI Assistant")?;
    app.press("label:AI Assistant")?;
    app.clear("label:Base URL")?;
    app.type_text("label:Base URL", &base_url)?;
    app.press("label:Test Connection")?;
    app.type_text("label:Model Name", "-edited")?;
    assert!(!app.screen().enabled("label:Save")?);
    assert!(!app.screen().enabled("label:Test Connection")?);
    release.send(()).unwrap();
    app.wait_until("test finished", Duration::from_secs(30), |screen| {
        screen.enabled("label:Test Connection").unwrap_or(false)
    })?;
    assert!(app.screen().enabled("label:Save")?);
    assert!(!app.screen().shows("Connected"));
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

/// Shared mock Baidu Pan / PCS / OAuth HTTP server for Storage settings tests.
fn fake_baidu() -> &'static str {
    static BASE: OnceLock<String> = OnceLock::new();
    BASE.get_or_init(|| {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                let mut request = Vec::new();
                let mut buf = [0u8; 4096];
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
                let text = String::from_utf8_lossy(&request);
                let target = text
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("");
                let path = target.split('?').next().unwrap_or("");
                let (status, body) = match path {
                    "/rest/2.0/xpan/nas" => (
                        "200 OK",
                        r#"{"errno":0,"uk":12345,"baidu_name":"VaultUser","netdisk_name":"VaultUser","vip_type":2}"#,
                    ),
                    "/api/quota" => (
                        "200 OK",
                        r#"{"errno":0,"total":5497558138880,"used":1099511627776,"free":4398046511104}"#,
                    ),
                    "/oauth/2.0/token" => (
                        "200 OK",
                        r#"{"access_token":"tok-code-1","refresh_token":"ref-code-1","expires_in":2592000}"#,
                    ),
                    _ => ("404 Not Found", r#"{"error":"not_found"}"#),
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        format!("http://127.0.0.1:{port}")
    })
    .as_str()
}

fn install_fake_baidu() {
    commands::remote::set_api_base_override(Some(fake_baidu().to_owned()));
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out.push(if bytes[i] == b'+' { b' ' } else { bytes[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn query_param(url: &str, key: &str) -> String {
    let query = url.split_once('?').map_or("", |(_, q)| q);
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=')
            && k == key
        {
            return percent_decode(v);
        }
    }
    panic!("missing query parameter {key:?} in URL {url}");
}

fn redirect_host_port(authorize_url: &str) -> (String, String) {
    let redirect_uri = query_param(authorize_url, "redirect_uri");
    let rest = redirect_uri
        .strip_prefix("http://")
        .unwrap_or_else(|| panic!("unexpected redirect_uri: {redirect_uri}"));
    match rest.split_once('/') {
        Some((hp, path)) => (hp.to_owned(), format!("/{path}")),
        None => (rest.to_owned(), "/".to_owned()),
    }
}

fn http_request(host_port: &str, raw: &str) -> String {
    let mut stream = TcpStream::connect(host_port).unwrap();
    stream.write_all(raw.as_bytes()).unwrap();
    let mut resp = String::new();
    stream.read_to_string(&mut resp).unwrap();
    resp
}

fn http_get(host_port: &str, path_and_query: &str) -> String {
    http_request(
        host_port,
        &format!("GET {path_and_query} HTTP/1.1\r\nHost: {host_port}\r\nConnection: close\r\n\r\n"),
    )
}

fn http_post_json(host_port: &str, path: &str, body: &str) -> String {
    http_request(
        host_port,
        &format!(
            "POST {path} HTTP/1.1\r\nHost: {host_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    )
}

#[test]
fn signs_in_to_baidu_shows_the_recovery_key_and_signs_out() -> Result<(), String> {
    install_fake_baidu();
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "Storage")?;
    app.wait_for("text:Remote Storage (Baidu Pan)")?;

    app.press("role:button[Manual fallback (oob)]")?;
    app.wait_for("role:button[Open Authorization Page]")?;
    assert!(
        !app.screen()
            .enabled("role:button[Open Authorization Page]")?
    );
    assert!(!app.screen().enabled("label:Connect")?);
    app.press("role:button[How to set up Baidu Pan OAuth]")?;
    app.wait_for("text:Click \"Sign in with Baidu\" and approve in your browser")?;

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
    app.wait_for("text:VaultUser")?;
    app.wait_for("text:SVIP")?;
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
    install_fake_baidu();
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
fn signs_in_and_reauthenticates_via_oauth_callback() -> Result<(), String> {
    install_fake_baidu();
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "Storage")?;
    app.wait_for("text:Remote Storage (Baidu Pan)")?;

    app.type_text("label:AppKey", "appkey-oauth-1")?;
    app.clear("label:Callback URL")?;
    app.type_text("label:Callback URL", "http://localhost:0/callback")?;
    app.press("role:button[Sign in with Baidu]")?;

    app.wait_until("oauth browser URL", Duration::from_secs(5), |screen| {
        !screen.opened_urls().is_empty()
    })?;
    let auth_url = app.screen().opened_urls()[0].clone();
    assert!(auth_url.contains("response_type=token"), "{auth_url}");
    assert!(auth_url.contains("appkey-oauth-1"), "{auth_url}");
    let redirect_uri = query_param(&auth_url, "redirect_uri");
    assert!(redirect_uri.contains("localhost"), "{redirect_uri}");
    assert!(!redirect_uri.contains("127.0.0.1"), "{redirect_uri}");

    let (host_port, callback_path) = redirect_host_port(&auth_url);
    let state = query_param(&auth_url, "state");
    let bridge = http_get(&host_port, &callback_path);
    assert!(bridge.starts_with("HTTP/1.1 200 OK"), "{bridge}");
    assert!(bridge.contains("/callback/token"), "{bridge}");

    let post_resp = http_post_json(
        &host_port,
        "/callback/token",
        &format!(r#"{{"access_token":"tok-implicit-1","expires_in":3600,"state":"{state}"}}"#),
    );
    assert!(post_resp.starts_with("HTTP/1.1 200 OK"), "{post_resp}");
    assert!(post_resp.contains(r#""ok":true"#), "{post_resp}");

    app.wait_for("text:Connected — Baidu Pan authorized.")?;
    app.wait_for("text:VaultUser")?;
    app.wait_for("text:SVIP")?;
    app.wait_for("text:Expires soon")?;

    // Re-authenticate from the connected view and refresh expiry to 30 days.
    app.press("role:button[Re-authenticate]")?;
    app.wait_until("second oauth browser URL", Duration::from_secs(5), |screen| {
        screen.opened_urls().len() >= 2
    })?;
    let reauth_url = app.screen().opened_urls()[1].clone();
    let (re_hp, re_path) = redirect_host_port(&reauth_url);
    let re_state = query_param(&reauth_url, "state");
    let _ = http_get(&re_hp, &re_path);
    let re_post = http_post_json(
        &re_hp,
        "/callback/token",
        &format!(r#"{{"access_token":"tok-implicit-2","expires_in":2592000,"state":"{re_state}"}}"#),
    );
    assert!(re_post.contains(r#""ok":true"#), "{re_post}");

    app.wait_for("text:/^Access token: (29d 23h|30d 0h)$/")?;
    app.wait_for_gone("text:Expires soon", Duration::from_secs(5))?;
    Ok(())
}

#[test]
fn signs_in_via_authorization_code_callback() -> Result<(), String> {
    install_fake_baidu();
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "Storage")?;
    app.wait_for("text:Remote Storage (Baidu Pan)")?;

    app.type_text("label:AppKey", "appkey-code-1")?;
    app.type_text("label:SecretKey (optional)", "secret-code-1")?;
    app.clear("label:Callback URL")?;
    app.type_text("label:Callback URL", "http://localhost:0/callback")?;
    app.press("role:button[Sign in with Baidu]")?;

    app.wait_until("oauth code browser URL", Duration::from_secs(5), |screen| {
        !screen.opened_urls().is_empty()
    })?;
    let auth_url = app.screen().opened_urls()[0].clone();
    assert!(auth_url.contains("response_type=code"), "{auth_url}");
    let redirect_uri = query_param(&auth_url, "redirect_uri");
    assert!(redirect_uri.contains("localhost"), "{redirect_uri}");
    assert!(!redirect_uri.contains("127.0.0.1"), "{redirect_uri}");

    let (host_port, callback_path) = redirect_host_port(&auth_url);
    let state = query_param(&auth_url, "state");
    let cb_resp = http_get(&host_port, &format!("{callback_path}?code=auth-code-1&state={state}"));
    assert!(cb_resp.starts_with("HTTP/1.1 200 OK"), "{cb_resp}");
    assert!(cb_resp.contains("Connected to Biblio"), "{cb_resp}");

    app.wait_for("text:Connected — Baidu Pan authorized.")?;
    app.wait_for("text:/^Access token: (29d 23h|30d 0h) · Auto-refresh$/")?;
    drop(app);

    let config = with_library(dir.path(), commands::remote::remote_config_get);
    assert!(config.enabled);
    assert_eq!(config.access_token, "tok-code-1");
    assert_eq!(config.refresh_token, "ref-code-1");
    assert_eq!(config.vip_type, Some(2));
    assert_eq!(config.account_name, "VaultUser");
    Ok(())
}

#[test]
fn rejects_ip_host_callback_url_with_warning_and_error() -> Result<(), String> {
    install_fake_baidu();
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "Storage")?;
    app.wait_for("text:Remote Storage (Baidu Pan)")?;

    app.type_text("label:AppKey", "appkey-ip-test")?;
    app.clear("label:Callback URL")?;
    app.type_text("label:Callback URL", "http://127.0.0.1:18923/callback")?;
    wait_shows(
        &mut app,
        "Baidu Pan does not support IP hosts in Callback URL — use localhost or a loopback domain",
    )?;

    app.press("role:button[Sign in with Baidu]")?;
    wait_shows(
        &mut app,
        "Baidu Pan does not support IP hosts in Callback URL (e.g. 127.0.0.1). Use http://localhost:18923/callback or a domain pointing to 127.0.0.1.",
    )?;
    assert!(app.screen().opened_urls().is_empty());
    Ok(())
}

#[test]
fn signs_in_via_manual_oob_authorization_code() -> Result<(), String> {
    install_fake_baidu();
    let dir = tempfile::tempdir().unwrap();
    let mut app = open_settings(dir.path(), "Storage")?;
    app.wait_for("text:Remote Storage (Baidu Pan)")?;

    app.type_text("label:AppKey", "appkey-oob-1")?;
    app.type_text("label:SecretKey (optional)", "secret-oob-1")?;
    app.press("role:button[Manual fallback (oob)]")?;
    app.wait_for("role:button[Open Authorization Page]")?;
    app.press("role:button[Open Authorization Page]")?;

    app.wait_until("oob code browser URL", Duration::from_secs(5), |screen| {
        !screen.opened_urls().is_empty()
    })?;
    let auth_url = app.screen().opened_urls()[0].clone();
    assert!(auth_url.contains("response_type=code"), "{auth_url}");
    assert!(auth_url.contains("redirect_uri=oob"), "{auth_url}");

    app.wait_for("label:Authorization Code")?;
    app.type_text(
        "label:Authorization Code",
        "https://openapi.baidu.com/oauth/2.0/login_success?code=oob-code-1",
    )?;
    app.press("label:Connect")?;

    app.wait_for("text:Connected — Baidu Pan authorized.")?;
    app.wait_for("text:/^Access token: (29d 23h|30d 0h) · Auto-refresh$/")?;
    drop(app);

    let config = with_library(dir.path(), commands::remote::remote_config_get);
    assert!(config.enabled);
    assert_eq!(config.access_token, "tok-code-1");
    assert_eq!(config.refresh_token, "ref-code-1");
    assert_eq!(config.secret_key, "secret-oob-1");
    assert_eq!(config.redirect_uri, "http://localhost:18923/callback");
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
