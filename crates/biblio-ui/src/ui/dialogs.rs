//! v0.10.0's `Dialog` and `AlertDialog`: a dimmed layer over the window with
//! a centered `bg-background p-6 rounded-xl shadow-lg` panel, and the
//! browser's `alert()` / `confirm()` as the system's alert.

use super::{BtnSize, Icon, Variant, btn, btn_label, icon};
use nsh_base::{alert_dialog, dialog, theme};
use nsh_core::prelude::*;

/// A centered modal panel while `open` holds. Escape and a press outside
/// call `on_close`; the panel is `max_width` points wide at most
/// (`max-w-lg` is 512).
pub fn modal(
    open: impl IntoReactive<bool> + 'static,
    max_width: f32,
    on_close: impl Fn() + Clone + 'static,
    content: impl Fn() -> AnyElement + 'static,
) -> impl IntoElement {
    let content = std::rc::Rc::new(content);
    when(open, move || {
        let content = content.clone();
        let close = on_close.clone();
        dialog()
            .animation(ModalAnimation::Fade)
            .on_cancel(move || close())
            .flex_1()
            .items_center()
            .justify_center()
            .p_6()
            .bg(rgba(0x0000_0066))
            .child(
                view()
                    .w_full()
                    .max_w(px(max_width))
                    .max_h(percentage(0.9))
                    .bg(move || theme().background)
                    .text_color(move || theme().foreground)
                    .rounded_2xl()
                    .overflow_hidden()
                    .border_1()
                    .border_color(move || theme().border)
                    .shadow_lg()
                    .on_press(|| {})
                    .child(untracked(|| content())),
            )
    })
}

/// The close button at a dialog's top-right corner (`DialogContent`'s X).
pub fn modal_close(on_close: impl Fn() + 'static) -> impl IntoElement {
    btn(Variant::Outline, BtnSize::Icon)
        .size_8()
        .absolute()
        .top_4()
        .right_4()
        .accessibility_label("Close")
        .on_press(on_close)
        .child(icon(Icon::X))
}

/// `DialogTitle`: editorial serif headline (`headline-md`: 20px/28px medium).
pub fn modal_title(content: impl IntoReactive<SharedString>) -> Text {
    super::serif_text(content)
        .text_size(px(20.0))
        .line_height(px(28.0))
        .role(AccessibilityRole::Header)
}

/// `DialogDescription`: `text-sm text-muted-foreground`.
pub fn modal_description(content: impl IntoReactive<SharedString>) -> Text {
    text(content)
        .text_sm()
        .text_color(move || theme().muted_foreground)
}

/// `DialogFooter`: buttons in a row, at the end.
pub fn modal_footer() -> View {
    view().flex_row().justify_end().gap_2()
}

/// The browser's `alert(message)`: the system's alert with one OK.
pub fn alert(message: impl Into<String>) {
    let shown = alert_dialog()
        .title(message.into())
        .cancel("ok", "OK")
        .show();
    spawn(async move {
        let _ = shown.await;
    });
}

/// The browser's `confirm(message)`: the system's alert; `then` hears
/// whether the user pressed OK.
pub fn confirm(message: impl Into<String>, then: impl FnOnce(bool) + 'static) {
    let shown = alert_dialog()
        .title(message.into())
        .cancel("cancel", "Cancel")
        .action("ok", "OK")
        .show();
    spawn(async move {
        let ok = shown
            .await
            .is_ok_and(|answer| answer.action.as_deref() == Some("ok"));
        then(ok);
    });
}

/// What a [`confirm_dialog`] asks.
pub struct ConfirmOptions {
    pub title: SharedString,
    pub description: SharedString,
    pub confirm_label: SharedString,
    pub destructive: bool,
}

/// v0.10.0's styled `AlertDialog`: title, description, Cancel and the
/// action (destructive by default). `on_confirm` runs on the action; both
/// buttons close it through `on_close`.
pub fn confirm_dialog(
    open: impl IntoReactive<bool> + 'static,
    options: impl Fn() -> ConfirmOptions + 'static,
    on_confirm: impl Fn() + Clone + 'static,
    on_close: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    let close = on_close.clone();
    modal(open, 512.0, on_close, move || {
        let ConfirmOptions {
            title,
            description,
            confirm_label,
            destructive,
        } = options();
        let cancel = close.clone();
        let done = close.clone();
        let confirm = on_confirm.clone();
        view()
            .p_6()
            .gap_4()
            .role(AccessibilityRole::AlertDialog)
            .child(
                view()
                    .gap_2()
                    .child(modal_title(title))
                    .child(modal_description(description)),
            )
            .child(
                modal_footer()
                    .child(
                        btn(Variant::Outline, BtnSize::Default)
                            .on_press(move || cancel())
                            .child(btn_label("Cancel", BtnSize::Default)),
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
                        .on_press(move || {
                            confirm();
                            done();
                        })
                        .child(btn_label(confirm_label.clone(), BtnSize::Default)),
                    ),
            )
            .into_element()
    })
}
