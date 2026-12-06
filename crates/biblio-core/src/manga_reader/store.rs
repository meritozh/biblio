//! Persistent manga reader preferences and per-book checkpoints/overrides
//! backed by migration v9 (`manga_preferences`, `manga_books`).

use super::{
    book::MangaSourceStamp,
    layout::{FitMode, PageMode, ReadingDirection, StageBackground},
};
use crate::Library;
use sqlx::{Row, SqliteConnection, types::Json};

/// How comic archives open from the library.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MangaOpener {
    BuiltIn,
    External(String),
}

impl MangaOpener {
    fn from_program(program: Option<String>) -> Self {
        program.map_or(Self::BuiltIn, Self::External)
    }
}

/// Global manga reader preferences (`manga_preferences` id = 1).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MangaPreferences {
    pub opener: MangaOpener,
    pub page_mode: PageMode,
    pub direction: ReadingDirection,
    pub fit_mode: FitMode,
    pub first_page_single: bool,
    pub page_gap: u32,
    pub background: StageBackground,
}

impl Default for MangaPreferences {
    fn default() -> Self {
        Self {
            opener: MangaOpener::BuiltIn,
            page_mode: PageMode::Double,
            direction: ReadingDirection::Rtl,
            fit_mode: FitMode::Contain,
            first_page_single: true,
            page_gap: 0,
            background: StageBackground::Theme,
        }
    }
}

/// Per-book saved reading position and optional overrides (`manga_books`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MangaBookState {
    pub page_index: u32,
    pub page_count: u32,
    pub source_stamp: Option<MangaSourceStamp>,
    pub page_mode: Option<PageMode>,
    pub direction: Option<ReadingDirection>,
    pub first_page_single: Option<bool>,
}

/// Combined global + per-book state loaded for the manga reader or Settings.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MangaReaderState {
    pub prefs: MangaPreferences,
    pub book: Option<MangaBookState>,
}

impl MangaReaderState {
    pub fn effective_page_mode(&self) -> PageMode {
        self.book
            .as_ref()
            .and_then(|b| b.page_mode)
            .unwrap_or(self.prefs.page_mode)
    }

    pub fn effective_direction(&self) -> ReadingDirection {
        self.book
            .as_ref()
            .and_then(|b| b.direction)
            .unwrap_or(self.prefs.direction)
    }

    pub fn effective_first_page_single(&self) -> bool {
        self.book
            .as_ref()
            .and_then(|b| b.first_page_single)
            .unwrap_or(self.prefs.first_page_single)
    }
}

/// Global preference edits.
#[derive(Clone, Debug)]
pub enum MangaPreferenceEdit {
    Opener(MangaOpener),
    PageMode(PageMode),
    Direction(ReadingDirection),
    FitMode(FitMode),
    FirstPageSingle(bool),
    PageGap(u32),
    Background(StageBackground),
}

/// Per-book state edits.
#[derive(Clone, Debug)]
pub enum MangaBookEdit {
    Position {
        page_index: u32,
        page_count: u32,
        source_stamp: Option<MangaSourceStamp>,
    },
    PageMode(Option<PageMode>),
    Direction(Option<ReadingDirection>),
    FirstPageSingle(Option<bool>),
}

/// Store errors returned by [`MangaStore`].
#[derive(Debug, thiserror::Error)]
pub enum MangaStoreError {
    #[error("{0}")]
    Invalid(&'static str),
    #[error("The selected file no longer exists. Reload and try again.")]
    MissingSelection,
    #[error(transparent)]
    Database(sqlx::Error),
}

impl From<sqlx::Error> for MangaStoreError {
    fn from(error: sqlx::Error) -> Self {
        if error
            .as_database_error()
            .is_some_and(|e| e.is_foreign_key_violation())
        {
            Self::MissingSelection
        } else {
            Self::Database(error)
        }
    }
}

/// SQLite-backed store for manga preferences and per-book progress.
#[derive(Clone)]
pub struct MangaStore {
    db: Library,
}

impl MangaStore {
    pub fn new(db: Library) -> Self {
        Self { db }
    }

    /// Reads only the global comic-opening preference.
    pub async fn opener(&self) -> Result<MangaOpener, MangaStoreError> {
        let program: Option<String> =
            sqlx::query_scalar("SELECT external_app FROM manga_preferences WHERE id = 1")
                .fetch_one(&self.db.pool)
                .await?;
        Ok(MangaOpener::from_program(program))
    }

    /// Loads global manga preferences and, when `file` is `Some`, that file's
    /// per-book reading position and overrides.
    pub async fn load(&self, file: Option<i64>) -> Result<MangaReaderState, MangaStoreError> {
        let mut tx = self.db.pool.begin().await?;
        let prefs_row = sqlx::query(
            "SELECT external_app, page_mode, direction, fit_mode, first_page_single, page_gap, background
             FROM manga_preferences WHERE id = 1",
        )
        .fetch_one(&mut *tx)
        .await?;

        let page_mode_raw: String = prefs_row.try_get("page_mode")?;
        let direction_raw: String = prefs_row.try_get("direction")?;
        let fit_mode_raw: String = prefs_row.try_get("fit_mode")?;
        let background_raw: String = prefs_row.try_get("background")?;
        let page_gap_raw: i64 = prefs_row.try_get("page_gap")?;

        let prefs = MangaPreferences {
            opener: MangaOpener::from_program(prefs_row.try_get("external_app")?),
            page_mode: PageMode::parse(&page_mode_raw).unwrap_or_default(),
            direction: ReadingDirection::parse(&direction_raw).unwrap_or_default(),
            fit_mode: FitMode::parse(&fit_mode_raw).unwrap_or_default(),
            first_page_single: prefs_row.try_get("first_page_single")?,
            page_gap: u32::try_from(page_gap_raw.max(0)).unwrap_or(0),
            background: StageBackground::parse(&background_raw).unwrap_or_default(),
        };

        let book = match file {
            Some(file_id) => Some(load_book(&mut tx, file_id).await?),
            None => None,
        };
        tx.commit().await?;

        Ok(MangaReaderState { prefs, book })
    }

    /// Updates a single global manga preference.
    pub async fn edit_preference(
        &self,
        change: MangaPreferenceEdit,
    ) -> Result<(), MangaStoreError> {
        let update = match change {
            MangaPreferenceEdit::Opener(opener) => {
                let program = match opener {
                    MangaOpener::BuiltIn => None,
                    MangaOpener::External(program) if program.trim().is_empty() => {
                        return Err(MangaStoreError::Invalid("Choose an external application"));
                    }
                    MangaOpener::External(program) => Some(program),
                };
                sqlx::query("UPDATE manga_preferences SET external_app = ? WHERE id = 1")
                    .bind(program)
            }
            MangaPreferenceEdit::PageMode(mode) => {
                sqlx::query("UPDATE manga_preferences SET page_mode = ? WHERE id = 1")
                    .bind(mode.as_str())
            }
            MangaPreferenceEdit::Direction(dir) => {
                sqlx::query("UPDATE manga_preferences SET direction = ? WHERE id = 1")
                    .bind(dir.as_str())
            }
            MangaPreferenceEdit::FitMode(fit) => {
                sqlx::query("UPDATE manga_preferences SET fit_mode = ? WHERE id = 1")
                    .bind(fit.as_str())
            }
            MangaPreferenceEdit::FirstPageSingle(single) => {
                sqlx::query("UPDATE manga_preferences SET first_page_single = ? WHERE id = 1")
                    .bind(single)
            }
            MangaPreferenceEdit::PageGap(gap) => {
                if gap > 48 {
                    return Err(MangaStoreError::Invalid(
                        "Page gap must be between 0 and 48 px",
                    ));
                }
                sqlx::query("UPDATE manga_preferences SET page_gap = ? WHERE id = 1")
                    .bind(i64::from(gap))
            }
            MangaPreferenceEdit::Background(bg) => {
                sqlx::query("UPDATE manga_preferences SET background = ? WHERE id = 1")
                    .bind(bg.as_str())
            }
        };
        update.execute(&self.db.pool).await?;
        Ok(())
    }

    /// Updates one field of a single book's state (`manga_books`).
    pub async fn edit_book(&self, file: i64, change: MangaBookEdit) -> Result<(), MangaStoreError> {
        let update = match change {
            MangaBookEdit::Position {
                page_index,
                page_count,
                source_stamp,
            } => sqlx::query(
                "INSERT INTO manga_books(file_id, page_index, page_count, source_stamp, updated_at)
                 VALUES (?, ?, ?, ?, datetime('now'))
                 ON CONFLICT(file_id) DO UPDATE SET
                     page_index = excluded.page_index,
                     page_count = excluded.page_count,
                     source_stamp = excluded.source_stamp,
                     updated_at = datetime('now')",
            )
            .bind(file)
            .bind(i64::from(page_index))
            .bind(i64::from(page_count))
            .bind(source_stamp.map(Json)),
            MangaBookEdit::PageMode(mode) => sqlx::query(
                "INSERT INTO manga_books(file_id, page_mode, updated_at)
                 VALUES (?, ?, datetime('now'))
                 ON CONFLICT(file_id) DO UPDATE SET
                     page_mode = excluded.page_mode,
                     updated_at = datetime('now')",
            )
            .bind(file)
            .bind(mode.map(PageMode::as_str)),
            MangaBookEdit::Direction(dir) => sqlx::query(
                "INSERT INTO manga_books(file_id, direction, updated_at)
                 VALUES (?, ?, datetime('now'))
                 ON CONFLICT(file_id) DO UPDATE SET
                     direction = excluded.direction,
                     updated_at = datetime('now')",
            )
            .bind(file)
            .bind(dir.map(ReadingDirection::as_str)),
            MangaBookEdit::FirstPageSingle(single) => sqlx::query(
                "INSERT INTO manga_books(file_id, first_page_single, updated_at)
                 VALUES (?, ?, datetime('now'))
                 ON CONFLICT(file_id) DO UPDATE SET
                     first_page_single = excluded.first_page_single,
                     updated_at = datetime('now')",
            )
            .bind(file)
            .bind(single),
        };
        update.execute(&self.db.pool).await?;
        Ok(())
    }
}

async fn load_book(
    db: &mut SqliteConnection,
    file: i64,
) -> Result<MangaBookState, MangaStoreError> {
    let row = sqlx::query(
        "SELECT b.page_index, b.page_count, b.source_stamp, b.page_mode, b.direction, b.first_page_single
         FROM files f LEFT JOIN manga_books b ON b.file_id = f.id WHERE f.id = ?",
    )
    .bind(file)
    .fetch_optional(db)
    .await?
    .ok_or(MangaStoreError::MissingSelection)?;

    let page_index: Option<i64> = row.try_get("page_index")?;
    let page_count: Option<i64> = row.try_get("page_count")?;
    let stamp: Option<Json<MangaSourceStamp>> = row.try_get("source_stamp")?;
    let page_mode_raw: Option<String> = row.try_get("page_mode")?;
    let direction_raw: Option<String> = row.try_get("direction")?;
    let first_page_single: Option<bool> = row.try_get("first_page_single")?;

    Ok(MangaBookState {
        page_index: page_index.and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
        page_count: page_count.and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
        source_stamp: stamp.map(|Json(s)| s),
        page_mode: page_mode_raw.as_deref().and_then(PageMode::parse),
        direction: direction_raw.as_deref().and_then(ReadingDirection::parse),
        first_page_single,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn defaults_preferences_and_per_book_overrides_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::open(dir.path().to_owned(), |_, _| {})
            .await
            .unwrap();
        sqlx::query("INSERT INTO files(id, path, display_name) VALUES (1, 'a.cbz', 'Manga A')")
            .execute(&lib.pool)
            .await
            .unwrap();

        let store = MangaStore::new(lib.clone());
        let initial = store.load(Some(1)).await.unwrap();
        assert_eq!(initial.prefs, MangaPreferences::default());
        assert_eq!(initial.effective_page_mode(), PageMode::Double);
        assert_eq!(initial.effective_direction(), ReadingDirection::Rtl);
        assert!(initial.effective_first_page_single());

        // Validation guards
        assert!(matches!(
            store
                .edit_preference(MangaPreferenceEdit::Opener(MangaOpener::External(
                    "   ".into()
                )))
                .await,
            Err(MangaStoreError::Invalid(_))
        ));
        assert!(matches!(
            store
                .edit_preference(MangaPreferenceEdit::PageGap(60))
                .await,
            Err(MangaStoreError::Invalid(_))
        ));
        assert!(matches!(
            store.load(Some(999)).await,
            Err(MangaStoreError::MissingSelection)
        ));

        // Update global preferences
        store
            .edit_preference(MangaPreferenceEdit::Opener(MangaOpener::External(
                "YACReader".into(),
            )))
            .await
            .unwrap();
        store
            .edit_preference(MangaPreferenceEdit::PageGap(12))
            .await
            .unwrap();
        store
            .edit_preference(MangaPreferenceEdit::Background(StageBackground::Black))
            .await
            .unwrap();
        assert_eq!(
            store.opener().await.unwrap(),
            MangaOpener::External("YACReader".into())
        );

        // Save per-book position & overrides without altering global RTL default
        let stamp = MangaSourceStamp {
            len: 4096,
            modified_secs: Some(1_700_000_000),
            modified_nanos: Some(123),
        };
        store
            .edit_book(
                1,
                MangaBookEdit::Position {
                    page_index: 14,
                    page_count: 180,
                    source_stamp: Some(stamp.clone()),
                },
            )
            .await
            .unwrap();
        store
            .edit_book(1, MangaBookEdit::Direction(Some(ReadingDirection::Ltr)))
            .await
            .unwrap();
        store
            .edit_book(1, MangaBookEdit::FirstPageSingle(Some(false)))
            .await
            .unwrap();

        let loaded = store.load(Some(1)).await.unwrap();
        assert_eq!(loaded.prefs.direction, ReadingDirection::Rtl);
        assert_eq!(loaded.effective_direction(), ReadingDirection::Ltr);
        assert!(!loaded.effective_first_page_single());
        assert_eq!(loaded.prefs.page_gap, 12);
        assert_eq!(loaded.prefs.background, StageBackground::Black);
        let book = loaded.book.unwrap();
        assert_eq!(book.page_index, 14);
        assert_eq!(book.page_count, 180);
        assert_eq!(book.source_stamp, Some(stamp));
    }
}
