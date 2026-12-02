//! The Cleanup page: v0.10.1's `routes/cleanup.tsx` with
//! `components/cleanup/*`, in four sections: Author tools (assign an
//! author to authorless files, merge two authors), unused tags and authors
//! with a bulk delete, the Maintenance runs (collapsed until asked for),
//! and groups of files whose names start alike, each with open, delete
//! and "Keep all".

mod author_tools;
mod card;
mod debug_actions;
mod duplicate_group_card;
mod unused_items;

use crate::{
    components::LocalFuture,
    model::{
        FileEntry,
        file_store::{FileStore, file_store, listen_tag_author_changes},
    },
    runtime::{Backend, backend},
    store::{AppState, app},
    transfers::{Transfers, transfers},
    ui::{self, ActionDialog, BtnSize, Choice, Icon, Variant},
};
use biblio_core::commands::{
    author::{author_delete_unused, author_list},
    file::duplicates::file_duplicate_groups,
    tag::{tag_delete_unused, tag_list},
};
use nsh_base::{PopoverEvent, input, theme};
use nsh_core::prelude::*;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

pub use unused_items::Chip;

/// The backend's default shortest shared prefix, in characters.
pub const DEFAULT_MIN_PREFIX_CHARS: usize = 3;
/// The backend's default share of the shorter name the prefix must cover.
pub const DEFAULT_PREFIX_RATIO: f32 = 0.5;
/// Expand every group card when there are at most this many; otherwise
/// they start collapsed so the page doesn't open as a wall of rows.
const AUTO_EXPAND_LIMIT: usize = 5;

/// One group of similar names, as the backend returned it.
#[derive(Clone, PartialEq, Debug)]
pub struct Group {
    pub prefix: String,
    pub files: Vec<FileEntry>,
}

/// `visibleGroups`: drops the rows no longer in the file cache (deleted by
/// the worker), then the groups left with fewer than two rows and the
/// dismissed ones.
pub fn visible_groups(
    groups: &[Group],
    present: impl Fn(i64) -> bool,
    dismissed: &HashSet<String>,
) -> Vec<Group> {
    groups
        .iter()
        .map(|g| Group {
            prefix: g.prefix.clone(),
            files: g.files.iter().filter(|f| present(f.id)).cloned().collect(),
        })
        .filter(|g| g.files.len() >= 2 && !dismissed.contains(&g.prefix))
        .collect()
}

/// `group` / `groups` after a count.
fn groups_word(n: usize) -> &'static str {
    if n == 1 { "group" } else { "groups" }
}

/// The page's state (`CleanupPage`'s `useState`s).
#[derive(Clone, Copy)]
struct Page {
    /// The page's owner: tasks its dialogs start outlive the dialogs.
    owner: Owner,
    backend: Backend,
    app: AppState,
    files: FileStore,
    transfers: Transfers,
    unused_tags: Signal<Vec<Chip>>,
    unused_authors: Signal<Vec<Chip>>,
    groups: Signal<Vec<Group>>,
    loading_meta: Signal<bool>,
    loading_groups: Signal<bool>,
    bulk_busy: Signal<bool>,
    min_prefix_chars: Signal<usize>,
    prefix_ratio: Signal<f32>,
    /// The duplicate scan's category; `None` is every category.
    category_filter: Signal<Option<i64>>,
    /// Groups "Keep all" hid for this visit, by prefix.
    dismissed: Signal<HashSet<String>>,
    /// Cards the user opened or closed, by prefix; the rest follow
    /// `expand_default`.
    expanded: Signal<HashMap<String, bool>>,
    /// Whether cards start open, decided when the groups load.
    expand_default: Signal<bool>,
    /// The row whose delete waits for confirmation.
    pending_delete: Signal<Option<FileEntry>>,
    visible: Memo<Vec<Group>>,
}

impl Page {
    fn new() -> Self {
        let files = file_store();
        let groups = signal(Vec::<Group>::new());
        let dismissed = signal(HashSet::<String>::new());
        let visible = computed(move || {
            groups.with(|g| {
                files.with_by_id(|by_id| {
                    dismissed.with(|d| visible_groups(g, |id| by_id.contains_key(&id), d))
                })
            })
        });
        Self {
            owner: Owner::current(),
            backend: backend(),
            app: app(),
            files,
            transfers: transfers(),
            unused_tags: signal(Vec::new()),
            unused_authors: signal(Vec::new()),
            groups,
            loading_meta: signal(true),
            loading_groups: signal(true),
            bulk_busy: signal(false),
            min_prefix_chars: signal(DEFAULT_MIN_PREFIX_CHARS),
            prefix_ratio: signal(DEFAULT_PREFIX_RATIO),
            category_filter: signal(None),
            dismissed,
            expanded: signal(HashMap::new()),
            expand_default: signal(true),
            pending_delete: signal(None),
            visible,
        }
    }

    /// `fetchUnused`: the tags and authors no file uses.
    fn fetch_unused(self) {
        self.loading_meta.set(true);
        let tags = self
            .backend
            .call(|lib| tag_list(lib, Some(true), None, None, None));
        let authors = self
            .backend
            .call(|lib| author_list(lib, Some(true), None, None, None));
        self.owner.run(|| {
            spawn(async move {
                let (tags, authors) = (tags.await, authors.await);
                match (tags, authors) {
                    (Ok(tags), Ok(authors)) => batch(|| {
                        self.unused_tags.set(
                            tags.tags
                                .into_iter()
                                .filter(|t| t.usage_count == 0)
                                .map(|t| Chip {
                                    id: t.id,
                                    name: t.name,
                                })
                                .collect(),
                        );
                        self.unused_authors.set(
                            authors
                                .authors
                                .into_iter()
                                .filter(|a| a.usage_count == 0)
                                .map(|a| Chip {
                                    id: a.id,
                                    name: a.name,
                                })
                                .collect(),
                        );
                    }),
                    (Err(e), _) | (_, Err(e)) => log::error!("Failed to load unused metadata: {e}"),
                }
                self.loading_meta.set(false);
            })
        });
    }

    /// `fetchGroups`, again whenever the thresholds or the category change.
    /// A rerun drops the last task, so only the latest answer lands.
    fn watch_groups(self) {
        self.owner.run(|| {
            effect(move || {
                let min_chars = self.min_prefix_chars.get();
                let ratio = self.prefix_ratio.get();
                let category = self.category_filter.get();
                untracked(|| self.loading_groups.set(true));
                let result = self.backend.call(move |lib| {
                    file_duplicate_groups(lib, Some(min_chars), Some(ratio), category)
                });
                spawn(async move {
                    match result.await {
                        Ok(result) => {
                            let groups: Vec<Group> = result
                                .into_iter()
                                .map(|g| Group {
                                    prefix: g.prefix,
                                    files: g.files.into_iter().map(FileEntry::from).collect(),
                                })
                                .collect();
                            // The rows go to the cache so the delete
                            // worker's removals drop them from the groups.
                            batch(|| {
                                self.files.hydrate_files(
                                    groups
                                        .iter()
                                        .flat_map(|g| g.files.iter().cloned())
                                        .collect(),
                                );
                                self.expand_default.set(groups.len() <= AUTO_EXPAND_LIMIT);
                                self.expanded.set(HashMap::new());
                                self.groups.set(groups);
                                // New groups, new identities.
                                self.dismissed.set(HashSet::new());
                            });
                        }
                        Err(e) => log::error!("Failed to load duplicate groups: {e}"),
                    }
                    self.loading_groups.set(false);
                });
            });
        });
    }

    /// `handleDeleteUnusedTags` / `handleDeleteUnusedAuthors`: the bulk
    /// delete, then a reload in case the change event was missed.
    fn delete_unused(self, tags: bool) -> LocalFuture<()> {
        self.bulk_busy.set(true);
        let done: LocalFuture<Result<(), String>> = if tags {
            let call = self.backend.call(tag_delete_unused);
            Box::pin(async move { call.await.map(|_| ()) })
        } else {
            let call = self.backend.call(author_delete_unused);
            Box::pin(async move { call.await.map(|_| ()) })
        };
        Box::pin(async move {
            if let Err(e) = done.await {
                log::error!("Failed to delete unused items: {e}");
            } else {
                self.fetch_unused();
            }
            self.bulk_busy.set(false);
        })
    }

    /// `handleDeleteFile`: through the delete worker; the cache drops the
    /// row when it succeeds.
    fn delete_file(self, file: FileEntry) {
        let names = HashMap::from([(file.id, file.display_name.clone())]);
        self.transfers.deletes.enqueue(vec![file.id], names);
    }

    fn is_expanded(self, prefix: &str) -> bool {
        self.expanded
            .with(|m| m.get(prefix).copied())
            .unwrap_or_else(|| self.expand_default.get())
    }

    fn toggle_expanded(self, prefix: &str) {
        let next = !untracked(|| self.is_expanded(prefix));
        self.expanded.update(|m| {
            m.insert(prefix.to_owned(), next);
        });
    }

    fn dismiss(self, prefix: String) {
        self.dismissed.update(|d| {
            d.insert(prefix);
        });
    }
}

/// The page.
pub fn page() -> AnyElement {
    let page = Page::new();
    page.fetch_unused();
    page.watch_groups();
    // The bulk deletes and the debug actions fire tag / author events;
    // edits elsewhere too.
    listen_tag_author_changes(move || page.fetch_unused());

    let subtitle: Box<dyn Fn() -> SharedString> = Box::new(move || {
        if page.loading_meta.get() && page.loading_groups.get() {
            return SharedString::default();
        }
        let unused = page.unused_tags.with(Vec::len) + page.unused_authors.with(Vec::len);
        let groups = page.visible.with(Vec::len);
        format!("— {unused} unused · {groups} {}", groups_word(groups)).into()
    });

    view()
        .flex_1()
        .child(ui::page_header(
            Icon::Sparkles,
            "Cleanup",
            Some(subtitle),
            None,
        ))
        .child(
            scroll().flex_1().child(
                view()
                    .px_8()
                    .py_6()
                    .gap_8()
                    .child(view().gap_4().child(section_heading("Author tools")).child(
                        author_tools::author_tools(Rc::new(move || page.fetch_unused())),
                    ))
                    .child(unused_section(page))
                    .child(maintenance_section(page))
                    .child(similar_names_section(page)),
            ),
        )
        .child(delete_file_dialog(page))
        .into_element()
}

/// A section heading: `text-sm uppercase tracking-wide
/// text-muted-foreground font-medium`.
fn section_heading(content: &'static str) -> Text {
    text(content)
        .text_sm()
        .uppercase()
        .letter_spacing(px(0.35))
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().muted_foreground)
        .role(AccessibilityRole::Header)
}

/// Maintenance: the expensive batch runs (LLM re-analyze, cover regen),
/// behind a disclosure that starts closed so the common tools stay in
/// focus.
fn maintenance_section(page: Page) -> impl IntoElement {
    let open = signal(false);
    view()
        .gap_4()
        .child(
            nsh_base::button()
                .self_start()
                .flex_row()
                .items_center()
                .gap_2()
                .rounded_sm()
                .text_color(move || theme().muted_foreground)
                .hover(|s| s.text_color(move || theme().foreground))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
                .accessibility_label("Maintenance")
                .on_press(move || open.update(|v| *v = !*v))
                .child(dynamic(move || {
                    let glyph = if open.get() {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    };
                    ui::icon_sized(glyph, 16.0).into_element()
                }))
                .child(
                    text("Maintenance")
                        .text_sm()
                        .uppercase()
                        .letter_spacing(px(0.35))
                        .font_weight(FontWeight::MEDIUM),
                ),
        )
        .child(when(open, move || {
            debug_actions::maintenance_cards(Rc::new(move || page.fetch_unused()))
        }))
}

/// The spinner line of a section while it loads.
fn scanning(message: &'static str) -> View {
    view()
        .flex_row()
        .items_center()
        .gap_2()
        .text_color(move || theme().muted_foreground)
        .child(ui::spinner().size(px(14.0)))
        .child(text(message).text_sm())
}

/// Section A: unused metadata.
fn unused_section(page: Page) -> impl IntoElement {
    #[derive(Clone, Copy, PartialEq)]
    enum Shown {
        Loading,
        Nothing,
        Lists,
    }
    let shown = computed(move || {
        if page.loading_meta.get() {
            Shown::Loading
        } else if page.unused_tags.with(Vec::is_empty) && page.unused_authors.with(Vec::is_empty) {
            Shown::Nothing
        } else {
            Shown::Lists
        }
    });
    view()
        .gap_4()
        .child(section_heading("Unused metadata"))
        .child(dynamic(move || {
            let shown = shown.get();
            untracked(move || match shown {
                Shown::Loading => scanning("Scanning…").into_element(),
                Shown::Nothing => ui::muted("No unused tags or authors — everything is in use.")
                    .text_sm()
                    .into_element(),
                Shown::Lists => view()
                    .gap_5()
                    .child(unused_items::unused_items_section(unused_items::Props {
                        title: "Unused tags",
                        items: page.unused_tags,
                        chip_prefix: "#",
                        busy: page.bulk_busy,
                        owner: page.owner,
                        on_delete_all: Rc::new(move || page.delete_unused(true)),
                    }))
                    .child(unused_items::unused_items_section(unused_items::Props {
                        title: "Unused authors",
                        items: page.unused_authors,
                        chip_prefix: "",
                        busy: page.bulk_busy,
                        owner: page.owner,
                        on_delete_all: Rc::new(move || page.delete_unused(false)),
                    }))
                    .into_element(),
            })
        }))
}

/// Section B: duplicate-name candidates.
fn similar_names_section(page: Page) -> impl IntoElement {
    #[derive(Clone, Copy, PartialEq)]
    enum Shown {
        Loading,
        NoGroups,
        AllDismissed,
        Groups,
    }
    let shown = computed(move || {
        if page.loading_groups.get() {
            Shown::Loading
        } else if !page.visible.with(Vec::is_empty) {
            Shown::Groups
        } else if page.groups.with(Vec::is_empty) {
            Shown::NoGroups
        } else {
            Shown::AllDismissed
        }
    });
    let categories = move || {
        let mut choices = vec![Choice::new("all", "All categories")];
        page.app.categories.with(|all| {
            choices.extend(
                all.iter()
                    .map(|c| Choice::new(c.id.to_string(), c.name.clone())),
            )
        });
        choices
    };
    view()
        .gap_4()
        .child(
            view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_3()
                .child(
                    section_heading("Similar names").child(
                        text(move || {
                            if page.loading_groups.get() {
                                String::new()
                            } else {
                                let n = page.visible.with(Vec::len);
                                format!("  · {n} {}", groups_word(n))
                            }
                        })
                        .normal_case()
                        .font_weight(FontWeight::NORMAL)
                        .letter_spacing(px(0.0))
                        .text_color(move || theme().muted_foreground.opacity(0.8)),
                    ),
                )
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .gap_2()
                        .child(
                            ui::select_chip(
                                categories,
                                move || match page.category_filter.get() {
                                    Some(id) => id.to_string().into(),
                                    None => "all".into(),
                                },
                                None,
                                "Category",
                                "Category",
                            )
                            .test_id("duplicate-category")
                            .on_change(move |next: &Option<SharedString>| {
                                let next = next.as_deref().and_then(|v| v.parse::<i64>().ok());
                                page.category_filter.set(next);
                            }),
                        )
                        .child(sensitivity_control(page)),
                ),
        )
        .child(dynamic(move || {
            let shown = shown.get();
            untracked(move || match shown {
                Shown::Loading => scanning("Looking for similar file names…").into_element(),
                Shown::NoGroups => ui::muted(
                    "No groups found. Looking only at shared name beginnings — files whose names start the same.",
                )
                .text_sm()
                .into_element(),
                Shown::AllDismissed => ui::muted("All groups dismissed for this session.")
                    .text_sm()
                    .into_element(),
                Shown::Groups => groups_list(page).into_element(),
            })
        }))
}

/// The groups as a list inside the page's scroll, each card measured.
fn groups_list(page: Page) -> impl IntoElement {
    let visible = page.visible;
    virtual_list(
        move || visible.with(Vec::len),
        move |at| {
            let group = computed(move || visible.with(|g| g.get(at.index()).cloned()));
            view()
                .pb_2()
                .child(duplicate_group_card::duplicate_group_card(page, group))
        },
    )
    .keys(move || visible.with(|g| g.iter().map(|g| g.prefix.clone()).collect::<Vec<_>>()))
    .estimated_item_size(px(64.0))
    .viewport(ListViewport::Parent)
}

/// `SensitivityControl`: the hidden-by-default tuner. Its fields start at
/// the active values each time it opens; Apply reruns the scan.
fn sensitivity_control(page: Page) -> impl IntoElement {
    let open = signal(false);
    let draft_chars = signal(String::new());
    let draft_ratio = signal(String::new());
    let reseed = move || {
        batch(|| {
            draft_chars.set(page.min_prefix_chars.get_untracked().to_string());
            draft_ratio.set(format_ratio(page.prefix_ratio.get_untracked()));
        })
    };
    let apply = move || {
        let chars = parse_chars(&draft_chars.get_untracked())
            .unwrap_or_else(|| page.min_prefix_chars.get_untracked());
        let ratio = parse_ratio(&draft_ratio.get_untracked())
            .unwrap_or_else(|| page.prefix_ratio.get_untracked());
        batch(|| {
            page.min_prefix_chars.set(chars);
            page.prefix_ratio.set(ratio);
        });
        open.set(false);
    };
    ui::popover_panel(
        ui::button_with(Variant::Outline, BtnSize::Sm, Some(Icon::Settings2), "Sensitivity")
            .gap(px(6.0)),
    )
    .align(Align::End)
    .offset(px(6.0))
    .open(move || Some(open.get()))
    .on_open_change(move |e: &PopoverEvent| {
        if let PopoverEvent::OpenChange(next, _) = e {
            if *next {
                reseed();
            }
            open.set(*next);
        }
    })
    .child(
        ui::popover_body()
            .w_72()
            .gap_3()
            .child(
                view()
                    .gap(px(6.0))
                    .child(ui::field_label("Min shared prefix (chars)").text_xs())
                    .child(
                        number_field(draft_chars, |v| parse_chars(v).map(|n| n.to_string()))
                            .label("Min shared prefix (chars)"),
                    ),
            )
            .child(
                view()
                    .gap(px(6.0))
                    .child(ui::field_label("Prefix ratio (0–1)").text_xs())
                    .child(
                        number_field(draft_ratio, |v| parse_ratio(v).map(format_ratio))
                            .label("Prefix ratio (0–1)"),
                    )
                    .child(
                        ui::muted(move || {
                            format!(
                                "Higher = stricter. {}% means the shared prefix must be at least that fraction of the shorter file name.",
                                (page.prefix_ratio.get() * 100.0).round() as i64
                            )
                        })
                        .text_size(px(11.0)),
                    ),
            )
            .child(
                view()
                    .flex_row()
                    .justify_end()
                    .gap_2()
                    .pt_1()
                    .child(
                        ui::btn(Variant::Ghost, BtnSize::Sm)
                            .h_7()
                            .on_press(move || open.set(false))
                            .child(ui::btn_label("Cancel", BtnSize::Sm)),
                    )
                    .child(
                        ui::btn(Variant::Default, BtnSize::Sm)
                            .h_7()
                            .on_press(apply)
                            .child(ui::btn_label("Apply", BtnSize::Sm)),
                    ),
            ),
    )
}

/// An `Input type="number"` look-alike (`h-8 text-xs`): the text is kept
/// as typed; leaving the field or Enter shows the clamped number.
fn number_field(
    value: Signal<String>,
    normalize: impl Fn(&str) -> Option<String> + Copy + 'static,
) -> nsh_core::element::Input {
    let settle = move || {
        if let Some(clean) = normalize(&value.get_untracked()) {
            value.set(clean);
        }
    };
    ui::field_style(input())
        .h_8()
        .text_xs()
        .value(move || value.get())
        .on_change(move |next: &str| value.set(next.to_owned()))
        .on_blur(move || settle())
        .on_submit(move |_: &str| settle())
}

/// The typed prefix length, held to 1–50; `None` when it is not a number.
pub fn parse_chars(raw: &str) -> Option<usize> {
    let v: f64 = raw.trim().parse().ok()?;
    if v.is_nan() {
        return None;
    }
    Some(v.clamp(1.0, 50.0).trunc() as usize)
}

/// The typed ratio, held to 0–1; `None` when it is not a number.
pub fn parse_ratio(raw: &str) -> Option<f32> {
    let v: f32 = raw.trim().parse().ok()?;
    if v.is_nan() {
        return None;
    }
    Some(v.clamp(0.0, 1.0))
}

/// A ratio as JavaScript prints a number (`0.5`, `1`, `0.75`).
fn format_ratio(v: f32) -> String {
    let s = format!("{:.4}", v);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    if s.is_empty() { "0".into() } else { s.into() }
}

/// The confirmation of a row's delete.
fn delete_file_dialog(page: Page) -> impl IntoElement {
    let close = move || page.pending_delete.set(None);
    ui::action_dialog(
        move || page.pending_delete.with(Option::is_some),
        move || {
            let name = page
                .pending_delete
                .with_untracked(|f| f.as_ref().map(|f| f.display_name.clone()))
                .unwrap_or_default();
            ActionDialog {
                title: "Delete this file?".into(),
                description: ui::modal_description("")
                    .child(
                        text(name)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(move || theme().foreground),
                    )
                    .child(text(
                        " will be removed from the library. Remote copies are deleted first; \
                         the DB row drops only after that succeeds. This cannot be undone.",
                    )),
                cancel_label: "Cancel".into(),
                action_label: Box::new(|| "Delete".into()),
                action_disabled: Box::new(|| false),
                destructive: false,
            }
        },
        move || {
            if let Some(file) = page.pending_delete.get_untracked() {
                page.delete_file(file);
            }
            page.pending_delete.set(None);
        },
        close,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: i64) -> FileEntry {
        FileEntry {
            id,
            display_name: format!("File {id}"),
            ..FileEntry::default()
        }
    }

    #[test]
    fn visible_groups_drop_deleted_rows_small_groups_and_dismissed() {
        let groups = vec![
            Group {
                prefix: "Alpha".into(),
                files: vec![file(1), file(2), file(3)],
            },
            Group {
                prefix: "Bravo".into(),
                files: vec![file(4), file(5)],
            },
            Group {
                prefix: "Charlie".into(),
                files: vec![file(6), file(7)],
            },
        ];
        let dismissed = HashSet::from(["Charlie".to_owned()]);
        let shown = visible_groups(&groups, |id| id != 2 && id != 5, &dismissed);
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].prefix, "Alpha");
        assert_eq!(
            shown[0].files.iter().map(|f| f.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
    }

    #[test]
    fn sensitivity_inputs_clamp_like_the_number_fields() {
        assert_eq!(parse_chars("0"), Some(1));
        assert_eq!(parse_chars("80"), Some(50));
        assert_eq!(parse_chars("4"), Some(4));
        assert_eq!(parse_chars("x"), None);
        assert_eq!(parse_ratio("1.5"), Some(1.0));
        assert_eq!(parse_ratio("-1"), Some(0.0));
        assert_eq!(parse_ratio("0.65"), Some(0.65));
        assert_eq!(format_ratio(0.5), "0.5");
        assert_eq!(format_ratio(1.0), "1");
        assert_eq!(format_ratio(0.0), "0");
    }
}
