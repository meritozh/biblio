use std::{collections::BTreeSet, sync::Arc};

use sqlx::SqliteConnection;

use crate::{
    commands::{MetadataInput, processing::FilePreparedImport, validation::validate_display_name},
    pipeline::nodes::duplicate_detect::canonical_title,
};

use super::{ImportRules, batches::StagedCover};

#[derive(Debug, Clone)]
pub enum ReviewCover {
    Staged,
    Removed,
    Local(Arc<[u8]>),
    Url { url: String, source: CoverSource },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverSource {
    User,
    Vndb,
}

#[derive(Debug, Clone)]
pub struct ReviewDraft {
    pub display_name: String,
    pub progress: Option<String>,
    pub metadata: Vec<MetadataInput>,
    pub author_ids: Vec<i64>,
    pub new_authors: Vec<String>,
    pub tag_ids: Vec<i64>,
    pub new_tags: Vec<String>,
    pub cover: ReviewCover,
    pub duplicate_action: Option<super::batches::ReviewAction>,
}

impl From<&FilePreparedImport> for ReviewDraft {
    fn from(prepared: &FilePreparedImport) -> Self {
        Self {
            display_name: prepared.display_name.clone(),
            progress: prepared.progress.clone(),
            metadata: prepared
                .metadata
                .iter()
                .map(|field| MetadataInput {
                    key: field.key.clone(),
                    value: field.value.clone(),
                    data_type: Some(field.data_type.clone()),
                })
                .collect(),
            author_ids: prepared.author_ids.clone(),
            new_authors: prepared.unresolved_author_names.clone(),
            tag_ids: prepared.tag_ids.clone(),
            new_tags: prepared.suggested_tags.clone(),
            cover: ReviewCover::Staged,
            duplicate_action: None,
        }
    }
}

impl ReviewDraft {
    pub(crate) fn missing(&self, rules: &ImportRules, has_staged_cover: bool) -> Vec<String> {
        let has_text = |value: Option<&str>| value.is_some_and(|text| !text.trim().is_empty());
        rules
            .required_fields
            .iter()
            .filter(|field| match field.semantic.as_deref() {
                Some("authors") => {
                    self.author_ids.is_empty()
                        && !self.new_authors.iter().any(|name| has_text(Some(name)))
                }
                Some("tags") => {
                    self.tag_ids.is_empty()
                        && !self.new_tags.iter().any(|name| has_text(Some(name)))
                }
                Some("cover") => match &self.cover {
                    ReviewCover::Staged => !has_staged_cover,
                    ReviewCover::Removed => true,
                    ReviewCover::Local(bytes) => bytes.is_empty(),
                    ReviewCover::Url {
                        url,
                        source: CoverSource::Vndb,
                    } => !rules.allows_vndb() || !has_text(Some(url)),
                    ReviewCover::Url { url, .. } => !has_text(Some(url)),
                },
                Some("display_name") => !has_text(Some(&self.display_name)),
                Some("category") => false,
                Some("progress") => !has_text(self.progress.as_deref()),
                _ => !self
                    .metadata
                    .iter()
                    .any(|entry| entry.key == field.field_key && has_text(Some(&entry.value))),
            })
            .map(|field| field.field_key.clone())
            .collect()
    }

    pub(crate) async fn load_cover(
        &self,
        rules: &ImportRules,
        staged: Option<Arc<StagedCover>>,
    ) -> Result<Option<Vec<u8>>, String> {
        match &self.cover {
            ReviewCover::Staged => Ok(staged.map(|cover| cover.data.clone())),
            ReviewCover::Removed => Ok(None),
            ReviewCover::Local(bytes) => Ok(Some(bytes.to_vec())),
            ReviewCover::Url {
                source: CoverSource::Vndb,
                ..
            } if !rules.allows_vndb() => Err("IMPORT_VNDB_DISABLED".into()),
            ReviewCover::Url { url, .. } => {
                let (data, _) = crate::providers::vndb::fetch_cover(url).await?;
                Ok(Some(data))
            }
        }
    }

    pub(crate) fn validate(&self, rules: &ImportRules, has_cover: bool) -> Result<(), String> {
        validate_display_name(&self.display_name)?;
        let fields = self.missing(rules, has_cover);
        if !fields.is_empty() {
            return Err(format!("Missing required fields: {}", fields.join(", ")));
        }
        Ok(())
    }
}

impl ImportRules {
    pub fn allows_vndb(&self) -> bool {
        self.schema.pipeline_template == crate::schema::GALGAME
            && self.enabled_steps.contains("vndb")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct CatalogConflict {
    pub id: i64,
    pub display_name: String,
    pub path: String,
}

pub(crate) struct CatalogTitles(Vec<CatalogConflict>);

impl CatalogTitles {
    pub(crate) async fn load(db: &mut SqliteConnection, category: i64) -> Result<Self, String> {
        let rows = sqlx::query_as(
            "SELECT id, display_name,
                    CASE WHEN storage_kind = 'remote'
                         THEN COALESCE(NULLIF(original_path, ''), path) ELSE path END AS path
             FROM files
             WHERE category_id = ? OR category_id IS NULL
             ORDER BY (category_id IS NOT NULL) DESC, updated_at DESC, id DESC",
        )
        .bind(category)
        .fetch_all(db)
        .await
        .map_err(|e| e.to_string())?;
        Ok(Self(rows))
    }

    pub(crate) fn conflicts(&self, title: &str) -> Vec<CatalogConflict> {
        let title = canonical_title(title);
        if title.is_empty() {
            return Vec::new();
        }
        self.0
            .iter()
            .filter(|row| canonical_title(&row.display_name) == title)
            .cloned()
            .collect()
    }
}

pub(crate) fn same_conflicts(a: &[CatalogConflict], b: &[CatalogConflict]) -> bool {
    fn entries(conflicts: &[CatalogConflict]) -> BTreeSet<(i64, &str, &str)> {
        conflicts.iter().map(|row| (row.id, row.display_name.as_str(), row.path.as_str())).collect()
    }
    a.first() == b.first() && entries(a) == entries(b)
}
