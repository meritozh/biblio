use biblio_ui::root;
use nsh_core::prelude::{px, size};
use nsh_engine::EngineConfig;
use nsh_testing::Headless;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[path = "desktop/catalog.rs"]
mod catalog;
#[path = "desktop/entry.rs"]
mod entry;
#[path = "desktop/review.rs"]
mod review;

const WAIT: Duration = Duration::from_secs(5);

/// Writes to the profile at `config` straight through the catalogue, before
/// a window opens it.
fn seed<F>(config: &Path, write: impl FnOnce(biblio_core::Library) -> F)
where
    F: Future<Output = Result<(), String>>,
{
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime
        .block_on(async {
            let db = biblio_core::Library::open(config.to_path_buf(), |_, _| {}).await?;
            write(db).await
        })
        .unwrap();
    runtime.shutdown_timeout(Duration::from_secs(1));
}

/// A profile under `dir` with a storage folder and the category "Shelf"
/// holding one file per name (TXT by default).
fn shelf(dir: &Path, names: Vec<String>) -> PathBuf {
    use biblio_core::commands::{category, file::create_replace::file_create, settings};
    let config = dir.join("config");
    let storage = dir.join("books");
    let sources = dir.join("sources");
    std::fs::create_dir(&storage).unwrap();
    std::fs::create_dir(&sources).unwrap();
    seed(&config, |db| async move {
        let path = storage.display().to_string();
        settings::settings_set(db.clone(), "storage_path".into(), path).await?;
        let shelf =
            category::category_create(db.clone(), "Shelf".into(), None, "novel".into(), None)
                .await?
                .id;
        for name in names {
            let mut source = sources.join(&name);
            if source.extension().is_none() {
                source.set_extension("txt");
            }
            std::fs::write(&source, format!("Text of {name}")).unwrap();
            let path = source.display().to_string();
            file_create(
                db.clone(),
                path,
                name,
                Some(shelf),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await?;
        }
        Ok(())
    });
    config
}

fn window(config: &Path) -> Headless {
    let root = root(config).unwrap();
    headless(root)
}

fn headless(root: nsh_core::element::Root) -> Headless {
    Headless::start(EngineConfig {
        environment: nsh_core::platform::Environment {
            os: nsh_core::platform::Os::MacOs,
            ..Default::default()
        },
        viewport: size(px(1200.), px(800.)),
        ..EngineConfig::new(root)
    })
    .unwrap()
}

/// Closing the desktop engine drops the library handles. Service workers
/// finish asynchronously, so wait for the fixture's profile lock to close.
fn wait_for_profile_closed(config: &Path) -> Result<(), String> {
    use std::{
        fs::{OpenOptions, TryLockError},
        time::Instant,
    };

    let path = config.join("transfer-work/library.lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .map_err(|error| format!("Open profile lock {}: {error}", path.display()))?;
    let deadline = Instant::now() + WAIT;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(()),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => {
                return Err(format!(
                    "Profile did not close at {}: {error}",
                    path.display()
                ));
            }
        }
    }
}

fn grid_details(app: &mut Headless, card: &str) -> Result<(), String> {
    app.wait_for(card)?;
    app.right_click(card)?;
    app.wait_for("label:View details")?;
    app.press("label:View details")
}

#[test]
fn import_search_favorite_edit_and_reopen() -> Result<(), String> {
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    let storage = dir.path().join("books");
    std::fs::create_dir(&storage).unwrap();
    let source = dir.path().join("Autumn catalogue.txt");
    std::fs::write(&source, "Test import").unwrap();
    let mut app = window(&config);
    app.wait_for("Your library is empty")?;
    app.press("label:Settings")?;
    app.wait_for("label:Storage folder")?;
    app.type_text("label:Storage folder", storage.to_str().unwrap())?;
    app.press("label:Save storage folder")?;
    app.wait_for("Saved")?;
    app.wait_for("label:Copy")?;
    app.press("label:Copy")?;
    app.wait_for(
        "Copies imported files into the storage folder and leaves the originals in place.",
    )?;
    app.press("label:Categories")?;
    app.wait_for("No categories yet")?;
    app.press("label:New category")?;
    app.wait_for("label:Category name")?;
    app.type_text("label:Category name", "Books")?;
    app.press("label:Create category")?;
    app.wait_for("id:navigation >> label:Books")?;
    app.wait_for_gone("label:Category name", WAIT)?;
    app.wait_for("label:Edit Books")?;
    app.press("id:navigation >> label:Books")?;
    app.wait_for("This category is empty")?;
    app.press_key("mod+i")?;
    app.wait_for("label:Choose files")?;
    app.drop_files(
        "label:Choose files",
        vec![url::Url::from_file_path(&source).unwrap().to_string()],
    )?;
    app.wait_for("label:Import 1 file")?;
    app.wait_for("Copy to Books")?;
    app.wait_for("1 file ready for review · Waiting for confirmation")?;
    assert!(!app.shows("Saved"));
    assert!(
        !app.screen()
            .matches("label:Import only Autumn catalogue.txt")?
    );
    app.press("label:Cover and metadata")?;
    app.wait_for("label:File type")?;
    assert_eq!(
        app.screen().input_text("label:File type")?,
        Some("text/plain")
    );
    assert!(!app.shows("label:mime_type"));
    app.clear("label:Title")?;
    app.type_text("label:Title", "Autumn catalogue")?;
    app.wait_for("Autumn catalogue.txt · Ready for review")?;
    assert!(!app.screen().matches("label:Import only Autumn catalogue")?);
    app.press("label:Import 1 file")?;
    app.wait_for("1 file into Books")?;
    app.wait_for("1 file ready for review · Waiting for confirmation")?;
    app.press("label:Confirm import")?;
    app.wait_for_gone("label:Choose files", WAIT)?;
    app.wait_for("label:Autumn catalogue")?;
    assert!(source.is_file(), "copy mode retains the source");
    app.press("label:All files")?;
    app.wait_for("label:Autumn catalogue")?;
    app.press("label:Favorite")?;
    app.wait_for("label:Unfavorite")?;
    app.type_text("label:Search library", "Autumn")?;
    app.submit("label:Search library")?;
    app.wait_for("label:Autumn catalogue")?;
    grid_details(&mut app, "label:Autumn catalogue")?;
    app.wait_for("label:Save file")?;
    app.clear("label:Title")?;
    app.type_text("label:Title", "Autumn shelves")?;
    app.press("label:Save file")?;
    app.wait_for("Autumn shelves")?;
    drop(app);
    wait_for_profile_closed(&config)?;
    let mut reopened = window(&config);
    reopened.wait_for("label:Autumn shelves")?;
    reopened.wait_for("label:Unfavorite")?;
    for (page, expected) in [
        ("Tags", "label:New tag"),
        ("Authors", "label:New author"),
        ("Prompts", "label:New prompt"),
        ("Schemas", "label:Edit Novel"),
        ("Cleanup", "label:Find possible duplicates"),
    ] {
        reopened.press(&format!("label:{page}"))?;
        reopened.wait_for(expected)?;
    }
    Ok(())
}

fn drop_path(app: &mut Headless, onto: &str, source: &Path) -> Result<(), String> {
    app.drop_files(
        onto,
        vec![url::Url::from_file_path(source).unwrap().to_string()],
    )
}

struct ImportResponses {
    address: std::net::SocketAddr,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl ImportResponses {
    fn start(
        mut response: impl FnMut(&str, &[u8]) -> (u16, &'static str, Vec<u8>) + Send + 'static,
    ) -> Self {
        use std::{
            io::{BufRead, BufReader, Read, Write},
            net::TcpListener,
            sync::{
                Arc,
                atomic::{AtomicBool, Ordering},
            },
        };

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let quit = stop.clone();
        let worker = std::thread::spawn(move || {
            while !quit.load(Ordering::Relaxed) {
                let mut stream = match listener.accept() {
                    Ok((stream, _)) => stream,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(e) => panic!("import fixture listener: {e}"),
                };
                stream.set_nonblocking(false).unwrap();
                stream.set_read_timeout(Some(WAIT)).unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut line = String::new();
                if !reader.read_line(&mut line).is_ok_and(|len| len > 0) {
                    continue;
                }
                let request = line.trim().to_owned();
                let mut length = 0;
                loop {
                    line.clear();
                    if !reader.read_line(&mut line).is_ok_and(|len| len > 0) || line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':')
                        && key.eq_ignore_ascii_case("content-length")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                let (status, mime, body) = response(&request, &body);
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status} Fixture\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len(),
                );
                let _ = stream.write_all(&body);
            }
        });
        Self {
            address,
            stop,
            worker: Some(worker),
        }
    }

    fn endpoint(&self, path: &str) -> String {
        format!("http://{}{path}", self.address)
    }
}

impl Drop for ImportResponses {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        self.worker.take().unwrap().join().unwrap();
    }
}
