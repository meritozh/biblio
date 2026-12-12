//! Resolve a catalog action before starting a download or entering a reader.
use crate::Library;
use std::path::Path;

pub use super::cache::{CopyState, readable_copy};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Entry {
    Shelf,
    DetailOpen,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OpenTarget {
    Details(i64),
    CategoryFile(i64),
    Reader(i64),
    MangaReader(i64),
}

#[derive(sqlx::FromRow)]
struct CatalogFile {
    path: String,
    storage_kind: String,
    original_path: Option<String>,
    remote_container: Option<String>,
    local_cache_path: Option<String>,
    schema_slug: Option<String>,
}

impl CatalogFile {
    fn filename_source(&self) -> Option<&Path> {
        let path = Path::new(&self.path);
        if self.storage_kind != "remote" {
            return Some(path);
        }
        if let Some(original) = self
            .original_path
            .as_deref()
            .filter(|p| !p.trim().is_empty())
        {
            return Some(Path::new(original));
        }
        // Only legacy raw uploads can have a meaningful extension on the remote path.
        if self.remote_container.is_none() && path.extension().is_some_and(|ext| !ext.is_empty()) {
            return Some(path);
        }
        self.local_cache_path.as_deref().map(Path::new)
    }
}

/// Classify by the recorded filename and the category's reader even when the file is missing or uncached.
pub async fn target(db: &Library, id: i64, entry: Entry) -> Result<OpenTarget, String> {
    let file: CatalogFile = sqlx::query_as(
        "SELECT f.path, COALESCE(f.storage_kind, 'local') AS storage_kind, f.original_path,
                f.remote_container, f.local_cache_path, c.schema_slug
         FROM files f
         LEFT JOIN categories c ON c.id = f.category_id
         WHERE f.id = ?",
    )
    .bind(id)
    .fetch_optional(&db.pool)
    .await
    .map_err(|e| e.to_string())?
    .ok_or("FILE_NOT_FOUND")?;

    let extension = file
        .filename_source()
        .and_then(Path::extension)
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase);

    if extension.as_deref() == Some("txt") {
        return Ok(OpenTarget::Reader(id));
    }

    let is_dedicated_comic = matches!(extension.as_deref(), Some("cbz" | "cbr" | "cb7" | "cbt"));
    let is_comic_archive = matches!(extension.as_deref(), Some("zip" | "rar" | "7z" | "tar"))
        && file
            .schema_slug
            .as_deref()
            .and_then(crate::category::by_slug)
            .is_some_and(|c| c.reader == crate::category::Reader::Manga);

    if is_dedicated_comic || is_comic_archive {
        return Ok(OpenTarget::MangaReader(id));
    }

    Ok(match entry {
        Entry::Shelf => OpenTarget::Details(id),
        Entry::DetailOpen => OpenTarget::CategoryFile(id),
    })
}

#[cfg(test)]
mod tests;
