//! The Cleanup page: Maintenance runs (collapsed until asked for) and
//! structured duplicate / similar-work review with persistent pair dismissals.

mod card;
mod debug_actions;
mod duplicate_group_card;

use crate::{
    model::{
        FileEntry,
        file_store::{FileStore, file_store},
    },
    runtime::{Backend, backend},
    store::{AppState, app},
    transfers::{Transfers, transfers},
    ui::{self, ActionDialog, BtnSize, Choice, Icon, Variant},
};
use biblio_core::commands::file::duplicates::{
    DuplicateFileItem, DuplicateGroup, DuplicatePair, DuplicateScanOptions,
    DuplicateScanResponse, DuplicateTier, file_duplicate_dismiss, file_duplicate_groups_with_options,
    file_duplicate_reset_dismissals, file_duplicate_undismiss,
};
use nsh_base::theme;
use nsh_core::prelude::*;
use std::{
    collections::{HashMap, HashSet},
    rc::Rc,
};

/// Expand every group card when there are at most this many; otherwise
/// they start collapsed so the page doesn't open as a wall of rows.
const AUTO_EXPAND_LIMIT: usize = 5;

/// One candidate file in a duplicate group, with size and availability info.
#[derive(Clone, PartialEq, Debug)]
pub struct GroupFile {
    pub entry: FileEntry,
    pub file_size: Option<u64>,
    pub size_approximate: bool,
    pub is_missing_on_disk: bool,
    pub edition_markers: Vec<String>,
    pub has_cover: bool,
}

impl From<DuplicateFileItem> for GroupFile {
    fn from(item: DuplicateFileItem) -> Self {
        Self {
            entry: FileEntry::from(item.file),
            file_size: item.file_size,
            size_approximate: item.size_approximate,
            is_missing_on_disk: item.is_missing_on_disk,
            edition_markers: item.edition_markers,
            has_cover: item.has_cover,
        }
    }
}

/// One group of potential duplicates returned by the backend.
#[derive(Clone, PartialEq, Debug)]
pub struct Group {
    pub id: String,
    pub label: String,
    pub category_id: Option<i64>,
    pub tier: DuplicateTier,
    pub reasons: Vec<String>,
    pub anchor_file_id: Option<i64>,
    pub pairs: Vec<DuplicatePair>,
    pub files: Vec<GroupFile>,
}

impl From<DuplicateGroup> for Group {
    fn from(g: DuplicateGroup) -> Self {
        Self {
            id: g.id,
            label: g.label,
            category_id: g.category_id,
            tier: g.tier,
            reasons: g.reasons,
            anchor_file_id: g.anchor_file_id,
            pairs: g.pairs,
            files: g.files.into_iter().map(GroupFile::from).collect(),
        }
    }
}

/// Filter groups against currently present files and the selected match tier.
/// Drops deleted pairs so deleting an anchored file collapses the star cleanly
/// without resurrecting previously dismissed leaf comparisons.
pub fn visible_groups(
    groups: &[Group],
    present: impl Fn(i64) -> bool,
    tier_filter: Option<DuplicateTier>,
) -> Vec<Group> {
    groups
        .iter()
        .filter(|g| tier_filter.is_none_or(|t| g.tier == t))
        .filter_map(|g| {
            let pairs: Vec<DuplicatePair> = g
                .pairs
                .iter()
                .copied()
                .filter(|p| present(p.file_a) && present(p.file_b))
                .collect();
            if pairs.is_empty() {
                return None;
            }
            let participating: HashSet<i64> = pairs
                .iter()
                .flat_map(|p| [p.file_a, p.file_b])
                .collect();
            let files: Vec<GroupFile> = g
                .files
                .iter()
                .filter(|f| participating.contains(&f.entry.id))
                .cloned()
                .collect();
            if files.len() < 2 {
                return None;
            }
            Some(Group {
                id: g.id.clone(),
                label: g.label.clone(),
                category_id: g.category_id,
                tier: g.tier,
                reasons: g.reasons.clone(),
                anchor_file_id: g.anchor_file_id.filter(|id| participating.contains(id)),
                pairs,
                files,
            })
        })
        .collect()
}

/// `group` / `groups` after a count.
fn groups_word(n: usize) -> &'static str {
    if n == 1 { "group" } else { "groups" }
}

fn parse_tier_choice(raw: Option<&str>) -> Option<DuplicateTier> {
    match raw {
        Some("identical_files") => Some(DuplicateTier::IdenticalFiles),
        Some("likely_same_work") => Some(DuplicateTier::LikelySameWork),
        Some("different_editions") => Some(DuplicateTier::DifferentEditions),
        Some("needs_review") => Some(DuplicateTier::NeedsReview),
        _ => None,
    }
}

fn tier_choice_value(tier: Option<DuplicateTier>) -> &'static str {
    match tier {
        Some(t) => t.as_str(),
        None => "all",
    }
}

/// The page's state.
#[derive(Clone, Copy)]
struct Page {
    /// The page's owner: tasks its dialogs and actions start outlive transient views.
    owner: Owner,
    backend: Backend,
    app: AppState,
    files: FileStore,
    transfers: Transfers,
    groups: Signal<Vec<Group>>,
    loading_groups: Signal<bool>,
    /// The duplicate scan's category; `None` scans every category independently.
    category_filter: Signal<Option<i64>>,
    include_omnibus: Signal<bool>,
    tier_filter: Signal<Option<DuplicateTier>>,
    dismissed_pair_count: Signal<i64>,
    pending_cover_fingerprints: Signal<i64>,
    last_dismissed: Signal<Option<(String, Vec<DuplicatePair>)>>,
    reload_seq: Signal<u64>,
    scan_seq: Stored<u64>,
    /// Cards the user opened or closed, by stable group ID; the rest follow `expand_default`.
    expanded: Signal<HashMap<String, bool>>,
    /// Whether cards start open, decided when the groups load.
    expand_default: Signal<bool>,
    /// The row whose delete waits for explicit confirmation.
    pending_delete: Signal<Option<GroupFile>>,
    visible: Memo<Vec<Group>>,
}

impl Page {
    fn new() -> Self {
        let files = file_store();
        let groups = signal(Vec::<Group>::new());
        let tier_filter = signal(None);
        let visible = computed(move || {
            let tier = tier_filter.get();
            groups.with(|g| {
                files.with_by_id(|by_id| visible_groups(g, |id| by_id.contains_key(&id), tier))
            })
        });
        Self {
            owner: Owner::current(),
            backend: backend(),
            app: app(),
            files,
            transfers: transfers(),
            groups,
            loading_groups: signal(true),
            category_filter: signal(None),
            include_omnibus: signal(false),
            tier_filter,
            dismissed_pair_count: signal(0),
            pending_cover_fingerprints: signal(0),
            last_dismissed: signal(None),
            reload_seq: signal(0),
            scan_seq: stored(0),
            expanded: signal(HashMap::new()),
            expand_default: signal(true),
            pending_delete: signal(None),
            visible,
        }
    }

    /// Fetch duplicate groups whenever the category filter, omnibus toggle, or reload counter changes.
    fn watch_groups(self) {
        self.owner.run(|| {
            effect(move || {
                let category_id = self.category_filter.get();
                let include_omnibus = self.include_omnibus.get();
                let _reload = self.reload_seq.get();
                let seq = next_scan_seq(self.scan_seq);
                untracked(|| self.loading_groups.set(true));
                let result = self.backend.call(move |lib| {
                    file_duplicate_groups_with_options(
                        lib,
                        DuplicateScanOptions {
                            category_id,
                            include_omnibus,
                        },
                    )
                });
                spawn(async move {
                    let outcome = result.await;
                    apply_scan_if_latest(
                        self.scan_seq,
                        seq,
                        outcome,
                        self.groups,
                        self.dismissed_pair_count,
                        self.pending_cover_fingerprints,
                        self.loading_groups,
                        self.expanded,
                        self.expand_default,
                        |files| self.files.hydrate_files(files),
                    );
                });
            });
        });
    }

    /// Delete through the delete worker; cache drops the row when it succeeds.
    fn delete_file(self, file: FileEntry) {
        let names = HashMap::from([(file.id, file.display_name.clone())]);
        self.transfers.deletes.enqueue(vec![file.id], names);
    }

    fn is_expanded(self, group_id: &str) -> bool {
        self.expanded
            .with(|m| m.get(group_id).copied())
            .unwrap_or_else(|| self.expand_default.get())
    }

    fn toggle_expanded(self, group_id: &str) {
        let next = !untracked(|| self.is_expanded(group_id));
        self.expanded.update(|m| {
            m.insert(group_id.to_owned(), next);
        });
    }

    fn dismiss_group(self, group: Group) {
        let label = group.label.clone();
        let pairs = group.pairs.clone();
        let pairs_call = pairs.clone();
        let result = self
            .backend
            .call(move |lib| file_duplicate_dismiss(lib, pairs_call));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(_) => {
                        batch(|| {
                            self.last_dismissed.set(Some((label, pairs)));
                            self.reload_seq.update(|n| *n += 1);
                        });
                    }
                    Err(e) => log::error!("Failed to dismiss duplicate group: {e}"),
                }
            });
        });
    }

    fn undo_last_dismiss(self) {
        let Some((_, pairs)) = self.last_dismissed.get_untracked() else {
            return;
        };
        let result = self
            .backend
            .call(move |lib| file_duplicate_undismiss(lib, pairs));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(_) => {
                        batch(|| {
                            self.last_dismissed.set(None);
                            self.reload_seq.update(|n| *n += 1);
                        });
                    }
                    Err(e) => log::error!("Failed to undo duplicate dismissal: {e}"),
                }
            });
        });
    }

    fn reset_dismissals(self) {
        let category = self.category_filter.get_untracked();
        let result = self
            .backend
            .call(move |lib| file_duplicate_reset_dismissals(lib, category));
        self.owner.run(|| {
            spawn(async move {
                match result.await {
                    Ok(_) => {
                        batch(|| {
                            self.last_dismissed.set(None);
                            self.reload_seq.update(|n| *n += 1);
                        });
                    }
                    Err(e) => log::error!("Failed to reset duplicate dismissals: {e}"),
                }
            });
        });
    }
}

/// Advance and return the scan request generation counter.
fn next_scan_seq(scan_seq: Stored<u64>) -> u64 {
    scan_seq.with(|n| {
        *n += 1;
        *n
    })
}

/// Apply a duplicate-scan response only if `seq` is still the latest active request.
#[allow(clippy::too_many_arguments)]
fn apply_scan_if_latest(
    scan_seq: Stored<u64>,
    seq: u64,
    result: Result<DuplicateScanResponse, String>,
    groups_signal: Signal<Vec<Group>>,
    dismissed_pair_count: Signal<i64>,
    pending_cover_fingerprints: Signal<i64>,
    loading_groups: Signal<bool>,
    expanded: Signal<HashMap<String, bool>>,
    expand_default: Signal<bool>,
    hydrate: impl FnOnce(Vec<FileEntry>),
) -> bool {
    let latest = scan_seq.try_with(|n| *n == seq).unwrap_or(false);
    if !latest {
        return false;
    }
    match result {
        Ok(scan) => {
            let dismissed_count = scan.dismissed_pair_count;
            let pending_covers = scan.pending_cover_fingerprints;
            let next_groups: Vec<Group> = scan.groups.into_iter().map(Group::from).collect();
            let hydrated: Vec<FileEntry> = next_groups
                .iter()
                .flat_map(|g| g.files.iter().map(|f| f.entry.clone()))
                .collect();
            batch(|| {
                hydrate(hydrated);
                expand_default.set(next_groups.len() <= AUTO_EXPAND_LIMIT);
                expanded.set(HashMap::new());
                dismissed_pair_count.set(dismissed_count);
                pending_cover_fingerprints.set(pending_covers);
                groups_signal.set(next_groups);
                loading_groups.set(false);
            });
        }
        Err(e) => {
            log::error!("Failed to load duplicate groups: {e}");
            loading_groups.set(false);
        }
    }
    true
}

/// The page.
pub fn page() -> AnyElement {
    let page = Page::new();
    page.watch_groups();

    let subtitle: Box<dyn Fn() -> SharedString> = Box::new(move || {
        if page.loading_groups.get() {
            return SharedString::default();
        }
        let groups = page.visible.with(Vec::len);
        format!("— {groups} {}", groups_word(groups)).into()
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
                    .child(maintenance_section())
                    .child(similar_names_section(page)),
            ),
        )
        .child(delete_file_dialog(page))
        .into_element()
}

/// A section heading: `text-sm uppercase tracking-wide text-muted-foreground font-medium`.
fn section_heading(content: &'static str) -> Text {
    text(content)
        .text_sm()
        .uppercase()
        .letter_spacing(px(0.35))
        .font_weight(FontWeight::MEDIUM)
        .text_color(move || theme().muted_foreground)
        .role(AccessibilityRole::Header)
}

/// Maintenance: the expensive batch runs, collapsed until expanded.
fn maintenance_section() -> impl IntoElement {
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
            debug_actions::maintenance_cards(Rc::new(|| {}))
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

/// Section B: potential duplicate candidates.
fn similar_names_section(page: Page) -> impl IntoElement {
    #[derive(Clone, Copy, PartialEq)]
    enum Shown {
        Loading,
        NoGroups,
        AllDismissed,
        NoGroupsInTier,
        Groups,
    }
    let shown = computed(move || {
        if page.loading_groups.get() {
            Shown::Loading
        } else if !page.visible.with(Vec::is_empty) {
            Shown::Groups
        } else if !page.groups.with(Vec::is_empty) && page.tier_filter.get().is_some() {
            Shown::NoGroupsInTier
        } else if page.dismissed_pair_count.get() > 0 {
            Shown::AllDismissed
        } else {
            Shown::NoGroups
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
    let tiers = || {
        vec![
            Choice::new("all", "All tiers"),
            Choice::new("identical_files", "Identical files"),
            Choice::new("likely_same_work", "Likely duplicates"),
            Choice::new("different_editions", "Different editions"),
            Choice::new("needs_review", "Needs review"),
        ]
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
                    section_heading("Potential duplicates").child(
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
                        .flex_wrap()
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
                                batch(|| {
                                    page.last_dismissed.set(None);
                                    page.category_filter.set(next);
                                });
                            }),
                        )
                        .child(
                            ui::select_chip(
                                tiers,
                                move || tier_choice_value(page.tier_filter.get()).into(),
                                None,
                                "Match",
                                "Match",
                            )
                            .test_id("duplicate-tier")
                            .on_change(move |next: &Option<SharedString>| {
                                page.tier_filter.set(parse_tier_choice(next.as_deref()));
                            }),
                        )
                        .child(dynamic(move || {
                            let active = page.include_omnibus.get();
                            ui::button_with(
                                if active {
                                    Variant::Secondary
                                } else {
                                    Variant::Outline
                                },
                                BtnSize::Sm,
                                active.then_some(Icon::Check),
                                "Include omnibus",
                            )
                            .test_id("duplicate-include-omnibus")
                            .on_press(move || {
                                batch(|| {
                                    page.last_dismissed.set(None);
                                    page.include_omnibus.update(|v| *v = !*v);
                                });
                            })
                            .into_element()
                        }))
                        .child(when(
                            move || page.dismissed_pair_count.get() > 0,
                            move || {
                                ui::button_with(
                                    Variant::Outline,
                                    BtnSize::Sm,
                                    Some(Icon::RefreshCw),
                                    move || {
                                        format!(
                                            "Reset dismissed ({})",
                                            page.dismissed_pair_count.get()
                                        )
                                    },
                                )
                                .test_id("reset-dismissals")
                                .on_press(move || page.reset_dismissals())
                            },
                        )),
                ),
        )
        .child(when(
            move || page.pending_cover_fingerprints.get() > 0,
            move || pending_covers_banner(page),
        ))
        .child(when(
            move || page.last_dismissed.with(Option::is_some),
            move || undo_banner(page),
        ))
        .child(dynamic(move || {
            let shown = shown.get();
            untracked(move || match shown {
                Shown::Loading => scanning("Scanning for duplicates…").into_element(),
                Shown::NoGroups => ui::muted(
                    "No potential duplicates found. Checked file hashes, titles, covers, editions, novel text, and VNDB IDs within each category.",
                )
                .text_sm()
                .into_element(),
                Shown::NoGroupsInTier => {
                    ui::muted("No groups match this match-tier filter.")
                        .text_sm()
                        .into_element()
                }
                Shown::AllDismissed => ui::muted("All candidate pairs have been dismissed.")
                    .text_sm()
                    .into_element(),
                Shown::Groups => groups_list(page).into_element(),
            })
        }))
}

fn pending_covers_banner(page: Page) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted.opacity(0.3))
        .px_4()
        .py_2()
        .child(
            text(move || {
                format!(
                    "Cover fingerprints indexing ({} remaining).",
                    page.pending_cover_fingerprints.get()
                )
            })
            .text_sm()
            .flex_1()
            .min_w_0()
            .number_of_lines(1u32),
        )
        .child(
            ui::btn(Variant::Outline, BtnSize::Sm)
                .on_press(move || page.reload_seq.update(|n| *n += 1))
                .child(ui::btn_label("Index more", BtnSize::Sm)),
        )
}

fn undo_banner(page: Page) -> impl IntoElement {
    let label = move || {
        page.last_dismissed
            .with(|d| d.as_ref().map(|(l, _)| l.clone()).unwrap_or_default())
    };
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap_3()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().muted.opacity(0.3))
        .px_4()
        .py_2()
        .child(
            text(move || format!("Dismissed \"{}\".", label()))
                .text_sm()
                .flex_1()
                .min_w_0()
                .number_of_lines(1u32),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap_2()
                .flex_shrink_0()
                .child(
                    ui::btn(Variant::Outline, BtnSize::Sm)
                        .on_press(move || page.undo_last_dismiss())
                        .child(ui::btn_label("Undo", BtnSize::Sm)),
                )
                .child(
                    ui::icon_button(Variant::Ghost, Icon::X, "Close undo notice")
                        .on_press(move || page.last_dismissed.set(None)),
                ),
        )
}

/// The groups as a list inside the page's scroll, each card measured.
fn groups_list(page: Page) -> impl IntoElement {
    let visible = page.visible;
    list(
        move || visible.with(Vec::len),
        move |at| {
            let group = computed(move || visible.with(|g| g.get(at.index()).cloned()));
            view()
                .pb_2()
                .child(duplicate_group_card::duplicate_group_card(page, group))
        },
    )
    .keys(move || visible.with(|g| g.iter().map(|g| g.id.clone()).collect::<Vec<_>>()))
    .estimated_item_size(px(84.0))
    .viewport(ListViewport::Parent)
}

/// Explicit per-file delete confirmation with full safety metadata.
fn delete_file_dialog(page: Page) -> impl IntoElement {
    let close = move || page.pending_delete.set(None);
    ui::action_dialog(
        move || page.pending_delete.with(Option::is_some),
        move || {
            let selected = page.pending_delete.get_untracked();
            let name = selected
                .as_ref()
                .map(|f| f.entry.display_name.clone())
                .unwrap_or_default();
            let safety_details = selected
                .as_ref()
                .map(format_delete_safety_summary)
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
                        " will be removed from the library. Remote objects or managed local files \
                         are deleted and reader progress is lost. This cannot be undone.",
                    ))
                    .child(
                        text(format!("\n\n{safety_details}"))
                            .text_xs()
                            .text_color(move || theme().muted_foreground),
                    ),
                cancel_label: "Cancel".into(),
                action_label: Box::new(|| "Delete".into()),
                action_disabled: Box::new(|| false),
                destructive: true,
            }
        },
        move || {
            if let Some(file) = page.pending_delete.get_untracked() {
                page.delete_file(file.entry);
            }
            page.pending_delete.set(None);
        },
        close,
    )
}

fn format_delete_safety_summary(file: &GroupFile) -> String {
    let mut parts: Vec<String> = Vec::new();
    if file.entry.is_favorite {
        parts.push("★ Favorited".to_string());
    }
    if !file.entry.authors.is_empty() {
        let names: Vec<&str> = file.entry.authors.iter().map(|a| a.name.as_str()).collect();
        parts.push(format!("Authors: {}", names.join(", ")));
    }
    if let Some(progress) = duplicate_group_card::meaningful_progress(file.entry.progress.as_deref()) {
        parts.push(format!("Progress: {progress}"));
    }
    if let Some(size) = duplicate_group_card::format_file_size(file) {
        parts.push(format!("Size: {size}"));
    }
    parts.push(format!(
        "Storage: {}",
        duplicate_group_card::availability_label(file)
    ));
    parts.push(format!(
        "Path: {}",
        duplicate_group_card::path_tail(&file.entry.path)
    ));
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(id: i64) -> GroupFile {
        GroupFile {
            entry: FileEntry {
                id,
                display_name: format!("File {id}"),
                ..FileEntry::default()
            },
            file_size: Some(1024),
            size_approximate: false,
            is_missing_on_disk: false,
            edition_markers: Vec::new(),
            has_cover: false,
        }
    }

    fn pair(a: i64, b: i64) -> DuplicatePair {
        DuplicatePair {
            file_a: a.min(b),
            file_b: a.max(b),
        }
    }

    #[test]
    fn visible_groups_drop_deleted_rows_collapsed_anchors_and_filters_tiers() {
        let groups = vec![
            Group {
                id: "g-clique".into(),
                label: "Alpha".into(),
                category_id: Some(1),
                tier: DuplicateTier::LikelySameWork,
                reasons: vec!["Same title".into()],
                anchor_file_id: None,
                pairs: vec![pair(1, 2), pair(1, 3), pair(2, 3)],
                files: vec![file(1), file(2), file(3)],
            },
            Group {
                id: "g-anchored".into(),
                label: "Bravo".into(),
                category_id: Some(1),
                tier: DuplicateTier::DifferentEditions,
                reasons: vec!["Different editions".into()],
                // Anchored on 4: deleting 4 must drop the whole group instead of pairing 5 & 6.
                anchor_file_id: Some(4),
                pairs: vec![pair(4, 5), pair(4, 6)],
                files: vec![file(4), file(5), file(6)],
            },
            Group {
                id: "g-identical".into(),
                label: "Exact".into(),
                category_id: Some(1),
                tier: DuplicateTier::IdenticalFiles,
                reasons: vec!["Identical bytes".into()],
                anchor_file_id: None,
                pairs: vec![pair(7, 8)],
                files: vec![file(7), file(8)],
            },
        ];

        // Deleting 2 leaves [1, 3]; deleting anchor 4 collapses Bravo completely.
        let shown = visible_groups(&groups, |id| id != 2 && id != 4, None);
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].id, "g-clique");
        assert_eq!(
            shown[0].files.iter().map(|f| f.entry.id).collect::<Vec<_>>(),
            vec![1, 3]
        );
        assert_eq!(shown[1].id, "g-identical");

        // Tier filtering picks only IdenticalFiles.
        let filtered = visible_groups(
            &groups,
            |_| true,
            Some(DuplicateTier::IdenticalFiles),
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "g-identical");
    }

    #[test]
    fn stale_duplicate_scan_responses_are_ignored() {
        use biblio_core::commands::{Author, FileListItem, Tag};

        let runtime = nsh_core::element::Runtime::default();
        let _entered = runtime.enter();
        let (owner, ()) = nsh_core::element::create_root(|| {
            let scan_seq = stored(0u64);
            let groups = signal(Vec::<Group>::new());
            let dismissed_pair_count = signal(0i64);
            let pending_cover_fingerprints = signal(0i64);
            let loading_groups = signal(true);
            let expanded = signal(HashMap::<String, bool>::new());
            let expand_default = signal(true);

            let make_scan = |id: &str, dismissed: i64| DuplicateScanResponse {
                groups: vec![DuplicateGroup {
                    id: id.to_owned(),
                    label: id.to_owned(),
                    category_id: Some(1),
                    tier: DuplicateTier::LikelySameWork,
                    reasons: vec!["Same title".to_owned()],
                    anchor_file_id: None,
                    pairs: vec![pair(1, 2)],
                    files: vec![
                        DuplicateFileItem {
                            file: FileListItem {
                                id: 1,
                                path: "1.cbz".into(),
                                display_name: "One".into(),
                                category_id: Some(1),
                                file_status: "available".into(),
                                in_storage: true,
                                original_path: None,
                                progress: None,
                                storage_kind: None,
                                remote_provider: None,
                                local_cache_path: None,
                                is_favorite: false,
                                created_at: String::new(),
                                updated_at: String::new(),
                                tags: Vec::<Tag>::new(),
                                authors: Vec::<Author>::new(),
                            },
                            file_size: Some(10),
                            size_approximate: false,
                            is_missing_on_disk: false,
                            edition_markers: Vec::new(),
                            has_cover: false,
                        },
                        DuplicateFileItem {
                            file: FileListItem {
                                id: 2,
                                path: "2.cbz".into(),
                                display_name: "One".into(),
                                category_id: Some(1),
                                file_status: "available".into(),
                                in_storage: true,
                                original_path: None,
                                progress: None,
                                storage_kind: None,
                                remote_provider: None,
                                local_cache_path: None,
                                is_favorite: false,
                                created_at: String::new(),
                                updated_at: String::new(),
                                tags: Vec::<Tag>::new(),
                                authors: Vec::<Author>::new(),
                            },
                            file_size: Some(11),
                            size_approximate: false,
                            is_missing_on_disk: false,
                            edition_markers: Vec::new(),
                            has_cover: false,
                        },
                    ],
                }],
                dismissed_pair_count: dismissed,
                pending_cover_fingerprints: 0,
            };

            let seq1 = next_scan_seq(scan_seq);
            let seq2 = next_scan_seq(scan_seq);
            assert!(loading_groups.get_untracked());

            // Older scan finishes after newer scan started -> ignored, loading stays true.
            assert!(!apply_scan_if_latest(
                scan_seq,
                seq1,
                Ok(make_scan("stale", 99)),
                groups,
                dismissed_pair_count,
                pending_cover_fingerprints,
                loading_groups,
                expanded,
                expand_default,
                |_| {},
            ));
            assert!(groups.with_untracked(Vec::is_empty));
            assert_eq!(dismissed_pair_count.get_untracked(), 0);
            assert!(loading_groups.get_untracked());

            // Older scan error is also ignored.
            assert!(!apply_scan_if_latest(
                scan_seq,
                seq1,
                Err("old failure".into()),
                groups,
                dismissed_pair_count,
                pending_cover_fingerprints,
                loading_groups,
                expanded,
                expand_default,
                |_| {},
            ));
            assert!(loading_groups.get_untracked());

            // Latest scan applies cleanly and clears loading_groups.
            assert!(apply_scan_if_latest(
                scan_seq,
                seq2,
                Ok(make_scan("fresh", 3)),
                groups,
                dismissed_pair_count,
                pending_cover_fingerprints,
                loading_groups,
                expanded,
                expand_default,
                |_| {},
            ));
            assert!(!loading_groups.get_untracked());
            assert_eq!(dismissed_pair_count.get_untracked(), 3);
            assert_eq!(groups.with_untracked(|g| g[0].id.clone()), "fresh");
        });
        owner.dispose();
    }
}
