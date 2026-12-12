//! `src/lib/categoryViewConfig.ts`: the per-category view defaults stored
//! as `categories.view_config` JSON, plus the sort and view-mode option
//! lists the file list header shows.
//!
//! Every field of the blob is optional. A reader ignores what it does not
//! understand instead of failing the row.

use super::filters::{Condition, parse_conditions};
use super::types::{CategoryViewMode, SortKey, ViewMode};
use biblio_core::commands::Category;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// `{ by, desc }` of `CategoryViewConfig.sort`.
#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct ViewSort {
    pub by: SortKey,
    pub desc: bool,
}

/// `CategoryViewConfig`: the stored blob. `None` falls back to the default.
#[derive(Clone, PartialEq, Debug, Default, Serialize)]
pub struct CategoryViewConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view_mode: Option<CategoryViewMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sort: Option<ViewSort>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub conditions: Option<Vec<Condition>>,
}

/// `ResolvedViewConfig`: every field filled in.
#[derive(Clone, PartialEq, Debug)]
pub struct ResolvedViewConfig {
    pub view_mode: CategoryViewMode,
    pub sort_by: SortKey,
    pub sort_desc: bool,
    pub conditions: Vec<Condition>,
}

impl Default for ResolvedViewConfig {
    /// `HARDCODED_DEFAULTS`.
    fn default() -> Self {
        Self {
            view_mode: ViewMode::Flat,
            sort_by: SortKey::Name,
            sort_desc: false,
            conditions: Vec::new(),
        }
    }
}

/// `parseViewConfig`: reads the blob, tolerating malformed input. Missing,
/// unparsable or non-object JSON reads as `{}`; a field of the wrong shape
/// reads as unset, and a condition that is not one is skipped.
pub fn parse_view_config(raw: Option<&str>) -> CategoryViewConfig {
    let Some(raw) = raw.filter(|r| !r.is_empty()) else {
        return CategoryViewConfig::default();
    };
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(raw) else {
        return CategoryViewConfig::default();
    };
    CategoryViewConfig {
        view_mode: map
            .get("view_mode")
            .and_then(|v| ViewMode::deserialize(v).ok()),
        sort: map.get("sort").and_then(|v| ViewSort::deserialize(v).ok()),
        conditions: map
            .get("conditions")
            .filter(|v| v.is_array())
            .map(parse_conditions),
    }
}

/// The blob that remembers `config`, every field written out so a later
/// change of the category's code-defined view leaves it as it is.
pub fn remembered_view_config(config: &CategoryViewConfig) -> String {
    serde_json::to_string(config).unwrap_or_default()
}

/// The code-defined view of a category (`Spec::view`); the hard-coded
/// defaults for a part it gets wrong.
fn spec_view(category: Option<&Category>) -> ResolvedViewConfig {
    let defaults = ResolvedViewConfig::default();
    let Some(spec) = category.map(|c| biblio_core::category::for_slug(&c.schema_slug)) else {
        return defaults;
    };
    ResolvedViewConfig {
        view_mode: ViewMode::deserialize(Value::from(spec.view.mode)).unwrap_or(defaults.view_mode),
        sort_by: SortKey::parse(spec.view.sort_by).unwrap_or(defaults.sort_by),
        sort_desc: spec.view.sort_desc,
        conditions: defaults.conditions,
    }
}

/// `resolveViewConfig`: the category's remembered view over its
/// code-defined one; `None` gives the defaults.
pub fn resolve_view_config(category: Option<&Category>) -> ResolvedViewConfig {
    let overrides = parse_view_config(category.and_then(|c| c.view_config.as_deref()));
    let defaults = spec_view(category);
    ResolvedViewConfig {
        view_mode: overrides.view_mode.unwrap_or(defaults.view_mode),
        sort_by: overrides
            .sort
            .as_ref()
            .map(|s| s.by.clone())
            .unwrap_or(defaults.sort_by),
        sort_desc: overrides
            .sort
            .as_ref()
            .map(|s| s.desc)
            .unwrap_or(defaults.sort_desc),
        conditions: overrides.conditions.unwrap_or(defaults.conditions),
    }
}

/// `resolveViewConfigById`: looks the category up in `categories`, then
/// resolves.
pub fn resolve_view_config_by_id(
    category_id: Option<i64>,
    categories: &[Category],
) -> ResolvedViewConfig {
    let category = category_id.and_then(|id| categories.iter().find(|c| c.id == id));
    resolve_view_config(category)
}

/// `SORT_OPTIONS` of `FileListHeader.tsx`: `(value, label)`.
pub const SORT_OPTIONS: [(SortKey, &str); 3] = [
    (SortKey::Name, "Name"),
    (SortKey::Created, "Date added"),
    (SortKey::Updated, "Last updated"),
];

/// `VIEW_MODE_OPTIONS` of `FileListHeader.tsx`: `(value, label)`.
pub const VIEW_MODE_OPTIONS: [(ViewMode, &str); 3] = [
    (ViewMode::Flat, "All"),
    (ViewMode::Author, "By author"),
    (ViewMode::NamePrefix, "By series"),
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::filters::{ConditionValue, Field, Op};

    fn category(view_config: Option<&str>) -> Category {
        Category {
            id: 1,
            name: "Novels".into(),
            schema_slug: "novel".into(),
            view_config: view_config.map(str::to_owned),
            created_at: String::new(),
        }
    }

    #[test]
    fn malformed_blobs_read_as_empty() {
        assert_eq!(parse_view_config(None), CategoryViewConfig::default());
        assert_eq!(parse_view_config(Some("")), CategoryViewConfig::default());
        assert_eq!(
            parse_view_config(Some("{nope")),
            CategoryViewConfig::default()
        );
        assert_eq!(
            parse_view_config(Some("[1]")),
            CategoryViewConfig::default()
        );
        assert_eq!(
            parse_view_config(Some("null")),
            CategoryViewConfig::default()
        );
    }

    #[test]
    fn resolves_overrides_over_defaults() {
        assert_eq!(resolve_view_config(None), ResolvedViewConfig::default());
        let c = category(Some(
            r#"{"view_mode":"author","sort":{"by":"field:rating","desc":true},
               "conditions":[{"id":"c1","field":"favorite","op":"is","value":true}],
               "future_key":1}"#,
        ));
        let r = resolve_view_config(Some(&c));
        assert_eq!(r.view_mode, ViewMode::Author);
        assert_eq!(r.sort_by, SortKey::Field("rating".into()));
        assert!(r.sort_desc);
        assert_eq!(r.conditions.len(), 1);
        assert_eq!(r.conditions[0].value, Some(ConditionValue::Bool(true)));

        let r = resolve_view_config_by_id(Some(2), &[c]);
        assert_eq!(r, ResolvedViewConfig::default());
    }

    #[test]
    fn remembers_every_field_and_reads_it_back() {
        let all_default = CategoryViewConfig {
            view_mode: Some(ViewMode::Flat),
            sort: Some(ViewSort {
                by: SortKey::Name,
                desc: false,
            }),
            conditions: Some(vec![]),
        };
        assert_eq!(
            remembered_view_config(&all_default),
            r#"{"view_mode":"flat","sort":{"by":"name","desc":false},"conditions":[]}"#
        );

        let config = CategoryViewConfig {
            view_mode: Some(ViewMode::NamePrefix),
            sort: Some(ViewSort {
                by: SortKey::Updated,
                desc: false,
            }),
            conditions: Some(vec![Condition::bare("c1", Field::LocalCache, Op::Empty)]),
        };
        let json = remembered_view_config(&config);
        assert_eq!(
            json,
            r#"{"view_mode":"name_prefix","sort":{"by":"updated","desc":false},"conditions":[{"id":"c1","field":"local_cache","op":"empty"}]}"#
        );
        let back = parse_view_config(Some(&json));
        assert_eq!(back.conditions.unwrap()[0].id, "c1");
    }

    #[test]
    fn falls_back_to_the_categorys_code_defined_view() {
        let r = resolve_view_config(Some(&category(None)));
        assert_eq!(r, ResolvedViewConfig::default());
        let r = resolve_view_config(Some(&category(Some(r#"{"view_mode":"author"}"#))));
        assert_eq!(r.view_mode, ViewMode::Author);
        assert_eq!(r.sort_by, SortKey::Name);
    }
}
