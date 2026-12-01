//! Library sources shared by the tag and author pickers.

use crate::{
    app::run_service,
    ui::picker::{Create, Fetch, PickItem, PickPage},
};
use biblio_core::{
    Library,
    commands::{
        author::{author_create, author_list},
        tag::{tag_create, tag_list},
        validation::{validate_author_name, validate_tag_name},
    },
};
use std::rc::Rc;

const PAGE_SIZE: usize = 200;

/// Pages tags by name for a picker.
pub fn tags(db: Library) -> Fetch {
    Rc::new(move |query, offset| {
        let db = db.clone();
        Box::pin(async move {
            let rows = run_service(tag_list(
                db,
                None,
                Some(PAGE_SIZE as i64),
                Some(offset as i64),
                Some(query),
            ))
            .await
            .map_err(|err| err.to_string())??
            .tags;
            Ok(PickPage {
                last: rows.len() < PAGE_SIZE,
                items: rows
                    .into_iter()
                    .map(|row| PickItem {
                        id: row.id,
                        name: row.name,
                        color: row.color,
                    })
                    .collect(),
            })
        })
    })
}

/// Pages authors by name for a picker.
pub fn authors(db: Library) -> Fetch {
    Rc::new(move |query, offset| {
        let db = db.clone();
        Box::pin(async move {
            let rows = run_service(author_list(
                db,
                None,
                Some(PAGE_SIZE as i64),
                Some(offset as i64),
                Some(query),
            ))
            .await
            .map_err(|err| err.to_string())??
            .authors;
            Ok(PickPage {
                last: rows.len() < PAGE_SIZE,
                items: rows
                    .into_iter()
                    .map(|row| PickItem {
                        id: row.id,
                        name: row.name,
                        color: None,
                    })
                    .collect(),
            })
        })
    })
}

/// Creates a tag from a picker's query.
pub fn create_tag(db: Library) -> Create {
    Rc::new(move |query| {
        let db = db.clone();
        Box::pin(async move {
            let name = validate_tag_name(&query)?;
            let result = run_service(tag_create(db, query, None))
                .await
                .map_err(|err| err.to_string())??;
            Ok(PickItem {
                id: result.id,
                name,
                color: None,
            })
        })
    })
}

/// Creates an author from a picker's query.
pub fn create_author(db: Library) -> Create {
    Rc::new(move |query| {
        let db = db.clone();
        Box::pin(async move {
            let name = validate_author_name(&query)?;
            let result = run_service(author_create(db, query))
                .await
                .map_err(|err| err.to_string())??;
            Ok(PickItem {
                id: result.id,
                name,
                color: None,
            })
        })
    })
}

/// A searchable single-choice dictionary field for catalogue forms.
pub fn choose(
    app: crate::app::App,
    tags: bool,
    field_name: &'static str,
    picked: nsh_core::prelude::Signal<Option<i64>>,
) -> nsh_core::element::AnyElement {
    use crate::ui::{picker::*, *};
    use nsh_core::prelude::*;
    let open = signal(false);
    let names = signal(std::collections::BTreeMap::<i64, String>::new());
    let fetch = if tags {
        self::tags(app.db())
    } else {
        authors(app.db())
    };
    let fetch: Fetch = Rc::new(move |query, offset| {
        let page = fetch(query, offset);
        Box::pin(async move {
            let page = page.await?;
            names.update(|n| n.extend(page.items.iter().map(|i| (i.id, i.name.clone()))));
            Ok(page)
        })
    });
    let create = if tags {
        create_tag(app.db())
    } else {
        create_author(app.db())
    };
    let create: Create = Rc::new(move |query| {
        let result = create(query);
        Box::pin(async move {
            let item = result.await?;
            names.update(|n| {
                n.insert(item.id, item.name.clone());
            });
            Ok(item)
        })
    });
    let fetch = stored(fetch);
    let create = stored(create);
    let caption = move || {
        picked
            .get()
            .and_then(|id| names.with(|n| n.get(&id).cloned()))
            .unwrap_or_else(|| "Choose…".into())
    };
    popover(tool_trigger(field_name, None, caption), move || {
        let initial = std::cell::Cell::new(true);
        let id = signal_with(picked.get_untracked(), SignalEquals::Never);
        effect(move || {
            let id = id.get();
            if !initial.replace(false) {
                picked.set(id);
                open.set(false);
            }
        });
        picker(
            fetch.get(),
            Pick::One(id),
            Some(create.get()),
            Words {
                search: if tags {
                    "Search tags…"
                } else {
                    "Search authors…"
                },
                empty: "No names yet",
                no_match: "No matching names",
            },
        )
    })
    .open(move || Some(open.get()))
    .on_open_change(move |e: &nsh_base::PopoverEvent| {
        if let nsh_base::PopoverEvent::OpenChange(next, _) = e {
            open.set(*next)
        }
    })
    .into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_source_pages_by_name() -> Result<(), String> {
        let profile = tempfile::tempdir().unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let db = Library::open(profile.path().to_path_buf(), |_, _| {}).await?;
            let last_tag = tag_create(db.clone(), "Novel 200".into(), Some("#407080".into()))
                .await?
                .id;
            for index in (0..200).rev() {
                tag_create(db.clone(), format!("Novel {index:03}"), None).await?;
            }
            tag_create(db.clone(), "Archive".into(), None).await?;

            let fetch = tags(db);
            let first = fetch("novel".into(), 0).await?;
            assert_eq!(first.items.len(), 200);
            assert!(!first.last);
            assert_eq!(first.items[0].name, "Novel 000");
            assert_eq!(first.items[199].name, "Novel 199");

            let second = fetch("novel".into(), 200).await?;
            assert!(second.last);
            assert_eq!(second.items.len(), 1);
            assert_eq!(second.items[0].id, last_tag);
            assert_eq!(second.items[0].name, "Novel 200");
            assert_eq!(second.items[0].color.as_deref(), Some("#407080"));
            Ok(())
        })
    }

    #[test]
    fn author_source_creates_an_author() -> Result<(), String> {
        let profile = tempfile::tempdir().unwrap();
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let db = Library::open(profile.path().to_path_buf(), |_, _| {}).await?;
            let create = create_author(db.clone());
            let created = create("Cafe\u{301} Writer".into()).await?;
            assert_eq!(created.name, "Café Writer");
            assert_eq!(created.color, None);

            let fetch = authors(db);
            let page = fetch("Café".into(), 0).await?;
            assert!(page.last);
            assert_eq!(page.items.len(), 1);
            assert_eq!(page.items[0].name, "Café Writer");
            assert_eq!(page.items[0].id, created.id);
            Ok(())
        })
    }
}
