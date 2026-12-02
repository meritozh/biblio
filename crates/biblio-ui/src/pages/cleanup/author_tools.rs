//! v0.10.1's Author tools: `cleanup/AssignAuthorCard` (assign one author
//! to every authorless file) and `cleanup/MergeAuthorCard` (merge one
//! author into another).

use super::card::{AfterRun, card_frame, card_header, refresh_count, run_button, run_dialog};
use crate::{
    components::{
        PaginatedPickerProps, PickerFetcher, PickerMode, author_page_fetcher, paginated_picker,
    },
    runtime::{Backend, backend},
    store::{AppState, app},
    ui::{self, BtnSize, Choice, Icon, Variant},
};
use biblio_core::commands::{
    author::{author_list, author_merge},
    file::reanalyze::{file_assign_author_to_authorless, file_count_authorless_in_category},
};
use nsh_base::{PopoverEvent, theme};
use nsh_core::prelude::*;
use std::rc::Rc;

/// The Author tools cards.
pub fn author_tools(on_after_run: AfterRun) -> impl IntoElement {
    let owner = Owner::current();
    let backend = backend();
    view()
        .gap_4()
        .child(assign_author_card(
            owner,
            backend,
            app(),
            on_after_run.clone(),
        ))
        .child(merge_author_card(owner, backend, on_after_run))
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
            run_button("Run", running, move || !can_run()).on_press(move || confirm_open.set(true)),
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
                .child(author_picker(
                    "Author",
                    fetcher,
                    author_id,
                    move || author_name.get(),
                    Rc::new(move |id, name| {
                        batch(|| {
                            author_id.set(Some(id));
                            author_name.set(Some(name));
                        })
                    }),
                )),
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

/// The outline `{label} pick an author…` button and its popover of
/// existing authors (no Create row). `on_pick` hears the chosen id and
/// name; the popover closes.
fn author_picker(
    label: &'static str,
    fetcher: PickerFetcher,
    selected: Signal<Option<i64>>,
    shown: impl Fn() -> Option<String> + Copy + 'static,
    on_pick: Rc<dyn Fn(i64, String)>,
) -> impl IntoElement {
    let open = signal(false);
    ui::popover_panel(
        ui::btn(Variant::Outline, BtnSize::Sm)
            .gap(px(6.0))
            .accessibility_label(label)
            .child(
                text(label)
                    .text_xs()
                    .text_color(move || theme().muted_foreground),
            )
            .child(
                text(move || shown().unwrap_or_else(|| "pick an author…".to_owned()))
                    .text_xs()
                    .text_color(move || {
                        if shown().is_some() {
                            theme().foreground
                        } else {
                            theme().muted_foreground
                        }
                    }),
            ),
    )
    .align(Align::Start)
    .open(move || Some(open.get()))
    .on_open_change(move |e: &PopoverEvent| {
        if let PopoverEvent::OpenChange(next, _) = e {
            open.set(*next);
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
                let mut picker = PaginatedPickerProps::new(
                    PickerMode::Single,
                    fetcher,
                    Rc::new(move || selected.get().into_iter().collect()),
                );
                picker.on_select = Some(Rc::new(move |(id, item)| {
                    open.set(false);
                    on_pick(id, item.name);
                }));
                picker.search_placeholder = "Search authors…".into();
                picker.empty_label = "No authors defined".into();
                picker.no_match_label = "No matching authors".into();
                paginated_picker(picker)
            }),
    )
}

/// An author picked for a merge, with the files linked to it.
#[derive(Clone, Debug, PartialEq)]
struct Picked {
    id: i64,
    name: String,
    /// `None` while the count loads.
    usage: Option<i64>,
}

impl Picked {
    /// `Name (3)`, or the bare name while the count loads.
    fn label(&self) -> String {
        match self.usage {
            Some(n) => format!("{} ({n})", self.name),
            None => self.name.clone(),
        }
    }
}

/// The line after a merge: `moved` counts files newly linked to the
/// target.
fn merge_summary(moved: i64, target: &str) -> String {
    if moved == 0 {
        format!(
            "Nothing to relink — no files were solely linked to the source. Merged into {target}."
        )
    } else {
        format!(
            "Relinked {moved} {} to {target} and deleted the source.",
            if moved == 1 { "file" } else { "files" }
        )
    }
}

/// `MergeAuthorCard`: relinks every file of the source author to the
/// target, then deletes the source. For typos and duplicate spellings.
fn merge_author_card(owner: Owner, backend: Backend, on_after_run: AfterRun) -> impl IntoElement {
    let from = signal(None::<Picked>);
    let to = signal(None::<Picked>);
    let from_id = signal(None::<i64>);
    let to_id = signal(None::<i64>);
    let confirm_open = signal(false);
    let running = signal(false);
    let result = signal(None::<(i64, String)>);
    let result_error = signal(None::<String>);
    let no_count = signal(None::<i64>);
    let after = stored(on_after_run);

    // The picker's rows carry no usage count: look it up after the pick.
    let load_usage = move |slot: Signal<Option<Picked>>, id: i64, name: String| {
        let call = backend.call(move |lib| author_list(lib, Some(true), None, None, Some(name)));
        owner.run(|| {
            spawn(async move {
                let usage = match call.await {
                    Ok(page) => page
                        .authors
                        .iter()
                        .find(|a| a.id == id)
                        .map_or(0, |a| a.usage_count),
                    Err(_) => 0,
                };
                // Only if the slot still holds this author.
                if let Some(Some(mut picked)) = slot
                    .try_get()
                    .filter(|p| p.as_ref().is_some_and(|p| p.id == id))
                {
                    picked.usage = Some(usage);
                    slot.set(Some(picked));
                }
            })
        });
    };
    let pick = move |slot: Signal<Option<Picked>>,
                     slot_id: Signal<Option<i64>>|
          -> Rc<dyn Fn(i64, String)> {
        Rc::new(move |id, name: String| {
            batch(|| {
                slot_id.set(Some(id));
                slot.set(Some(Picked {
                    id,
                    name: name.clone(),
                    usage: None,
                }));
                result.set(None);
                result_error.set(None);
            });
            load_usage(slot, id, name);
        })
    };

    let same_author = move || matches!((from_id.get(), to_id.get()), (Some(a), Some(b)) if a == b);
    let can_run = move || {
        !running.get() && from_id.get().is_some() && to_id.get().is_some() && !same_author()
    };

    let run = move || {
        let (Some(source), Some(target)) = (from.get_untracked(), to.get_untracked()) else {
            return;
        };
        batch(|| {
            running.set(true);
            result.set(None);
            result_error.set(None);
        });
        let call = backend.call(move |lib| author_merge(lib, source.id, target.id));
        owner.run(|| {
            spawn(async move {
                match call.await {
                    Ok(res) => {
                        // The source is gone; the target stays for chained
                        // cleanups, with its count read again.
                        batch(|| {
                            result.set(Some((res.moved, target.name.clone())));
                            from.set(None);
                            from_id.set(None);
                        });
                        load_usage(to, target.id, target.name);
                        after.with(|f| f());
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

    let fetcher = author_page_fetcher(backend);
    card_frame("merge-author-card")
        .child(card_header(
            Icon::UserX,
            "Merge one author into another",
            no_count,
            "Relinks every file from the source author to the target, then deletes the source. \
             For fixing typos and duplicate spellings. Single transaction, no undo.",
            run_button("Merge", running, move || !can_run())
                .on_press(move || confirm_open.set(true)),
        ))
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap_2()
                .child(author_picker(
                    "From",
                    fetcher.clone(),
                    from_id,
                    move || from.with(|p| p.as_ref().map(Picked::label)),
                    pick(from, from_id),
                ))
                .child(
                    ui::icon_sized(Icon::ArrowRight, 14.0)
                        .text_color(move || theme().muted_foreground),
                )
                .child(author_picker(
                    "To",
                    fetcher,
                    to_id,
                    move || to.with(|p| p.as_ref().map(Picked::label)),
                    pick(to, to_id),
                ))
                .child(when(same_author, || {
                    text("Source and target are the same author.")
                        .text_xs()
                        .text_color(move || theme().destructive)
                })),
        )
        .child(dynamic(move || {
            let shown = result.get().filter(|_| !running.get());
            untracked(move || {
                shown.map(|(moved, target)| {
                    view()
                        .border_t_1()
                        .border_color(move || theme().border)
                        .pt_3()
                        .child(
                            text(merge_summary(moved, &target))
                                .text_xs()
                                .text_color(move || theme().foreground),
                        )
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
                let source = from.get_untracked();
                let target = to.get_untracked();
                let source_name = source.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                let target_name = target.as_ref().map(|p| p.name.clone()).unwrap_or_default();
                let usage = source.and_then(|p| p.usage).unwrap_or(0);
                let strong = |name: String| text(name).font_weight(FontWeight::MEDIUM);
                (
                    format!(
                        "Merge \u{201c}{source_name}\u{201d} into \u{201c}{target_name}\u{201d}?"
                    ),
                    ui::modal_description(format!(
                        "{usage} {} will be relinked to ",
                        if usage == 1 { "file" } else { "files" }
                    ))
                    .child(strong(target_name))
                    .child(text(", then "))
                    .child(strong(source_name))
                    .child(text(
                        " is deleted. Files already linked to both keep only the target. This \
                         can't be undone.",
                    )),
                )
            },
            "Merge",
            run,
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_merge_summary_reads_as_v0_10_1() {
        assert_eq!(
            merge_summary(0, "Beta"),
            "Nothing to relink — no files were solely linked to the source. Merged into Beta."
        );
        assert_eq!(
            merge_summary(1, "Beta"),
            "Relinked 1 file to Beta and deleted the source."
        );
        assert_eq!(
            merge_summary(3, "Beta"),
            "Relinked 3 files to Beta and deleted the source."
        );
    }

    #[test]
    fn a_picked_author_shows_its_count_once_loaded() {
        let mut picked = Picked {
            id: 1,
            name: "Alpha".into(),
            usage: None,
        };
        assert_eq!(picked.label(), "Alpha");
        picked.usage = Some(2);
        assert_eq!(picked.label(), "Alpha (2)");
    }
}
