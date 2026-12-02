//! v0.10.0's `AlertDialog` whose action runs work before it closes
//! (`e.preventDefault()` on the action, then the caller closes it when the
//! work succeeds), with a busy label and a disabled action.

use super::{BtnSize, Variant, btn, btn_label, modal, modal_footer, modal_title};
use nsh_core::prelude::*;

/// What an [`action_dialog`] shows. The texts are read when it opens; the
/// action's label and whether it is disabled follow their signals.
pub struct ActionDialog {
    pub title: SharedString,
    /// The description, usually `ui::modal_description(..)`, with spans.
    pub description: Text,
    pub cancel_label: SharedString,
    pub action_label: Box<dyn Fn() -> SharedString>,
    pub action_disabled: Box<dyn Fn() -> bool>,
    /// The action in the destructive look (the pages' deletes).
    pub destructive: bool,
}

/// An alert dialog while `open` holds: title, description, the cancel
/// button and the action. The action calls `on_action` and leaves the
/// dialog open; Cancel, Escape and a press outside call `on_close`.
pub fn action_dialog(
    open: impl IntoReactive<bool> + 'static,
    content: impl Fn() -> ActionDialog + 'static,
    on_action: impl Fn() + Clone + 'static,
    on_close: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    let close = on_close.clone();
    modal(open, 512.0, on_close, move || {
        let ActionDialog {
            title,
            description,
            cancel_label,
            action_label,
            action_disabled,
            destructive,
        } = content();
        let cancel = close.clone();
        let act = on_action.clone();
        view()
            .p_6()
            .gap_4()
            .role(AccessibilityRole::AlertDialog)
            .child(view().gap_2().child(modal_title(title)).child(description))
            .child(
                modal_footer()
                    .child(
                        btn(Variant::Outline, BtnSize::Default)
                            .on_press(move || cancel())
                            .child(btn_label(cancel_label, BtnSize::Default)),
                    )
                    .child(
                        btn(
                            if destructive {
                                Variant::Destructive
                            } else {
                                Variant::Default
                            },
                            BtnSize::Default,
                        )
                        .disabled(action_disabled)
                        .on_press(move || act())
                        .child(btn_label(action_label, BtnSize::Default)),
                    ),
            )
            .into_element()
    })
}
