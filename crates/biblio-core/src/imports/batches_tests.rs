use super::*;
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
                        AnalysisState::Queued | AnalysisState::Analyzing(_)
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
