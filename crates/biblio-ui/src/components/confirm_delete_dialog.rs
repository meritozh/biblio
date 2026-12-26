//! v0.10.0's `ConfirmDeleteDialog`: asks before a file leaves the library.
//! (`DeleteConfirmDialog.tsx` had no caller in v0.10.0 and is not ported.)

use super::{Handler, LocalFuture, reader};
use crate::ui::{self, BtnSize, Variant};
use nsh_core::prelude::*;
use std::rc::Rc;

/// `ConfirmDeleteDialogProps`.
#[derive(Clone)]
pub struct ConfirmDeleteDialogProps {
    /// Tracked.
    pub open: Rc<dyn Fn() -> bool>,
    pub on_open_change: Rc<dyn Fn(bool)>,
    /// Tracked.
    pub file_name: Rc<dyn Fn() -> String>,
    /// Deletes; an error is shown and keeps the dialog open.
    pub on_confirm: Rc<dyn Fn() -> LocalFuture<Result<(), String>>>,
}

/// The "Delete file?" alert.
pub fn confirm_delete_dialog(props: ConfirmDeleteDialogProps) -> impl IntoElement {
    let owner = Owner::current();
    let open = reader(props.open.clone());
    let file_name = reader(props.file_name.clone());
    let set_open = Handler::new(props.on_open_change.clone());
    let on_confirm = stored(props.on_confirm.clone());
    let deleting = signal(false);
    let open_seq = stored(0_u64);
    effect(move || {
        let _ = open.get();
        open_seq.with(|n| *n += 1);
    });

    let confirm = move || {
        if deleting.get_untracked() {
            return;
        }
        let seq = open_seq.with(|n| *n);
        deleting.set(true);
        let deleted = on_confirm.with(|f| f());
        owner.run(|| {
            spawn(async move {
                match deleted.await {
                    Ok(()) => {
                        if open_seq.with(|n| *n == seq) {
                            set_open.call(false);
                        }
                    }
                    Err(error) => {
                        log::error!("Failed to delete: {error}");
                        ui::alert(format!("Failed to delete: {error}"));
                    }
                }
                deleting.set(false);
            })
        });
    };
    let cancel = move || {
        if !deleting.get_untracked() {
            set_open.call(false);
        }
    };

    ui::modal(
        move || open.get(),
        512.0,
        cancel,
        move || {
            view()
                .p_6()
                .gap_4()
                .role(AccessibilityRole::AlertDialog)
                .child(
                    view()
                        .gap_2()
                        .child(ui::modal_title("Delete file?"))
                        .child(ui::modal_description(move || {
                            format!(
                                "Remove \"{}\" from your library? The original file will not be deleted from disk.",
                                file_name.get()
                            )
                        })),
                )
                .child(
                    ui::modal_footer()
                        .child(
                            ui::btn(Variant::Outline, BtnSize::Default)
                                .disabled(deleting)
                                .on_press(cancel)
                                .child(ui::btn_label("Cancel", BtnSize::Default)),
                        )
                        .child(
                            ui::btn(Variant::Destructive, BtnSize::Default)
                                .disabled(deleting)
                                .on_press(confirm)
                                .child(ui::btn_label(
                                    move || if deleting.get() { "Deleting..." } else { "Delete" },
                                    BtnSize::Default,
                                )),
                        ),
                )
                .into_element()
        },
    )
}
