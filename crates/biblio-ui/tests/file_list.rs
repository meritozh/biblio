//! The file list and the transfer panels on the real engine, against a
//! temp profile seeded through `biblio_core`: the grid's cards, sort,
//! selection and bulk actions, columns through a resize, the card menu,
//! favorites, collections,
//! paging, and the upload panel following worker events.

use biblio_core::{
    Library,
    commands::{
        Tag, category::category_create, file::collections::Collection,
        file::create_replace::file_create, settings::settings_set,
    },
};
use biblio_ui::{
    file_list::{FileListProps, callback, file_list, novel_cover, reader},
    model::{
        FileEntry, SortKey, ViewMode,
        file_store::{FetchFilesParams, fetch_files, provide_file_store, use_view},
    },
    runtime::{backend, emit_for_test, with_library},
    store::AppState,
    transfers::{provide_transfers, transfer_panels},
};
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;
use std::{path::Path, rc::Rc, time::Duration};

const NAMES: [&str; 5] = ["Alpha", "Bravo", "Charlie", "Delta", "Echo"];

/// A profile with a storage folder, a comic category and `count` files.
fn seed(count: usize) -> (tempfile::TempDir, tempfile::TempDir) {
    let profile = tempfile::tempdir().unwrap();
    let storage = tempfile::tempdir().unwrap();
    let sources = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let lib = Library::open(profile.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        settings_set(
            lib.clone(),
            "storage_path".into(),
            storage.path().to_str().unwrap().into(),
        )
        .await
        .unwrap();
        let category = category_create(lib.clone(), "Comics".into(), None, "comic".into(), None)
            .await
            .unwrap();
        for name in (0..count).map(name_of) {
            let name = &name;
            let source = sources.path().join(format!("{name}.cbz"));
            std::fs::write(&source, b"PK").unwrap();
            file_create(
                lib.clone(),
                source.to_str().unwrap().into(),
                name.as_str().into(),
                Some(category.id),
                None,
                None,
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .unwrap();
        }
    });
    // Dropping the runtime stops the workers and frees the profile lock.
    drop(runtime);
    (profile, storage)
}

/// The name of the `n`th seeded file: [`NAMES`], then `Book nnn`.
fn name_of(n: usize) -> String {
    NAMES
        .get(n)
        .map(|n| (*n).to_owned())
        .unwrap_or_else(|| format!("Book {n:03}"))
}

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    directory: Prop<SharedString>,
    page_size: Prop<i32>,
}

#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let directory = std::path::PathBuf::from(props.directory.get_untracked().as_ref());
    let page_size = props.page_size.get_untracked();
    view().flex_1().child(with_library(
        directory,
        || text("Opening").into_element(),
        |error| text(error).into_element(),
        move || page(page_size).into_element(),
    ))
}

fn press(label: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    button().on_press(on_press).p_1().child(text(label))
}

/// What a library screen does around the list, with every callback
/// written to a log line.
fn page(page_size: i32) -> impl IntoElement {
    let state = AppState::new();
    provide_context(state);
    let store = provide_file_store();
    let queues = provide_transfers();
    state.load_schemas();
    state.load_categories();
    let backend = backend();

    let sort_by = signal(SortKey::Name);
    let sort_desc = signal(false);
    let fetches = signal(0_u32);
    let loading_more = signal(false);
    let log = signal(String::from("-"));
    let view_mode = signal(ViewMode::Flat);
    let drilled = signal(None::<SharedString>);

    let params = move |offset: i32| FetchFilesParams {
        sort_by: Some(sort_by.get_untracked()),
        sort_desc: Some(sort_desc.get_untracked()),
        limit: Some(page_size),
        offset: Some(offset),
        ..FetchFilesParams::default()
    };
    let handle = use_view(
        move || format!("test::sort={}:{}", sort_by.get(), sort_desc.get()),
        move || {
            fetches.update(|n| *n += 1);
            fetch_files(backend, params(0))
        },
    );
    let names = move |ids: Vec<i64>| -> String {
        ids.iter()
            .map(|id| {
                store
                    .file_untracked(*id)
                    .map(|f| f.display_name)
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let id_of = move |name: &str| {
        store.with_by_id_untracked(|by_id| {
            by_id
                .values()
                .find(|f| f.display_name == name)
                .map(|f| f.id)
                .unwrap_or(0)
        })
    };
    let note = move |line: String| log.set(line);

    let props = FileListProps {
        ids: reader(move || handle.ids()),
        total: reader(move || Some(handle.total())),
        loading_more: reader(move || loading_more.get()),
        on_load_more: Some(Rc::new(move || {
            if loading_more.get_untracked() {
                return;
            }
            loading_more.set(true);
            let request = fetch_files(backend, params(handle.state().ids.len() as i32));
            spawn(async move {
                if let Ok(more) = request.await {
                    handle.append_more(more);
                }
                loading_more.set(false);
            });
        })),
        filter_key: reader(|| "test".to_owned()),
        on_file_click: callback(move |f: FileEntry| note(format!("click {}", f.display_name))),
        on_file_edit: callback(move |f: FileEntry| note(format!("edit {}", f.display_name))),
        on_file_delete: callback(move |f: FileEntry| note(format!("delete {}", f.display_name))),
        on_bulk_upload: callback(move |ids: Vec<i64>| note(format!("upload {}", names(ids)))),
        on_bulk_download: callback(move |ids: Vec<i64>| note(format!("download {}", names(ids)))),
        on_bulk_delete: callback(move |ids: Vec<i64>| note(format!("bulk delete {}", names(ids)))),
        on_bulk_clear_cache: callback(move |ids: Vec<i64>| note(format!("clear {}", names(ids)))),
        remote_enabled: reader(|| true),
        sort_by: Some(reader(move || sort_by.get())),
        sort_desc: Some(reader(move || sort_desc.get())),
        on_sort_change: Some(Rc::new(move |key: SortKey, desc: bool| {
            batch(|| {
                sort_by.set(key);
                sort_desc.set(desc);
            })
        })),
        apply_sort: reader(|| false),
        view_mode: reader(move || view_mode.get()),
        on_view_mode_change: callback(move |mode: ViewMode| view_mode.set(mode)),
        view_mode_available: reader(|| true),
        collections: reader(move || {
            (view_mode.get() != ViewMode::Flat).then(|| {
                vec![Collection {
                    mode: "author".into(),
                    key: "a1".into(),
                    title: "Series X".into(),
                    file_ids: vec![id_of("Alpha"), id_of("Bravo")],
                    cover_file_id: None,
                    schema_slug: "comic".into(),
                }]
            })
        }),
        on_open_collection: callback(move |c: Collection| drilled.set(Some(c.title.into()))),
        breadcrumb: reader(move || drilled.get()),
        on_back: Some(Rc::new(move || drilled.set(None))),
        ..FileListProps::default()
    };

    let emit = move |status: &'static str, bytes: Option<i64>| {
        let id = id_of("Alpha");
        let mut event = serde_json::json!({
            "file_id": id, "file_name": "Alpha", "status": status, "error": null,
        });
        if let Some(bytes) = bytes {
            event["uploaded_bytes"] = bytes.into();
            event["total_bytes"] = 200.into();
            event["phase"] = "uploading".into();
        }
        emit_for_test("remote-upload-progress", &event);
    };

    view()
        .flex_1()
        .relative()
        .child(
            view()
                .flex_row()
                .gap_2()
                .child(text(move || format!("log: {}", log.get())))
                .child(text(move || format!("fetches: {}", fetches.get())))
                .child(press("Refresh", move || store.refresh_active_view()))
                .child(press("Queue Alpha", move || {
                    let id = id_of("Alpha");
                    queues
                        .uploads
                        .enqueue(vec![id], [(id, "Alpha".to_owned())].into());
                }))
                .child(press("Emit progress", move || emit("uploading", Some(100))))
                .child(press("Emit success", move || emit("success", None))),
        )
        .child(
            when(
                move || handle.loading() && handle.ids().is_empty(),
                || text("Loading..."),
            )
            .otherwise(move || file_list(props.clone())),
        )
        .child(transfer_panels())
}

fn start(profile: &Path, page_size: i32, width: f32) -> Headless {
    let directory: SharedString = profile.to_str().unwrap().to_owned().into();
    Headless::start(EngineConfig {
        viewport: Size::new(Points(width), Points(800.0)),
        ..EngineConfig::new(Root::new::<Harness>(move || HarnessProps {
            directory: directory.clone().into(),
            page_size: page_size.into(),
        }))
    })
    .unwrap()
}

/// The positions of `names` among the texts on screen.
fn order(app: &mut Headless, names: &[&str]) -> Vec<String> {
    let texts = app.screen().texts();
    let mut shown: Vec<(usize, String)> = names
        .iter()
        .filter_map(|n| {
            texts
                .iter()
                .position(|t| t == n)
                .map(|i| (i, (*n).to_owned()))
        })
        .collect();
    shown.sort();
    shown.into_iter().map(|(_, n)| n).collect()
}

fn opened(
    count: usize,
    page_size: i32,
    width: f32,
) -> Result<(Headless, [tempfile::TempDir; 2]), String> {
    let (profile, storage) = seed(count);
    let mut app = start(profile.path(), page_size, width);
    app.wait_for_within("text:Alpha", Duration::from_secs(20))?;
    Ok((app, [profile, storage]))
}

#[test]
fn shows_cards_and_reorders_on_a_sort_change() -> Result<(), String> {
    let (mut app, _dirs) = opened(3, 200, 1280.0)?;
    app.wait_for("text:Charlie")?;
    assert_eq!(order(&mut app, &NAMES[..3]), ["Alpha", "Bravo", "Charlie"]);
    assert!(app.screen().matches("label:View Alpha")?);
    assert!(app.screen().matches("label:Local only")?);

    app.press("label:Sort ascending")?;
    app.wait_for("label:Sort descending")?;
    app.wait_until("descending order", Duration::from_secs(5), |screen| {
        let texts = screen.texts();
        let at = |n: &str| texts.iter().position(|t| *t == n);
        matches!((at("Charlie"), at("Alpha")), (Some(c), Some(a)) if c < a)
    })?;

    app.press("label:Sort")?;
    app.press("text:Date added")?;
    app.wait_for("text:Date added")?;
    app.wait_for("text:fetches: 3")?;

    app.press("label:View Bravo")?;
    app.wait_for("text:log: click Bravo")?;
    Ok(())
}

#[test]
fn the_grid_keeps_its_cards_apart_while_the_window_resizes() -> Result<(), String> {
    const COUNT: usize = 60;
    let (mut app, _dirs) = opened(COUNT, 200, 1280.0)?;
    app.wait_for("label:View Book 010")?;
    // Partway down, so the cells the list recycles show other rows.
    app.scroll("label:View Alpha", px(700.0))?;
    let overlaps = |app: &Headless| -> Result<Vec<String>, String> {
        let screen = app.screen();
        let mut boxes = Vec::new();
        for name in (0..COUNT).map(name_of) {
            if let Some(l) = screen.layout(&format!("label:View {name}"))?
                && !l.hidden
            {
                boxes.push((name, l.bounds));
            }
        }
        let mut found = Vec::new();
        for (i, (a, ab)) in boxes.iter().enumerate() {
            for (b, bb) in &boxes[i + 1..] {
                let apart = ab.origin.x.0 + ab.size.width.0 <= bb.origin.x.0 + 0.5
                    || bb.origin.x.0 + bb.size.width.0 <= ab.origin.x.0 + 0.5
                    || ab.origin.y.0 + ab.size.height.0 <= bb.origin.y.0 + 0.5
                    || bb.origin.y.0 + bb.size.height.0 <= ab.origin.y.0 + 0.5;
                if !apart {
                    found.push(format!("{a} {ab:?} / {b} {bb:?}"));
                }
            }
        }
        Ok(found)
    };
    // A live resize: one frame per step, the width crossing column counts.
    let widths = (0..40).map(|n| 1280.0 - n as f32 * 25.0);
    for width in widths.clone().chain(widths.rev()) {
        app.set_viewport(Size::new(Points(width), Points(800.0)))?;
        let found = overlaps(&app)?;
        assert!(found.is_empty(), "at {width}pt: {found:#?}");
    }
    Ok(())
}

#[test]
fn selection_mode_hands_the_picked_rows_to_bulk_actions() -> Result<(), String> {
    let (mut app, _dirs) = opened(3, 200, 1280.0)?;
    app.press("role:button[Select]")?;
    app.wait_for("text:Select files")?;
    app.press("label:Select Alpha")?;
    app.wait_for("text:1 file selected")?;
    app.press("label:Toggle selection of Charlie")?;
    app.wait_for("text:2 files selected")?;
    assert!(!app.screen().enabled("role:button[Clear cache]")?);
    app.press("role:button[Upload]")?;
    app.wait_for("text:log: upload Alpha, Charlie")?;
    // A bulk action leaves selection mode.
    app.wait_for("role:button[Select]")?;

    app.press("role:button[Select]")?;
    app.press("role:button[Select first]")?;
    app.press("text:All eligible")?;
    app.wait_for("text:3 files selected")?;
    app.press("role:button[Clear]")?;
    app.wait_for("text:Select files")?;
    app.press("label:Select Bravo")?;
    app.press("role:button[Delete]")?;
    app.wait_for("text:log: bulk delete Bravo")?;

    app.press("role:button[Select]")?;
    app.press("label:Cancel selection")?;
    app.wait_for("role:button[Select]")?;
    Ok(())
}

#[test]
fn the_card_menu_offers_the_file_actions() -> Result<(), String> {
    let (mut app, _dirs) = opened(2, 200, 1280.0)?;
    app.press("label:Actions for Alpha")?;
    for item in [
        "Open",
        "Edit",
        "Add favorite",
        "Delete",
        "Show in Finder",
        "Copy Path",
        "Upload to cloud",
    ] {
        app.wait_for(&format!("text:{item}"))?;
    }
    assert!(!app.screen().shows("Download"));
    assert!(!app.screen().shows("Clear cache"));
    app.press("text:Edit")?;
    app.wait_for("text:log: edit Alpha")?;

    app.press("label:Actions for Alpha")?;
    app.press("text:Copy Path")?;
    let copied = app.screen().clipboard().unwrap_or_default().to_owned();
    assert!(copied.ends_with("Alpha.cbz"), "{copied}");

    app.press("label:Actions for Bravo")?;
    app.press("text:Delete")?;
    app.wait_for("text:log: delete Bravo")?;
    Ok(())
}

#[test]
fn the_favorite_toggle_persists_and_filters() -> Result<(), String> {
    let (mut app, _dirs) = opened(3, 200, 1280.0)?;
    app.press("label:Add to favorites: Bravo")?;
    app.wait_for("label:Remove from favorites: Bravo")?;
    // A refetch reads the row back from the catalog.
    app.press("Refresh")?;
    app.wait_for("text:fetches: 2")?;
    app.wait(Duration::from_millis(300))?;
    assert!(app.screen().matches("label:Remove from favorites: Bravo")?);

    app.press("label:Show favorites only")?;
    app.wait_for_gone("text:Alpha", Duration::from_secs(5))?;
    assert!(app.screen().shows("Bravo"));
    assert_eq!(app.screen().count("label:Remove condition")?, 1);
    app.press("label:Show all files")?;
    app.wait_for("text:Alpha")?;
    Ok(())
}

#[test]
fn collection_cards_open_and_the_breadcrumb_goes_back() -> Result<(), String> {
    let (mut app, _dirs) = opened(3, 200, 1280.0)?;
    app.press("label:View")?;
    app.press("text:By author")?;
    app.wait_for("label:Open Series X (2 items)")?;
    assert!(app.screen().shows("2 volumes"));
    // Sort and Select hide over collections.
    assert!(!app.screen().matches("role:button[Select]")?);
    app.press("label:Open Series X (2 items)")?;
    app.wait_for("label:Back to collections")?;
    app.wait_for("label:View Alpha")?;
    app.press("label:Back to collections")?;
    app.wait_for("label:Open Series X (2 items)")?;
    Ok(())
}

#[test]
fn scrolling_loads_more_pages() -> Result<(), String> {
    let (mut app, _dirs) = opened(5, 2, 400.0)?;
    for _ in 0..10 {
        if app.screen().shows("Echo") {
            break;
        }
        app.scroll("label:View Alpha", px(2000.0)).ok();
        app.wait(Duration::from_millis(200))?;
    }
    app.wait_for_within("text:Echo", Duration::from_secs(5))?;
    for name in NAMES {
        assert!(
            app.screen().shows(name) || app.screen().matches(&format!("label:View {name}"))?,
            "{name}"
        );
    }
    Ok(())
}

#[test]
fn the_upload_panel_follows_worker_events() -> Result<(), String> {
    let (mut app, _dirs) = opened(1, 200, 1280.0)?;
    app.press("Queue Alpha")?;
    app.wait_for("text:Uploading to Baidu Pan")?;
    // The real worker answers first: remote storage is not configured.
    app.wait_for("text:Failed")?;
    app.wait_for("text:REMOTE_STORAGE_NOT_CONFIGURED")?;

    app.press("Emit progress")?;
    app.wait_for("text:50%")?;
    app.wait_for("text:Uploading…")?;
    app.wait_for("text:· 1 in flight")?;
    assert!(
        !app.screen()
            .enabled("label:Cannot dismiss while uploads are in flight")?
    );

    app.press("Emit success")?;
    app.wait_for("text:Done")?;
    app.wait_for("text:1/1 done")?;
    // The file store marks the row remote.
    app.wait_for("label:Synced to cloud")?;

    app.press("label:Minimize panel")?;
    app.wait_for("label:Expand upload panel")?;
    app.press("label:Expand upload panel")?;
    app.press("text:Clear completed")?;
    app.wait_for("text:0/0 done")?;
    app.press("label:Dismiss panel")?;
    app.wait_for_gone("text:Uploading to Baidu Pan", Duration::from_secs(5))?;
    Ok(())
}

#[derive(Clone, PartialEq, Props)]
struct FilteredProps {
    directory: Prop<SharedString>,
}

/// `filtered_file_list` seeded with "not favorited", as the Tags route
/// embeds it.
#[component]
fn Filtered(props: FilteredProps) -> impl IntoElement {
    use biblio_ui::{
        file_list::{FilteredFileListProps, filtered_file_list},
        model::filters::{Condition, ConditionValue, Field, Op},
    };
    let directory = std::path::PathBuf::from(props.directory.get_untracked().as_ref());
    view().flex_1().child(with_library(
        directory,
        || text("Opening").into_element(),
        |error| text(error).into_element(),
        || {
            let state = AppState::new();
            provide_context(state);
            provide_file_store();
            provide_transfers();
            state.load_schemas();
            let back = signal(0_u32);
            view()
                .flex_1()
                .child(text(move || format!("back: {}", back.get())))
                .child(filtered_file_list(FilteredFileListProps {
                    title: None,
                    back_label: "Tags".into(),
                    on_back: Rc::new(move || back.update(|n| *n += 1)),
                    seeded_conditions: reader(|| {
                        vec![Condition {
                            value: Some(ConditionValue::Bool(false)),
                            ..Condition::bare("seed", Field::Favorite, Op::Is)
                        }]
                    }),
                    view_key: reader(|| "tag::test".to_owned()),
                    tags: reader(Vec::new),
                    authors: reader(Vec::new),
                    on_file_edit: None,
                    on_file_delete: None,
                }))
                .into_element()
        },
    ))
}

#[test]
fn the_filtered_list_fetches_with_its_seed_and_goes_back() -> Result<(), String> {
    let (profile, _storage) = seed(3);
    let directory: SharedString = profile.path().to_str().unwrap().to_owned().into();
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(800.0)),
        ..EngineConfig::new(Root::new::<Filtered>(move || FilteredProps {
            directory: directory.clone().into(),
        }))
    })
    .unwrap();
    app.wait_for_within("text:Alpha", Duration::from_secs(20))?;
    app.wait_for("text:Filtered files")?;
    app.wait_for("text:— 3 volumes")?;
    // Favoriting a row drops it from this view without a fetch.
    app.press("label:Add to favorites: Alpha")?;
    app.wait_for_gone("text:Alpha", Duration::from_secs(5))?;
    app.wait_for("text:— 2 volumes")?;
    app.press("label:Back to Tags")?;
    app.wait_for("text:back: 1")?;
    Ok(())
}

fn tag(id: i64, name: &str) -> Tag {
    Tag {
        id,
        name: name.to_owned(),
        color: None,
        created_at: String::new(),
    }
}

#[component]
fn NovelCoverHarness() -> impl IntoElement {
    let tags = signal(vec![
        tag(1, "Sci-Fi"),
        tag(2, "Classic"),
        tag(3, "ThirdTag"),
    ]);
    view()
        .p_4()
        .gap_3()
        .child(
            view()
                .w(px(164.0))
                .h(px(246.0))
                .child(novel_cover(
                    move || tags.get(),
                    || 7,
                    || "Foundation".to_owned(),
                    || Some("42%".to_owned()),
                )),
        )
        .child(press("Single tag", move || {
            tags.set(vec![tag(4, "Mystery")]);
        }))
        .child(press("Clear tags", move || {
            tags.set(Vec::new());
        }))
}

#[test]
fn novel_cover_shows_first_two_tags_inside_frame_and_updates_reactively() -> Result<(), String> {
    let root = Root::new::<NovelCoverHarness>(|| ())
        .tokens(nsh_base::tokens_of(Some(include_str!("../resources/theme.json"))).unwrap());
    let mut app = Headless::start(EngineConfig {
        viewport: Size::new(Points(480.0), Points(480.0)),
        ..EngineConfig::new(root)
    })
    .unwrap();
    app.wait_for("text:Foundation")?;
    app.wait_for("text:42%")?;
    app.wait_for("text:Sci-Fi")?;
    app.wait_for("text:Classic")?;
    assert!(!app.screen().matches("text:ThirdTag")?);

    app.press("text:Single tag")?;
    app.wait_for("text:Mystery")?;
    app.wait_for_gone("text:Sci-Fi", Duration::from_secs(5))?;
    app.wait_for_gone("text:Classic", Duration::from_secs(5))?;

    app.press("text:Clear tags")?;
    app.wait_for_gone("text:Mystery", Duration::from_secs(5))?;
    Ok(())
}
