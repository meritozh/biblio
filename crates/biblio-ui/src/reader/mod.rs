//! The Text Reader: a catalog TXT read over the whole window, from the
//! paragraph where the reader left it.
//!
//! A press on a file card goes through [`ReaderNav::activate`], which asks
//! `commands::text_open::target` where it leads: the reader, the external
//! application chosen in Settings › Reader, or the old behavior for other
//! files. The reader waits for a remote file's download, then shows the
//! text at once while the outline builds on a background lane.
//!
//! - [`navigation`] owns an open request and the layer over the window.
//! - [`session`] holds the decoded book and its lanes: viewport windows,
//!   find, the rule survey and the outline.
//! - [`viewport`] shows a few windows of source text, keyed by source
//!   position, and keeps the same passage in view across reflows.
//! - [`controls`] are the global preferences, shared with Settings.
//! - [`writes`] orders every store write of the window, so a read sees the
//!   edits made before it.

mod contents;
mod controls;
mod encoding;
mod fonts;
mod kit;
mod lane;
mod manga;
mod navigation;
mod rule_manager;
mod session;
mod toolbar;
mod viewport;
mod writes;

pub use contents::Outliner;
pub use fonts::FontFamilies;
pub use navigation::{OpenServices, ReaderNav, layer, provide_reader, reader_nav};
pub use session::Scanner;
pub use writes::ReaderWrites;

pub(crate) use controls::settings_section;
