//! The Authors page: virtualized author table (create, rename, single/batch
//! merge, delete with merge-or-delete-files choice, clean unused, multi-select
//! Filter Library); a row click or "Filter Library" shows those authors' files.

use super::name_table::{self, CoreFuture, DeleteMode, Kind, Open, Row};
use crate::{
    components::author_page_fetcher,
    model::filters::{Condition, Field, Op, make_id},
    ui::Icon,
};
use biblio_core::commands::author::{
    author_count, author_create, author_delete_unused, author_list, author_merge_many,
    author_unused_count, author_update,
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
    unused_count: |lib| Box::pin(author_unused_count(lib)),
    delete_unused: |lib| Box::pin(async move { Ok(author_delete_unused(lib).await?.deleted) }),
    create: |lib, name| Box::pin(async move { Ok(author_create(lib, name).await?.id) }),
    rename: |lib, id, name| Box::pin(async move { author_update(lib, id, name).await.map(|_| ()) }),
    merge: |lib, from_ids, to_id| {
        Box::pin(async move { Ok(author_merge_many(lib, from_ids, to_id).await?.moved) })
    },
    picker_fetcher: author_page_fetcher,
    delete_mode: DeleteMode::AuthorChoice,
};

/// `authors includes N` for one author, `authors includes_any [..]` for a selection.
fn drill(target: &Open) -> (Vec<Condition>, String) {
    match target {
        Open::One(id) => (
            vec![Condition {
                author_id: Some(*id),
                ..Condition::bare(make_id(), Field::Authors, Op::Includes)
            }],
            format!("authors-filter::{id}::"),
        ),
        Open::Many(ids) => (
            vec![Condition {
                author_ids: ids.clone(),
                ..Condition::bare(make_id(), Field::Authors, Op::IncludesAny)
            }],
            format!(
                "authors-filter::::{}",
                ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
            ),
        ),
    }
}

/// The page.
pub fn page() -> AnyElement {
    name_table::route(KIND, "Authors", drill)
}
