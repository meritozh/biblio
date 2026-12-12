//! `src/lib/filters.ts`: the filter conditions of the filter editor, their
//! client-side evaluation, chip labels, and (from `src/stores/index.ts`)
//! their serialization into the backend's `FilterCondition`.
//!
//! A [`Condition`] is the TS discriminated union flattened into one struct:
//! `field` and `op` pick which value fields mean anything, and the builders
//! ([`new_condition`], [`with_field`], [`with_op`]) keep the others empty.
//! Its JSON is the TS object's JSON (`id`, `field`, `op`, `n`, `tagId`,
//! `tagIds`, `authorId`, `text`, `value`, `key`), which is what stored
//! `view_config` blobs and view keys hold. [`to_filter_condition`] turns it
//! into the wire shape `file_list` / `file_search` / `file_lucky` take.

use super::types::{FileEntry, HasName};
use biblio_core::commands::file::FilterCondition;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// `Field`: what a condition tests.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Field {
    Authors,
    Tags,
    Progress,
    DisplayName,
    FileStatus,
    StorageKind,
    LocalCache,
    Favorite,
    Custom,
}

/// Every field, in the order of TS's `FIELD_LABELS` (the editor's field
/// dropdown order).
pub const FIELDS: [Field; 9] = [
    Field::Authors,
    Field::Tags,
    Field::Progress,
    Field::DisplayName,
    Field::FileStatus,
    Field::StorageKind,
    Field::LocalCache,
    Field::Favorite,
    Field::Custom,
];

impl Field {
    /// The wire string (`display_name`, `file_status`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Field::Authors => "authors",
            Field::Tags => "tags",
            Field::Progress => "progress",
            Field::DisplayName => "display_name",
            Field::FileStatus => "file_status",
            Field::StorageKind => "storage_kind",
            Field::LocalCache => "local_cache",
            Field::Favorite => "favorite",
            Field::Custom => "custom",
        }
    }

    /// `FIELD_LABELS[field]`.
    pub fn label(self) -> &'static str {
        field_label(self)
    }
}

/// `Op`: how a condition tests its field.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Empty,
    NotEmpty,
    CountGte,
    CountLt,
    LengthGte,
    LengthLt,
    Includes,
    Excludes,
    IncludesAny,
    ExcludesAny,
    Contains,
    Is,
}

impl Op {
    /// The wire string (`not_empty`, `count_gte`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Op::Empty => "empty",
            Op::NotEmpty => "not_empty",
            Op::CountGte => "count_gte",
            Op::CountLt => "count_lt",
            Op::LengthGte => "length_gte",
            Op::LengthLt => "length_lt",
            Op::Includes => "includes",
            Op::Excludes => "excludes",
            Op::IncludesAny => "includes_any",
            Op::ExcludesAny => "excludes_any",
            Op::Contains => "contains",
            Op::Is => "is",
        }
    }

    /// `OP_LABELS[op]`.
    pub fn label(self) -> &'static str {
        op_label(self)
    }
}

/// The `value` of `file_status is`, `storage_kind is` (strings) and
/// `favorite is` (a boolean).
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ConditionValue {
    Bool(bool),
    Text(String),
}

impl ConditionValue {
    /// The string value, for `file_status` and `storage_kind`.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            ConditionValue::Text(s) => Some(s),
            ConditionValue::Bool(_) => None,
        }
    }

    /// The boolean value, for `favorite`.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ConditionValue::Bool(b) => Some(*b),
            ConditionValue::Text(_) => None,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            ConditionValue::Bool(b) => Value::Bool(*b),
            ConditionValue::Text(s) => Value::String(s.clone()),
        }
    }
}

impl std::fmt::Display for ConditionValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConditionValue::Bool(b) => write!(f, "{b}"),
            ConditionValue::Text(s) => f.write_str(s),
        }
    }
}

/// `Condition`: one row of the filter editor. Value fields are optional so
/// a half-built row is a no-op until the user picks a value.
#[derive(Clone, PartialEq, Debug)]
pub struct Condition {
    pub id: String,
    pub field: Field,
    pub op: Op,
    /// `count_gte` / `count_lt` / `length_gte` / `length_lt`.
    pub n: Option<i64>,
    /// `tags includes` / `tags excludes` (TS `tagId`).
    pub tag_id: Option<i64>,
    /// `tags includes_any` / `tags excludes_any` (TS `tagIds`); empty is a
    /// no-op.
    pub tag_ids: Vec<i64>,
    /// `authors includes` (TS `authorId`).
    pub author_id: Option<i64>,
    /// `authors includes_any` (`authorIds`); empty is a no-op.
    pub author_ids: Vec<i64>,
    /// `progress contains`, and `custom` `is` / `contains`.
    pub text: Option<String>,
    /// `file_status is`, `storage_kind is`, `favorite is`.
    pub value: Option<ConditionValue>,
    /// `custom`: the schema field key.
    pub key: Option<String>,
}

impl Condition {
    /// A condition with no value fields set.
    pub fn bare(id: impl Into<String>, field: Field, op: Op) -> Self {
        Self {
            id: id.into(),
            field,
            op,
            n: None,
            tag_id: None,
            tag_ids: Vec::new(),
            author_id: None,
            author_ids: Vec::new(),
            text: None,
            value: None,
            key: None,
        }
    }

    fn carries_tag_ids(&self) -> bool {
        self.field == Field::Tags && matches!(self.op, Op::IncludesAny | Op::ExcludesAny)
    }

    fn carries_author_ids(&self) -> bool {
        self.field == Field::Authors && self.op == Op::IncludesAny
    }
}

/// The TS object's JSON shape.
#[derive(Serialize, Deserialize)]
struct ConditionJson {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    field: Field,
    op: Op,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    n: Option<i64>,
    #[serde(
        rename = "tagId",
        alias = "tag_id",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    tag_id: Option<i64>,
    #[serde(
        rename = "tagIds",
        alias = "tag_ids",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    tag_ids: Option<Vec<i64>>,
    #[serde(
        rename = "authorId",
        alias = "author_id",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    author_id: Option<i64>,
    #[serde(
        rename = "authorIds",
        alias = "author_ids",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    author_ids: Option<Vec<i64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    value: Option<ConditionValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<String>,
}

impl Serialize for Condition {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        ConditionJson {
            id: Some(self.id.clone()),
            field: self.field,
            op: self.op,
            n: self.n,
            tag_id: self.tag_id,
            tag_ids: self.carries_tag_ids().then(|| self.tag_ids.clone()),
            author_id: self.author_id,
            author_ids: self.carries_author_ids().then(|| self.author_ids.clone()),
            text: self.text.clone(),
            value: self.value.clone(),
            key: self.key.clone(),
        }
        .serialize(s)
    }
}

impl<'de> Deserialize<'de> for Condition {
    /// Rejects a `field` / `op` pair the union does not have; a missing
    /// `id` gets a fresh one.
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let j = ConditionJson::deserialize(d)?;
        if !ops_by_field(j.field).contains(&j.op) {
            return Err(serde::de::Error::custom(format!(
                "{} has no op {}",
                j.field.as_str(),
                j.op.as_str()
            )));
        }
        Ok(Condition {
            id: j.id.unwrap_or_else(make_id),
            field: j.field,
            op: j.op,
            n: j.n,
            tag_id: j.tag_id,
            tag_ids: j.tag_ids.unwrap_or_default(),
            author_id: j.author_id,
            author_ids: j.author_ids.unwrap_or_default(),
            text: j.text,
            value: j.value,
            key: j.key,
        })
    }
}

/// Reads a JSON array of conditions, skipping entries that are not a
/// condition, so one bad row in a stored config does not drop the rest.
pub fn parse_conditions(value: &Value) -> Vec<Condition> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| Condition::deserialize(item).ok())
                .collect()
        })
        .unwrap_or_default()
}

// ── Catalog ─────────────────────────────────────────────────────────────

/// `FIELD_LABELS`.
pub fn field_label(field: Field) -> &'static str {
    match field {
        Field::Authors => "Authors",
        Field::Tags => "Tags",
        Field::Progress => "Progress",
        Field::DisplayName => "Name",
        Field::FileStatus => "Status",
        Field::StorageKind => "Storage",
        Field::LocalCache => "Cached",
        Field::Favorite => "Favorite",
        Field::Custom => "Custom field",
    }
}

/// `OP_LABELS`.
pub fn op_label(op: Op) -> &'static str {
    match op {
        Op::Empty => "is empty",
        Op::NotEmpty => "is not empty",
        Op::CountGte => "has at least",
        Op::CountLt => "has fewer than",
        Op::LengthGte => "length ≥",
        Op::LengthLt => "length <",
        Op::Includes => "includes",
        Op::Excludes => "excludes",
        Op::IncludesAny => "any of",
        Op::ExcludesAny => "none of",
        Op::Contains => "contains",
        Op::Is => "is",
    }
}

/// `OPS_BY_FIELD`.
pub fn ops_by_field(field: Field) -> &'static [Op] {
    match field {
        Field::Authors => &[
            Op::Empty,
            Op::NotEmpty,
            Op::CountGte,
            Op::CountLt,
            Op::Includes,
            Op::IncludesAny,
        ],
        Field::Tags => &[
            Op::Empty,
            Op::NotEmpty,
            Op::CountGte,
            Op::CountLt,
            Op::Includes,
            Op::Excludes,
            Op::IncludesAny,
            Op::ExcludesAny,
        ],
        Field::Progress => &[Op::Empty, Op::NotEmpty, Op::Contains],
        Field::DisplayName => &[Op::LengthGte, Op::LengthLt],
        Field::FileStatus | Field::StorageKind | Field::Favorite => &[Op::Is],
        Field::LocalCache => &[Op::Empty, Op::NotEmpty],
        Field::Custom => &[Op::Is, Op::Contains, Op::Empty, Op::NotEmpty],
    }
}

/// `FILE_STATUS_OPTIONS`: `(value, label)`.
pub const FILE_STATUS_OPTIONS: [(&str, &str); 3] = [
    ("available", "Available"),
    ("missing", "Missing"),
    ("moved", "Moved"),
];

/// `STORAGE_KIND_OPTIONS`: `(value, label)`.
pub const STORAGE_KIND_OPTIONS: [(&str, &str); 2] = [("local", "Local"), ("remote", "Remote")];

/// `FAVORITE_OPTIONS`: `(value, label)`.
pub const FAVORITE_OPTIONS: [(bool, &str); 2] = [(true, "Favorited"), (false, "Not favorited")];

// ── Builders ────────────────────────────────────────────────────────────

/// `makeId`: a fresh condition id. The per-launch prefix keeps new ids
/// apart from persisted ones (`c1`, `c2`, ...) restored from a prior run.
pub fn make_id() -> String {
    static PREFIX: OnceLock<String> = OnceLock::new();
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let prefix = PREFIX.get_or_init(|| {
        let ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        format!("c{}", to_base36(ms))
    });
    format!("{prefix}-{}", COUNTER.fetch_add(1, Ordering::Relaxed))
}

fn to_base36(mut n: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    if n == 0 {
        return "0".into();
    }
    let mut out = Vec::new();
    while n > 0 {
        out.push(DIGITS[(n % 36) as usize]);
        n /= 36;
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

/// `newCondition`: a fresh condition with the field's default op.
pub fn new_condition(field: Field) -> Condition {
    let id = make_id();
    match field {
        Field::Authors | Field::Tags | Field::Progress | Field::LocalCache => {
            Condition::bare(id, field, Op::NotEmpty)
        }
        Field::DisplayName => Condition::bare(id, field, Op::LengthGte),
        Field::FileStatus | Field::StorageKind | Field::Custom => {
            Condition::bare(id, field, Op::Is)
        }
        Field::Favorite => Condition {
            value: Some(ConditionValue::Bool(true)),
            ..Condition::bare(id, field, Op::Is)
        },
    }
}

/// `withField`: the field's defaults, keeping the id.
pub fn with_field(c: &Condition, field: Field) -> Condition {
    Condition {
        id: c.id.clone(),
        ..new_condition(field)
    }
}

/// `withOp`: replaces the op and keeps the value when the new op takes the
/// same shape (`count_gte` ↔ `count_lt` keep `n`; `includes` ↔
/// `includes_any` convert between `tag_id` and `tag_ids`). An op the field
/// does not have returns the condition unchanged.
pub fn with_op(c: &Condition, op: Op) -> Condition {
    if !ops_by_field(c.field).contains(&op) {
        return c.clone();
    }
    let bare = Condition::bare(c.id.clone(), c.field, op);
    match c.field {
        Field::Authors => match op {
            Op::CountGte | Op::CountLt => Condition { n: c.n, ..bare },
            Op::Includes => {
                let author_id = if c.carries_author_ids() {
                    c.author_ids.first().copied()
                } else {
                    c.author_id
                };
                Condition { author_id, ..bare }
            }
            Op::IncludesAny => {
                let author_ids = if c.carries_author_ids() {
                    c.author_ids.clone()
                } else {
                    c.author_id.into_iter().collect()
                };
                Condition { author_ids, ..bare }
            }
            _ => bare,
        },
        Field::Tags => match op {
            Op::CountGte | Op::CountLt => Condition { n: c.n, ..bare },
            Op::Includes | Op::Excludes => {
                // Demote from the array form: keep the first id.
                let tag_id = if c.carries_tag_ids() {
                    c.tag_ids.first().copied()
                } else {
                    c.tag_id
                };
                Condition { tag_id, ..bare }
            }
            Op::IncludesAny | Op::ExcludesAny => {
                // Promote the single-tag form into an array.
                let tag_ids = if c.carries_tag_ids() {
                    c.tag_ids.clone()
                } else {
                    c.tag_id.into_iter().collect()
                };
                Condition { tag_ids, ..bare }
            }
            _ => bare,
        },
        Field::Progress => match op {
            Op::Contains => Condition {
                text: c.text.clone(),
                ..bare
            },
            _ => bare,
        },
        Field::DisplayName => Condition { n: c.n, ..bare },
        Field::FileStatus | Field::StorageKind | Field::Favorite => Condition {
            value: c.value.clone(),
            ..bare
        },
        Field::LocalCache => bare,
        Field::Custom => Condition {
            key: c.key.clone(),
            text: c.text.clone(),
            ..bare
        },
    }
}

// ── Evaluation ──────────────────────────────────────────────────────────

fn match_authors(c: &Condition, file: &FileEntry) -> bool {
    let n = file.authors.len() as i64;
    match c.op {
        Op::Empty => n == 0,
        Op::NotEmpty => n > 0,
        Op::CountGte => c.n.is_none_or(|want| n >= want),
        Op::CountLt => c.n.is_none_or(|want| n < want),
        Op::Includes => c
            .author_id
            .is_none_or(|id| file.authors.iter().any(|a| a.id == id)),
        Op::IncludesAny => {
            c.author_ids.is_empty() || file.authors.iter().any(|a| c.author_ids.contains(&a.id))
        }
        _ => false,
    }
}

fn match_tags(c: &Condition, file: &FileEntry) -> bool {
    let tags = &file.tags;
    let has = |id: i64| tags.iter().any(|t| t.id == id);
    match c.op {
        Op::Empty => tags.is_empty(),
        Op::NotEmpty => !tags.is_empty(),
        Op::CountGte => c.n.is_none_or(|want| tags.len() as i64 >= want),
        Op::CountLt => c.n.is_none_or(|want| (tags.len() as i64) < want),
        Op::Includes => c.tag_id.is_none_or(has),
        Op::Excludes => c.tag_id.is_none_or(|id| !has(id)),
        Op::IncludesAny => c.tag_ids.is_empty() || tags.iter().any(|t| c.tag_ids.contains(&t.id)),
        Op::ExcludesAny => c.tag_ids.is_empty() || !tags.iter().any(|t| c.tag_ids.contains(&t.id)),
        _ => false,
    }
}

fn match_progress(c: &Condition, file: &FileEntry) -> bool {
    let p = file.progress.as_deref().unwrap_or("").trim();
    match c.op {
        Op::Empty => p.is_empty(),
        Op::NotEmpty => !p.is_empty(),
        Op::Contains => match c.text.as_deref() {
            None | Some("") => true,
            Some(text) => p.to_lowercase().contains(&text.to_lowercase()),
        },
        _ => false,
    }
}

fn match_display_name(c: &Condition, file: &FileEntry) -> bool {
    // JS string length: UTF-16 code units.
    let len = file.display_name.encode_utf16().count() as i64;
    match c.op {
        Op::LengthGte => c.n.is_none_or(|want| len >= want),
        Op::LengthLt => c.n.is_none_or(|want| len < want),
        _ => false,
    }
}

fn match_local_cache(c: &Condition, file: &FileEntry) -> bool {
    let cached = file
        .local_cache_path
        .as_deref()
        .is_some_and(|p| !p.is_empty());
    match c.op {
        Op::Empty => !cached,
        Op::NotEmpty => cached,
        _ => false,
    }
}

fn match_custom(c: &Condition, file: &FileEntry) -> bool {
    // List rows carry no metadata; the server is authoritative there.
    let Some(metadata) = &file.metadata else {
        return true;
    };
    let Some(key) = c.key.as_deref().filter(|k| !k.is_empty()) else {
        return true;
    };
    let entry = metadata.iter().find(|m| m.key == key);
    match c.op {
        Op::Empty => entry.is_none(),
        Op::NotEmpty => entry.is_some(),
        Op::Is => match &c.text {
            None => true,
            Some(text) => entry.is_some_and(|e| &e.value == text),
        },
        Op::Contains => match c.text.as_deref() {
            None | Some("") => true,
            Some(text) => entry
                .map(|e| e.value.to_lowercase())
                .unwrap_or_default()
                .contains(&text.to_lowercase()),
        },
        _ => false,
    }
}

/// `matches`: whether `file` passes `c`. A missing value matches.
pub fn matches(c: &Condition, file: &FileEntry) -> bool {
    match c.field {
        Field::Authors => match_authors(c, file),
        Field::Tags => match_tags(c, file),
        Field::Progress => match_progress(c, file),
        Field::DisplayName => match_display_name(c, file),
        Field::FileStatus => match &c.value {
            None => true,
            Some(v) => v.as_str() == Some(file.file_status.as_str()),
        },
        Field::StorageKind => match &c.value {
            None => true,
            Some(v) => v.as_str() == Some(file.storage_kind.as_deref().unwrap_or("local")),
        },
        Field::LocalCache => match_local_cache(c, file),
        Field::Favorite => match &c.value {
            None => true,
            Some(v) => v.as_bool() == Some(file.is_favorite),
        },
        Field::Custom => match_custom(c, file),
    }
}

/// `applyConditions`: the files that pass every condition.
pub fn apply_conditions<'a>(
    files: &'a [FileEntry],
    conditions: &[Condition],
) -> Vec<&'a FileEntry> {
    files
        .iter()
        .filter(|f| conditions.iter().all(|c| matches(c, f)))
        .collect()
}

// ── Chip rendering ──────────────────────────────────────────────────────

fn n_or_ellipsis(n: Option<i64>) -> String {
    n.map(|n| n.to_string()).unwrap_or_else(|| "…".into())
}

/// `formatTagSet` / `formatAuthorSet`: up to two names, then `+N more`; empty is `…`.
fn format_id_set<T: HasName>(ids: &[i64], by_id: &HashMap<i64, T>) -> String {
    if ids.is_empty() {
        return "…".into();
    }
    let names: Vec<String> = ids
        .iter()
        .map(|id| {
            by_id
                .get(id)
                .map(|t| t.name().to_owned())
                .unwrap_or_else(|| format!("#{id}"))
        })
        .collect();
    if names.len() <= 2 {
        return names.join(", ");
    }
    format!("{} +{} more", names[..2].join(", "), names.len() - 2)
}

/// `describeCondition`: the one-line chip text. Pass an empty
/// `authors_by_id` when no author table is at hand; names fall back to
/// `…`.
pub fn describe_condition<T: HasName, A: HasName>(
    c: &Condition,
    tags_by_id: &HashMap<i64, T>,
    authors_by_id: &HashMap<i64, A>,
) -> String {
    let f = c.field.label();
    match c.field {
        Field::Authors => match c.op {
            Op::Empty => format!("{f} is empty"),
            Op::NotEmpty => format!("{f} not empty"),
            Op::CountGte => format!("{f} ≥ {}", n_or_ellipsis(c.n)),
            Op::CountLt => format!("{f} < {}", n_or_ellipsis(c.n)),
            Op::IncludesAny => format!("{f} any of {}", format_id_set(&c.author_ids, authors_by_id)),
            _ => {
                let name = c
                    .author_id
                    .and_then(|id| authors_by_id.get(&id))
                    .map(|a| a.name().to_owned());
                format!("{f} includes {}", name.as_deref().unwrap_or("…"))
            }
        },
        Field::Tags => {
            let tag_name = || {
                c.tag_id
                    .and_then(|id| tags_by_id.get(&id))
                    .map(|t| t.name().to_owned())
                    .unwrap_or_else(|| "…".into())
            };
            match c.op {
                Op::Empty => format!("{f} is empty"),
                Op::NotEmpty => format!("{f} not empty"),
                Op::CountGte => format!("{f} ≥ {}", n_or_ellipsis(c.n)),
                Op::CountLt => format!("{f} < {}", n_or_ellipsis(c.n)),
                Op::Includes => format!("{f} includes {}", tag_name()),
                Op::Excludes => format!("{f} excludes {}", tag_name()),
                Op::IncludesAny => format!("{f} any of {}", format_id_set(&c.tag_ids, tags_by_id)),
                _ => format!("{f} none of {}", format_id_set(&c.tag_ids, tags_by_id)),
            }
        }
        Field::Progress => match c.op {
            Op::Empty => format!("{f} is empty"),
            Op::NotEmpty => format!("{f} not empty"),
            _ => match c.text.as_deref().filter(|t| !t.is_empty()) {
                Some(text) => format!("{f} contains \"{text}\""),
                None => format!("{f} contains …"),
            },
        },
        Field::DisplayName => match c.op {
            Op::LengthLt => format!("{f} length < {}", n_or_ellipsis(c.n)),
            _ => format!("{f} length ≥ {}", n_or_ellipsis(c.n)),
        },
        Field::FileStatus | Field::StorageKind => match &c.value {
            Some(v) => format!("{f}: {v}"),
            None => format!("{f}: …"),
        },
        Field::LocalCache => match c.op {
            Op::Empty => "Not cached locally".into(),
            _ => "Cached locally".into(),
        },
        Field::Favorite => {
            if c.value == Some(ConditionValue::Bool(false)) {
                "Not favorited".into()
            } else {
                "Favorites only".into()
            }
        }
        Field::Custom => {
            let f = c.key.as_deref().unwrap_or(f);
            let text = c.text.as_deref().filter(|t| !t.is_empty());
            match c.op {
                Op::Empty => format!("{f} is empty"),
                Op::NotEmpty => format!("{f} not empty"),
                Op::Is => match text {
                    Some(text) => format!("{f} is \"{text}\""),
                    None => format!("{f} is …"),
                },
                _ => match text {
                    Some(text) => format!("{f} contains \"{text}\""),
                    None => format!("{f} contains …"),
                },
            }
        }
    }
}

// ── Wire format (`src/stores/index.ts::serializeConditions`) ────────────

/// One condition in the backend's `FilterCondition` shape: the id is
/// dropped and only the value the `(field, op)` pair reads is sent.
pub fn to_filter_condition(c: &Condition) -> FilterCondition {
    let base = FilterCondition {
        field: c.field.as_str().to_owned(),
        op: c.op.as_str().to_owned(),
        ..FilterCondition::default()
    };
    match (c.field, c.op) {
        (Field::Tags | Field::Authors, Op::CountGte | Op::CountLt)
        | (Field::DisplayName, Op::LengthGte | Op::LengthLt) => FilterCondition { n: c.n, ..base },
        (Field::Tags, Op::Includes | Op::Excludes) => FilterCondition {
            tag_id: c.tag_id,
            ..base
        },
        (Field::Tags, Op::IncludesAny | Op::ExcludesAny) => FilterCondition {
            tag_ids: Some(c.tag_ids.clone()),
            ..base
        },
        (Field::Authors, Op::Includes) => FilterCondition {
            author_id: c.author_id,
            ..base
        },
        (Field::Authors, Op::IncludesAny) => FilterCondition {
            author_ids: Some(c.author_ids.clone()),
            ..base
        },
        (Field::Progress, Op::Contains) => FilterCondition {
            text: c.text.clone(),
            ..base
        },
        (Field::FileStatus | Field::StorageKind | Field::Favorite, Op::Is) => FilterCondition {
            value: c.value.as_ref().map(ConditionValue::to_json),
            ..base
        },
        (Field::Custom, _) => FilterCondition {
            key: c.key.clone(),
            text: c.text.clone(),
            ..base
        },
        _ => base,
    }
}

/// `serializeConditions` as `fetchFiles` calls it: `None` for no
/// conditions, so the command receives no filter at all.
pub fn serialize_conditions(conditions: &[Condition]) -> Option<Vec<FilterCondition>> {
    if conditions.is_empty() {
        None
    } else {
        Some(conditions.iter().map(to_filter_condition).collect())
    }
}

/// `JSON.stringify(conditions)`: the conditions part of a view key.
pub fn conditions_key(conditions: &[Condition]) -> String {
    serde_json::to_string(conditions).unwrap_or_else(|_| "[]".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use biblio_core::commands::{Author, Metadata, Tag};
    use serde_json::json;

    fn file(id: i64, is_favorite: bool) -> FileEntry {
        FileEntry {
            id,
            path: format!("/library/{id}.txt"),
            display_name: format!("File {id}"),
            category_id: Some(1),
            file_status: "available".into(),
            in_storage: true,
            is_favorite,
            created_at: "2026-01-01T00:00:00Z".into(),
            updated_at: "2026-01-01T00:00:00Z".into(),
            ..FileEntry::default()
        }
    }

    fn tag(id: i64, name: &str) -> Tag {
        Tag {
            id,
            name: name.into(),
            color: None,
            created_at: String::new(),
        }
    }

    fn no_names() -> HashMap<i64, Tag> {
        HashMap::new()
    }

    fn no_authors() -> HashMap<i64, Author> {
        HashMap::new()
    }

    fn ids(files: Vec<&FileEntry>) -> Vec<i64> {
        files.into_iter().map(|f| f.id).collect()
    }

    fn favorite(value: bool) -> Condition {
        Condition {
            value: Some(ConditionValue::Bool(value)),
            ..Condition::bare("favorite", Field::Favorite, Op::Is)
        }
    }

    // favoriteFilters.test.ts
    #[test]
    fn creates_a_default_condition_for_favorited_files() {
        let c = new_condition(Field::Favorite);
        assert_eq!((c.field, c.op), (Field::Favorite, Op::Is));
        assert_eq!(c.value, Some(ConditionValue::Bool(true)));
    }

    #[test]
    fn matches_favorite_and_non_favorite_rows_client_side() {
        let files = [file(1, true), file(2, false)];
        assert_eq!(ids(apply_conditions(&files, &[favorite(true)])), [1]);
        assert_eq!(ids(apply_conditions(&files, &[favorite(false)])), [2]);
    }

    #[test]
    fn describes_favorite_conditions_for_filter_chips() {
        assert_eq!(
            describe_condition(&favorite(true), &no_names(), &no_authors()),
            "Favorites only"
        );
        assert_eq!(
            describe_condition(&favorite(false), &no_names(), &no_authors()),
            "Not favorited"
        );
    }

    // favoriteIpc.test.ts: "serializes favorite filters for file_list"
    #[test]
    fn serializes_favorite_filters_for_file_list() {
        let wire = serialize_conditions(&[favorite(true)]).unwrap();
        assert_eq!(
            serde_json::to_value(&wire).unwrap(),
            json!([{
                "field": "favorite", "op": "is", "n": null, "tag_id": null,
                "tag_ids": null, "author_id": null, "author_ids": null, "text": null,
                "value": true, "key": null
            }])
        );
        assert!(serialize_conditions(&[]).is_none());
    }

    #[test]
    fn wire_format_carries_only_the_value_of_its_op() {
        let c = Condition {
            n: Some(3),
            tag_id: Some(9),
            ..Condition::bare("x", Field::Tags, Op::CountGte)
        };
        let w = to_filter_condition(&c);
        assert_eq!((w.n, w.tag_id), (Some(3), None));

        let c = Condition {
            tag_ids: vec![1, 2],
            ..Condition::bare("x", Field::Tags, Op::ExcludesAny)
        };
        assert_eq!(to_filter_condition(&c).tag_ids, Some(vec![1, 2]));

        let c = Condition {
            value: Some(ConditionValue::Text("remote".into())),
            ..Condition::bare("x", Field::StorageKind, Op::Is)
        };
        assert_eq!(to_filter_condition(&c).value, Some(json!("remote")));

        let c = Condition {
            key: Some("rating".into()),
            text: Some("5".into()),
            ..Condition::bare("x", Field::Custom, Op::Is)
        };
        let w = to_filter_condition(&c);
        assert_eq!(
            (w.key.as_deref(), w.text.as_deref()),
            (Some("rating"), Some("5"))
        );
    }

    #[test]
    fn json_matches_the_ts_object_shape() {
        let c = Condition {
            tag_id: Some(4),
            ..Condition::bare("c1", Field::Tags, Op::Includes)
        };
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            json!({"id": "c1", "field": "tags", "op": "includes", "tagId": 4})
        );
        let c = Condition::bare("c2", Field::Tags, Op::IncludesAny);
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            json!({"id": "c2", "field": "tags", "op": "includes_any", "tagIds": []})
        );
        let a_any = Condition {
            author_ids: vec![1, 2],
            ..Condition::bare("ca", Field::Authors, Op::IncludesAny)
        };
        assert_eq!(
            serde_json::to_value(&a_any).unwrap(),
            json!({"id": "ca", "field": "authors", "op": "includes_any", "authorIds": [1, 2]})
        );
        let back: Condition = serde_json::from_value(
            json!({"id": "c3", "field": "authors", "op": "includes", "authorId": 7}),
        )
        .unwrap();
        assert_eq!(back.author_id, Some(7));
        assert!(
            serde_json::from_value::<Condition>(json!({"field": "authors", "op": "excludes"}))
                .is_err()
        );
    }

    #[test]
    fn parse_conditions_skips_rows_that_are_not_conditions() {
        let parsed = parse_conditions(&json!([
            {"id": "a", "field": "favorite", "op": "is", "value": true},
            {"id": "b", "field": "nope", "op": "is"},
            {"id": "c", "field": "local_cache", "op": "empty"}
        ]));
        assert_eq!(
            parsed.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["a", "c"]
        );
    }

    #[test]
    fn make_id_is_unique_within_a_launch() {
        let a = make_id();
        let b = make_id();
        assert_ne!(a, b);
        assert!(a.starts_with('c'));
    }

    #[test]
    fn with_field_resets_to_the_new_fields_defaults_and_keeps_the_id() {
        let c = Condition {
            n: Some(2),
            ..Condition::bare("keep", Field::Tags, Op::CountGte)
        };
        let next = with_field(&c, Field::Favorite);
        assert_eq!(next.id, "keep");
        assert_eq!(next.n, None);
        assert_eq!(next.value, Some(ConditionValue::Bool(true)));
    }

    #[test]
    fn with_op_preserves_values_of_the_same_shape() {
        let c = Condition {
            n: Some(2),
            ..Condition::bare("x", Field::Authors, Op::CountGte)
        };
        assert_eq!(with_op(&c, Op::CountLt).n, Some(2));
        assert_eq!(with_op(&c, Op::Empty).n, None);
        // Not an op of the field: unchanged.
        assert_eq!(with_op(&c, Op::Contains), c);

        let single = Condition {
            tag_id: Some(5),
            ..Condition::bare("x", Field::Tags, Op::Includes)
        };
        let any = with_op(&single, Op::IncludesAny);
        assert_eq!((any.tag_ids.clone(), any.tag_id), (vec![5], None));
        let multi = Condition {
            tag_ids: vec![8, 9],
            ..any
        };
        let back = with_op(&multi, Op::Excludes);
        assert_eq!((back.tag_id, back.tag_ids.len()), (Some(8), 0));
        let empty_any = with_op(
            &Condition::bare("x", Field::Tags, Op::Includes),
            Op::IncludesAny,
        );
        assert!(empty_any.tag_ids.is_empty());

        let custom = Condition {
            key: Some("k".into()),
            text: Some("t".into()),
            ..Condition::bare("x", Field::Custom, Op::Is)
        };
        let swapped = with_op(&custom, Op::Contains);
        assert_eq!(
            (swapped.key.as_deref(), swapped.text.as_deref()),
            (Some("k"), Some("t"))
        );
    }

    #[test]
    fn evaluates_every_field() {
        let mut f = file(1, false);
        f.tags = vec![tag(1, "a"), tag(2, "b")];
        f.authors = vec![Author {
            id: 3,
            name: "Ann".into(),
            created_at: String::new(),
        }];
        f.progress = Some("  Chapter 12 ".into());
        f.display_name = "日本語".into();
        let pass = |c: Condition| matches(&c, &f);

        assert!(pass(Condition::bare("", Field::Authors, Op::NotEmpty)));
        assert!(pass(Condition {
            author_id: Some(3),
            ..Condition::bare("", Field::Authors, Op::Includes)
        }));
        assert!(!pass(Condition {
            author_id: Some(4),
            ..Condition::bare("", Field::Authors, Op::Includes)
        }));
        assert!(pass(Condition::bare("", Field::Authors, Op::Includes)));
        assert!(pass(Condition {
            author_ids: vec![3, 9],
            ..Condition::bare("", Field::Authors, Op::IncludesAny)
        }));
        assert!(!pass(Condition {
            author_ids: vec![8, 9],
            ..Condition::bare("", Field::Authors, Op::IncludesAny)
        }));
        assert!(pass(Condition::bare("", Field::Authors, Op::IncludesAny)));
        assert!(pass(Condition {
            n: Some(2),
            ..Condition::bare("", Field::Tags, Op::CountGte)
        }));
        assert!(!pass(Condition {
            n: Some(2),
            ..Condition::bare("", Field::Tags, Op::CountLt)
        }));
        assert!(!pass(Condition {
            tag_id: Some(1),
            ..Condition::bare("", Field::Tags, Op::Excludes)
        }));
        assert!(pass(Condition {
            tag_ids: vec![9, 2],
            ..Condition::bare("", Field::Tags, Op::IncludesAny)
        }));
        assert!(!pass(Condition {
            tag_ids: vec![9, 2],
            ..Condition::bare("", Field::Tags, Op::ExcludesAny)
        }));
        assert!(pass(Condition::bare("", Field::Tags, Op::ExcludesAny)));
        assert!(pass(Condition {
            text: Some("chapter".into()),
            ..Condition::bare("", Field::Progress, Op::Contains)
        }));
        assert!(pass(Condition::bare("", Field::Progress, Op::NotEmpty)));
        assert!(pass(Condition {
            n: Some(3),
            ..Condition::bare("", Field::DisplayName, Op::LengthGte)
        }));
        assert!(!pass(Condition {
            n: Some(3),
            ..Condition::bare("", Field::DisplayName, Op::LengthLt)
        }));
        assert!(pass(Condition {
            value: Some(ConditionValue::Text("available".into())),
            ..Condition::bare("", Field::FileStatus, Op::Is)
        }));
        assert!(pass(Condition {
            value: Some(ConditionValue::Text("local".into())),
            ..Condition::bare("", Field::StorageKind, Op::Is)
        }));
        assert!(pass(Condition::bare("", Field::LocalCache, Op::Empty)));
        f.local_cache_path = Some(String::new());
        assert!(matches(
            &Condition::bare("", Field::LocalCache, Op::Empty),
            &f
        ));

        // Custom fields no-op on list rows without metadata.
        let custom = Condition {
            key: Some("rating".into()),
            text: Some("5".into()),
            ..Condition::bare("", Field::Custom, Op::Is)
        };
        assert!(matches(&custom, &f));
        f.metadata = Some(vec![Metadata {
            id: 1,
            file_id: 1,
            key: "rating".into(),
            value: "4".into(),
            data_type: "text".into(),
        }]);
        assert!(!matches(&custom, &f));
        assert!(matches(
            &Condition {
                op: Op::NotEmpty,
                ..custom.clone()
            },
            &f
        ));
        assert!(!matches(
            &Condition {
                op: Op::Empty,
                ..custom
            },
            &f
        ));
    }

    #[test]
    fn describes_chips() {
        let tags: HashMap<i64, Tag> =
            [(1, tag(1, "one")), (2, tag(2, "two")), (3, tag(3, "three"))].into();
        let d = |c: Condition| describe_condition(&c, &tags, &no_authors());
        assert_eq!(
            d(Condition::bare("", Field::Authors, Op::CountGte)),
            "Authors ≥ …"
        );
        assert_eq!(
            d(Condition::bare("", Field::Authors, Op::Includes)),
            "Authors includes …"
        );
        assert_eq!(
            d(Condition {
                tag_id: Some(2),
                ..Condition::bare("", Field::Tags, Op::Excludes)
            }),
            "Tags excludes two"
        );
        assert_eq!(
            d(Condition {
                tag_ids: vec![1, 2, 3, 4],
                ..Condition::bare("", Field::Tags, Op::IncludesAny)
            }),
            "Tags any of one, two +2 more"
        );
        assert_eq!(
            d(Condition {
                tag_ids: vec![1, 7],
                ..Condition::bare("", Field::Tags, Op::ExcludesAny)
            }),
            "Tags none of one, #7"
        );
        assert_eq!(
            d(Condition::bare("", Field::Tags, Op::IncludesAny)),
            "Tags any of …"
        );
        assert_eq!(
            d(Condition {
                text: Some("x".into()),
                ..Condition::bare("", Field::Progress, Op::Contains)
            }),
            "Progress contains \"x\""
        );
        assert_eq!(
            d(Condition {
                n: Some(4),
                ..Condition::bare("", Field::DisplayName, Op::LengthLt)
            }),
            "Name length < 4"
        );
        assert_eq!(
            d(Condition::bare("", Field::FileStatus, Op::Is)),
            "Status: …"
        );
        assert_eq!(
            d(Condition {
                value: Some(ConditionValue::Text("remote".into())),
                ..Condition::bare("", Field::StorageKind, Op::Is)
            }),
            "Storage: remote"
        );
        assert_eq!(
            d(Condition::bare("", Field::LocalCache, Op::NotEmpty)),
            "Cached locally"
        );
        assert_eq!(
            d(Condition::bare("", Field::Custom, Op::Is)),
            "Custom field is …"
        );
        assert_eq!(
            d(Condition {
                key: Some("mood".into()),
                text: Some("calm".into()),
                ..Condition::bare("", Field::Custom, Op::Contains)
            }),
            "mood contains \"calm\""
        );
    }
}
