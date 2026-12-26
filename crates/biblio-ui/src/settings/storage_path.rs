//! Storage: v0.10.0's `StoragePathSetting`.

use super::{heading, loading};
use crate::{
    errors::translate_error,
    runtime::backend,
    ui::{self, BtnSize, Icon, Variant, icon, token},
};
use biblio_core::commands::settings::{settings_get, settings_set};
use nsh_base::{input, theme};
use nsh_core::{file_dialog::OpenDialog, prelude::*};
use std::time::Duration;

/// The storage folder: shows it, and picks another with the system's
/// folder dialog.
pub fn section() -> AnyElement {
    let backend = backend();
    let storage_path = signal(None::<String>);
    let is_loading = signal(true);
    let saving = signal(false);
    let selecting = stored(false);
    let save_seq = stored(0_u64);
    let error = signal(None::<String>);
    let success = signal(false);

    backend.run(
        |lib| settings_get(lib, "storage_path".into()),
        move |path| {
            batch(|| {
                storage_path.set(path);
                is_loading.set(false);
            })
        },
        |e| log::error!("settings_get(storage_path) failed: {e}"),
    );

    let select_folder = move || {
        if saving.get_untracked() || selecting.with(|busy| *busy) {
            return;
        }
        selecting.replace(true);
        let picked = pick_paths(OpenDialog::folders().title("Select Storage Folder"));
        spawn(async move {
            let selected = match picked.await {
                Ok(Some(paths)) => paths.into_iter().next(),
                Ok(None) => None,
                Err(e) => {
                    log::warn!("no folder dialog: {e}");
                    None
                }
            };
            selecting.replace(false);
            let Some(selected) = selected else { return };
            let selected = selected.to_string_lossy().into_owned();
            let seq = save_seq.with(|n| {
                *n += 1;
                *n
            });
            batch(|| {
                saving.set(true);
                error.set(None);
                success.set(false);
            });
            let value = selected.clone();
            let result = backend
                .call(move |lib| settings_set(lib, "storage_path".into(), value))
                .await;
            if !save_seq.with(|n| *n == seq) {
                saving.set(false);
                return;
            }
            match result {
                Ok(()) => {
                    batch(|| {
                        storage_path.set(Some(selected));
                        success.set(true);
                        saving.set(false);
                    });
                    set_timeout(Duration::from_secs(3), move || {
                        if save_seq.with(|n| *n == seq) {
                            success.set(false);
                        }
                    });
                }
                Err(e) => batch(|| {
                    error.set(Some(translate_error(&e)));
                    saving.set(false);
                }),
            }
        });
    };

    // v0.10.0 tested the value's truthiness: an empty path is none.
    let has_path = move || storage_path.with(|p| p.as_deref().is_some_and(|p| !p.is_empty()));
    when(is_loading, || loading(100.0))
        .otherwise(move || {
            view()
                .gap_3()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .child(heading(
                            "Storage Path",
                            "Files will be organized in category folders",
                        ))
                        .child(
                            ui::button_with(
                                Variant::Outline,
                                BtnSize::Sm,
                                Some(Icon::FolderOpen),
                                move || {
                                    if has_path() {
                                        "Change"
                                    } else {
                                        "Select Folder"
                                    }
                                },
                            )
                            .disabled(saving)
                            .on_press(select_folder),
                        ),
                )
                .child(
                    when(has_path, move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .child(
                                ui::field_style(input())
                                    .flex_1()
                                    .label("Storage path")
                                    .value(move || storage_path.get().unwrap_or_default())
                                    .readonly(true)
                                    .font_family(ui::mono_family)
                                    .bg(move || theme().secondary),
                            )
                            .child(when(success, || {
                                icon(Icon::Check).text_color(move || token("success"))
                            }))
                    })
                    .otherwise(|| {
                        view()
                            .flex_row()
                            .items_center()
                            .gap_2()
                            .p_3()
                            .rounded_xl()
                            .border_1()
                            .border_color(move || token("warning").opacity(0.3))
                            .bg(move || token("warning-muted"))
                            .text_color(move || token("warning"))
                            .child(icon(Icon::AlertCircle))
                            .child(text("Select a storage folder to start adding files").text_sm())
                    }),
                )
                .child(when(
                    move || error.with(Option::is_some),
                    move || {
                        text(move || error.get().unwrap_or_default())
                            .text_sm()
                            .text_color(move || theme().destructive)
                    },
                ))
        })
        .into_element()
}
