//! v0.10.0's `FilePicker` (the Add button and its menu) and the window
//! drag-and-drop of `routes/index.tsx`: both scan folders with the
//! selected category's schema and feed [`ImportController::files_selected`].

use super::{
    ImportController,
    controller::core,
    state::{empty_dropped_folders_alert, empty_folders_alert},
};
use crate::model::category_schema::schema_for_category_id;
use crate::runtime::run_service;
use crate::ui::{self, BtnSize, Icon, Variant};
use biblio_core::commands::file::folder_import::{expand_drop_paths, list_files_in_folder};
use nsh_base::theme;
use nsh_core::{access::file_url_path, file_dialog::OpenDialog, prelude::*};
use std::collections::HashMap;

impl ImportController {
    /// The selected category's schema slug (`selectedCategorySchema.slug`).
    fn schema_slug(self) -> String {
        let id = self.category_id.get_untracked();
        let schemas = self.app.schemas.get_untracked();
        self.app
            .categories
            .with_untracked(|c| schema_for_category_id(&schemas, id, c).slug)
    }

    /// `handlePickFiles`.
    fn pick_files(self) {
        let picked = pick_paths(
            OpenDialog::files()
                .multiple(true)
                .title("Select files to add to library"),
        );
        self.spawn_task(async move {
            match picked.await {
                Ok(Some(paths)) => {
                    let paths: Vec<String> = paths
                        .into_iter()
                        .map(|p| p.to_string_lossy().into_owned())
                        .collect();
                    if !paths.is_empty() {
                        self.files_selected(paths, HashMap::new());
                    }
                }
                Ok(None) => {}
                Err(error) => log::error!("Failed to open file dialog: {error}"),
            }
        });
    }

    /// `handlePickFolder`: scans every picked folder, maps each file to
    /// its folder, and alerts when all of them are empty.
    fn pick_folders(self) {
        let picked = pick_paths(
            OpenDialog::folders()
                .multiple(true)
                .title("Choose folders to import"),
        );
        let slug = self.schema_slug();
        self.spawn_task(async move {
            let folders: Vec<String> = match picked.await {
                Ok(Some(paths)) => paths
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect(),
                Ok(None) => return,
                Err(error) => {
                    log::error!("Failed to open folder dialog: {error}");
                    ui::alert(format!("Failed to scan folder: {error}"));
                    return;
                }
            };
            if folders.is_empty() {
                return;
            }
            self.scanning.set(true);
            let scans: Vec<_> = folders
                .iter()
                .map(|root| {
                    let (root, slug) = (root.clone(), slug.clone());
                    run_service(list_files_in_folder(root, Some(slug)))
                })
                .collect();
            let mut all = Vec::new();
            let mut roots = HashMap::new();
            let mut empty = Vec::new();
            let mut failed = None;
            for (root, scan) in folders.iter().zip(scans) {
                match scan.await.and_then(|r| r) {
                    Ok(files) if files.is_empty() => empty.push(root.clone()),
                    Ok(files) => {
                        for file in files {
                            roots.insert(file.clone(), root.clone());
                            all.push(file);
                        }
                    }
                    Err(error) => {
                        failed.get_or_insert(error);
                    }
                }
            }
            self.scanning.set(false);
            if let Some(error) = failed {
                log::error!("Failed to open folder dialog: {error}");
                ui::alert(format!("Failed to scan folder: {error}"));
                return;
            }
            if all.is_empty() {
                ui::alert(empty_folders_alert(empty.len()));
                return;
            }
            if !empty.is_empty() {
                log::warn!("Skipped empty folders: {empty:?}");
            }
            self.files_selected(all, roots);
        });
    }

    /// The Add button: a menu of "Choose files…" and "Choose folders…".
    /// `disabled` (tracked) is v0.10.0's `storagePathConfigured === false`;
    /// the button is also disabled while picked folders are scanned.
    pub fn file_picker_button(self, disabled: impl Fn() -> bool + 'static) -> impl IntoElement {
        let scanning = self.scanning;
        let trigger = ui::btn(Variant::Default, BtnSize::Default)
            .disabled(move || disabled() || scanning.get())
            .accessibility_label("Add to library")
            .child(when(scanning, || ui::spinner()).otherwise(|| ui::icon(Icon::Plus)))
            .child(ui::btn_label(
                move || if scanning.get() { "Scanning…" } else { "Add" },
                BtnSize::Default,
            ));
        let row = |glyph: Icon, label: &'static str, hint: &'static str| {
            nsh_base::menu_item()
                .flex_row()
                .items_center()
                .gap_2()
                .px_2()
                .py_1p5()
                .rounded_lg()
                .transition_colors()
                .duration(120.0)
                .ease_out()
                .hover(|s| {
                    s.bg(move || theme().secondary)
                        .text_color(move || theme().foreground)
                })
                .focus(|s| {
                    s.bg(move || theme().secondary)
                        .text_color(move || theme().foreground)
                })
                .accessibility_label(label)
                .child(ui::icon(glyph))
                .child(
                    view()
                        .child(text(label).text_sm().whitespace_nowrap())
                        .child(
                            text(hint)
                                .text_xs()
                                .text_color(move || theme().muted_foreground)
                                .whitespace_nowrap(),
                        ),
                )
        };
        ui::dropdown(trigger)
            .align(Align::End)
            .child(
                row(Icon::Files, "Choose files…", "One or more individual files")
                    .on_select(move || self.pick_files()),
            )
            .child(
                row(
                    Icon::Folder,
                    "Choose folders…",
                    "One or more folders, scanned recursively",
                )
                .on_select(move || self.pick_folders()),
            )
    }

    /// The window drag-and-drop: dropped folders are walked as a picked
    /// folder is, empty ones are named in an alert, and the rest is
    /// imported. Ignored while the storage folder is not ready.
    fn drop_paths(self, uris: &[String]) {
        if !self.storage_ready.get_untracked() {
            return;
        }
        let paths: Vec<String> = uris
            .iter()
            .filter_map(|uri| file_url_path(uri))
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        if paths.is_empty() {
            return;
        }
        let slug = self.schema_slug();
        let expanded = core(expand_drop_paths(paths, Some(slug)));
        self.spawn_task(async move {
            match expanded.await {
                Ok(found) => {
                    if !found.empty_folders.is_empty() {
                        ui::alert(empty_dropped_folders_alert(found.empty_folders.len()));
                    }
                    if !found.files.is_empty() {
                        self.files_selected(found.files, found.path_folder_roots);
                    }
                }
                Err(error) => {
                    log::error!("expand_drop_paths failed: {error}");
                    ui::alert(format!("Failed to read dropped items: {error}"));
                }
            }
        });
    }

    /// Makes `child` (the Library page) take OS file drops: the "Drop
    /// files to import" overlay shows while a drag is over it and the
    /// storage folder is ready.
    pub fn drop_target(self, child: impl IntoElement) -> View {
        let dragging = self.dragging;
        let ready = self.storage_ready;
        view()
            .flex_1()
            .min_h(px(0.0))
            .on_file_drag_enter(move || {
                if ready.get_untracked() {
                    dragging.set(true);
                }
            })
            .on_file_drag_leave(move || dragging.set(false))
            .on_file_drop(move |e: &FileDropEvent| {
                dragging.set(false);
                self.drop_paths(&e.uris);
            })
            .child(child)
            .child(when(
                move || dragging.get() && ready.get(),
                || {
                    view()
                        .absolute()
                        .inset_0()
                        .m_4()
                        .pointer_events(PointerEvents::None)
                        .items_center()
                        .justify_center()
                        .rounded_lg()
                        .border_2()
                        .border_dashed()
                        .border_color(move || theme().primary)
                        .bg(move || theme().primary.opacity(0.05))
                        .child(
                            text("Drop files to import")
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(move || theme().primary),
                        )
                },
            ))
    }
}
