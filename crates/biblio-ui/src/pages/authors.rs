//! The Authors page: v0.10.0's `routes/authors.tsx`, the Tags table over
//! authors without multi-select. A row click shows the author's files in
//! place, as the route's `?author=N` search param did.

use super::name_table::{self, CoreFuture, Kind, Open, Row};
use crate::{
    model::filters::{Condition, Field, Op, make_id},
    ui::Icon,
};
use biblio_core::commands::author::{
    author_count, author_create, author_delete, author_list, author_update,
};
use nsh_core::prelude::*;

const KIND: Kind = Kind {
    title: "Authors",
    one: "author",
    many: "authors",
    icon: Icon::User,
    add_label: "Add Author",
    create_title: "Create Author",
    placeholder: "Author name",
    empty_message: "No authors yet.",
    search_placeholder: "Search authors…",
    search_label: "Search authors",
    delete_title: "Delete Author",
    delete_description: |name| {
        format!(
            "Are you sure you want to delete \"{name}\"? They will be removed from any files \
             currently crediting them."
        )
    },
    selectable: false,
    list: |lib, limit, offset, query| -> CoreFuture<Vec<Row>> {
        Box::pin(async move {
            let page = author_list(lib, Some(true), Some(limit), Some(offset), query).await?;
            Ok(page
                .authors
                .into_iter()
                .map(|a| Row {
                    id: a.id,
                    name: a.name,
                    usage_count: a.usage_count,
                })
                .collect())
        })
    },
    count: |lib, query| Box::pin(author_count(lib, query)),
    create: |lib, name| Box::pin(async move { Ok(author_create(lib, name).await?.id) }),
    rename: |lib, id, name| Box::pin(async move { author_update(lib, id, name).await.map(|_| ()) }),
    delete: |lib, id| Box::pin(async move { author_delete(lib, id).await.map(|_| ()) }),
};

/// `authors includes N`; the page has no multi-select.
fn drill(target: &Open) -> (Vec<Condition>, String) {
    let id = match target {
        Open::One(id) => *id,
        Open::Many(ids) => ids.first().copied().unwrap_or_default(),
    };
    (
        vec![Condition {
            author_id: Some(id),
            ..Condition::bare(make_id(), Field::Authors, Op::Includes)
        }],
        format!("authors-filter::{id}"),
    )
}

/// The page.
pub fn page() -> AnyElement {
    name_table::route(KIND, "Authors", drill)
}
