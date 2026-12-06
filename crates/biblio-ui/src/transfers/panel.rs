//! The floating progress panels (`RemoteUploadProgressPanel`,
//! `RemoteDownloadProgressPanel`, `RemoteDeleteProgressPanel`) and the
//! corner stack `HomeOverlays` placed them in.

use super::{TransferKind, TransferQueue, TransferRow, TransferStatus, format_bytes, transfers};
use crate::ui::{Icon, icon_sized, spinner, token};
use nsh_base::{button, theme};
use nsh_core::prelude::*;

const MAX_VISIBLE_ROWS: usize = 8;

/// What differs between the three panels.
struct PanelCopy {
    title: &'static str,
    /// The minimized strip's verb: `done`, `downloaded`, `deleted`.
    strip_verb: &'static str,
    expand_label: &'static str,
    /// `uploads`, `downloads`, `deletes`.
    plural: &'static str,
    row_height: f32,
}

fn copy(kind: TransferKind) -> PanelCopy {
    match kind {
        TransferKind::Upload => PanelCopy {
            title: "Uploading to Baidu Pan",
            strip_verb: "done",
            expand_label: "Expand upload panel",
            plural: "uploads",
            row_height: 48.0,
        },
        TransferKind::Download => PanelCopy {
            title: "Downloading from Baidu Pan",
            strip_verb: "downloaded",
            expand_label: "Expand download panel",
            plural: "downloads",
            row_height: 48.0,
        },
        TransferKind::Delete => PanelCopy {
            title: "Deleting files",
            strip_verb: "deleted",
            expand_label: "Expand delete panel",
            plural: "deletes",
            row_height: 36.0,
        },
    }
}

/// The panels of the upload, download and delete queues, stacked from the
/// bottom-right corner of the surface they are placed in (`fixed bottom-4
/// right-4 z-50 flex-col-reverse gap-2 items-end`). Each shows while its
/// queue's `show_panel` holds.
pub fn transfer_panels() -> impl IntoElement {
    let t = transfers();
    view()
        .absolute()
        .bottom_4()
        .right_4()
        .z_index(50)
        .flex_col_reverse()
        .items_end()
        .gap_2()
        .child(panel(t.uploads))
        .child(panel(t.downloads))
        .child(panel(t.deletes))
}

fn panel(queue: TransferQueue) -> impl IntoElement {
    when(
        move || queue.with(|s| s.show_panel),
        move || {
            when(
                move || queue.with(|s| s.minimized),
                move || minimized(queue),
            )
            .otherwise(move || expanded(queue))
        },
    )
}

fn small_icon(glyph: Icon) -> Svg {
    icon_sized(glyph, 14.0)
}

fn spin() -> Svg {
    spinner().size(px(14.0))
}

/// The in-flight tint: primary, destructive for deletes.
fn active_color(kind: TransferKind) -> AdaptiveColor {
    if kind == TransferKind::Delete {
        theme().destructive
    } else {
        theme().primary
    }
}

fn minimized(queue: TransferQueue) -> impl IntoElement {
    let kind = queue.kind();
    let copy = copy(kind);
    let counts = move || queue.with(|s| s.counts());
    let state_icon = dynamic(move || {
        let c = counts();
        let shape = if c.in_flight() > 0 {
            0
        } else if c.failed > 0 {
            1
        } else {
            2
        };
        untracked(move || match shape {
            0 => spin().text_color(move || active_color(kind)).into_element(),
            1 => small_icon(Icon::AlertCircle)
                .text_color(move || theme().destructive)
                .into_element(),
            _ if kind == TransferKind::Delete => small_icon(Icon::Trash2)
                .text_color(move || theme().muted_foreground)
                .into_element(),
            _ => small_icon(Icon::CheckCircle2)
                .text_color(move || token("success"))
                .into_element(),
        })
    });
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .pl_3()
        .pr(px(6.0))
        .py_1()
        .rounded_full()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .shadow_lg()
        .child(state_icon)
        .child(
            view()
                .flex_row()
                .child(
                    text(move || {
                        let c = counts();
                        format!("{}/{} {}", c.done, c.total, copy.strip_verb)
                    })
                    .text_xs()
                    .text_color(move || theme().foreground.opacity(0.8)),
                )
                .child(when(
                    move || counts().failed > 0,
                    move || {
                        text(move || format!("· {}", counts().failed))
                            .text_xs()
                            .ml(px(6.0))
                            .text_color(move || theme().destructive)
                    },
                )),
        )
        .child(
            button()
                .p_1()
                .rounded_full()
                .accessibility_label(copy.expand_label)
                .text_color(move || theme().muted_foreground)
                .hover(|s| s.text_color(move || theme().foreground))
                .on_press(move || queue.expand())
                .child(small_icon(Icon::ChevronUp)),
        )
}

fn header_button(glyph: Icon) -> nsh_base::ButtonElement {
    button()
        .p_1()
        .rounded_md()
        .transition_colors()
        .duration(120.0)
        .ease_out()
        .text_color(move || theme().muted_foreground)
        .hover(|s| s.text_color(move || theme().foreground))
        .disabled_style(|s| s.opacity(0.3))
        .child(icon_sized(glyph, 16.0))
}

fn expanded(queue: TransferQueue) -> impl IntoElement {
    let copy = copy(queue.kind());
    let counts = move || queue.with(|s| s.counts());
    let can_dismiss = move || counts().in_flight() == 0;
    view()
        .w(px(320.0))
        .max_h(percentage(0.6))
        .rounded_xl()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().card)
        .shadow_lg()
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(move || theme().border)
                .child(text(copy.title).text_sm().font_weight(FontWeight::SEMIBOLD))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(2.0))
                        .child(
                            view().tooltip(crate::ui::hint("Minimize")).child(
                                header_button(Icon::ChevronDown)
                                    .accessibility_label("Minimize panel")
                                    .on_press(move || queue.minimize()),
                            ),
                        )
                        .child(
                            view()
                                .tooltip(crate::ui::hint(move || -> SharedString {
                                    if can_dismiss() {
                                        "Dismiss".into()
                                    } else {
                                        format!("Wait for {} to finish", copy.plural).into()
                                    }
                                }))
                                .child(
                                    header_button(Icon::X)
                                        .disabled(move || !can_dismiss())
                                        .accessibility_label(move || -> Option<SharedString> {
                                            Some(if can_dismiss() {
                                                "Dismiss panel".into()
                                            } else {
                                                format!(
                                                    "Cannot dismiss while {} are in flight",
                                                    copy.plural
                                                )
                                                .into()
                                            })
                                        })
                                        .on_press(move || queue.dismiss()),
                                ),
                        ),
                ),
        )
        .child(rows(queue, copy.row_height))
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .px_3()
                .py_2()
                .border_t_1()
                .border_color(move || theme().border)
                .text_color(move || theme().muted_foreground)
                .child(
                    view()
                        .flex_row()
                        .child(
                            crate::ui::mono(move || {
                                let c = counts();
                                format!("{}/{} done", c.done, c.total)
                            })
                            .text_xs(),
                        )
                        .child(when(
                            move || counts().failed > 0,
                            move || {
                                crate::ui::mono(move || format!("· {} failed", counts().failed))
                                    .text_xs()
                                    .ml(px(6.0))
                                    .text_color(move || theme().destructive)
                            },
                        ))
                        .child(when(
                            move || counts().in_flight() > 0,
                            move || {
                                crate::ui::mono(move || {
                                    format!("· {} in flight", counts().in_flight())
                                })
                                .text_xs()
                                .ml(px(6.0))
                            },
                        )),
                )
                .child(when(
                    move || {
                        let c = counts();
                        c.total > c.in_flight()
                    },
                    move || {
                        button()
                            .on_press(move || queue.clear_completed())
                            .hover(|s| s.text_color(move || theme().foreground))
                            .child(text("Clear completed").text_xs())
                    },
                )),
        )
}

fn rows(queue: TransferQueue, row_height: f32) -> impl IntoElement {
    let kind = queue.kind();
    let count = move || queue.with(|s| s.rows.len());
    virtual_list(count, move |at| {
        let row = computed(move || queue.with(|s| s.rows.get(at.index()).cloned()));
        let field = move |f: fn(&TransferRow) -> String| {
            move || row.with(|r| r.as_ref().map(f).unwrap_or_default())
        };
        let status = computed(move || row.with(|r| r.as_ref().map(|r| r.status)));
        let error_shown = move || {
            row.with(|r| {
                r.as_ref()
                    .is_some_and(|r| r.status == TransferStatus::Error && r.error.is_some())
            })
        };
        let progress_shown = move || {
            matches!(kind, TransferKind::Upload | TransferKind::Download)
                && !error_shown()
                && row.with(|r| r.as_ref().is_some_and(TransferRow::has_progress))
        };
        view()
            .h(px(row_height))
            .flex_row()
            .items_center()
            .gap_2()
            .px_3()
            .hover(|s| s.bg(move || theme().secondary.opacity(0.5)))
            .child(dynamic(move || {
                let status = status.get();
                untracked(move || status_icon(kind, status))
            }))
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(
                        text(field(|r| r.file_name.clone()))
                            .text_xs()
                            .number_of_lines(1),
                    )
                    .child(when(error_shown, move || {
                        text(field(|r| r.error.clone().unwrap_or_default()))
                            .text_size(px(10.0))
                            .number_of_lines(1)
                            .text_color(move || theme().destructive)
                    }))
                    .child(when(progress_shown, move || {
                        let percent = move || {
                            row.with(|r| r.as_ref().and_then(TransferRow::percent).unwrap_or(0))
                        };
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(6.0))
                            .mt(px(2.0))
                            .child(
                                view()
                                    .flex_1()
                                    .h_1()
                                    .rounded_full()
                                    .overflow_hidden()
                                    .bg(move || theme().secondary)
                                    .child(
                                        view()
                                            .h_full()
                                            .w(move || percentage(percent() as f32 / 100.0))
                                            .bg(move || theme().primary),
                                    ),
                            )
                            .child(
                                crate::ui::mono(move || {
                                    let bps = row
                                        .with(|r| r.as_ref().map_or(0.0, |r| r.bytes_per_second));
                                    let speed = if bps > 0.0 {
                                        format!(" · {}/s", format_bytes(bps))
                                    } else {
                                        String::new()
                                    };
                                    format!("{}%{speed}", percent())
                                })
                                .text_size(px(10.0))
                                .tabular_nums()
                                .text_color(move || theme().muted_foreground),
                            )
                    })),
            )
            .child(
                crate::ui::mono(move || {
                    row.with(|r| r.as_ref().map(|r| status_label(kind, r)).unwrap_or(""))
                })
                .text_size(px(10.0))
                .text_color(move || theme().muted_foreground),
            )
            .child(when(
                move || {
                    kind != TransferKind::Delete
                        && status.get().is_some_and(TransferStatus::in_flight)
                },
                move || {
                    button()
                        .p(px(2.0))
                        .rounded_md()
                        .accessibility_label("Cancel transfer")
                        .text_color(move || theme().muted_foreground)
                        .hover(|s| s.text_color(move || theme().destructive))
                        .on_press(move || {
                            if let Some(id) = row.with(|r| r.as_ref().map(|r| r.file_id)) {
                                queue.cancel(id);
                            }
                        })
                        .child(icon_sized(Icon::X, 12.0))
                },
            ))
    })
    .keys(move || queue.with(|s| s.rows.iter().map(|r| r.file_id).collect::<Vec<_>>()))
    .estimated_item_size(px(row_height))
    .h(move || px(count().min(MAX_VISIBLE_ROWS) as f32 * row_height))
}

fn status_icon(kind: TransferKind, status: Option<TransferStatus>) -> AnyElement {
    match status {
        None => view().into_element(),
        Some(TransferStatus::Pending) => small_icon(Icon::Clock)
            .text_color(move || theme().muted_foreground)
            .into_element(),
        Some(TransferStatus::Active) => {
            spin().text_color(move || active_color(kind)).into_element()
        }
        Some(TransferStatus::Success) => small_icon(Icon::CheckCircle2)
            .text_color(move || token("success"))
            .into_element(),
        Some(TransferStatus::Error) => small_icon(Icon::AlertCircle)
            .text_color(move || theme().destructive)
            .into_element(),
        Some(TransferStatus::Skipped) => small_icon(Icon::AlertCircle)
            .text_color(move || theme().muted_foreground)
            .into_element(),
        Some(TransferStatus::Cancelled) => small_icon(Icon::XCircle)
            .text_color(move || theme().muted_foreground)
            .into_element(),
    }
}

/// `labelFor`, and `phaseLabel` for a running upload.
fn status_label(kind: TransferKind, row: &TransferRow) -> &'static str {
    match row.status {
        TransferStatus::Pending => "Queued",
        TransferStatus::Active => match kind {
            TransferKind::Upload => match row.phase.as_deref() {
                Some("encrypting") => "Encrypting…",
                Some("hashing") => "Hashing…",
                _ => "Uploading…",
            },
            TransferKind::Download => "Downloading…",
            TransferKind::Delete => "Deleting…",
        },
        TransferStatus::Success => "Done",
        TransferStatus::Error => "Failed",
        TransferStatus::Skipped => "Skipped",
        TransferStatus::Cancelled => "Cancelled",
    }
}
