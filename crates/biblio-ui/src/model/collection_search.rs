//! `src/lib/collectionSearch.ts`: narrows the collection cards to a
//! search query.

use super::types::FileEntry;
use biblio_core::commands::file::collections::Collection;
use std::collections::HashMap;

fn matches_query(value: Option<&str>, query: &str) -> bool {
    value.is_some_and(|v| v.to_lowercase().contains(query))
}

/// `filterCollectionsForQuery`: keeps the collections whose title, or a
/// cached member's display name, path or original path, contains the
/// trimmed query (case-insensitively). An empty query keeps everything;
/// `None` stays `None`.
pub fn filter_collections_for_query(
    collections: Option<&[Collection]>,
    raw_query: &str,
    by_id: &HashMap<i64, FileEntry>,
) -> Option<Vec<Collection>> {
    let collections = collections?;
    let query = raw_query.trim().to_lowercase();
    if query.is_empty() {
        return Some(collections.to_vec());
    }
    Some(
        collections
            .iter()
            .filter(|collection| {
                if matches_query(Some(&collection.title), &query) {
                    return true;
                }
                collection.file_ids.iter().any(|id| {
                    by_id.get(id).is_some_and(|file| {
                        matches_query(Some(&file.display_name), &query)
                            || matches_query(Some(&file.path), &query)
                            || matches_query(file.original_path.as_deref(), &query)
                    })
                })
            })
            .cloned()
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_collection() -> Collection {
        Collection {
            mode: "name_prefix".into(),
            key: "series".into(),
            title: "Visible Series".into(),
            file_ids: vec![1, 2],
            cover_file_id: Some(1),
            schema_slug: "comic".into(),
        }
    }

    fn file(id: i64, display_name: &str) -> FileEntry {
        FileEntry {
            id,
            path: format!("/library/{display_name}.zip"),
            display_name: display_name.into(),
            category_id: Some(1),
            file_status: "available".into(),
            in_storage: true,
            ..FileEntry::default()
        }
    }

    fn keys(result: Option<Vec<Collection>>) -> Vec<String> {
        result.unwrap().into_iter().map(|c| c.key).collect()
    }

    #[test]
    fn keeps_a_collection_when_the_query_matches_a_member_file_title() {
        let by_id = HashMap::from([
            (1, file(1, "Ordinary Volume 1")),
            (2, file(2, "Hidden Needle Volume 2")),
        ]);
        assert_eq!(
            keys(filter_collections_for_query(
                Some(&[base_collection()]),
                "needle",
                &by_id
            )),
            ["series"]
        );
    }

    #[test]
    fn keeps_a_collection_when_the_query_matches_the_collection_title() {
        assert_eq!(
            keys(filter_collections_for_query(
                Some(&[base_collection()]),
                "visible",
                &HashMap::new()
            )),
            ["series"]
        );
    }

    #[test]
    fn drops_collections_whose_title_and_hydrated_members_do_not_match() {
        let by_id = HashMap::from([
            (1, file(1, "Ordinary Volume 1")),
            (2, file(2, "Ordinary Volume 2")),
        ]);
        assert!(
            keys(filter_collections_for_query(
                Some(&[base_collection()]),
                "needle",
                &by_id
            ))
            .is_empty()
        );
    }

    #[test]
    fn passes_through_without_a_query_or_collections() {
        assert!(filter_collections_for_query(None, "x", &HashMap::new()).is_none());
        assert_eq!(
            keys(filter_collections_for_query(
                Some(&[base_collection()]),
                "  ",
                &HashMap::new()
            )),
            ["series"]
        );
    }
}
