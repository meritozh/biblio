use super::*;
use crate::commands::file::folder_import::ImportMode;
use crate::commands::{category, llm, processing, settings};
use base64::Engine;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    time::Duration,
};
use tokio::sync::mpsc::{self, UnboundedReceiver};

#[path = "batches_filename_tests.rs"]
mod filename;
#[path = "batches/duplicate_tests.rs"]
mod duplicates;
#[path = "batches/ownership_tests.rs"]
mod ownership;

const WAIT: Duration = Duration::from_secs(10);

struct Fixture {
    app: Library,
    imports: ImportBatches,
    events: UnboundedReceiver<(&'static str, Value)>,
    root: tempfile::TempDir,
}

impl Fixture {
    async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let (send, events) = mpsc::unbounded_channel();
        let app = Library::open(root.path().join("profile"), move |name, value| {
            let _ = send.send((name, value));
        })
        .await
        .unwrap();
        let storage = root.path().join("storage");
        fs::create_dir(&storage).unwrap();
        settings::settings_set(
            app.clone(),
            "storage_path".into(),
            storage.to_str().unwrap().into(),
        )
        .await
        .unwrap();
        let imports = app.imports();
        Self {
            app,
            imports,
            events,
            root,
        }
    }

    async fn category(&self, name: &str, schema: &str) -> i64 {
        category::category_create(self.app.clone(), name.into(), None, schema.into(), None)
            .await
            .unwrap()
            .id
    }

    fn source(&self, name: &str) -> PathBuf {
        self.root.path().join("sources").join(name)
    }

    fn write(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.source(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    async fn register(&self, category: i64, paths: Vec<PathBuf>) -> GestureTicket {
        self.imports
            .register(self.imports.capture_target(category).await.unwrap(), paths)
    }

    async fn add(&self, category: i64, paths: Vec<PathBuf>) -> BatchId {
        let ticket = self.register(category, paths).await;
        let checked = self.imports.validate(&ticket).await;
        self.imports.complete_validation(ticket, checked).unwrap()
    }

    async fn events_until(&mut self, mut matches: impl FnMut(&str, &Value) -> bool) {
        tokio::time::timeout(WAIT, async {
            loop {
                let (event, value) = self.events.recv().await.unwrap();
                if matches(event, &value) {
                    return;
                }
            }
        })
        .await
        .expect("expected a library event");
    }

    async fn finished(&mut self, batch: BatchId, count: usize) -> Arc<BatchView> {
        let imports = self.imports.clone();
        let done = |view: &BatchView| {
            view.items.len() == count
                && view.pending_sources == 0
                && view.items.iter().all(|item| {
                    !matches!(
                        item.state,
                        AnalysisState::Queued | AnalysisState::Analyzing(_) | AnalysisState::Transferring
                    )
                })
        };
        let view = imports.snapshot(batch).unwrap();
        if !done(&view) {
            self.events_until(|name, payload| {
                name == "import-batch-changed"
                    && payload["batch"] == batch.0.to_string()
                    && done(&imports.snapshot(batch).unwrap())
            })
            .await;
        }
        imports.snapshot(batch).unwrap()
    }

    async fn model(&self) -> UnboundedReceiver<Request> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (send, recv) = mpsc::unbounded_channel();
        std::thread::spawn(move || {
            while !send.is_closed() {
                match listener.accept() {
                    Ok((stream, _)) => {
                        if let Some(request) = Request::read(stream) {
                            if send.send(request).is_err() {
                                break;
                            }
                        }
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2))
                    }
                    Err(error) => panic!("model listener: {error}"),
                }
            }
        });
        llm::llm_config_set(
            self.app.clone(),
            llm::LlmConfig {
                enabled: true,
                analyze_content: false,
                base_url: format!("http://{address}/v1"),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        recv
    }

    async fn disable_model(&self) {
        llm::llm_config_set(self.app.clone(), llm::LlmConfig::default())
            .await
            .unwrap();
    }
}

struct Request {
    body: Value,
    stream: TcpStream,
}

impl Request {
    fn read(mut stream: TcpStream) -> Option<Self> {
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(WAIT)).unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut request = String::new();
        if reader.read_line(&mut request).ok()? == 0 {
            return None;
        }
        assert!(request.starts_with("POST /v1/chat/completions "));
        let mut length = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).ok()? == 0 {
                return None;
            }
            if line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = Some(value.trim().parse().unwrap());
            }
        }
        let mut bytes = vec![0; length.unwrap()];
        reader.read_exact(&mut bytes).unwrap();
        Some(Self {
            body: serde_json::from_slice(&bytes).unwrap(),
            stream,
        })
    }

    fn answer(self, body: Value) {
        self.respond(
            "200 OK",
            json!({
                "id": "local-completion", "object": "chat.completion", "created": 0,
                "model": "gemma-4", "choices": [{
                    "index": 0, "finish_reason": "tool_calls",
                    "message": {"role": "assistant", "content": "", "tool_calls": [{
                        "id": "submit-fixture", "type": "function",
                        "function": {"name": "submit", "arguments": body.to_string()}
                    }]}
                }],
                "usage": {"prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2}
            }),
        );
    }

    fn fail(self) {
        self.respond(
            "400 Bad Request",
            json!({"error": {"message": "fixture model refused request"}}),
        );
    }

    fn respond(mut self, status: &str, body: Value) {
        let body = body.to_string();
        // The worker may close a cancelled request before its reply arrives.
        let _ = write!(
            self.stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
    }
}

async fn request(model: &mut UnboundedReceiver<Request>, contains: &str) -> Request {
    let request = tokio::time::timeout(WAIT, model.recv())
        .await
        .unwrap()
        .unwrap();
    assert!(
        request.body.to_string().contains(contains),
        "unexpected request: {}",
        request.body
    );
    request
}

#[tokio::test]
async fn claims_follow_gesture_order() {
    let mut fixture = Fixture::new().await;
    let mut model = fixture.model().await;
    let earlier = fixture.category("Earlier", "novel").await;
    let later = fixture.category("Later", "novel").await;
    let rejected = fixture.category("Rejected", "comic").await;
    let member = fixture.write("first/Held.txt", b"old gesture member");
    let unrelated = fixture.write("unrelated/Independent.txt", b"unrelated source");
    let first = fixture
        .register(earlier, vec![member.parent().unwrap().into()])
        .await;
    let second = fixture
        .register(later, vec![member.clone(), unrelated])
        .await;
    let second_check = fixture.imports.validate(&second).await;
    let later_batch = fixture
        .imports
        .complete_validation(second, second_check)
        .unwrap();
    assert_eq!(
        fixture
            .imports
            .snapshot(later_batch)
            .unwrap()
            .pending_sources,
        2
    );

    // Source enumeration can rule out overlap before the earlier
    // validation callback is accepted.
    let first_check = fixture.imports.validate(&first).await;
    let independent_request = request(&mut model, "Independent.txt").await;
    let view = fixture.imports.snapshot(later_batch).unwrap();
    assert_eq!(view.items.len(), 1);
    assert_eq!(view.pending_sources, 1);
    let earlier_batch = fixture
        .imports
        .complete_validation(first, first_check)
        .unwrap();
    let held_request = request(&mut model, "Held.txt").await;
    held_request.answer(json!({"display_name":"Earlier result"}));
    assert_eq!(
        fixture.finished(earlier_batch, 1).await.items[0].state,
        AnalysisState::Ready
    );
    independent_request.answer(json!({"display_name":"Independent result"}));
    let later_view = fixture.finished(later_batch, 1).await;
    assert!(
        matches!(later_view.feedback.as_slice(), [SourceFeedback::Held { path, batch, category }]
        if path == &member && *batch == earlier_batch && *category == earlier)
    );

    let surviving = fixture.write("second/OnlyNovel.txt", b"comic rejects this source");
    let first = fixture
        .register(rejected, vec![surviving.parent().unwrap().into()])
        .await;
    let second = fixture.register(later, vec![surviving.clone()]).await;
    let checked = fixture.imports.validate(&second).await;
    assert_eq!(
        fixture
            .imports
            .complete_validation(second, checked)
            .unwrap(),
        later_batch
    );
    assert_eq!(
        fixture
            .imports
            .snapshot(later_batch)
            .unwrap()
            .pending_sources,
        1
    );
    let checked = fixture.imports.validate(&first).await;
    let rejected_batch = fixture.imports.complete_validation(first, checked).unwrap();
    assert!(
        fixture
            .imports
            .snapshot(rejected_batch)
            .unwrap()
            .items
            .is_empty()
    );
    request(&mut model, "OnlyNovel.txt")
        .await
        .answer(json!({"display_name":"Later result"}));
    let view = fixture.finished(later_batch, 2).await;
    assert!(
        view.items
            .iter()
            .any(|item| item.source.path() == surviving)
    );
    assert!(model.try_recv().is_err());

    #[cfg(unix)]
    {
        settings::settings_set(fixture.app.clone(), "import_mode".into(), "copy".into())
            .await
            .unwrap();
        let original = fixture.write("original/Linked.txt", b"one physical object");
        let folder = fixture.source("aliases");
        fs::create_dir(&folder).unwrap();
        std::os::unix::fs::symlink(&original, folder.join("Alias.txt")).unwrap();
        let first = fixture.register(earlier, vec![folder]).await;
        let second = fixture.register(later, vec![original.clone()]).await;
        let checked = fixture.imports.validate(&second).await;
        fixture
            .imports
            .complete_validation(second, checked)
            .unwrap();
        assert_eq!(
            fixture
                .imports
                .snapshot(later_batch)
                .unwrap()
                .pending_sources,
            1
        );
        let checked = fixture.imports.validate(&first).await;
        fixture.imports.complete_validation(first, checked).unwrap();
        request(&mut model, "Alias.txt")
            .await
            .answer(json!({"display_name":"Linked result"}));
        let old = fixture.finished(earlier_batch, 2).await;
        assert!(
            old.items
                .iter()
                .any(|item| item.source.read_path() == original.canonicalize().unwrap())
        );
        let new = fixture.finished(later_batch, 2).await;
        assert!(
            matches!(new.feedback.last(), Some(SourceFeedback::Held { path, batch, .. })
            if path == &original && *batch == earlier_batch)
        );
        assert!(model.try_recv().is_err());
    }

    fixture.disable_model().await;
    let game = fixture.category("Game", "galgame").await;
    let patch = fixture.write("game/Patch.txt", b"packable game patch");
    let directory = patch.parent().unwrap().to_path_buf();
    let novel = fixture.add(earlier, vec![patch.clone()]).await;
    let game_batch = fixture.add(game, vec![directory.clone()]).await;
    let blocked = fixture.imports.snapshot(game_batch).unwrap();
    assert!(blocked.items.is_empty());
    assert!(
        matches!(blocked.feedback.as_slice(), [SourceFeedback::Held { batch, .. }] if *batch == novel)
    );
    fixture.imports.cancel(novel);
    let game_batch = fixture.add(game, vec![directory, patch]).await;
    let whole = fixture.finished(game_batch, 1).await;
    assert!(whole.items[0].source.directory().is_some());
    assert!(whole.feedback.iter().any(|feedback| matches!(feedback,
        SourceFeedback::Skipped(skip) if matches!(skip.reason, crate::commands::file::folder_import::ScanSkipReason::CoveredByDirectory(_)))));
}

#[tokio::test]
async fn analysis_reports_the_requested_attempt() {
    let mut fixture = Fixture::new().await;
    let mut model = fixture.model().await;
    let comic = fixture.category("Comic", "comic").await;
    let novel = fixture.category("Novel", "novel").await;
    let page_path = fixture.source("book/002.png");
    fs::create_dir_all(page_path.parent().unwrap()).unwrap();
    image::RgbImage::from_pixel(16, 16, image::Rgb([240, 10, 5]))
        .save(&page_path)
        .unwrap();
    #[cfg(unix)]
    let link = {
        let outside = fixture.source("outside.png");
        image::RgbImage::from_pixel(16, 16, image::Rgb([0, 10, 240]))
            .save(&outside)
            .unwrap();
        let link = page_path.parent().unwrap().join("cover.jpg");
        std::os::unix::fs::symlink(outside, &link).unwrap();
        link
    };

    let batch = fixture
        .add(comic, vec![page_path.parent().unwrap().into()])
        .await;
    let stale = request(&mut model, "File name: book").await;
    let first = fixture.imports.snapshot(batch).unwrap().items[0].attempt;
    let retry = fixture.imports.retry(first).unwrap();
    assert_eq!(retry.item, first.item);
    assert_eq!(retry.revision, first.revision + 1);
    stale.answer(json!({"display_name":"Wrong old title"}));

    request(&mut model, "File name: book").await.fail();
    let ranking = request(&mut model, "002.png").await;
    let candidates =
        ranking.body["messages"].as_array().unwrap().last().unwrap()["content"].to_string();
    assert!(candidates.contains("002.png"));
    assert!(!candidates.contains("cover.jpg"));
    ranking.answer(json!({"candidates":["002.png"]}));
    let image_bytes = fs::read(&page_path).unwrap();
    let encoded = base64::engine::general_purpose::STANDARD.encode(&image_bytes);
    let vision = request(&mut model, &format!("data:image/png;base64,{encoded}")).await;

    // The path cache and old global cancel command stay independent.
    processing::cancel_processing(fixture.app.clone()).await;
    processing::prepared_cover_clear(fixture.app.clone()).await;
    vision.fail();
    let view = fixture.finished(batch, 1).await;
    let item = &view.items[0];
    assert_eq!(item.attempt, retry);
    assert_eq!(item.state, AnalysisState::Review);
    assert_eq!(item.prepared.as_ref().unwrap().display_name, "book");
    assert!(item.outcomes.iter().any(|o| o.step == "filename"
        && o.input == InputVariant::Archive
        && matches!(o.status, NodeStatus::Skipped)));
    assert!(item.outcomes.iter().any(|o| o.step == "filename_folder" && o.input == InputVariant::Folder && matches!(&o.status, NodeStatus::Err(reason) if reason.contains("fixture model refused request"))));
    assert!(
        item.outcomes
            .iter()
            .any(|o| o.name == "LlmVisionCoverCheck" && matches!(o.status, NodeStatus::Err(_)))
    );
    assert!(fixture.imports.staged_cover(first).is_none());
    let cover = fixture.imports.staged_cover(retry).unwrap();
    let pixel = image::load_from_memory(&cover.data).unwrap().to_rgb8()[(0, 0)];
    assert!(pixel.0[0] > 180 && pixel.0[2] < 60);
    #[cfg(unix)]
    assert!(fs::symlink_metadata(link).unwrap().is_symlink());
    assert_eq!(fs::read(&page_path).unwrap(), image_bytes);

    let txt = fixture.write(
        "OldNovel.txt",
        b"cancelling one batch must not stop another",
    );
    let novel_batch = fixture.add(novel, vec![txt]).await;
    let unaffected = request(&mut model, "OldNovel.txt").await;
    let cancelled = fixture.imports.retry(retry).unwrap();
    let stale = request(&mut model, "File name: book").await;
    assert!(fixture.imports.cancel(batch));
    assert!(fixture.imports.staged_cover(retry).is_none());
    stale.answer(json!({"display_name":"Cancelled attempt title"}));
    unaffected.answer(json!({"display_name":"Unaffected other batch"}));
    assert_eq!(
        fixture.finished(novel_batch, 1).await.items[0].state,
        AnalysisState::Ready
    );

    let discarded = fixture.imports.snapshot(batch).unwrap();
    assert!(discarded.cancelled);
    assert_eq!(discarded.items[0].attempt, cancelled);
    assert_eq!(discarded.items[0].state, AnalysisState::Cancelled);
    assert!(fixture.imports.staged_cover(cancelled).is_none());

    fixture.disable_model().await;
    let replacement = fixture
        .add(comic, vec![page_path.parent().unwrap().into()])
        .await;
    assert_ne!(batch, replacement);
    assert_eq!(
        fixture.finished(replacement, 1).await.items[0].state,
        AnalysisState::Ready
    );
    assert!(model.try_recv().is_err());

    let disappearing = fixture.write("Vanishing.txt", b"old file");
    let ticket = fixture.register(novel, vec![disappearing.clone()]).await;
    let checked = fixture.imports.validate(&ticket).await;
    fs::rename(&disappearing, disappearing.with_extension("old")).unwrap();
    fs::write(&disappearing, b"replacement").unwrap();
    assert_eq!(
        fixture
            .imports
            .complete_validation(ticket, checked)
            .unwrap(),
        novel_batch
    );
    let outcome = fixture.finished(novel_batch, 2).await;
    let failed = outcome
        .items
        .iter()
        .find(|item| item.source.path() == disappearing)
        .unwrap();
    assert_eq!(failed.state, AnalysisState::Failed);
    assert!(failed.prepared.is_none());
    assert!(
        failed
            .outcomes
            .iter()
            .any(|event| matches!(event.status, NodeStatus::Blocking(_)))
    );

    let stale_target = fixture.imports.capture_target(novel).await.unwrap();
    let volume = fixture.root.path().join("storage");
    fs::rename(&volume, volume.with_extension("detached")).unwrap();
    fs::create_dir(&volume).unwrap();
    let checked_source = fixture.write("NewVolume.txt", b"still at its source");
    let ticket = fixture.imports.register(stale_target, vec![checked_source]);
    let validation = fixture.imports.validate(&ticket).await;
    assert_eq!(
        fixture
            .imports
            .complete_validation(ticket, validation)
            .unwrap_err(),
        "STORAGE_ROOT_CHANGED"
    );
    assert_eq!(
        fixture.imports.snapshot(novel_batch).unwrap().items.len(),
        2
    );
}

pub(crate) struct TestBatchWrite {
    item: ItemId,
    started: bool,
    resume: tokio::sync::oneshot::Sender<()>,
}

pub(super) async fn write_boundary(app: &Library, item: ItemId, started: bool) {
    let send = app.test_batch_write.lock().unwrap().clone();
    if let Some(send) = send {
        let (resume, wait) = tokio::sync::oneshot::channel();
        if send.send(TestBatchWrite { item, started, resume }).is_ok() {
            let _ = wait.await;
        }
    }
}

async fn boundary(rx: &mut UnboundedReceiver<TestBatchWrite>, item: ItemId, started: bool) -> TestBatchWrite {
    let event = tokio::time::timeout(WAIT, rx.recv()).await.unwrap().unwrap();
    assert_eq!(event.item, item);
    assert_eq!(event.started, started);
    event
}

async fn catalog_count(app: &Library) -> i64 {
    sqlx::query_scalar("SELECT COUNT(*) FROM files").fetch_one(&app.pool).await.unwrap()
}

#[tokio::test]
async fn confirmation_freezes_destination_and_mode() {
    use crate::commands::file::create_replace::file_get;

    let mut fixture = Fixture::new().await;
    let category = fixture.category("Books", "novel").await;
    let first = fixture.write("Atlas.txt", b"The first book from root A");
    let second = fixture.write("Beacon.txt", b"The second book from root A");
    let original_root = fixture.root.path().join("storage").canonicalize().unwrap();
    let batch = fixture.add(category, vec![first.clone(), second.clone()]).await;
    let view = fixture.finished(batch, 2).await;
    assert!(view.items.iter().all(|item| item.state == AnalysisState::Ready));
    let before_changes = fixture.imports.prepare(batch, SubmitScope::Ordinary).await.unwrap();
    assert_eq!(before_changes.target().storage_root, original_root);
    assert_eq!(before_changes.target().mode, ImportMode::Move);
    assert_eq!(catalog_count(&fixture.app).await, 0);
    assert!(first.exists() && second.exists());

    settings::settings_set(fixture.app.clone(), "import_mode".into(), "copy".into()).await.unwrap();
    assert_eq!(fixture.imports.submit(before_changes).await.unwrap_err(), "IMPORT_TARGET_CHANGED");
    settings::settings_set(fixture.app.clone(), "import_mode".into(), "move".into()).await.unwrap();
    let confirmed = fixture.imports.prepare(batch, SubmitScope::Ordinary).await.unwrap();
    let first_item = confirmed.items()[0].item;
    let second_item = confirmed.items()[1].item;
    let (sender, mut writes) = mpsc::unbounded_channel();
    *fixture.app.test_batch_write.lock().unwrap() = Some(sender);
    let submitted = fixture.imports.submit(confirmed.clone()).await.unwrap();
    assert_eq!(fixture.imports.submit(confirmed.clone()).await.unwrap(), submitted);
    boundary(&mut writes, first_item, false).await.resume.send(()).unwrap();
    boundary(&mut writes, first_item, true).await.resume.send(()).unwrap();
    let paused = boundary(&mut writes, second_item, false).await;
    assert_eq!(catalog_count(&fixture.app).await, 1);
    assert!(!first.exists() && second.exists());
    let rename = category::category_update(fixture.app.clone(), category, Some("Renamed".into()),
        None, None, None, None, None).await.err().unwrap();
    assert!(rename.contains("Finish the import"));
    let alternate = fixture.root.path().join("second-storage");
    fs::create_dir(&alternate).unwrap();
    let alternate = alternate.canonicalize().unwrap();
    settings::settings_set(fixture.app.clone(), "storage_path".into(), alternate.to_str().unwrap().into()).await.unwrap();
    settings::settings_set(fixture.app.clone(), "import_mode".into(), "copy".into()).await.unwrap();
    paused.resume.send(()).unwrap();
    boundary(&mut writes, second_item, true).await.resume.send(()).unwrap();
    let imports = fixture.imports.clone();
    fixture.events_until(|_, _| imports.snapshot(batch).unwrap().finished).await;
    let result = fixture.imports.snapshot(batch).unwrap();
    let imported: Vec<_> = result.items.iter().map(|row| match &row.state {
        AnalysisState::Imported(receipt) => receipt.file_id,
        state => panic!("Expected recorded books, got {state:?}"),
    }).collect();
    assert_eq!(fixture.imports.submit(confirmed).await.unwrap(), submitted);
    assert_eq!(catalog_count(&fixture.app).await, 2);
    for (id, content) in imported.into_iter().zip([b"The first book from root A".as_slice(), b"The second book from root A".as_slice()]) {
        let book = file_get(fixture.app.clone(), id).await.unwrap();
        assert!(PathBuf::from(&book.path).starts_with(&original_root));
        assert_eq!(fs::read(book.path).unwrap(), content);
    }
    assert!(!second.exists());
    assert_eq!(fs::read_dir(&alternate).unwrap().count(), 0);

    *fixture.app.test_batch_write.lock().unwrap() = None;
    let third = fixture.write("Chronicle.txt", b"A book copied to root B");
    let next = fixture.add(category, vec![third.clone()]).await;
    assert_ne!(batch, next);
    fixture.finished(next, 1).await;
    let confirm = fixture.imports.prepare(next, SubmitScope::Ordinary).await.unwrap();
    assert_eq!(confirm.target().storage_root, alternate);
    assert_eq!(confirm.target().mode, ImportMode::Copy);
    fixture.imports.submit(confirm).await.unwrap();
    fixture.events_until(|_, _| imports.snapshot(next).unwrap().finished).await;
    assert_eq!(fs::read(third).unwrap(), b"A book copied to root B");
    let third_id = match &imports.snapshot(next).unwrap().items[0].state {
        AnalysisState::Imported(receipt) => receipt.file_id,
        state => panic!("Expected Copy receipt, got {state:?}"),
    };
    let third = file_get(fixture.app.clone(), third_id).await.unwrap();
    assert!(PathBuf::from(&third.path).starts_with(&alternate));
    assert_eq!(fs::read(third.path).unwrap(), b"A book copied to root B");
}

#[tokio::test]
async fn discard_does_not_release_a_running_write() {
    let mut fixture = Fixture::new().await;
    let first_category = fixture.category("Books", "novel").await;
    let second_category = fixture.category("Other", "novel").await;
    settings::settings_set(fixture.app.clone(), "import_mode".into(), "copy".into()).await.unwrap();
    let writing = fixture.write("Writing.txt", b"Already claimed for writing");
    let queued = fixture.write("Queued.txt", b"Waiting to begin");
    let batch = fixture.add(first_category, vec![writing.clone(), queued.clone()]).await;
    fixture.finished(batch, 2).await;
    let confirm = fixture.imports.prepare(batch, SubmitScope::Ordinary).await.unwrap();
    let first = confirm.items()[0].item;
    let second = confirm.items()[1].item;
    let (send, mut writes) = mpsc::unbounded_channel();
    *fixture.app.test_batch_write.lock().unwrap() = Some(send);
    fixture.imports.submit(confirm).await.unwrap();
    boundary(&mut writes, first, false).await.resume.send(()).unwrap();
    let paused = boundary(&mut writes, first, true).await;
    fixture.imports.action(batch, BatchAction::Discard).await.unwrap();
    let original = fixture.imports.snapshot(batch).unwrap();
    assert_eq!(original.items[0].state, AnalysisState::Writing);
    assert_eq!(original.items[1].state, AnalysisState::Cancelled);

    let other = fixture.add(second_category, vec![writing.clone(), queued.clone()]).await;
    let result = fixture.finished(other, 1).await;
    assert_eq!(result.items[0].source.path(), queued);
    assert!(matches!(result.feedback.as_slice(), [SourceFeedback::Held { batch: owner, path, .. }] if *owner == batch && *path == writing));
    assert_eq!(catalog_count(&fixture.app).await, 0);
    paused.resume.send(()).unwrap();
    boundary(&mut writes, second, false).await.resume.send(()).unwrap();
    let imports = fixture.imports.clone();
    fixture.events_until(|_, _| matches!(imports.snapshot(batch).unwrap().items[0].state, AnalysisState::Imported(_))).await;
    assert_eq!(catalog_count(&fixture.app).await, 1);
    assert_eq!(fs::read(&queued).unwrap(), b"Waiting to begin");
    assert_eq!(fixture.add(second_category, vec![writing]).await, other);
    fixture.finished(other, 2).await;
}

#[tokio::test]
async fn transfer_keeps_owner_until_accepted() {
    let mut fixture = Fixture::new().await;
    let source_category = fixture.category("Original", "novel").await;
    let target_category = fixture.category("Target", "novel").await;
    let comic = fixture.category("Comics", "comic").await;
    let source = fixture.write("Volume.txt", b"A novel transferred between two batches");
    let batch = fixture.add(source_category, vec![source.clone()]).await;
    let original = fixture.finished(batch, 1).await;
    let item = original.items[0].attempt.item;
    let mut draft = (*original.items[0].draft.clone().unwrap()).clone();
    draft.display_name = "User corrected the title".into();
    fixture.imports.action(batch, BatchAction::Edit(item, draft)).await.unwrap();
    assert!(fixture.imports.action(batch, BatchAction::Transfer(item, comic)).await.is_err());
    let rejected = fixture.imports.latest_batch(comic).unwrap();
    let rejected = fixture.imports.snapshot(rejected).unwrap();
    assert_eq!(rejected.pending_sources, 0);
    assert!(rejected.items.is_empty());
    let after_reject = fixture.imports.snapshot(batch).unwrap();
    assert_eq!(after_reject.items[0].draft.as_ref().unwrap().display_name, "User corrected the title");
    assert!(after_reject.items[0].issue.is_some());
    assert_eq!(after_reject.items[0].source.path(), source);

    let mut model = fixture.model().await;
    fixture.imports.action(batch, BatchAction::Transfer(item, target_category)).await.unwrap();
    let analyzing = request(&mut model, "Volume.txt").await;
    let holding = fixture.imports.snapshot(batch).unwrap();
    assert_eq!(holding.items[0].state, AnalysisState::Transferring);
    assert!(fixture.imports.prepare(batch, SubmitScope::Reviewed(item, ReviewAction::Create)).await.is_err());
    let target = fixture.add(target_category, vec![source.clone()]).await;
    let target_view = fixture.imports.snapshot(target).unwrap();
    assert!(target_view.items.is_empty());
    assert!(matches!(target_view.feedback.as_slice(), [SourceFeedback::Held { batch: owner, .. }] if *owner == batch));
    analyzing.fail();
    let transferred = fixture.finished(target, 1).await;
    assert!(fixture.imports.snapshot(batch).unwrap().items.is_empty());
    assert_eq!(transferred.items[0].attempt.item, item);
    assert_eq!(transferred.items[0].source.path(), source);
    assert_eq!(transferred.items[0].state, AnalysisState::Review);
    assert!(transferred.items[0].outcomes.iter().any(|outcome| matches!(outcome.status, NodeStatus::Err(_))));
    assert!(fixture.imports.prepare(target, SubmitScope::Ordinary).await.is_err());
    assert!(fixture.imports.prepare(target, SubmitScope::Reviewed(item, ReviewAction::Create)).await.is_ok());
    assert_eq!(catalog_count(&fixture.app).await, 0);
}

#[tokio::test]
async fn review_recomputes_eligibility() {
    use crate::commands::file::create_replace::{file_create, file_get};
    let mut fixture = Fixture::new().await;
    let books = fixture.category("Books", "novel").await;
    let first = fixture.write("Alpha.txt", b"First edited book");
    let second = fixture.write("Bravo.txt", b"Second edited book");
    let batch = fixture.add(books, vec![first.clone(), second.clone()]).await;
    let rows = fixture.finished(batch, 2).await;
    let a = rows.items[0].attempt.item;
    let b = rows.items[1].attempt.item;
    let mut alpha = (*rows.items[0].draft.clone().unwrap()).clone();
    let mut bravo = (*rows.items[1].draft.clone().unwrap()).clone();
    alpha.display_name = "  CAFÉ ".into();
    bravo.display_name = "cafe\u{301}".into();
    fixture.imports.action(batch, BatchAction::Edit(a, alpha.clone())).await.unwrap();
    let stale = fixture.imports.prepare(batch, SubmitScope::Ordinary).await.unwrap();
    fixture.imports.action(batch, BatchAction::Edit(b, bravo.clone())).await.unwrap();
    let view = fixture.imports.snapshot(batch).unwrap();
    assert!(view.items.iter().all(|row| row.state == AnalysisState::Review && row.batch_conflict));
    assert!(fixture.imports.submit(stale).await.is_err());
    assert!(fixture.imports.prepare(batch, SubmitScope::Ordinary).await.is_err());
    assert!(fixture.imports.prepare(batch, SubmitScope::Reviewed(a, ReviewAction::Create)).await.is_err());

    bravo.display_name = "Other work".into();
    fixture.imports.action(batch, BatchAction::Edit(b, bravo)).await.unwrap();
    assert!(fixture.imports.snapshot(batch).unwrap().items.iter().all(|row| row.state == AnalysisState::Ready));

    let confirmed = fixture.imports.prepare(batch, SubmitScope::Ordinary).await.unwrap();
    let catalog_source = fixture.write("Before.txt", b"Earlier catalog entry");
    let old = file_create(fixture.app.clone(), catalog_source.to_str().unwrap().into(), "Café".into(),
        Some(books), None, None, None, None, None, None, None, None).await.unwrap();
    assert_eq!(fixture.imports.submit(confirmed).await.unwrap_err(), "IMPORT_DUPLICATE_CHANGED");
    let view = fixture.imports.snapshot(batch).unwrap();
    assert_eq!(view.items[0].state, AnalysisState::Review);
    assert_eq!(view.items[0].catalog_conflicts[0].id, old.id);
    assert_eq!(view.items[1].state, AnalysisState::Ready);
    assert_eq!(fixture.imports.prepare(batch, SubmitScope::Ordinary).await.unwrap().items()[0].item, b);
    let keep = fixture.imports.prepare(batch, SubmitScope::Reviewed(a, ReviewAction::KeepBoth)).await.unwrap();
    fixture.imports.submit(keep).await.unwrap();
    let imports = fixture.imports.clone();
    fixture.events_until(|_, _| matches!(imports.snapshot(batch).unwrap().items[0].state, AnalysisState::Imported(_))).await;
    assert_eq!(catalog_count(&fixture.app).await, 2);
    assert_eq!(fs::read(file_get(fixture.app.clone(), old.id).await.unwrap().path).unwrap(), b"Earlier catalog entry");
    assert!(!first.exists());
    assert_eq!(fs::read(second).unwrap(), b"Second edited book");
}
