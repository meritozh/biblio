//! Resolve a catalog action before starting a download, entering the reader, or launching an app.
use crate::{
    Library,
    manga_reader::store::{MangaOpener, MangaStore},
    text_reader::store::{ReaderStore, TxtOpener},
};
use std::path::Path;

pub use super::cache::{CopyState, ExternalOpener, SystemOpener, readable_copy};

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
    ExternalTxt { id: i64, program: String },
    MangaReader(i64),
    ExternalManga { id: i64, program: String },
}

#[derive(sqlx::FromRow)]
struct CatalogFile {
    path: String,
    storage_kind: String,
    original_path: Option<String>,
    remote_container: Option<String>,
    local_cache_path: Option<String>,
    pipeline_template: Option<String>,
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

/// Classify by the recorded filename and category schema even when the file is missing or uncached.
pub async fn target(db: &Library, id: i64, entry: Entry) -> Result<OpenTarget, String> {
    let file: CatalogFile = sqlx::query_as(
        "SELECT f.path, COALESCE(f.storage_kind, 'local') AS storage_kind, f.original_path,
                f.remote_container, f.local_cache_path,
                COALESCE(s.pipeline_template, c.schema_slug) AS pipeline_template
         FROM files f
         LEFT JOIN categories c ON c.id = f.category_id
         LEFT JOIN schemas s ON s.id = lower(c.schema_slug)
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
        let opener = ReaderStore::new(db.clone())
            .opener()
            .await
            .map_err(|e| e.to_string())?;
        return Ok(match opener {
            TxtOpener::BuiltIn => OpenTarget::Reader(id),
            TxtOpener::External(program) => OpenTarget::ExternalTxt { id, program },
        });
    }

    let is_dedicated_comic = matches!(
        extension.as_deref(),
        Some("cbz" | "cbr" | "cb7" | "cbt")
    );
    let is_comic_archive = matches!(
        extension.as_deref(),
        Some("zip" | "rar" | "7z" | "tar")
    ) && file
        .pipeline_template
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case("comic"));

    if is_dedicated_comic || is_comic_archive {
        let opener = MangaStore::new(db.clone())
            .opener()
            .await
            .map_err(|e| e.to_string())?;
        return Ok(match opener {
            MangaOpener::BuiltIn => OpenTarget::MangaReader(id),
            MangaOpener::External(program) => OpenTarget::ExternalManga { id, program },
        });
    }

    Ok(match entry {
        Entry::Shelf => OpenTarget::Details(id),
        Entry::DetailOpen => OpenTarget::CategoryFile(id),
    })
}

#[cfg(test)]
mod tests;
