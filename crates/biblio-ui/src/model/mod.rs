//! The UI-independent logic of v0.10.0's frontend (`src/lib/*`,
//! `src/types/*`, `src/stores/fileStore.ts`, `src/hooks/useView.ts`).
//! Screens share one implementation through these modules; nothing here
//! builds a view.
//!
//! Names follow the TS originals in snake_case so a screen port maps
//! `filters.ts::withOp` to [`filters::with_op`], `fileStore.patchFile` to
//! [`file_store::FileStore::patch_file`], and so on.

pub mod category_schema;
pub mod collection_search;
pub mod color_hash;
pub mod file_store;
pub mod filters;
pub mod saved_filters;
pub mod schema_draft;
pub mod search_tokens;
pub mod token_search;
pub mod types;
pub mod view_config;

pub use types::{FileEntry, HasName, SortKey, ViewMode};
