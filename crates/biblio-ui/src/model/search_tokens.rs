//! `searchTokens.ts`: the Photos-style field tokens of the Library search.
//!
//! Typing a field keyword (`author`, `tag`, `cache`…) surfaces
//! autocomplete; confirming a value produces a [`Condition`]. Anything left
//! in the input that no token consumed is free-text search.
//!
//! A value suggestion's condition has an empty id: the search bar gives it
//! a fresh one ([`super::filters::make_id`]) when it becomes a chip, so the
//! list of suggestions stays equal from one read to the next.

use super::filters::{
    Condition, ConditionValue, FAVORITE_OPTIONS, FILE_STATUS_OPTIONS, Field, Op,
    STORAGE_KIND_OPTIONS, field_label,
};
use biblio_core::commands::{Author, Tag};

/// The fields the search bar can turn into a token (`SearchFieldKey`).
pub const SEARCH_FIELDS: [Field; 7] = [
    Field::Authors,
    Field::Tags,
    Field::LocalCache,
    Field::FileStatus,
    Field::StorageKind,
    Field::Favorite,
    Field::Progress,
];

/// `FieldSuggestion`: a field keyword the user can drill into.
#[derive(Clone, PartialEq, Debug)]
pub struct FieldSuggestion {
    pub field: Field,
    pub label: &'static str,
    pub aliases: &'static [&'static str],
}

/// `ValueSuggestion`: a finished filter.
#[derive(Clone, PartialEq, Debug)]
pub struct ValueSuggestion {
    pub field: Field,
    pub label: String,
    pub condition: Condition,
}

/// `SearchSuggestion`: one row of the autocomplete list.
#[derive(Clone, PartialEq, Debug)]
pub enum SearchSuggestion {
    Field(FieldSuggestion),
    Value(ValueSuggestion),
}

impl SearchSuggestion {
    pub fn label(&self) -> &str {
        match self {
            Self::Field(f) => f.label,
            Self::Value(v) => &v.label,
        }
    }

    pub fn field(&self) -> Field {
        match self {
            Self::Field(f) => f.field,
            Self::Value(v) => v.field,
        }
    }

    /// The muted hint at the end of the row: a field's first alias, or what
    /// kind of value it is.
    pub fn hint(&self) -> Option<&'static str> {
        match self {
            Self::Field(f) => f.aliases.first().copied(),
            Self::Value(v) => match v.field {
                Field::Tags => Some("Tag"),
                Field::Authors => Some("Author"),
                Field::Favorite => Some("Favorite"),
                Field::LocalCache => Some("Cache"),
                Field::FileStatus => Some("Status"),
                Field::StorageKind => Some("Storage"),
                _ => None,
            },
        }
    }
}

/// `FIELD_CATALOG`.
fn field_catalog() -> [FieldSuggestion; 7] {
    let entry = |field, label, aliases| FieldSuggestion {
        field,
        label,
        aliases,
    };
    [
        entry(
            Field::Authors,
            field_label(Field::Authors),
            &["author", "authors", "by"],
        ),
        entry(Field::Tags, field_label(Field::Tags), &["tag", "tags"]),
        entry(Field::LocalCache, "Cached", &["cache", "cached"]),
        entry(
            Field::FileStatus,
            field_label(Field::FileStatus),
            &["status"],
        ),
        entry(
            Field::StorageKind,
            field_label(Field::StorageKind),
            &["storage", "store"],
        ),
        entry(
            Field::Favorite,
            field_label(Field::Favorite),
            &["favorite", "favourite", "fav", "star"],
        ),
        entry(Field::Progress, field_label(Field::Progress), &["progress"]),
    ]
}

fn normalize(text: &str) -> String {
    text.trim().to_lowercase()
}

/// `suggestFields`: the field keywords `query` matches; all of them for an
/// empty query.
pub fn suggest_fields(query: &str) -> Vec<FieldSuggestion> {
    let q = normalize(query);
    field_catalog()
        .into_iter()
        .filter(|f| {
            q.is_empty()
                || f.label.to_lowercase().starts_with(&q)
                || f.aliases.iter().any(|a| a.contains(q.as_str()))
        })
        .collect()
}

/// `CONCRETE_FIELDS`: the fields whose values free text can match
/// directly.
const CONCRETE_FIELDS: [Field; 6] = [
    Field::Tags,
    Field::Authors,
    Field::Favorite,
    Field::LocalCache,
    Field::FileStatus,
    Field::StorageKind,
];

/// How many matching values per concrete field appear ahead of field
/// drill-in rows in free-text mode, keeping field rows visible when many
/// tags or authors match a keyword.
const MIXED_FIELD_HEAD: usize = 8;

/// Default row cap for [`suggest_search_list`].
const MIXED_DEFAULT_LIMIT: usize = 12;

/// A page of autocomplete suggestions and whether more matches remain.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct SuggestionPage {
    pub rows: Vec<SearchSuggestion>,
    pub has_more: bool,
}

/// `suggestSearchList`: the free-text autocomplete. Concrete values (a tag,
/// an author, Favorited, …) come first so Arrow+Enter applies a finished
/// filter; field rows are the drill-in when the query only matches a
/// keyword. At most 12 rows.
pub fn suggest_search_list(query: &str, tags: &[Tag], authors: &[Author]) -> Vec<SearchSuggestion> {
    suggest_search_list_page(query, tags, authors, MIXED_DEFAULT_LIMIT).rows
}

/// Paginated free-text autocomplete: surfaces up to [`MIXED_FIELD_HEAD`]
/// concrete hits per field ahead of matching field drill-in rows, followed
/// by any remaining concrete matches.
pub fn suggest_search_list_page(
    query: &str,
    tags: &[Tag],
    authors: &[Author],
    limit: usize,
) -> SuggestionPage {
    if normalize(query).is_empty() {
        let (rows, has_more) = slice_iter(
            suggest_fields(query)
                .into_iter()
                .map(SearchSuggestion::Field),
            0,
            Some(limit),
        );
        return SuggestionPage { rows, has_more };
    }

    let cap = limit.saturating_add(1);
    let mut rows = Vec::new();

    for &field in &CONCRETE_FIELDS {
        if rows.len() >= cap {
            break;
        }
        let take = MIXED_FIELD_HEAD.min(cap - rows.len());
        let (head, _) = field_values_slice(field, query, tags, authors, 0, Some(take));
        rows.extend(head.into_iter().map(SearchSuggestion::Value));
    }

    if rows.len() < cap {
        let remaining = cap - rows.len();
        rows.extend(
            suggest_fields(query)
                .into_iter()
                .map(SearchSuggestion::Field)
                .take(remaining),
        );
    }

    for &field in &CONCRETE_FIELDS {
        if rows.len() >= cap {
            break;
        }
        let remaining = cap - rows.len();
        let (tail, _) =
            field_values_slice(field, query, tags, authors, MIXED_FIELD_HEAD, Some(remaining));
        rows.extend(tail.into_iter().map(SearchSuggestion::Value));
    }

    let has_more = rows.len() > limit;
    rows.truncate(limit);
    SuggestionPage { rows, has_more }
}

/// `matchFieldKeyword`: the field whose alias or label is exactly `query`.
pub fn match_field_keyword(query: &str) -> Option<FieldSuggestion> {
    let q = normalize(query);
    if q.is_empty() {
        return None;
    }
    field_catalog()
        .into_iter()
        .find(|f| f.aliases.contains(&q.as_str()) || f.label.to_lowercase() == q)
}

fn value(field: Field, label: impl Into<String>, condition: Condition) -> ValueSuggestion {
    ValueSuggestion {
        field,
        label: label.into(),
        condition,
    }
}

/// Slices `iter` starting at `offset`, returning at most `limit` items and
/// whether any additional items exist beyond `limit`.
fn slice_iter<T>(
    iter: impl Iterator<Item = T>,
    offset: usize,
    limit: Option<usize>,
) -> (Vec<T>, bool) {
    let skipped = iter.skip(offset);
    match limit {
        Some(max) => {
            let mut items: Vec<T> = skipped.take(max.saturating_add(1)).collect();
            let has_more = items.len() > max;
            items.truncate(max);
            (items, has_more)
        }
        None => (skipped.collect(), false),
    }
}

fn field_values_slice(
    field: Field,
    query: &str,
    tags: &[Tag],
    authors: &[Author],
    offset: usize,
    limit: Option<usize>,
) -> (Vec<ValueSuggestion>, bool) {
    let q = normalize(query);
    let hit = |label: &str| q.is_empty() || label.to_lowercase().contains(q.as_str());
    match field {
        Field::Authors => slice_iter(
            authors.iter().filter(|a| hit(&a.name)).map(|a| {
                let condition = Condition {
                    author_id: Some(a.id),
                    ..Condition::bare("", Field::Authors, Op::Includes)
                };
                value(field, a.name.clone(), condition)
            }),
            offset,
            limit,
        ),
        Field::Tags => slice_iter(
            tags.iter().filter(|t| hit(&t.name)).map(|t| {
                let condition = Condition {
                    tag_id: Some(t.id),
                    ..Condition::bare("", Field::Tags, Op::Includes)
                };
                value(field, t.name.clone(), condition)
            }),
            offset,
            limit,
        ),
        Field::LocalCache => slice_iter(
            [("Cached", Op::NotEmpty), ("Not cached", Op::Empty)]
                .into_iter()
                .filter(|(label, _)| hit(label))
                .map(|(label, op)| value(field, label, Condition::bare("", field, op))),
            offset,
            limit,
        ),
        Field::FileStatus | Field::StorageKind => {
            let options: &[(&str, &str)] = if field == Field::FileStatus {
                &FILE_STATUS_OPTIONS
            } else {
                &STORAGE_KIND_OPTIONS
            };
            slice_iter(
                options
                    .iter()
                    .filter(|(v, label)| hit(label) || v.contains(q.as_str()))
                    .map(|(v, label)| {
                        let condition = Condition {
                            value: Some(ConditionValue::Text((*v).to_owned())),
                            ..Condition::bare("", field, Op::Is)
                        };
                        value(field, *label, condition)
                    }),
                offset,
                limit,
            )
        }
        Field::Favorite => slice_iter(
            FAVORITE_OPTIONS
                .iter()
                .filter(|(_, label)| hit(label))
                .map(|(v, label)| {
                    let condition = Condition {
                        value: Some(ConditionValue::Bool(*v)),
                        ..Condition::bare("", field, Op::Is)
                    };
                    value(field, *label, condition)
                }),
            offset,
            limit,
        ),
        Field::Progress => slice_iter(
            progress_contains_condition(query).into_iter().map(|condition| {
                value(
                    field,
                    format!("Progress contains “{}”", query.trim()),
                    condition,
                )
            }),
            offset,
            limit,
        ),
        Field::DisplayName | Field::Custom => (Vec::new(), false),
    }
}

/// `suggestFieldValues`: the values of `field` that `query` matches (all of
/// them for an empty query, except progress, which needs text).
pub fn suggest_field_values(
    field: Field,
    query: &str,
    tags: &[Tag],
    authors: &[Author],
) -> Vec<ValueSuggestion> {
    field_values_slice(field, query, tags, authors, 0, None).0
}

/// Paginated `suggestFieldValues`: up to `limit` matching values of `field`,
/// with `has_more` indicating whether additional matches exist.
pub fn suggest_field_values_page(
    field: Field,
    query: &str,
    tags: &[Tag],
    authors: &[Author],
    limit: usize,
) -> SuggestionPage {
    let (values, has_more) = field_values_slice(field, query, tags, authors, 0, Some(limit));
    SuggestionPage {
        rows: values.into_iter().map(SearchSuggestion::Value).collect(),
        has_more,
    }
}

/// `progressContainsCondition`: `progress contains <text>` for the typed
/// text, or `None` when it is blank.
pub fn progress_contains_condition(text: &str) -> Option<Condition> {
    let trimmed = text.trim();
    (!trimmed.is_empty()).then(|| Condition {
        text: Some(trimmed.to_owned()),
        ..Condition::bare("", Field::Progress, Op::Contains)
    })
}

/// `isSearchField`.
pub fn is_search_field(field: Field) -> bool {
    SEARCH_FIELDS.contains(&field)
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn tags() -> Vec<Tag> {
        [(1, "sci-fi"), (2, "romance")]
            .into_iter()
            .map(|(id, name)| Tag {
                id,
                name: name.into(),
                color: None,
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .collect()
    }

    pub(crate) fn authors() -> Vec<Author> {
        [(10, "村上春树"), (11, "卡尔维诺")]
            .into_iter()
            .map(|(id, name)| Author {
                id,
                name: name.into(),
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .collect()
    }

    fn fields(found: Vec<FieldSuggestion>) -> Vec<Field> {
        found.into_iter().map(|f| f.field).collect()
    }

    // searchTokens.test.ts: "suggests fields from aliases"
    #[test]
    fn suggests_fields_from_aliases() {
        assert!(fields(suggest_fields("tag")).contains(&Field::Tags));
        assert!(fields(suggest_fields("cache")).contains(&Field::LocalCache));
        assert!(fields(suggest_fields("fav")).contains(&Field::Favorite));
        assert_eq!(suggest_fields("  ").len(), 7);
    }

    // "matches exact field keywords"
    #[test]
    fn matches_exact_field_keywords() {
        assert_eq!(
            match_field_keyword("author").map(|f| f.field),
            Some(Field::Authors)
        );
        assert_eq!(
            match_field_keyword("TAG").map(|f| f.field),
            Some(Field::Tags)
        );
        assert_eq!(match_field_keyword("hello"), None);
    }

    // "lists a concrete tag value ahead of the field drill-in"
    #[test]
    fn lists_a_concrete_tag_value_ahead_of_the_field_drill_in() {
        let hits = suggest_search_list("sci", &tags(), &authors());
        match &hits[0] {
            SearchSuggestion::Value(v) => {
                assert_eq!(v.field, Field::Tags);
                assert_eq!(v.label, "sci-fi");
            }
            other => panic!("expected a value first, got {other:?}"),
        }
        assert!(
            suggest_search_list("", &tags(), &authors())
                .iter()
                .all(|s| matches!(s, SearchSuggestion::Field(_)))
        );
    }

    // "suggests author and tag values"
    #[test]
    fn suggests_author_and_tag_values() {
        let author_hits = suggest_field_values(Field::Authors, "村上", &tags(), &authors());
        assert_eq!(author_hits.len(), 1);
        let c = &author_hits[0].condition;
        assert_eq!(
            (c.field, c.op, c.author_id),
            (Field::Authors, Op::Includes, Some(10))
        );

        let tag_hits = suggest_field_values(Field::Tags, "sci", &tags(), &authors());
        let c = &tag_hits[0].condition;
        assert_eq!(
            (c.field, c.op, c.tag_id),
            (Field::Tags, Op::Includes, Some(1))
        );
    }

    // "suggests cache and favorite enums"
    #[test]
    fn suggests_cache_and_favorite_enums() {
        let cache = suggest_field_values(Field::LocalCache, "", &[], &[]);
        let labels: Vec<&str> = cache.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels, ["Cached", "Not cached"]);

        let fav = suggest_field_values(Field::Favorite, "fav", &[], &[]);
        let c = &fav[0].condition;
        assert_eq!(
            (c.field, c.op, c.value.clone()),
            (Field::Favorite, Op::Is, Some(ConditionValue::Bool(true)))
        );
    }

    #[test]
    fn progress_needs_text_and_status_matches_its_value() {
        assert!(suggest_field_values(Field::Progress, "  ", &[], &[]).is_empty());
        let progress = suggest_field_values(Field::Progress, " 完结 ", &[], &[]);
        assert_eq!(progress[0].label, "Progress contains “完结”");
        assert_eq!(progress[0].condition.text.as_deref(), Some("完结"));

        let status = suggest_field_values(Field::FileStatus, "miss", &[], &[]);
        assert_eq!(status.len(), 1);
        assert_eq!(
            status[0].condition.value,
            Some(ConditionValue::Text("missing".into()))
        );
        assert!(is_search_field(Field::Progress));
        assert!(!is_search_field(Field::DisplayName));
    }

    fn many_tags(count: usize) -> Vec<Tag> {
        (1..=count)
            .map(|n| Tag {
                id: n as i64,
                name: format!("Tag {n:03}"),
                color: None,
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .collect()
    }

    fn many_authors(count: usize) -> Vec<Author> {
        (1..=count)
            .map(|n| Author {
                id: n as i64,
                name: format!("Author {n:03}"),
                created_at: "2026-01-01T00:00:00Z".into(),
            })
            .collect()
    }

    #[test]
    fn suggest_field_values_returns_all_matching_tags_and_authors() {
        let tags = many_tags(25);
        let authors = many_authors(25);

        let tag_hits = suggest_field_values(Field::Tags, "", &tags, &authors);
        assert_eq!(tag_hits.len(), 25);
        assert_eq!(tag_hits[24].label, "Tag 025");

        let author_hits = suggest_field_values(Field::Authors, "", &tags, &authors);
        assert_eq!(author_hits.len(), 25);
        assert_eq!(author_hits[24].label, "Author 025");
    }

    #[test]
    fn suggest_field_values_page_paginates_and_tracks_has_more() {
        let tags = many_tags(25);

        let first = suggest_field_values_page(Field::Tags, "", &tags, &[], 10);
        assert_eq!(first.rows.len(), 10);
        assert!(first.has_more);
        assert_eq!(first.rows[0].label(), "Tag 001");
        assert_eq!(first.rows[9].label(), "Tag 010");

        let exact = suggest_field_values_page(Field::Tags, "", &tags, &[], 25);
        assert_eq!(exact.rows.len(), 25);
        assert!(!exact.has_more);

        let over = suggest_field_values_page(Field::Tags, "", &tags, &[], 50);
        assert_eq!(over.rows.len(), 25);
        assert!(!over.has_more);
    }

    #[test]
    fn suggest_search_list_page_keeps_field_row_ahead_of_tail_tags() {
        let tags = many_tags(15);

        let page1 = suggest_search_list_page("tag", &tags, &[], 10);
        assert_eq!(page1.rows.len(), 10);
        assert!(page1.has_more);
        assert!(
            page1.rows[..8]
                .iter()
                .all(|r| matches!(r, SearchSuggestion::Value(_)))
        );
        assert!(matches!(
            &page1.rows[8],
            SearchSuggestion::Field(f) if f.field == Field::Tags
        ));
        assert_eq!(page1.rows[9].label(), "Tag 009");

        let page2 = suggest_search_list_page("tag", &tags, &[], 20);
        assert!(!page2.has_more);
        assert_eq!(page2.rows.len(), 16);
        assert_eq!(page2.rows.last().unwrap().label(), "Tag 015");
    }
}
