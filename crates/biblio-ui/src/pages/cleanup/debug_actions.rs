//! v0.10.0's `cleanup/DebugActionsSection`: maintenance runs that need an
//! explicit gesture (LLM cost, slow, many rows): re-analyze novels with no
//! tags, assign an author to authorless files, and regenerate missing
//! comic covers. Each card shows its affected count, asks before it runs,
//! and reports the result.

use crate::{
    components::{PaginatedPickerProps, PickerMode, author_page_fetcher, paginated_picker},
    runtime::{Backend, backend},
    store::{AppState, app},
    ui::{self, ActionDialog, BtnSize, Choice, Icon, Variant},
};
use biblio_core::commands::file::reanalyze::{
    ReanalyzeError, ReanalyzeResponse, RegenerateCoversResponse, file_assign_author_to_authorless,
    file_count_authorless_in_category, file_count_comics_missing_covers,
    file_count_novels_missing_tags, file_reanalyze_missing_tags, file_regenerate_missing_covers,
};
use nsh_base::{ButtonElement, PopoverEvent, button, theme};
use nsh_core::LineHeight;
use nsh_core::prelude::*;
use std::rc::Rc;

/// Called after a successful run so the page refreshes what it derives.
pub type AfterRun = Rc<dyn Fn()>;

/// The section.
pub fn debug_actions_section(on_after_run: AfterRun) -> impl IntoElement {
    let owner = Owner::current();
    let backend = backend();
    view()
        .gap_4()
        .child(super::section_heading("Debug actions"))
        .child(reanalyze_card(owner, backend, on_after_run.clone()))
        .child(assign_author_card(
            owner,
            backend,
            app(),
            on_after_run.clone(),
        ))
        .child(regenerate_covers_card(owner, backend, on_after_run))
}

/// `rounded-lg border bg-background p-4 space-y-3`.
fn card_frame(id: &'static str) -> View {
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
fn card_header(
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

/// The outline `Run` button that spins while `running`.
fn run_button(running: Signal<bool>, disabled: impl Fn() -> bool + 'static) -> ButtonElement {
    ui::btn(Variant::Outline, BtnSize::Sm)
        .disabled(disabled)
        .child(when(running, || ui::spinner().size(px(14.0))))
        .child(ui::btn_label(
            move || if running.get() { "Running…" } else { "Run" },
            BtnSize::Sm,
        ))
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

/// The confirm dialog of a card's run: Cancel and the action are disabled
/// while it runs, and it stays open until the run ends.
fn run_dialog(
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
fn refresh_count<F>(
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

    let run = move || {
        running.set(true);
        result.set(None);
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
            run_button(running, move || {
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

/// Assign one existing author to every authorless file of a category (or
/// the library).
fn assign_author_card(
    owner: Owner,
    backend: Backend,
    state: AppState,
    on_after_run: AfterRun,
) -> impl IntoElement {
    // `None` is every category; it stays after a run so the user can
    // re-target without choosing again.
    let category_id = signal(None::<i64>);
    let author_id = signal(None::<i64>);
    let author_name = signal(None::<String>);
    let picker_open = signal(false);
    let count = signal(None::<i64>);
    let confirm_open = signal(false);
    let running = signal(false);
    let result = signal(None::<i64>);
    let result_error = signal(None::<String>);
    let after = stored(on_after_run);

    let refresh = move || {
        let category = category_id.get_untracked();
        refresh_count(owner, backend, count, "authorless files", move |lib| {
            file_count_authorless_in_category(lib, category)
        })
    };
    // Again on each category change.
    effect(move || {
        let _ = category_id.get();
        untracked(refresh);
    });

    let run = move || {
        let Some(author) = author_id.get_untracked() else {
            return;
        };
        let category = category_id.get_untracked();
        batch(|| {
            running.set(true);
            result.set(None);
            result_error.set(None);
        });
        let call = backend.call(move |lib| file_assign_author_to_authorless(lib, category, author));
        owner.run(|| {
            spawn(async move {
                match call.await {
                    Ok(res) => {
                        result.set(Some(res.assigned));
                        after.with(|f| f());
                        refresh();
                    }
                    Err(e) => result_error.set(Some(e)),
                }
                batch(|| {
                    running.set(false);
                    confirm_open.set(false);
                });
            })
        });
    };

    let category_label = move || match category_id.get_untracked() {
        None => "All categories".to_owned(),
        Some(id) => state
            .categories
            .with_untracked(|all| all.iter().find(|c| c.id == id).map(|c| c.name.clone()))
            .unwrap_or_else(|| "Unknown".into()),
    };
    let can_run =
        move || !running.get() && author_id.get().is_some() && count.get().is_some_and(|n| n > 0);
    let categories = move || {
        let mut choices = vec![Choice::new("all", "All categories")];
        state.categories.with(|all| {
            choices.extend(
                all.iter()
                    .map(|c| Choice::new(c.id.to_string(), c.name.clone())),
            )
        });
        choices
    };
    let fetcher = author_page_fetcher(backend);

    card_frame("assign-author-card")
        .child(card_header(
            Icon::UserPlus,
            "Assign author to authorless files",
            count,
            "Picks every file in the chosen category that has no author and links it to the \
             selected one. Existing authors only (use the Authors page to create a new name \
             first). Single transaction, no undo.",
            run_button(running, move || !can_run()).on_press(move || confirm_open.set(true)),
        ))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(
                    ui::select_chip(
                        categories,
                        move || match category_id.get() {
                            Some(id) => id.to_string().into(),
                            None => "all".into(),
                        },
                        None,
                        "Category",
                        "Category",
                    )
                    .on_change(move |next: &Option<SharedString>| {
                        category_id.set(next.as_deref().and_then(|v| v.parse::<i64>().ok()));
                    }),
                )
                .child(
                    ui::popover_panel(
                        ui::btn(Variant::Outline, BtnSize::Sm)
                            .gap(px(6.0))
                            .accessibility_label("Author")
                            .child(
                                text("Author")
                                    .text_xs()
                                    .text_color(move || theme().muted_foreground),
                            )
                            .child(
                                text(move || {
                                    author_name
                                        .get()
                                        .unwrap_or_else(|| "pick an author…".to_owned())
                                })
                                .text_xs()
                                .text_color(move || {
                                    if author_name.with(Option::is_some) {
                                        theme().foreground
                                    } else {
                                        theme().muted_foreground
                                    }
                                }),
                            ),
                    )
                    .align(Align::Start)
                    .open(move || Some(picker_open.get()))
                    .on_open_change(move |e: &PopoverEvent| {
                        if let PopoverEvent::OpenChange(open, _) = e {
                            picker_open.set(*open);
                        }
                    })
                    .child(
                        view()
                            .rounded_xl()
                            .border_1()
                            .border_color(move || theme().border)
                            .bg(move || theme().popover)
                            .text_color(move || theme().popover_foreground)
                            .shadow_md()
                            .overflow_hidden()
                            .child({
                                // No Create row: existing authors only.
                                let mut picker = PaginatedPickerProps::new(
                                    PickerMode::Single,
                                    fetcher,
                                    Rc::new(move || author_id.get().into_iter().collect()),
                                );
                                picker.on_select = Some(Rc::new(move |(id, item)| {
                                    batch(|| {
                                        author_id.set(Some(id));
                                        author_name.set(Some(item.name));
                                        picker_open.set(false);
                                    })
                                }));
                                picker.search_placeholder = "Search authors…".into();
                                picker.empty_label = "No authors defined".into();
                                picker.no_match_label = "No matching authors".into();
                                paginated_picker(picker)
                            }),
                    ),
                ),
        )
        .child(dynamic(move || {
            let shown = result.get().filter(|_| !running.get());
            untracked(move || {
                shown.map(|assigned| {
                    let line = if assigned == 0 {
                        "Nothing to assign — every file in scope already has an author.".to_owned()
                    } else {
                        format!(
                            "Assigned {} to {assigned} {}.",
                            author_name.get().unwrap_or_else(|| "author".into()),
                            if assigned == 1 { "file" } else { "files" }
                        )
                    };
                    view()
                        .border_t_1()
                        .border_color(move || theme().border)
                        .pt_3()
                        .child(text(line).text_xs().text_color(move || theme().foreground))
                })
            })
        }))
        .child(dynamic(move || {
            let shown = result_error.get().filter(|_| !running.get());
            untracked(move || {
                shown.map(|message| {
                    view()
                        .border_t_1()
                        .border_color(move || theme().border)
                        .pt_3()
                        .child(
                            text(message)
                                .text_xs()
                                .text_color(move || theme().destructive),
                        )
                })
            })
        }))
        .child(run_dialog(
            confirm_open,
            running,
            move || {
                (
                    format!(
                        "Assign \u{201c}{}\u{201d} to {} files?",
                        author_name.get_untracked().unwrap_or_default(),
                        count.get_untracked().unwrap_or(0)
                    ),
                    ui::modal_description("Scope: ")
                        .child(text(category_label()).font_weight(FontWeight::MEDIUM))
                        .child(text(
                            ". Each affected file currently has no author. This adds a single \
                             author link per file in one transaction and can't be undone in bulk \
                             — open a file's Edit dialog to remove an individual link, or use the \
                             Authors page to delete the author entirely.",
                        )),
                )
            },
            "Assign",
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

    let run = move || {
        running.set(true);
        result.set(None);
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
            run_button(running, move || {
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
