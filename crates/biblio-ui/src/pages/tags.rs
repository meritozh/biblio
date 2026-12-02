//! The Tags page: v0.10.0's `routes/tags.tsx`. Without a target it is the
//! virtualized tag table (create, rename, delete, multi-select); a row
//! click or "Filter Library" shows those tags' files in place, as the
//! route's `?tag=N` / `?tags=[..]` search params did.

use super::name_table::{self, CoreFuture, Kind, Open, Row};
use crate::{
    model::filters::{Condition, Field, Op, make_id},
    ui::Icon,
};
use biblio_core::commands::tag::{tag_count, tag_create, tag_delete, tag_list, tag_update};
use nsh_core::prelude::*;

const KIND: Kind = Kind {
    title: "Tags",
    one: "tag",
    many: "tags",
    icon: Icon::Tag,
    add_label: "Add Tag",
    create_title: "Create Tag",
    placeholder: "Tag name",
    empty_message: "No tags yet.",
    search_placeholder: "Search tags…",
    search_label: "Search tags",
    delete_title: "Delete Tag",
    delete_description: |name| {
        format!(
            "Are you sure you want to delete \"{name}\"? It will be removed from any files \
             currently using it."
        )
    },
    selectable: true,
    list: |lib, limit, offset, query| -> CoreFuture<Vec<Row>> {
        Box::pin(async move {
            let page = tag_list(lib, Some(true), Some(limit), Some(offset), query).await?;
            Ok(page
                .tags
                .into_iter()
                .map(|t| Row {
                    id: t.id,
                    name: t.name,
                    usage_count: t.usage_count,
                })
                .collect())
        })
    },
    count: |lib, query| Box::pin(tag_count(lib, query)),
    create: |lib, name| Box::pin(async move { Ok(tag_create(lib, name, None).await?.id) }),
    rename: |lib, id, name| {
        Box::pin(async move { tag_update(lib, id, Some(name), None).await.map(|_| ()) })
    },
    delete: |lib, id| Box::pin(async move { tag_delete(lib, id).await.map(|_| ()) }),
};

/// The conditions and view key of a target: `tags includes N` for one
/// tag, `tags includes_any [..]` for a selection.
fn drill(target: &Open) -> (Vec<Condition>, String) {
    match target {
        Open::One(id) => (
            vec![Condition {
                tag_id: Some(*id),
                ..Condition::bare(make_id(), Field::Tags, Op::Includes)
            }],
            format!("tags-filter::{id}::"),
        ),
        Open::Many(ids) => (
            vec![Condition {
                tag_ids: ids.clone(),
                ..Condition::bare(make_id(), Field::Tags, Op::IncludesAny)
            }],
            format!(
                "tags-filter::::{}",
                ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
            ),
        ),
    }
}

/// The page.
pub fn page() -> AnyElement {
    name_table::route(KIND, "Tags", drill)
}
