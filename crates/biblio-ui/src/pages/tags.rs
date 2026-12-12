//! The Tags page: virtualized tag table (create, rename, single/batch
//! merge, single/batch delete, clean unused, multi-select Filter Library);
//! a row click or "Filter Library" shows those tags' files in place.

use super::name_table::{self, CoreFuture, DeleteMode, Kind, Open, Row};
use crate::{
    components::tag_page_fetcher,
    model::filters::{Condition, Field, Op, make_id},
    ui::Icon,
};
use biblio_core::commands::tag::{
    tag_count, tag_create, tag_delete, tag_delete_many, tag_delete_unused, tag_list,
    tag_merge_many, tag_unused_count, tag_update,
};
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
    unused_count: |lib| Box::pin(tag_unused_count(lib)),
    delete_unused: |lib| Box::pin(async move { Ok(tag_delete_unused(lib).await?.deleted) }),
    create: |lib, name| Box::pin(async move { Ok(tag_create(lib, name, None).await?.id) }),
    rename: |lib, id, name| {
        Box::pin(async move { tag_update(lib, id, Some(name), None).await.map(|_| ()) })
    },
    merge: |lib, from_ids, to_id| {
        Box::pin(async move { Ok(tag_merge_many(lib, from_ids, to_id).await?.moved) })
    },
    picker_fetcher: tag_page_fetcher,
    delete_mode: DeleteMode::Unlink {
        delete_one: |lib, id| Box::pin(async move { tag_delete(lib, id).await.map(|_| ()) }),
        delete_many: |lib, ids| Box::pin(async move { tag_delete_many(lib, ids).await.map(|_| ()) }),
    },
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
