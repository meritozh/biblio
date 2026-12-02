//! The frontend types of v0.10.0's `src/types/index.ts` and
//! `src/stores/index.ts` that `biblio_core` has no Rust type for. Rows the
//! backend returns (`Category`, `Tag`, `Author`, `SchemaDefinition`,
//! `Collection`, ...) are used as they are.

use biblio_core::commands::{
    Author, Category, FileListItem, FileWithDetails, Metadata, Tag, author::AuthorWithUsage,
    tag::TagWithUsage,
};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// `FileEntry` (`src/types/index.ts`): one file row as the frontend caches
/// it. List commands return it without `metadata` and `category`;
/// `file_get` returns every field. `metadata` stays `None` when the row
/// came from a list, which the custom-field filter treats as unknown.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct FileEntry {
    pub id: i64,
    pub path: String,
    pub display_name: String,
    pub category_id: Option<i64>,
    /// `FileStatus`: `available`, `missing` or `moved`.
    pub file_status: String,
    pub in_storage: bool,
    pub original_path: Option<String>,
    pub progress: Option<String>,
    /// `StorageKind`: `local` or `remote`; `None` reads as `local`.
    pub storage_kind: Option<String>,
    pub remote_provider: Option<String>,
    /// Set when a remote file has been pulled to the local cache.
    pub local_cache_path: Option<String>,
    pub is_favorite: bool,
    pub created_at: String,
    pub updated_at: String,
    pub category: Option<Category>,
    pub tags: Vec<Tag>,
    pub authors: Vec<Author>,
    pub metadata: Option<Vec<Metadata>>,
}

impl From<FileListItem> for FileEntry {
    fn from(f: FileListItem) -> Self {
        Self {
            id: f.id,
            path: f.path,
            display_name: f.display_name,
            category_id: f.category_id,
            file_status: f.file_status,
            in_storage: f.in_storage,
            original_path: f.original_path,
            progress: f.progress,
            storage_kind: f.storage_kind,
            remote_provider: f.remote_provider,
            local_cache_path: f.local_cache_path,
            is_favorite: f.is_favorite,
            created_at: f.created_at,
            updated_at: f.updated_at,
            category: None,
            tags: f.tags,
            authors: f.authors,
            metadata: None,
        }
    }
}

impl From<FileWithDetails> for FileEntry {
    fn from(f: FileWithDetails) -> Self {
        Self {
            id: f.id,
            path: f.path,
            display_name: f.display_name,
            category_id: f.category_id,
            file_status: f.file_status,
            in_storage: f.in_storage,
            original_path: f.original_path,
            progress: f.progress,
            storage_kind: f.storage_kind,
            remote_provider: f.remote_provider,
            local_cache_path: f.local_cache_path,
            is_favorite: f.is_favorite,
            created_at: f.created_at,
            updated_at: f.updated_at,
            category: f.category,
            tags: f.tags,
            authors: f.authors,
            metadata: Some(f.metadata),
        }
    }
}

impl From<biblio_core::commands::FileEntry> for FileEntry {
    fn from(f: biblio_core::commands::FileEntry) -> Self {
        Self {
            id: f.id,
            path: f.path,
            display_name: f.display_name,
            category_id: f.category_id,
            file_status: f.file_status,
            in_storage: f.in_storage,
            original_path: f.original_path,
            progress: f.progress,
            storage_kind: f.storage_kind,
            remote_provider: f.remote_provider,
            local_cache_path: f.local_cache_path,
            is_favorite: f.is_favorite,
            created_at: f.created_at,
            updated_at: f.updated_at,
            ..Self::default()
        }
    }
}

/// `SortKey` (`src/stores/index.ts`): the three built-in columns, or
/// `field:<key>` for a sortable custom schema field. Serializes as the
/// string the backend's `sort_by` and the stored `view_config` use.
#[derive(Clone, PartialEq, Eq, Debug, Hash, Default)]
pub enum SortKey {
    #[default]
    Name,
    Created,
    Updated,
    /// `field:<key>`.
    Field(String),
}

impl SortKey {
    /// The wire string (`name`, `created`, `updated`, `field:<key>`).
    pub fn as_string(&self) -> String {
        match self {
            SortKey::Name => "name".into(),
            SortKey::Created => "created".into(),
            SortKey::Updated => "updated".into(),
            SortKey::Field(key) => format!("field:{key}"),
        }
    }

    /// Parses the wire string; `None` for anything else.
    pub fn parse(raw: &str) -> Option<SortKey> {
        match raw {
            "name" => Some(SortKey::Name),
            "created" => Some(SortKey::Created),
            "updated" => Some(SortKey::Updated),
            _ => raw
                .strip_prefix("field:")
                .map(|key| SortKey::Field(key.to_owned())),
        }
    }
}

impl std::fmt::Display for SortKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.as_string())
    }
}

impl Serialize for SortKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.as_string())
    }
}

impl<'de> Deserialize<'de> for SortKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        SortKey::parse(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown sort key {raw:?}")))
    }
}

/// `ViewMode` (`src/types/index.ts`) and `CategoryViewMode`
/// (`categoryViewConfig.ts`): the file list's grouping axis.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewMode {
    #[default]
    Flat,
    Author,
    NamePrefix,
}

impl ViewMode {
    /// The wire string `collection_list` takes as `mode`.
    pub fn as_str(self) -> &'static str {
        match self {
            ViewMode::Flat => "flat",
            ViewMode::Author => "author",
            ViewMode::NamePrefix => "name_prefix",
        }
    }
}

/// `CategoryViewMode` (`categoryViewConfig.ts`); the same three values.
pub type CategoryViewMode = ViewMode;

/// Rows with a display name, so label helpers take tags and authors with
/// or without usage counts (TS passed any `{ id, name }` map).
pub trait HasName {
    /// The row's name.
    fn name(&self) -> &str;
}

impl HasName for Tag {
    fn name(&self) -> &str {
        &self.name
    }
}

impl HasName for TagWithUsage {
    fn name(&self) -> &str {
        &self.name
    }
}

impl HasName for Author {
    fn name(&self) -> &str {
        &self.name
    }
}

impl HasName for AuthorWithUsage {
    fn name(&self) -> &str {
        &self.name
    }
}

impl HasName for String {
    fn name(&self) -> &str {
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sort_key_round_trips_through_its_wire_string() {
        for key in [
            SortKey::Name,
            SortKey::Created,
            SortKey::Updated,
            SortKey::Field("rating".into()),
        ] {
            let json = serde_json::to_string(&key).unwrap();
            assert_eq!(serde_json::from_str::<SortKey>(&json).unwrap(), key);
        }
        assert_eq!(SortKey::Field("x".into()).as_string(), "field:x");
        assert!(SortKey::parse("size").is_none());
    }

    #[test]
    fn view_mode_uses_snake_case() {
        assert_eq!(
            serde_json::to_string(&ViewMode::NamePrefix).unwrap(),
            "\"name_prefix\""
        );
    }
}
