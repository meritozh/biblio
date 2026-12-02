//! What the Cleanup cards share: v0.10.0's `rounded-lg border p-4` frame,
//! the title row with its count and action button, the confirm dialog of
//! a run, and the count refresh.

use crate::{
    runtime::Backend,
    ui::{self, ActionDialog, BtnSize, Icon, Variant},
};
use nsh_base::{ButtonElement, theme};
use nsh_core::LineHeight;
use nsh_core::prelude::*;
use std::rc::Rc;

/// Called after a successful run so the page refreshes what it derives.
pub(super) type AfterRun = Rc<dyn Fn()>;

/// `rounded-lg border bg-background p-4 space-y-3`.
pub(super) fn card_frame(id: &'static str) -> View {
    view()
        .test_id(id)
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .p_4()
        .gap_3()
}

/// The title row and description at the left, the Run button at the
/// right.
pub(super) fn card_header(
    glyph: Icon,
    title: &'static str,
    count: Signal<Option<i64>>,
    description: &'static str,
    run: ButtonElement,
) -> View {
    view()
        .flex_row()
        .items_start()
        .justify_between()
        .gap_3()
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .child(
                            ui::icon_sized(glyph, 14.0)
                                .text_color(move || theme().muted_foreground),
                        )
                        .child(
                            text(title)
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .role(AccessibilityRole::Header)
                                .child(
                                    text(move || match count.get() {
                                        Some(n) => format!(" · {n}"),
                                        None => String::new(),
                                    })
                                    .font_weight(FontWeight::NORMAL)
                                    .text_color(move || theme().muted_foreground),
                                ),
                        ),
                )
                .child(
                    ui::muted(description)
                        .text_xs()
                        .line_height(LineHeight::Multiple(1.625)),
                ),
        )
        .child(run)
}

/// The outline action button (`Run`, `Merge`) that spins while `running`.
pub(super) fn run_button(
    label: &'static str,
    running: Signal<bool>,
    disabled: impl Fn() -> bool + 'static,
) -> ButtonElement {
    ui::btn(Variant::Outline, BtnSize::Sm)
        .disabled(disabled)
        .child(when(running, || ui::spinner().size(px(14.0))))
        .child(ui::btn_label(
            move || if running.get() { "Running…" } else { label },
            BtnSize::Sm,
        ))
}

/// The confirm dialog of a card's run: Cancel and the action are disabled
/// while it runs, and it stays open until the run ends.
pub(super) fn run_dialog(
    open: Signal<bool>,
    running: Signal<bool>,
    content: impl Fn() -> (String, Text) + 'static,
    action: &'static str,
    on_action: impl Fn() + Clone + 'static,
) -> impl IntoElement {
    ui::action_dialog(
        open,
        move || {
            let (title, description) = content();
            ActionDialog {
                title: title.into(),
                description,
                cancel_label: "Cancel".into(),
                action_label: Box::new(move || {
                    if running.get() {
                        "Running…".into()
                    } else {
                        action.into()
                    }
                }),
                action_disabled: Box::new(move || running.get()),
                destructive: false,
            }
        },
        move || {
            if !running.get_untracked() {
                on_action()
            }
        },
        move || {
            if !running.get_untracked() {
                open.set(false)
            }
        },
    )
}

/// Reads a count into `count`; a failure clears it.
pub(super) fn refresh_count<F>(
    owner: Owner,
    backend: Backend,
    count: Signal<Option<i64>>,
    what: &'static str,
    command: impl FnOnce(biblio_core::Library) -> F + 'static,
) where
    F: Future<Output = Result<i64, String>> + Send + 'static,
{
    let result = backend.call(command);
    owner.run(|| {
        spawn(async move {
            match result.await {
                Ok(n) => count.try_set(Some(n)),
                Err(e) => {
                    log::error!("Failed to count {what}: {e}");
                    count.try_set(None)
                }
            };
        })
    });
}
