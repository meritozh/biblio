//! v0.10.1's `cleanup/DebugActionsSection`: the Maintenance cards, runs
//! that need an explicit gesture (LLM cost, slow): re-analyze novels with
//! no tags and regenerate missing comic covers. Each card shows its
//! affected count, asks before it runs, and reports the result. The page
//! owns the collapsible section around them.

use super::card::{AfterRun, card_frame, card_header, refresh_count, run_button, run_dialog};
use crate::{
    runtime::{Backend, backend},
    ui::{self, Icon},
};
use biblio_core::commands::file::reanalyze::{
    ReanalyzeError, ReanalyzeResponse, RegenerateCoversResponse, file_count_comics_missing_covers,
    file_count_novels_missing_tags, file_reanalyze_missing_tags, file_regenerate_missing_covers,
};
use nsh_base::{button, theme};
use nsh_core::LineHeight;
use nsh_core::prelude::*;

/// The Maintenance cards.
pub fn maintenance_cards(on_after_run: AfterRun) -> impl IntoElement {
    let owner = Owner::current();
    let backend = backend();
    view()
        .gap_4()
        .child(reanalyze_card(owner, backend, on_after_run.clone()))
        .child(regenerate_covers_card(owner, backend, on_after_run))
}

/// `ResultPanel` / `RegenerateCoversResultPanel`: the summary line and the
/// collapsible list of per-file issues.
fn result_panel(summary: String, errors: Vec<ReanalyzeError>, expanded: Signal<bool>) -> View {
    let count = errors.len();
    view()
        .border_t_1()
        .border_color(move || theme().border)
        .pt_3()
        .gap_2()
        .child(
            text(summary)
                .text_xs()
                .text_color(move || theme().foreground),
        )
        .child((count > 0).then(|| {
            view()
                .gap_1()
                .child(
                    button()
                        .self_start()
                        .flex_row()
                        .items_center()
                        .gap_1()
                        .rounded_sm()
                        .text_color(move || theme().muted_foreground)
                        .hover(|s| s.text_color(move || theme().foreground))
                        .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
                        .on_press(move || expanded.update(|v| *v = !*v))
                        .child(dynamic(move || {
                            let glyph = if expanded.get() {
                                Icon::ChevronDown
                            } else {
                                Icon::ChevronRight
                            };
                            ui::icon_sized(glyph, 12.0).into_element()
                        }))
                        .child(
                            text(format!(
                                "{count} {}",
                                if count == 1 { "issue" } else { "issues" }
                            ))
                            .text_xs(),
                        ),
                )
                .child(when(expanded, move || {
                    let errors = errors.clone();
                    view()
                        .gap_1()
                        .pl_4()
                        .border_l_1()
                        .border_color(move || theme().border)
                        .children(errors.into_iter().map(error_row))
                }))
        }))
}

/// `ErrorRow`.
fn error_row(err: ReanalyzeError) -> Text {
    text("")
        .text_size(px(11.0))
        .line_height(LineHeight::Multiple(1.25))
        .text_color(move || theme().muted_foreground)
        .child(text(err.display_name).text_color(move || theme().foreground.opacity(0.8)))
        .child(text("  ·  "))
        .child(text(err.message))
}

/// Re-analyze novels with no tags.
fn reanalyze_card(owner: Owner, backend: Backend, on_after_run: AfterRun) -> impl IntoElement {
    let count = signal(None::<i64>);
    let confirm_open = signal(false);
    let running = signal(false);
    let result = signal(None::<ReanalyzeResponse>);
    let errors_expanded = signal(false);
    let refresh = move || {
        refresh_count(
            owner,
            backend,
            count,
            "novels missing tags",
            file_count_novels_missing_tags,
        )
    };
    refresh();
    let after = stored(on_after_run);

    let run_seq = stored(0_u64);
    let run = move || {
        if running.get_untracked() {
            return;
        }
        let seq = run_seq.with(|n| {
            *n += 1;
            *n
        });
        batch(|| {
            running.set(true);
            result.set(None);
        });
        let call = backend.call(file_reanalyze_missing_tags);
        owner.run(|| {
            spawn(async move {
                let next = match call.await {
                    Ok(res) => {
                        after.with(|f| f());
                        refresh();
                        res
                    }
                    // One synthetic "all failed" result, so the user sees
                    // what happened without a separate toast layer.
                    Err(message) => ReanalyzeResponse {
                        processed: 0,
                        succeeded: 0,
                        failed: 0,
                        errors: vec![ReanalyzeError {
                            file_id: 0,
                            display_name: "Re-analyze action failed".into(),
                            message,
                        }],
                    },
                };
                if !run_seq.with(|n| *n == seq) {
                    return;
                }
                batch(|| {
                    result.set(Some(next));
                    running.set(false);
                    confirm_open.set(false);
                });
            })
        });
    };

    card_frame("reanalyze-card")
        .child(card_header(
            Icon::Sparkles,
            "Re-analyze novels with no tags",
            count,
            "Runs the import-time LLM content extraction on every novel that has zero tags. \
             Returned tags and category are applied to each file (unknown tags are created, \
             file is moved on disk if the category changes). Remote files without a local \
             cache are skipped.",
            run_button("Run", running, move || {
                running.get() || matches!(count.get(), Some(0) | None)
            })
            .on_press(move || confirm_open.set(true)),
        ))
        .child(dynamic(move || {
            let shown = result.get().filter(|_| !running.get());
            untracked(move || {
                shown.map(|res| {
                    let summary = if res.processed == 0 {
                        "No files matched — nothing to re-analyze.".to_owned()
                    } else {
                        format!(
                            "{} re-analyzed, {} failed (out of {}).",
                            res.succeeded, res.failed, res.processed
                        )
                    };
                    result_panel(summary, res.errors, errors_expanded)
                })
            })
        }))
        .child(run_dialog(
            confirm_open,
            running,
            move || {
                (
                    format!("Re-analyze {} files?", count.get_untracked().unwrap_or(0)),
                    ui::modal_description(
                        "This calls your configured LLM once per file. At a few seconds each, \
                         the run can take minutes. The window stays open during the run — wait \
                         for the result before closing the page.",
                    ),
                )
            },
            "Run",
            run,
        ))
}

/// Regenerate missing comic covers.
fn regenerate_covers_card(
    owner: Owner,
    backend: Backend,
    on_after_run: AfterRun,
) -> impl IntoElement {
    let count = signal(None::<i64>);
    let confirm_open = signal(false);
    let running = signal(false);
    let result = signal(None::<RegenerateCoversResponse>);
    let errors_expanded = signal(false);
    let refresh = move || {
        refresh_count(
            owner,
            backend,
            count,
            "comics missing covers",
            file_count_comics_missing_covers,
        )
    };
    refresh();
    let after = stored(on_after_run);

    let run_seq = stored(0_u64);
    let run = move || {
        if running.get_untracked() {
            return;
        }
        let seq = run_seq.with(|n| {
            *n += 1;
            *n
        });
        batch(|| {
            running.set(true);
            result.set(None);
        });
        let call = backend.call(file_regenerate_missing_covers);
        owner.run(|| {
            spawn(async move {
                let next = match call.await {
                    Ok(res) => {
                        after.with(|f| f());
                        refresh();
                        res
                    }
                    // Single-shot failures (no storage path, say) use the
                    // panel of the per-file errors.
                    Err(message) => RegenerateCoversResponse {
                        processed: 0,
                        regenerated: 0,
                        skipped: 0,
                        failed: 0,
                        errors: vec![ReanalyzeError {
                            file_id: 0,
                            display_name: "Regenerate action failed".into(),
                            message,
                        }],
                    },
                };
                if !run_seq.with(|n| *n == seq) {
                    return;
                }
                batch(|| {
                    result.set(Some(next));
                    running.set(false);
                    confirm_open.set(false);
                });
            })
        });
    };

    card_frame("regenerate-covers-card")
        .child(card_header(
            Icon::Image,
            "Regenerate missing comic covers",
            count,
            "Re-extracts the cover for every comic-schema file that has no cover stored. Runs \
             the same cover-picking pipeline a fresh import would: baseline pick → LLM candidate \
             ranking → vision verification → compress. Falls back to the basename heuristic \
             when the LLM is disabled. Remote files without a local cache are skipped; download \
             them first, then re-run.",
            run_button("Run", running, move || {
                running.get() || matches!(count.get(), Some(0) | None)
            })
            .on_press(move || confirm_open.set(true)),
        ))
        .child(dynamic(move || {
            let shown = result.get().filter(|_| !running.get());
            untracked(move || {
                shown.map(|res| {
                    let summary = if res.processed == 0 {
                        "No comics with missing covers — nothing to do.".to_owned()
                    } else {
                        format!(
                            "{} regenerated, {} skipped, {} failed (out of {}).",
                            res.regenerated, res.skipped, res.failed, res.processed
                        )
                    };
                    result_panel(summary, res.errors, errors_expanded)
                })
            })
        }))
        .child(run_dialog(
            confirm_open,
            running,
            move || {
                (
                    format!(
                        "Regenerate covers for {} files?",
                        count.get_untracked().unwrap_or(0)
                    ),
                    ui::modal_description(
                        "Each file is opened, scanned for image entries, sent through the \
                         cover-picking LLM chain (when configured), and re-compressed. At a few \
                         seconds per file with LLM calls, the run can take many minutes for large \
                         libraries. The window stays open during the run — wait for the result \
                         before closing the page.",
                    ),
                )
            },
            "Run",
            run,
        ))
}
