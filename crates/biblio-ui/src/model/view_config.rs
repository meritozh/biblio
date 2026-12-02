//! `src/lib/categoryViewConfig.ts`: the per-category view defaults stored
//! as `categories.view_config` JSON, plus the sort and view-mode option
//! lists the file list header and the categories page show.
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
    /// The "Open with" override `cache_open` resolves: a macOS app name or
    /// bundle id, a Windows `.exe` path, or a Linux command.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub open_app: Option<String>,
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
        open_app: map
            .get("open_app")
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

/// `serializeViewConfig`: the minimal blob, or `None` when everything is
/// at its default so the column stays NULL.
pub fn serialize_view_config(config: &CategoryViewConfig) -> Option<String> {
    let trimmed = CategoryViewConfig {
        view_mode: config.view_mode.filter(|m| *m != ViewMode::Flat),
        sort: config
            .sort
            .clone()
            .filter(|s| s.by != SortKey::Name || s.desc),
        conditions: config.conditions.clone().filter(|c| !c.is_empty()),
        open_app: config
            .open_app
            .as_deref()
            .map(str::trim)
            .filter(|a| !a.is_empty())
            .map(str::to_owned),
    };
    if trimmed == CategoryViewConfig::default() {
        return None;
    }
    serde_json::to_string(&trimmed).ok()
}

/// `resolveViewConfig`: the category's overrides over the defaults; `None`
/// gives the defaults.
pub fn resolve_view_config(category: Option<&Category>) -> ResolvedViewConfig {
    let overrides = parse_view_config(category.and_then(|c| c.view_config.as_deref()));
    let defaults = ResolvedViewConfig::default();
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

/// `SORT_OPTIONS` of `routes/categories.tsx`: `(value, label)`.
pub const CATEGORY_SORT_OPTIONS: [(SortKey, &str); 3] = [
    (SortKey::Name, "Name"),
    (SortKey::Created, "Date added"),
    (SortKey::Updated, "Date updated"),
];

/// `VIEW_MODE_OPTIONS` of `routes/categories.tsx`: `(value, label)`.
pub const CATEGORY_VIEW_MODE_OPTIONS: [(ViewMode, &str); 3] = [
    (ViewMode::Flat, "All files"),
    (ViewMode::Author, "By author"),
    (ViewMode::NamePrefix, "By series"),
];

/// `summarizeViewConfig` (`routes/categories.tsx`): the View defaults
/// column, e.g. `By author · Name ↑ · 2 filters`, or `—`.
pub fn summarize_view_config(category: &Category) -> String {
    let cfg = parse_view_config(category.view_config.as_deref());
    let mut parts = Vec::new();
    if let Some(mode) = cfg.view_mode.filter(|m| *m != ViewMode::Flat) {
        let label = CATEGORY_VIEW_MODE_OPTIONS
            .iter()
            .find(|(v, _)| *v == mode)
            .map(|(_, l)| (*l).to_owned())
            .unwrap_or_else(|| mode.as_str().to_owned());
        parts.push(label);
    }
    if let Some(sort) = &cfg.sort {
        let label = CATEGORY_SORT_OPTIONS
            .iter()
            .find(|(v, _)| *v == sort.by)
            .map(|(_, l)| (*l).to_owned())
            .unwrap_or_else(|| sort.by.as_string());
        parts.push(format!("{label}{}", if sort.desc { " ↓" } else { " ↑" }));
    }
    if let Some(conditions) = cfg.conditions.as_ref().filter(|c| !c.is_empty()) {
        let n = conditions.len();
        parts.push(format!("{n} filter{}", if n == 1 { "" } else { "s" }));
    }
    if parts.is_empty() {
        "—".into()
    } else {
        parts.join(" · ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::filters::{ConditionValue, Field, Op};

    fn category(view_config: Option<&str>) -> Category {
        Category {
            id: 1,
            name: "Novels".into(),
            description: None,
            icon: None,
            is_default: false,
            folder_name: None,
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
    fn serializes_only_non_default_fields() {
        assert_eq!(serialize_view_config(&CategoryViewConfig::default()), None);
        let all_default = CategoryViewConfig {
            view_mode: Some(ViewMode::Flat),
            sort: Some(ViewSort {
                by: SortKey::Name,
                desc: false,
            }),
            conditions: Some(vec![]),
            open_app: Some("  ".into()),
        };
        assert_eq!(serialize_view_config(&all_default), None);

        let config = CategoryViewConfig {
            view_mode: Some(ViewMode::NamePrefix),
            sort: Some(ViewSort {
                by: SortKey::Updated,
                desc: false,
            }),
            conditions: Some(vec![Condition::bare("c1", Field::LocalCache, Op::Empty)]),
            open_app: Some(" iA Writer ".into()),
        };
        let json = serialize_view_config(&config).unwrap();
        assert_eq!(
            json,
            r#"{"view_mode":"name_prefix","sort":{"by":"updated","desc":false},"conditions":[{"id":"c1","field":"local_cache","op":"empty"}],"open_app":"iA Writer"}"#
        );
        let back = parse_view_config(Some(&json));
        assert_eq!(back.open_app.as_deref(), Some("iA Writer"));
        assert_eq!(back.conditions.unwrap()[0].id, "c1");
    }

    #[test]
    fn summarizes_the_view_defaults_column() {
        assert_eq!(summarize_view_config(&category(None)), "—");
        let c = category(Some(
            r#"{"view_mode":"name_prefix","sort":{"by":"created","desc":true},
               "conditions":[{"id":"a","field":"local_cache","op":"empty"}]}"#,
        ));
        assert_eq!(
            summarize_view_config(&c),
            "By series · Date added ↓ · 1 filter"
        );
        let c = category(Some(r#"{"sort":{"by":"field:mood","desc":false}}"#));
        assert_eq!(summarize_view_config(&c), "field:mood ↑");
    }
}
