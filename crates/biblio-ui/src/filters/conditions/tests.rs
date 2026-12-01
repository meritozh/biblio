use super::*;
use crate::ui::testing::mount;
use nsh_testing::Headless;
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const TIMEOUT: Duration = Duration::from_secs(2);

type Changes = Arc<Mutex<Vec<Vec<FilterCondition>>>>;

fn condition(field: &str, op: &str) -> FilterCondition {
    FilterCondition {
        field: field.into(),
        op: op.into(),
        ..Default::default()
    }
}

fn source(items: &[(i64, &str)]) -> Fetch {
    let items: Vec<_> = items
        .iter()
        .map(|(id, name)| PickItem {
            id: *id,
            name: (*name).into(),
            color: None,
        })
        .collect();
    Rc::new(move |query, offset| {
        assert_eq!(offset, 0);
        let items = items
            .iter()
            .filter(|item| item.name.to_lowercase().contains(&query.to_lowercase()))
            .cloned()
            .collect();
        Box::pin(async move { Ok(PickPage { items, last: true }) })
    })
}

fn mount_editor(
    conditions: Vec<FilterCondition>,
    buffered: bool,
    custom_fields: &[(&str, &str)],
) -> (Headless, Changes, Arc<Mutex<usize>>) {
    let changes: Changes = Arc::default();
    let cancels = Arc::new(Mutex::new(0));
    let sent = changes.clone();
    let cancelled = cancels.clone();
    let custom_fields = custom_fields
        .iter()
        .map(|(key, label)| (key.to_string(), label.to_string()))
        .collect::<Vec<_>>();
    let app = mount(move || {
        let sent = sent.clone();
        let change = Rc::new(move |rows| sent.lock().unwrap().push(rows));
        let commit = if buffered {
            let cancelled = cancelled.clone();
            Commit::Buffered {
                apply: change,
                cancel: Rc::new(move || *cancelled.lock().unwrap() += 1),
            }
        } else {
            Commit::Immediate(change)
        };
        view()
            .w(px(460.))
            .mt(px(30.))
            .child(editor_with_sources(
                conditions.clone(),
                BTreeMap::from([((NameKind::Tag, 7), "Essay".into())]),
                custom_fields
                    .iter()
                    .map(|(key, label)| CustomField {
                        key: key.clone(),
                        label: label.clone(),
                    })
                    .collect(),
                commit,
                source(&[(25, "Toni Morrison"), (38, "Octavia Butler")]),
                source(&[(7, "Essay"), (8, "Fiction")]),
            ))
            .into_element()
    });
    (app, changes, cancels)
}

fn choose(app: &mut Headless, trigger: &str, option: &str) -> Result<(), String> {
    app.press(trigger)?;
    app.wait_for(option)?;
    app.press(option)
}

#[test]
fn editor_adds_and_clears_rows() -> Result<(), String> {
    let (mut app, changes, _) = mount_editor(vec![], false, &[]);
    let empty = "No filters yet. Add a condition to narrow the library.";
    app.wait_for(empty)?;
    assert!(!app.shows("Clear all"));
    app.press("Add condition")?;
    app.wait_for("Tags")?;
    app.wait_for("Is not empty")?;
    app.wait_for_gone(empty, TIMEOUT)?;
    app.wait_for("label:Remove condition")?;
    assert_eq!(
        *changes.lock().unwrap(),
        [vec![condition("tags", "not_empty")]]
    );
    app.press("Clear all")?;
    app.wait_for(empty)?;
    assert!(!app.shows("Clear all"));
    assert!(changes.lock().unwrap().last().unwrap().is_empty());
    Ok(())
}

#[test]
fn buffered_editor_sends_only_on_apply() -> Result<(), String> {
    let incoming = condition("progress", "not_empty");
    let (mut app, changes, cancels) = mount_editor(vec![incoming.clone()], true, &[]);
    app.wait_for("Progress")?;
    app.press("Add condition")?;
    app.wait_for("Tags")?;
    choose(&mut app, "label:Operator >> nth=1", "label:Includes")?;
    app.wait_for("Pick a tag…")?;
    assert!(changes.lock().unwrap().is_empty());
    app.press("Apply")?;
    assert_eq!(
        *changes.lock().unwrap(),
        [vec![incoming, condition("tags", "includes")]]
    );
    assert_eq!(*cancels.lock().unwrap(), 0);
    Ok(())
}

#[test]
fn cancel_restores_the_incoming_rows() -> Result<(), String> {
    let mut incoming = condition("progress", "contains");
    incoming.text = Some("read".into());
    let (mut app, changes, cancels) = mount_editor(vec![incoming.clone()], true, &[]);
    app.wait_for("Progress")?;
    app.press("Clear all")?;
    app.wait_for_gone("Progress", TIMEOUT)?;
    app.press("Cancel")?;
    app.wait_for("Progress")?;
    assert_eq!(*cancels.lock().unwrap(), 1);
    assert!(changes.lock().unwrap().is_empty());
    app.press("Apply")?;
    assert_eq!(*changes.lock().unwrap(), [vec![incoming]]);
    Ok(())
}

#[test]
fn immediate_editor_sends_every_edit() -> Result<(), String> {
    let initial = condition("progress", "contains");
    let (mut app, changes, _) = mount_editor(vec![initial.clone()], false, &[]);
    app.wait_for("label:Value")?;
    assert!(!app.shows("Apply"));
    assert!(!app.shows("Cancel"));
    assert!(changes.lock().unwrap().is_empty());
    app.type_text("label:Value", "ch")?;
    app.press("Add condition")?;
    app.wait_for("Tags")?;
    app.press("label:Remove condition >> nth=0")?;
    app.wait_for_gone("Progress", TIMEOUT)?;
    app.press("Clear all")?;
    let edited = |text: &str| FilterCondition {
        text: Some(text.into()),
        ..initial.clone()
    };
    let tag = condition("tags", "not_empty");
    assert_eq!(
        *changes.lock().unwrap(),
        [
            vec![edited("c")],
            vec![edited("ch")],
            vec![edited("ch"), tag.clone()],
            vec![tag],
            vec![],
        ]
    );
    Ok(())
}

#[test]
fn field_change_resets_operator_and_value() -> Result<(), String> {
    let original = FilterCondition {
        tag_id: Some(7),
        ..condition("tags", "excludes")
    };
    let second = condition("progress", "empty");
    let (mut app, changes, _) = mount_editor(vec![original, second.clone()], false, &[]);
    app.wait_for("Essay")?;
    choose(&mut app, "label:Field >> nth=0", "label:Favorite")?;
    app.wait_for("Favorited")?;
    app.wait_for_gone("Essay", TIMEOUT)?;
    let favorite = FilterCondition {
        value: Some(true.into()),
        ..condition("favorite", "is")
    };
    choose(&mut app, "label:Field >> nth=0", "label:Name length")?;
    app.type_text("label:Count", "-3")?;
    choose(&mut app, "label:Operator >> nth=0", "label:Shorter than")?;
    let length = |op, n| FilterCondition {
        n,
        ..condition("display_name", op)
    };
    assert_eq!(
        *changes.lock().unwrap(),
        [
            vec![favorite, second.clone()],
            vec![length("length_gte", None), second.clone()],
            vec![length("length_gte", Some(0)), second.clone()],
            vec![length("length_lt", Some(0)), second],
        ]
    );
    Ok(())
}

#[test]
fn tag_operator_change_converts_the_value() -> Result<(), String> {
    let original = FilterCondition {
        tag_id: Some(7),
        ..condition("tags", "includes")
    };
    let (mut app, changes, _) = mount_editor(vec![original], false, &[]);
    app.wait_for("Essay")?;
    choose(&mut app, "label:Operator", "label:Excludes")?;
    choose(&mut app, "label:Operator", "label:Includes any")?;
    choose(&mut app, "label:Tags", "label:Fiction")?;
    app.wait_for("Essay +1")?;
    app.press_key("escape")?;
    app.wait_for_gone("label:Fiction", TIMEOUT)?;
    choose(&mut app, "label:Operator", "label:Includes")?;
    choose(&mut app, "label:Operator", "label:Is empty")?;
    let as_single = |op| FilterCondition {
        tag_id: Some(7),
        ..condition("tags", op)
    };
    let as_many = |ids| FilterCondition {
        tag_ids: Some(ids),
        ..condition("tags", "includes_any")
    };
    assert_eq!(
        *changes.lock().unwrap(),
        [
            vec![as_single("excludes")],
            vec![as_many(vec![7])],
            vec![as_many(vec![7, 8])],
            vec![as_single("includes")],
            vec![condition("tags", "empty")],
        ]
    );
    Ok(())
}

#[test]
fn author_value_is_picked_by_name() -> Result<(), String> {
    let original = FilterCondition {
        author_id: Some(99),
        ..condition("authors", "includes")
    };
    let (mut app, changes, _) = mount_editor(vec![original], false, &[]);
    app.wait_for("#99")?;
    app.press("label:Author")?;
    app.wait_for("label:Octavia Butler")?;
    app.type_text("label:Search authors…", "morr")?;
    app.wait_for_gone("label:Octavia Butler", TIMEOUT)?;
    app.press("label:Toni Morrison")?;
    app.wait_for_gone("label:Search authors…", TIMEOUT)?;
    app.wait_for("Toni Morrison")?;
    assert_eq!(
        *changes.lock().unwrap(),
        [vec![FilterCondition {
            author_id: Some(25),
            ..condition("authors", "includes")
        }]]
    );
    Ok(())
}

#[test]
fn custom_field_needs_filterable_fields() -> Result<(), String> {
    let original = condition("tags", "not_empty");
    let (mut app, _, _) = mount_editor(vec![original.clone()], false, &[]);
    app.wait_for("Tags")?;
    app.press("label:Field")?;
    app.wait_for("label:Authors")?;
    assert!(!app.shows("Custom field"));
    drop(app);

    let (mut app, changes, _) = mount_editor(vec![original], false, &[("isbn", "ISBN")]);
    app.wait_for("Tags")?;
    choose(&mut app, "label:Field", "label:Custom field")?;
    choose(&mut app, "label:Custom field key", "label:ISBN")?;
    app.wait_for("ISBN")?;
    let custom = condition("custom", "is");
    assert_eq!(
        *changes.lock().unwrap(),
        [
            vec![custom.clone()],
            vec![FilterCondition {
                key: Some("isbn".into()),
                ..custom
            }],
        ]
    );
    Ok(())
}
