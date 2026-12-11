//! v0.10.0's `FileContextMenu.tsx`: the `…` menu on a file card.

use super::{Callback, Reader};
use crate::{
    model::{FileEntry, file_store::file_store},
    runtime::backend,
    transfers::transfers,
    ui::{self, BtnSize, Icon, Variant, btn, icon, icon_sized, token},
};
use biblio_core::commands::{
    cache::{cache_clear, cache_open},
    file::update_favorite::file_set_favorite,
    text_open::Entry,
};
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use std::collections::HashMap;

/// Visual variant for the card context menu's `…` trigger button.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TriggerStyle {
    Standard,
    EditorialGhost,
    ArtworkOverlay,
}

/// The actions of one file: Open, Edit, favorite, Delete, Show in Finder,
/// Copy Path, and the storage actions its state allows (Upload to cloud,
/// Download, Clear cache). Upload and Download need `remote_enabled`, and
/// show a disabled "…ing" row while the file is queued. `file` is read in
/// bindings and handlers; while it is `None` the menu does nothing.
pub fn file_context_menu(
    file: Reader<Option<FileEntry>>,
    on_edit: Callback<FileEntry>,
    on_delete: Callback<FileEntry>,
    remote_enabled: Reader<bool>,
) -> impl IntoElement {
    file_context_menu_with_style(
        file,
        on_edit,
        on_delete,
        remote_enabled,
        TriggerStyle::Standard,
    )
}

/// Same action menu as [`file_context_menu`], selecting `style` for the `…` trigger.
pub(crate) fn file_context_menu_with_style(
    file: Reader<Option<FileEntry>>,
    on_edit: Callback<FileEntry>,
    on_delete: Callback<FileEntry>,
    remote_enabled: Reader<bool>,
    style: TriggerStyle,
) -> impl IntoElement {
    let files = file_store();
    let backend = backend();
    let book = use_context::<crate::reader::ReaderNav>();
    let queues = transfers();
    let file = computed(move || file());
    let remote_enabled = computed(move || remote_enabled());
    let current = move || file.get_untracked();
    let flag = move |f: fn(&FileEntry) -> bool| move || file.with(|x| x.as_ref().is_some_and(f));

    let is_remote = |f: &FileEntry| f.storage_kind.as_deref() == Some("remote");
    let has_cache = |f: &FileEntry| f.local_cache_path.as_deref().is_some_and(|p| !p.is_empty());
    // A local row, or a remote row the download worker cached.
    let has_local_copy = computed(flag(|f| {
        f.storage_kind.as_deref() != Some("remote")
            || f.local_cache_path.as_deref().is_some_and(|p| !p.is_empty())
    }));
    // The built-in readers download remote TXT and comic archives themselves.
    let app_state = use_context::<crate::store::AppState>();
    let can_open = computed(move || {
        has_local_copy.get()
            || file.with(|f| {
                f.as_ref().is_some_and(|f| {
                    named_txt(f) || named_manga(f, app_state)
                })
            })
    });
    let is_favorite = computed(flag(|f| f.is_favorite));
    let can_upload =
        computed(move || !file.with(|f| f.as_ref().is_some_and(is_remote)) && remote_enabled.get());
    let can_download = computed(move || {
        file.with(|f| f.as_ref().is_some_and(|f| is_remote(f) && !has_cache(f)))
            && remote_enabled.get()
    });
    let can_clear_cache = computed(flag(|f| {
        f.storage_kind.as_deref() == Some("remote")
            && f.local_cache_path.as_deref().is_some_and(|p| !p.is_empty())
    }));
    let id = move || file.with(|f| f.as_ref().map(|f| f.id));
    let is_uploading = computed(move || id().is_some_and(|id| queues.uploads.is_in_flight(id)));
    let is_downloading = computed(move || id().is_some_and(|id| queues.downloads.is_in_flight(id)));

    let names = move |f: &FileEntry| HashMap::from([(f.id, f.display_name.clone())]);

    let open = move || {
        let Some(f) = current() else { return };
        if let Some(book) = book {
            book.activate(f.id, f.display_name, Entry::DetailOpen);
            return;
        }
        backend.run(
            move |lib| cache_open(lib, f.id),
            |_| {},
            |error| {
                log::error!("Failed to open file: {error}");
                ui::alert(format!("Failed to open: {error}"));
            },
        );
    };
    let reveal = move || {
        let Some(f) = current() else { return };
        let target = if is_remote(&f) {
            f.local_cache_path.clone()
        } else {
            Some(f.path.clone())
        };
        let Some(target) = target.filter(|t| !t.is_empty()) else {
            return;
        };
        let shown = reveal_path(target);
        spawn(async move {
            if let Err(error) = shown.await {
                log::error!("Failed to reveal file: {error}");
            }
        });
    };
    let copy_path = move || {
        if let Some(f) = current() {
            let _ = set_clipboard_text(f.path);
        }
    };
    let toggle_favorite = move || {
        let Some(f) = current() else { return };
        let (id, next) = (f.id, !f.is_favorite);
        backend.run(
            move |lib| file_set_favorite(lib, id, next),
            move |_| files.patch_file(id, |f| f.is_favorite = next),
            |error| {
                log::error!("Failed to update favorite: {error}");
                ui::alert(format!("Failed to update favorite: {error}"));
            },
        );
    };
    let clear_cache = move || {
        let Some(f) = current() else { return };
        let id = f.id;
        ui::confirm(
            "Delete the local cache copy of this file?\n\n\
             The remote copy stays on Baidu Pan; you can re-download anytime.",
            move |ok| {
                if !ok {
                    return;
                }
                backend.run(
                    move |lib| cache_clear(lib, id),
                    move |_| files.patch_file(id, |f| f.local_cache_path = None),
                    |error| {
                        log::error!("Failed to clear cache: {error}");
                        ui::alert(format!("Failed to clear cache: {error}"));
                    },
                );
            },
        );
    };
    let upload = move || {
        if let Some(f) = current() {
            queues.uploads.enqueue(vec![f.id], names(&f));
        }
    };
    let download = move || {
        if let Some(f) = current() {
            queues.downloads.enqueue(vec![f.id], names(&f));
        }
    };
    let edit = move || {
        if let Some(f) = current() {
            on_edit(f);
        }
    };
    let delete = move || {
        if let Some(f) = current() {
            on_delete(f);
        }
    };

    let label = move || -> Option<SharedString> {
        let name = file.with(|f| {
            f.as_ref()
                .map(|f| f.display_name.clone())
                .unwrap_or_default()
        });
        Some(format!("Actions for {name}").into())
    };
    let compact_trigger = || {
        button()
            .size(px(22.0))
            .items_center()
            .justify_center()
            .rounded_sm()
            .transition_colors()
            .duration(120.0)
            .ease_out()
            .cursor_pointer()
            .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
            .accessibility_label(label)
            .child(icon_sized(Icon::MoreHorizontal, 14.0))
    };
    let trigger = match style {
        TriggerStyle::Standard => btn(Variant::Ghost, BtnSize::Icon)
            .size_8()
            .accessibility_label(label)
            .child(icon(Icon::MoreHorizontal)),
        TriggerStyle::EditorialGhost => compact_trigger()
            .text_color(move || theme().muted_foreground)
            .hover(|s| {
                s.bg(move || theme().foreground.opacity(0.07))
                    .text_color(move || theme().foreground)
            }),
        TriggerStyle::ArtworkOverlay => compact_trigger()
            .border_1()
            .border_color(move || token("cover-overlay-border"))
            .bg(move || token("cover-overlay-bg"))
            .text_color(move || token("cover-overlay-fg"))
            .hover(|s| s.bg(move || token("cover-overlay-bg-hover"))),
    };

    ui::dropdown(trigger)
        .align(Align::End)
        .child(when(can_open, move || {
            ui::menu_row(Some(Icon::Play), "Open").on_select(open)
        }))
        .child(ui::menu_row(Some(Icon::Pencil), "Edit").on_select(edit))
        .child(
            when(is_favorite, move || {
                ui::menu_row(Some(Icon::StarOff), "Remove favorite").on_select(toggle_favorite)
            })
            .otherwise(move || {
                ui::menu_row(Some(Icon::Star), "Add favorite").on_select(toggle_favorite)
            }),
        )
        .child(ui::menu_row_destructive(Some(Icon::Trash2), "Delete").on_select(delete))
        .child(ui::menu_rule())
        .child(when(has_local_copy, move || {
            ui::menu_row(Some(Icon::FolderOpen), "Show in Finder").on_select(reveal)
        }))
        .child(ui::menu_row(Some(Icon::Copy), "Copy Path").on_select(copy_path))
        .child(when(
            move || can_upload.get() || can_download.get() || can_clear_cache.get(),
            ui::menu_rule,
        ))
        .child(when(can_upload, move || {
            ui::menu_row(Some(Icon::Upload), move || -> SharedString {
                if is_uploading.get() {
                    "Uploading…".into()
                } else {
                    "Upload to cloud".into()
                }
            })
            .disabled(is_uploading)
            .on_select(upload)
        }))
        .child(when(can_download, move || {
            ui::menu_row(Some(Icon::Download), move || -> SharedString {
                if is_downloading.get() {
                    "Downloading…".into()
                } else {
                    "Download".into()
                }
            })
            .disabled(is_downloading)
            .on_select(download)
        }))
        .child(when(can_clear_cache, move || {
            ui::menu_row(Some(Icon::XCircle), "Clear cache").on_select(clear_cache)
        }))
}

/// Whether the recorded filename is a TXT (the reader's own check is
/// `text_open::target`; this only decides whether to offer Open).
fn named_txt(f: &FileEntry) -> bool {
    recorded_ext(f).is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
}

fn recorded_ext(f: &FileEntry) -> Option<&str> {
    f.original_path
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .unwrap_or(&f.path)
        .rsplit_once('.')
        .map(|(_, ext)| ext)
}

/// Whether the recorded filename is a comic archive opened by Manga Reader.
fn named_manga(f: &FileEntry, app_state: Option<crate::store::AppState>) -> bool {
    let Some(ext) = recorded_ext(f).map(str::to_ascii_lowercase) else {
        return false;
    };
    if matches!(ext.as_str(), "cbz" | "cbr" | "cb7" | "cbt") {
        return true;
    }
    if !matches!(ext.as_str(), "zip" | "rar" | "7z" | "tar") {
        return false;
    }
    let Some(state) = app_state else {
        return false;
    };
    let Some(cat_id) = f.category_id else {
        return false;
    };
    state.categories.with(|cats| {
        let Some(cat) = cats.iter().find(|c| c.id == cat_id) else {
            return false;
        };
        state.schemas.with(|schemas| {
            crate::model::category_schema::schema_def_by_slug(schemas, Some(&cat.schema_slug))
                .map(|def| def.schema.pipeline_template.eq_ignore_ascii_case("comic"))
                .unwrap_or_else(|| cat.schema_slug.eq_ignore_ascii_case("comic"))
        })
    })
}
