//! Manga Reader backend: archive reading (ZIP/CBZ, RAR/CBR, 7z/CB7, TAR/CBT,
//! and loose image directories), Japanese-first spread layout, and persistent
//! preferences/progress in SQLite.

pub mod archive;
pub mod book;
pub mod layout;
pub mod store;

pub use tokio_util::sync::CancellationToken;

/// Errors returned while opening, listing, decoding, or reading manga archives.
#[derive(Debug, thiserror::Error)]
pub enum MangaError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("Archive error: {0}")]
    Archive(String),
    #[error("Unsupported archive format: {0}")]
    UnsupportedFormat(String),
    #[error("Archive is encrypted and requires a password")]
    Encrypted,
    #[error("No readable image pages found in archive")]
    Empty,
    #[error("Page {index} out of range (total {count})")]
    PageOutOfRange { index: usize, count: usize },
    #[error("Operation cancelled")]
    Cancelled,
    #[error("Image decode error: {0}")]
    Decode(String),
}
