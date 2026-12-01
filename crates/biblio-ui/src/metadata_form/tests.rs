use super::*;
use crate::ui::{
    picker::{PickItem, PickPage},
    testing::mount,
};
use nsh_testing::Headless;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(2);
const PIXEL: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+jR1sAAAAASUVORK5CYII=";

fn field(key: &str, label: &str, kind: &str, order: i64) -> SchemaFieldRow {
    SchemaFieldRow {
        id: order,
        schema_id: "test".into(),
        field_key: key.into(),
        semantic: None,
        field_type: kind.into(),
        label: label.into(),
        options: None,
        form_visible: true,
        card_visible: false,
        sortable: false,
        filterable: false,
        required: false,
        order_index: order,
    }
}

fn builtin(key: &str, label: &str, semantic: &str, order: i64) -> SchemaFieldRow {
    SchemaFieldRow {
        semantic: Some(semantic.into()),
        ..field(key, label, "builtin", order)
    }
}

fn custom_fields() -> Vec<SchemaFieldRow> {
    vec![
        field("summary", "Summary", "text", 0),
        field("pages", "Pages", "number", 1),
        field("rating", "Rating", "rating", 2),
        field("published", "Published", "date", 3),
        SchemaFieldRow {
            options: Some(r#"["Draft","Final"]"#.into()),
            ..field("edition", "Edition", "enum", 4)
        },
        field("signed", "Signed", "bool", 5),
    ]
}

fn mount_form(
    fields: Vec<SchemaFieldRow>,
    initial: FormValues,
    file_id: Option<i64>,
) -> (Headless, Arc<Mutex<FormValues>>) {
    let changed = Arc::new(Mutex::new(initial.clone()));
    let observed = changed.clone();
    let app = mount(move || {
        let values = signal_with(initial.clone(), SignalEquals::Never);
        let observed = observed.clone();
        effect(move || *observed.lock().unwrap() = values.get());
        view()
            .w(px(400.))
            .p_4()
            .child(render_form(
                values,
                fields.clone(),
                vec![(1, "Books".into())],
                BTreeMap::new(),
                file_id,
                Sources {
                    names: Rc::new(|kind| {
                        assert!(kind == NameKind::Author);
                        let fetch: Fetch = Rc::new(|query, _| {
                            let items = "Toni Morrison"
                                .to_lowercase()
                                .contains(&query.to_lowercase())
                                .then(|| PickItem {
                                    id: 25,
                                    name: "Toni Morrison".into(),
                                    color: None,
                                })
                                .into_iter()
                                .collect();
                            Box::pin(async move { Ok(PickPage { items, last: true }) })
                        });
                        let create: Create = Rc::new(|name| {
                            Box::pin(async move {
                                Ok(PickItem {
                                    id: 38,
                                    name,
                                    color: None,
                                })
                            })
                        });
                        (fetch, create)
                    }),
                    cover: Rc::new(|source| {
                        Box::pin(async move {
                            let exists = match source {
                                StoredCover::File(id) => id == 7,
                                StoredCover::Staged(path) => path == "prepared",
                            };
                            Ok(exists.then(|| format!("data:image/png;base64,{PIXEL}")))
                        })
                    }),
                    replacement: || {
                        Ok(Some(CoverIntent::Replace {
                            bytes: STANDARD.decode(PIXEL).unwrap().into(),
                            mime: "image/png".into(),
                        }))
                    },
                },
            ))
            .child((file_id == Some(7)).then(|| {
                button("Stage cover", move || {
                    values.update(|form| form.cover = CoverIntent::Staged("prepared".into()));
                })
            }))
            .into_element()
    });
    (app, changed)
}

#[test]
fn form_renders_visible_fields_in_schema_order() -> Result<(), String> {
    let (mut app, _) = mount_form(
        vec![
            field("summary", "Summary", "text", 20),
            SchemaFieldRow {
                form_visible: false,
                ..field("private", "Private", "text", 0)
            },
            builtin("title", "Title", "display_name", 10),
            builtin("unknown", "Unknown", "unrecognized", 30),
            builtin("position", "Progress", "progress", 40),
        ],
        FormValues::default(),
        None,
    );
    app.wait_for("Progress")?;
    let actual = app
        .screen()
        .texts()
        .into_iter()
        .filter(|text| ["Title", "Private", "Summary", "Unknown", "Progress"].contains(text))
        .collect::<Vec<_>>();
    assert_eq!(actual, ["Title", "Summary", "Progress"]);
    app.wait_for("label:Title")?;
    assert!(!app.shows("Save"));
    Ok(())
}

#[test]
fn each_custom_type_uses_its_control() -> Result<(), String> {
    let (mut app, values) = mount_form(
        custom_fields(),
        FormValues {
            custom: BTreeMap::from([("published".into(), "2024-02-29".into())]),
            ..Default::default()
        },
        None,
    );

    app.wait_for("Summary")?;
    app.type_text("label:Summary", "A book")?;
    app.type_text("role:spinbutton[Pages]", "32")?;
    app.type_text("role:spinbutton[Rating]", "4")?;
    app.press("role:combobox[Published]")?;
    app.wait_for("label:2024-02-28")?;
    app.press("label:2024-02-28")?;
    app.wait_for("2024-02-28")?;
    app.press("role:combobox[Edition]")?;
    app.wait_for("label:Final")?;
    app.press("label:Final")?;
    app.press("role:switch[Signed]")?;

    let expected = BTreeMap::from([
        ("summary".into(), "A book".into()),
        ("pages".into(), "32".into()),
        ("rating".into(), "4".into()),
        ("published".into(), "2024-02-28".into()),
        ("edition".into(), "Final".into()),
        ("signed".into(), "true".into()),
    ]);
    assert_eq!(values.lock().unwrap().custom, expected);
    app.press("role:combobox[Edition]")?;
    app.wait_for("label:—")?;
    app.press("label:—")?;
    assert!(!values.lock().unwrap().custom.contains_key("edition"));
    Ok(())
}

#[test]
fn validate_names_each_bad_field() {
    let mut fields = custom_fields();
    fields[0].required = true;
    let values = FormValues {
        custom: BTreeMap::from([
            ("summary".into(), " ".into()),
            ("pages".into(), "NaN".into()),
            ("rating".into(), "2.5".into()),
            ("published".into(), "2023-02-29".into()),
            ("edition".into(), "Unlisted".into()),
        ]),
        ..Default::default()
    };
    let errors = validate(&fields, &values).unwrap_err();
    assert!(errors.iter().all(|(_, reason)| !reason.is_empty()));
    let keys = errors
        .iter()
        .map(|(key, _)| key.as_str())
        .collect::<Vec<_>>();
    assert_eq!(keys, ["summary", "pages", "rating", "published", "edition"]);
}

#[test]
fn validate_converts_good_values() {
    let mut fields = custom_fields();
    fields.push(builtin("volume", "Volume", "volume", 6));
    fields.push(builtin("display_name", "Display Name", "display_name", 7));
    fields.push(field("unused", "Unused", "text", 8));
    let values = FormValues {
        display_name: "A title".into(),
        custom: BTreeMap::from([
            ("summary".into(), " A note ".into()),
            ("pages".into(), "123.5".into()),
            ("rating".into(), "5".into()),
            ("published".into(), "2024-02-29".into()),
            ("edition".into(), "Draft".into()),
            ("signed".into(), "false".into()),
            ("volume".into(), "2".into()),
        ]),
        ..Default::default()
    };
    let inputs = validate(&fields, &values).unwrap();
    let actual = inputs
        .iter()
        .map(|input| {
            (
                input.key.as_str(),
                input.value.as_str(),
                input.data_type.as_deref().unwrap(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        actual,
        [
            ("summary", " A note ", "text"),
            ("pages", "123.5", "number"),
            ("rating", "5", "number"),
            ("published", "2024-02-29", "date"),
            ("edition", "Draft", "text"),
            ("signed", "false", "boolean"),
            ("volume", "2", "number"),
        ]
    );
}

#[test]
fn authors_are_added_and_removed_by_name() -> Result<(), String> {
    let (mut app, values) = mount_form(
        vec![builtin("authors", "Authors", "authors", 0)],
        FormValues::default(),
        None,
    );
    app.wait_for("label:Add authors")?;
    app.press("label:Add authors")?;
    app.wait_for("label:Toni Morrison")?;
    app.press("label:Toni Morrison")?;
    app.wait_for("label:Toni Morrison ×")?;
    assert_eq!(values.lock().unwrap().author_ids, [25]);
    app.type_text("label:Search or create author…", "Octavia Butler")?;
    app.wait_for("label:Create “Octavia Butler”")?;
    app.press("label:Create “Octavia Butler”")?;
    app.wait_for("label:Octavia Butler ×")?;
    assert_eq!(values.lock().unwrap().author_ids, [25, 38]);
    app.press_key("escape")?;
    app.wait_for_gone("label:Search or create author…", TIMEOUT)?;
    app.press("label:Toni Morrison ×")?;
    app.wait_for_gone("label:Toni Morrison ×", TIMEOUT)?;
    assert_eq!(values.lock().unwrap().author_ids, [38]);
    Ok(())
}

#[test]
fn cover_intent_follows_the_last_choice() -> Result<(), String> {
    let (mut app, values) = mount_form(
        vec![builtin("cover", "Cover", "cover", 0)],
        FormValues::default(),
        Some(7),
    );
    app.wait_for("label:Remove")?;
    assert!(matches!(values.lock().unwrap().cover, CoverIntent::Keep));

    app.press("label:Remove")?;
    app.wait_for("None")?;
    app.wait_for_gone("label:Remove", TIMEOUT)?;
    assert!(matches!(values.lock().unwrap().cover, CoverIntent::Remove));

    app.press("label:Replace")?;
    app.wait_for("label:Remove")?;
    assert!(
        values.lock().unwrap().cover
            == CoverIntent::Replace {
                bytes: STANDARD.decode(PIXEL).unwrap().into(),
                mime: "image/png".into(),
            }
    );

    app.press("label:Stage cover")?;
    assert!(
        matches!(values.lock().unwrap().cover, CoverIntent::Staged(ref token) if token == "prepared")
    );
    app.wait_for("label:Remove")?;
    app.press("label:Remove")?;
    app.wait_for_gone("label:Remove", TIMEOUT)?;
    assert!(matches!(values.lock().unwrap().cover, CoverIntent::Remove));
    Ok(())
}
