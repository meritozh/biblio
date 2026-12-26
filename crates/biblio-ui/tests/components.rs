//! The shared editing components on the real engine against a temp
//! profile: the paginated picker (search, paging, select, create), tag
//! create and assign in the metadata form, the edit dialog's save round
//! trip, the delete confirmation, and the filter editor in live and
//! buffered modes.

use biblio_core::{
    Library,
    commands::{
        author::author_create,
        category::{category_for_slug, category_list},
        file::create_replace::{FileCreateParams, file_create},
        settings::settings_set,
        tag::tag_create,
    },
};
use biblio_ui::{
    components::{
        FilterEditorProps, MetadataFormProps, MetadataFormValues, TagManagerProps, filter_editor,
        metadata_form, tag_manager, use_file_actions,
    },
    model::{
        FileEntry, category_schema::CustomFilterField, file_store::provide_file_store,
        filters::Condition,
    },
    runtime::{backend, with_library},
    store::AppState,
};
use nsh_base::button;
use nsh_core::prelude::*;
use nsh_engine::{EngineConfig, Points, Root, Size};
use nsh_testing::Headless;
use std::{path::PathBuf, rc::Rc, time::Duration};

/// What the harness seeded.
#[derive(Clone, PartialEq, Debug)]
struct Seeded {
    file_id: i64,
}

/// Seeds 230 tags (`Tag 001` .. `Tag 230`, more than one page of 200),
/// a storage folder, and the file `Dune` in a novel category tagged
/// `Tag 001`.
async fn seed(lib: Library, root: PathBuf) -> Result<Seeded, String> {
    let mut first = None;
    for n in 1..=230 {
        let tag = tag_create(lib.clone(), format!("Tag {n:03}"), None).await?;
        first.get_or_insert(tag.id);
    }
    let storage = root.join("storage");
    let sources = root.join("sources");
    std::fs::create_dir_all(&storage).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&sources).map_err(|e| e.to_string())?;
    settings_set(
        lib.clone(),
        "storage_path".into(),
        storage.to_string_lossy().into_owned(),
    )
    .await?;
    let source = sources.join("Dune.txt");
    std::fs::write(&source, "The spice must flow.").map_err(|e| e.to_string())?;
    let novel = match category_list(lib.clone())
        .await?
        .into_iter()
        .find(|c| c.schema_slug == "novel")
    {
        Some(c) => c.id,
        None => category_for_slug(lib.clone(), "novel".into()).await?.id,
    };
    let frank = author_create(lib.clone(), "Frank Herbert".into())
        .await?
        .id;
    let created = file_create(
        lib,
        FileCreateParams {
            path: source.to_string_lossy().into_owned(),
            display_name: "Dune".into(),
            category_id: Some(novel),
            tag_ids: first.map(|id| vec![id]),
            author_ids: Some(vec![frank]),
            ..Default::default()
        },
    )
    .await?;
    Ok(Seeded {
        file_id: created.id,
    })
}

#[derive(Clone, PartialEq, Props)]
struct HarnessProps {
    directory: Prop<SharedString>,
    scene: Prop<SharedString>,
}

/// Opens the profile, provides the store and the file store, seeds, then
/// shows the scene.
#[component]
fn Harness(props: HarnessProps) -> impl IntoElement {
    let directory = PathBuf::from(props.directory.get_untracked().as_ref());
    let scene = props.scene.get_untracked();
    let root = directory.clone();
    view().flex_1().child(with_library(
        directory.join("profile"),
        || text("Opening").into_element(),
        |error| text(error).into_element(),
        move || {
            let app = AppState::new();
            provide_context(app);
            app.load_categories();
            provide_file_store();
            let seeded = signal(None::<Seeded>);
            let root = root.clone();
            backend().run(
                move |lib| seed(lib, root),
                move |s| seeded.set(Some(s)),
                |e| panic!("seeding failed: {e}"),
            );
            let scene = scene.clone();
            view()
                .flex_1()
                .p_4()
                .child(dynamic(move || {
                    let Some(seeded) = seeded.get() else {
                        return text("Seeding").into_element();
                    };
                    let scene = scene.clone();
                    untracked(move || match scene.as_ref() {
                        "picker" => picker_scene().into_element(),
                        "form" => form_scene().into_element(),
                        "actions" => actions_scene(seeded).into_element(),
                        "filters" => filters_scene().into_element(),
                        other => text(format!("unknown scene {other}")).into_element(),
                    })
                }))
                .into_element()
        },
    ))
}

fn press(label: &'static str, on_press: impl Fn() + 'static) -> impl IntoElement {
    button().on_press(on_press).p_2().child(text(label))
}

/// A TagManager over a local selection, its tags and creation from
/// `use_file_actions`.
fn picker_scene() -> impl IntoElement {
    let actions = use_file_actions();
    let selected = signal(Vec::<i64>::new());
    let names = move || {
        let ids = selected.get();
        actions.tags.with(|all| {
            ids.iter()
                .map(|id| {
                    all.iter()
                        .find(|t| t.id == *id)
                        .map(|t| t.name.clone())
                        .unwrap_or_else(|| format!("#{id}"))
                })
                .collect::<Vec<_>>()
                .join(", ")
        })
    };
    view()
        .gap_2()
        .child(text(move || format!("selected: [{}]", names())))
        .child(tag_manager(TagManagerProps {
            tags: Rc::new(move || actions.tags.get()),
            selected_tag_ids: Rc::new(move || selected.get()),
            on_tag_assign: Rc::new(move |ids| selected.set(ids)),
            on_tag_create: Some(Rc::new(move |name| actions.handle_tag_create(name))),
        }))
}

/// The metadata form of a novel, over a local values signal.
fn form_scene() -> impl IntoElement {
    let actions = use_file_actions();
    let values = signal(MetadataFormValues::default());
    let tag_names = move || {
        let ids = values.with(|v| v.tag_ids.clone());
        actions.tags.with(|all| {
            ids.iter()
                .filter_map(|id| all.iter().find(|t| t.id == *id).map(|t| t.name.clone()))
                .collect::<Vec<_>>()
                .join(", ")
        })
    };
    view()
        .gap_2()
        .child(text(move || format!("form tags: [{}]", tag_names())))
        .child(text(move || {
            format!("form name: {}", values.with(|v| v.display_name.clone()))
        }))
        .child(metadata_form(MetadataFormProps {
            values: Rc::new(move || values.get()),
            on_change: Rc::new(move |next| values.set(next)),
            schema: None,
            categories: Rc::new(move || actions.categories.get()),
            tags: Rc::new(move || actions.tags.get()),
            authors: Rc::new(move || actions.authors.get()),
            on_tag_create: Some(Rc::new(move |name| actions.handle_tag_create(name))),
            on_author_create: Some(Rc::new(move |name| actions.handle_author_create(name))),
            file_id: None,
            in_storage: false,
            on_category_change: None,
        }))
}

/// The file actions' dialogs, opened by id, with the file store's row.
fn actions_scene(seeded: Seeded) -> impl IntoElement {
    let actions = use_file_actions();
    let store = biblio_ui::model::file_store::file_store();
    let id = seeded.file_id;
    let lib = backend();
    lib.run(
        move |lib| biblio_core::commands::file::create_replace::file_get(lib, id),
        move |details| store.hydrate_files(vec![FileEntry::from(details)]),
        |e| panic!("file_get failed: {e}"),
    );
    view()
        .gap_2()
        .child(text(move || match store.file(id) {
            Some(f) => format!(
                "row: {} [{}]",
                f.display_name,
                f.tags
                    .iter()
                    .map(|t| t.name.clone())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            None => "row: none".to_owned(),
        }))
        .child(press("Edit Dune", move || actions.edit_file_id(id)))
        .child(press("Delete Dune", move || actions.delete_file_id(id)))
        .child(actions.dialogs())
}

/// `field op [n] [value]` per condition.
fn describe(conditions: &[Condition]) -> String {
    let rows: Vec<String> = conditions
        .iter()
        .map(|c| {
            let mut row = format!("{} {}", c.field.as_str(), c.op.as_str());
            if let Some(n) = c.n {
                row.push_str(&format!(" {n}"));
            }
            if let Some(value) = &c.value {
                row.push_str(&format!(" {value}"));
            }
            row
        })
        .collect();
    format!("[{}]", rows.join("; "))
}

/// A live editor and a buffered one, each showing what its owner holds.
fn filters_scene() -> impl IntoElement {
    let live = signal(Vec::<Condition>::new());
    let applied = signal(Vec::<Condition>::new());
    let closed = signal(0_u32);
    let editor = |conditions: Signal<Vec<Condition>>, buffered: bool| {
        filter_editor(FilterEditorProps {
            conditions: Rc::new(move || conditions.get()),
            on_conditions_change: Rc::new(move |next| conditions.set(next)),
            tags: Rc::new(Vec::new),
            authors: Rc::new(Vec::new),
            custom_fields: Rc::new(move || {
                vec![CustomFilterField {
                    key: "rating".into(),
                    label: "Rating".into(),
                }]
            }),
            buffer_until_apply: buffered,
            on_close: buffered.then(|| Rc::new(move || closed.update(|n| *n += 1)) as Rc<dyn Fn()>),
        })
    };
    view()
        .gap_4()
        .child(text(move || {
            format!("live: {}", live.with(|c| describe(c)))
        }))
        .child(view().test_id("live").child(editor(live, false)))
        .child(text(move || {
            format!(
                "applied: {} closed: {}",
                applied.with(|c| describe(c)),
                closed.get()
            )
        }))
        .child(view().test_id("buffered").child(editor(applied, true)))
}

fn start(scene: &str) -> (Headless, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let directory: SharedString = dir.path().to_str().unwrap().to_owned().into();
    let scene: SharedString = scene.to_owned().into();
    let root = Root::new::<Harness>(move || HarnessProps {
        directory: directory.clone().into(),
        scene: scene.clone().into(),
    })
    .tokens(nsh_base::tokens_of(Some(include_str!("../resources/theme.json"))).unwrap());
    let app = Headless::start(EngineConfig {
        viewport: Size::new(Points(1280.0), Points(900.0)),
        ..EngineConfig::new(root)
    })
    .unwrap();
    (app, dir)
}

fn wait_shows(app: &mut Headless, content: &str) -> Result<(), String> {
    let content = content.to_owned();
    app.wait_until(&content.clone(), Duration::from_secs(10), move |screen| {
        screen.shows(&content)
    })
}

#[test]
fn the_picker_searches_pages_selects_and_creates() -> Result<(), String> {
    let (mut app, _dir) = start("picker");
    app.wait_for_within("text:selected: []", Duration::from_secs(30))?;
    app.press("role:button[Add tags]")?;
    app.wait_for("text:Tag 001")?;
    assert!(!app.shows("Tag 230"), "the first page stops at 200");

    // Paging: scrolling to the end of the first page loads the rest.
    for _ in 0..20 {
        if app.shows("Tag 230") {
            break;
        }
        app.scroll("id:picker-list", px(4000.0))?;
        app.wait(Duration::from_millis(100))?;
    }
    wait_shows(&mut app, "Tag 230")?;

    // Search: the debounced query narrows the list.
    app.type_text("text:Search or create tag…", "Tag 23")?;
    app.wait_for_gone("text:Tag 001", Duration::from_secs(5))?;
    wait_shows(&mut app, "Tag 230")?;

    // Select toggles the row into the owner's selection.
    app.press("text:Tag 230")?;
    wait_shows(&mut app, "selected: [Tag 230]")?;
    app.wait_for("label:Remove tag Tag 230")?;
    app.press("text:Tag 230 >> nth=1")?;
    wait_shows(&mut app, "selected: []")?;

    // No match: the empty message and the Create row.
    app.clear("text:Tag 23")?;
    app.type_text("text:Search or create tag…", "Brand new")?;
    wait_shows(&mut app, "No matching tags")?;
    app.press("text:Create “Brand new”")?;
    wait_shows(&mut app, "selected: [Brand new]")?;
    app.wait_for("label:Remove tag Brand new")?;
    Ok(())
}

#[test]
fn the_form_creates_and_assigns_a_tag() -> Result<(), String> {
    let (mut app, _dir) = start("form");
    app.wait_for_within("text:form tags: []", Duration::from_secs(30))?;
    app.wait_for("text:Display Name")?;
    app.type_text("label:Display Name", "Neuromancer")?;
    wait_shows(&mut app, "form name: Neuromancer")?;

    app.press("role:button[Add tags]")?;
    app.type_text("text:Search or create tag…", "Cyberpunk")?;
    app.wait_for("text:Create “Cyberpunk”")?;
    app.press("text:Create “Cyberpunk”")?;
    wait_shows(&mut app, "form tags: [Cyberpunk]")?;
    app.wait_for("label:Remove tag Cyberpunk")?;
    app.wait_for("role:button[Edit tags]")?;

    // The Create row cleared the search; an existing tag joins the
    // selection, and removing a chip drops it.
    app.type_text("text:Search or create tag…", "Tag 002")?;
    app.wait_for("role:button[Tag 002]")?;
    app.press("role:button[Tag 002]")?;
    wait_shows(&mut app, "form tags: [Cyberpunk, Tag 002]")?;
    // Close the tag picker popover before pressing the chip underneath it.
    app.press_key("escape")?;
    app.press("label:Remove tag Cyberpunk")?;
    wait_shows(&mut app, "form tags: [Tag 002]")?;
    Ok(())
}

#[test]
fn the_edit_dialog_saves_through_the_file_store() -> Result<(), String> {
    let (mut app, _dir) = start("actions");
    app.wait_for_within("text:row: Dune [Tag 001]", Duration::from_secs(30))?;
    app.press("text:Edit Dune")?;
    app.wait_for("text:Edit File")?;
    app.wait_until("the details", Duration::from_secs(5), |screen| {
        screen.input_text("label:Display Name").ok().flatten() == Some("Dune")
    })?;
    app.clear("label:Display Name")?;
    app.type_text("label:Display Name", "Dune Messiah")?;
    app.type_text("label:Progress", "Chapter 5")?;
    // The chip waits for the tag list the dialog names chips from.
    app.wait_for("label:Remove tag Tag 001")?;
    app.press("label:Remove tag Tag 001")?;
    app.press("role:button[Save]")?;
    app.wait_for_gone("text:Edit File", Duration::from_secs(10))?;
    wait_shows(&mut app, "row: Dune Messiah []")?;

    // Reopened, the dialog shows what was saved.
    app.press("text:Edit Dune")?;
    app.wait_until("the saved details", Duration::from_secs(5), |screen| {
        screen.input_text("label:Progress").ok().flatten() == Some("Chapter 5")
    })?;
    assert_eq!(
        app.screen().input_text("label:Display Name")?,
        Some("Dune Messiah")
    );
    // Removing the last author disables Save until an author (or 佚名) is set.
    app.wait_for("label:Remove author Frank Herbert")?;
    app.press("label:Remove author Frank Herbert")?;
    app.wait_for("text:At least one author is required.")?;
    assert!(!app.screen().enabled("role:button[Save]")?);
    app.press("role:button[Use 佚名]")?;
    app.wait_for_gone("text:At least one author is required.", Duration::from_secs(5))?;
    app.wait_for("label:Remove author 佚名")?;
    assert!(app.screen().enabled("role:button[Save]")?);
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Edit File", Duration::from_secs(5))?;
    assert!(app.shows("row: Dune Messiah []"));
    Ok(())
}

#[test]
fn the_delete_dialog_confirms_then_removes_the_row() -> Result<(), String> {
    let (mut app, _dir) = start("actions");
    app.wait_for_within("text:row: Dune [Tag 001]", Duration::from_secs(30))?;

    app.press("text:Delete Dune")?;
    app.wait_for("text:Delete file?")?;
    wait_shows(
        &mut app,
        "Remove \"Dune\" from your library? The original file will not be deleted from disk.",
    )?;
    app.press("role:button[Cancel]")?;
    app.wait_for_gone("text:Delete file?", Duration::from_secs(5))?;
    assert!(app.shows("row: Dune [Tag 001]"));

    app.press("text:Delete Dune")?;
    app.press("role:button[Delete]")?;
    app.wait_for_gone("text:Delete file?", Duration::from_secs(10))?;
    wait_shows(&mut app, "row: none")?;
    Ok(())
}

#[test]
fn the_filter_editor_edits_live_and_buffers_until_apply() -> Result<(), String> {
    let (mut app, _dir) = start("filters");
    app.wait_for_within("text:live: []", Duration::from_secs(30))?;

    // Live: every edit reaches the owner.
    app.press("id:live >> role:button[Add condition]")?;
    wait_shows(&mut app, "live: [tags not_empty]")?;
    app.press("id:live >> label:Condition operator")?;
    app.press("text:has at least")?;
    wait_shows(&mut app, "live: [tags count_gte]")?;
    app.type_text("id:live >> label:N", "3")?;
    wait_shows(&mut app, "live: [tags count_gte 3]")?;
    app.press("id:live >> label:Condition field")?;
    app.press("text:Favorite")?;
    wait_shows(&mut app, "live: [favorite is true]")?;
    app.press("id:live >> label:Remove condition")?;
    wait_shows(&mut app, "live: []")?;
    app.wait_for("id:live >> text:No filters yet. Add a condition to narrow the library.")?;

    // Buffered: edits stay in the draft until Apply.
    app.press("id:buffered >> role:button[Add condition]")?;
    app.wait_for("id:buffered >> label:Remove condition")?;
    assert!(app.shows("applied: [] closed: 0"));
    app.press("id:buffered >> role:button[Apply]")?;
    wait_shows(&mut app, "applied: [tags not_empty] closed: 1")?;

    // Cancel drops the draft and goes back to what was applied.
    app.press("id:buffered >> role:button[Clear all]")?;
    app.wait_for("id:buffered >> text:No filters yet. Add a condition to narrow the library.")?;
    app.press("id:buffered >> role:button[Cancel]")?;
    wait_shows(&mut app, "applied: [tags not_empty] closed: 2")?;
    app.wait_for("id:buffered >> label:Remove condition")?;
    Ok(())
}
