//! v0.10.0's import flow, for the Library page to mount: the Add button
//! (`FilePicker`), the window drag-and-drop of files, and the review
//! dialog (`ProcessingPipeline`, `DuplicateWarning`, the galgame VNDB
//! match) with its minimized corner pill.
//!
//! The page makes one [`ImportController`] while it builds and places
//! its parts:
//!
//! ```ignore
//! let actions = provide_file_actions();
//! let import = ImportController::new(ImportProps {
//!     category_id: Rc::new(move || app.selected_category_id.get()),
//!     storage_ready: Rc::new(move || storage_configured.get() != Some(false)),
//!     actions,
//!     on_import_complete: Rc::new(move || reload()),
//! });
//! import.drop_target(
//!     view()
//!         .flex_1()
//!         .child(page_header(.., Some(import.file_picker_button(move || !ready()).into_element())))
//!         .child(file_list)
//!         .child(import.overlays()),
//! )
//! ```
//!
//! - [`ImportController::file_picker_button`] is the Add button and its
//!   "Choose files…" / "Choose folders…" menu.
//! - [`ImportController::files_selected`] is `handleFilesSelected`: what
//!   the picker and drops call, and what other screens may call with paths
//!   they have.
//! - [`ImportController::overlays`] draws the dialog and the pill over the
//!   page without taking the page's presses (v0.10.0's dialog was not
//!   modal). Put it last in a page root that fills the page.
//! - [`ImportController::drop_target`] wraps the page so OS file drops on
//!   it import, with the "Drop files to import" overlay.
//!
//! The controller listens to the import worker (`processing-progress`,
//! `file-prepared`) while the page lives; its commits run as page tasks,
//! so closing the dialog never cuts an import short.

mod controller;
mod dialog;
mod duplicate_warning;
mod picker;
pub mod state;
mod vndb_panel;

pub use controller::{ImportController, ImportProps};
