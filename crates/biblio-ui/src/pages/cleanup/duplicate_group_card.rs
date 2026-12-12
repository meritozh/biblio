//! One collapsible group of potential duplicates, showing match tier, reasons,
//! and safety-critical metadata (favorite, authors, progress, size, availability).

use super::{Group, GroupFile, Page};
use crate::{
    file_list::{card_status, reader},
    runtime::Backend,
    ui::{self, BadgeVariant, BtnSize, Icon, Variant},
};
use biblio_core::commands::{
    cache::cache_open, cover::cover_get, file::duplicates::DuplicateTier,
};
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use std::time::{SystemTime, UNIX_EPOCH};

/// Seconds since the Unix epoch of a SQLite `YYYY-MM-DD HH:MM:SS` (UTC, no
/// zone) or an ISO timestamp with `Z` or an offset.
fn parse_timestamp(raw: &str) -> Option<i64> {
    let s = raw.trim().replacen(' ', "T", 1);
    let (date, rest) = s.split_once('T')?;
    let mut d = date.splitn(3, '-');
    let year: i64 = d.next()?.parse().ok()?;
    let month: i64 = d.next()?.parse().ok()?;
    let day: i64 = d.next()?.parse().ok()?;
    let (time, offset) = if let Some(t) = rest.strip_suffix('Z') {
        (t, 0)
    } else if let Some(at) = rest.rfind(['+', '-']) {
        let zone = rest[at + 1..].replace(':', "");
        if zone.len() != 4 {
            return None;
        }
        let h: i64 = zone[..2].parse().ok()?;
        let m: i64 = zone[2..].parse().ok()?;
        let sign = if rest.as_bytes()[at] == b'-' { -1 } else { 1 };
        (&rest[..at], sign * (h * 3600 + m * 60))
    } else {
        (rest, 0)
    };
    let mut t = time.splitn(3, ':');
    let hour: i64 = t.next()?.parse().ok()?;
    let minute: i64 = t.next()?.parse().ok()?;
    let second: f64 = t.next().unwrap_or("0").parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    // Days from 1970-01-01 (Howard Hinnant's `days_from_civil`).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + hour * 3600 + minute * 60 + second as i64 - offset)
}

fn format_relative(value: i64, unit: &str) -> String {
    let special = match (unit, value) {
        ("second", 0) => Some("now"),
        ("minute", 0) => Some("this minute"),
        ("hour", 0) => Some("this hour"),
        ("day", 0) => Some("today"),
        ("day", -1) => Some("yesterday"),
        ("day", 1) => Some("tomorrow"),
        ("month", 0) => Some("this month"),
        ("month", -1) => Some("last month"),
        ("month", 1) => Some("next month"),
        ("year", 0) => Some("this year"),
        ("year", -1) => Some("last year"),
        ("year", 1) => Some("next year"),
        _ => None,
    };
    if let Some(s) = special {
        return s.into();
    }
    let n = value.abs();
    let plural = if n == 1 { "" } else { "s" };
    if value < 0 {
        format!("{n} {unit}{plural} ago")
    } else {
        format!("in {n} {unit}{plural}")
    }
}

fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

pub fn relative_time(raw: &str, now: f64) -> String {
    let Some(at) = parse_timestamp(raw) else {
        return String::new();
    };
    let seconds = js_round(at as f64 - now);
    let abs = seconds.abs();
    let s = seconds as f64;
    if abs < 60 {
        format_relative(seconds, "second")
    } else if abs < 3600 {
        format_relative(js_round(s / 60.0), "minute")
    } else if abs < 86_400 {
        format_relative(js_round(s / 3600.0), "hour")
    } else if abs < 86_400 * 30 {
        format_relative(js_round(s / 86_400.0), "day")
    } else if abs < 86_400 * 365 {
        format_relative(js_round(s / (86_400.0 * 30.0)), "month")
    } else {
        format_relative(js_round(s / (86_400.0 * 365.0)), "year")
    }
}

pub fn path_tail(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    if parts.len() <= 1 {
        return path.to_owned();
    }
    format!("…/{}", parts[parts.len() - 2..].join("/"))
}

pub fn format_bytes(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn format_file_size(file: &GroupFile) -> Option<String> {
    file.file_size.map(|sz| {
        if file.size_approximate {
            format!("~{}", format_bytes(sz))
        } else {
            format_bytes(sz)
        }
    })
}

pub(super) fn availability_label(file: &GroupFile) -> &'static str {
    if file.is_missing_on_disk {
        "Missing on disk"
    } else if file.entry.storage_kind.as_deref() == Some("remote") {
        if file.entry.local_cache_path.is_some() {
            "Remote (cached)"
        } else {
            "Remote only"
        }
    } else {
        "Local"
    }
}

fn tier_badge(tier: DuplicateTier) -> (BadgeVariant, &'static str) {
    match tier {
        DuplicateTier::IdenticalFiles => (BadgeVariant::Orange, "Identical files"),
        DuplicateTier::LikelySameWork => (BadgeVariant::Blue, "Likely duplicate"),
        DuplicateTier::DifferentEditions => (BadgeVariant::Purple, "Different editions"),
        DuplicateTier::NeedsReview => (BadgeVariant::Yellow, "Needs review"),
    }
}

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub(super) fn meaningful_progress(raw: Option<&str>) -> Option<&str> {
    let trimmed = raw?.trim();
    if trimmed.is_empty()
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "null" | "none" | "nil" | "undefined" | "n/a" | "-"
        )
    {
        None
    } else {
        Some(trimmed)
    }
}

fn meta_line(file: &GroupFile, category: Option<String>) -> String {
    let mut parts = Vec::new();
    if !file.entry.authors.is_empty() {
        let names: Vec<&str> = file.entry.authors.iter().map(|a| a.name.as_str()).collect();
        parts.push(names.join(", "));
    }
    if let Some(cat) = category.filter(|c| !c.is_empty()) {
        parts.push(cat);
    }
    if let Some(progress) = meaningful_progress(file.entry.progress.as_deref()) {
        parts.push(progress.to_owned());
    }
    if let Some(size) = format_file_size(file) {
        parts.push(size);
    }
    parts.push(availability_label(file).to_owned());
    let rel = relative_time(&file.entry.created_at, now_seconds());
    if !rel.is_empty() {
        parts.push(rel);
    }
    parts.push(path_tail(&file.entry.path));
    parts.join(" · ")
}

/// One card in the Cleanup duplicates list.
pub(super) fn duplicate_group_card(page: Page, group: Memo<Option<Group>>) -> impl IntoElement {
    let group_id = move || group.with(|g| g.as_ref().map(|g| g.id.clone()).unwrap_or_default());
    let label = move || {
        group.with(|g| {
            g.as_ref()
                .map(|g| g.label.clone())
                .unwrap_or_default()
        })
    };
    let reasons_line = move || {
        group.with(|g| {
            g.as_ref()
                .map(|g| g.reasons.join(" · "))
                .unwrap_or_default()
        })
    };
    let anchor_id = move || group.with(|g| g.as_ref().and_then(|g| g.anchor_file_id));
    let tier = move || {
        group.with(|g| {
            g.as_ref()
                .map(|g| g.tier)
                .unwrap_or(DuplicateTier::LikelySameWork)
        })
    };
    let expanded = computed(move || {
        let id = group_id();
        page.is_expanded(&id)
    });
    let files =
        computed(move || group.with(|g| g.as_ref().map(|g| g.files.clone()).unwrap_or_default()));

    view()
        .rounded_lg()
        .border_1()
        .border_color(move || theme().border)
        .bg(move || theme().background)
        .overflow_hidden()
        .child(
            button()
                .w_full()
                .flex_row()
                .items_start()
                .gap_2()
                .px_4()
                .py_3()
                .hover(|s| s.bg(move || theme().muted.opacity(0.4)))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
                .on_press(move || page.toggle_expanded(&group_id()))
                .child(
                    view()
                        .pt(px(2.0))
                        .text_color(move || theme().muted_foreground)
                        .child(dynamic(move || {
                            if expanded.get() {
                                ui::icon(Icon::ChevronDown).into_element()
                            } else {
                                ui::icon(Icon::ChevronRight).into_element()
                            }
                        })),
                )
                .child(
                    view()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            view()
                                .flex_row()
                                .flex_wrap()
                                .items_center()
                                .gap_2()
                                .child(
                                    text(label)
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .number_of_lines(1u32)
                                        .flex_shrink(1.0),
                                )
                                .child(dynamic(move || {
                                    let (variant, title) = tier_badge(tier());
                                    ui::badge(variant, title).into_element()
                                }))
                                .child(
                                    ui::muted(move || format!("· {} files", files.with(Vec::len)))
                                        .text_xs()
                                        .flex_shrink_0(),
                                ),
                        )
                        .child(when(
                            move || !reasons_line().is_empty(),
                            move || {
                                ui::muted(reasons_line)
                                    .text_xs()
                                    .number_of_lines(1u32)
                            },
                        )),
                ),
        )
        .child(when(expanded, move || {
            let anchor = anchor_id();
            view()
                .child(each(
                    files,
                    |f: &GroupFile| f.entry.id,
                    move |file, _| file_row(page, file.get_untracked(), anchor),
                ))
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().muted.opacity(0.2))
                        .child(if anchor.is_some() {
                            ui::muted("Dismissing hides only comparisons with the anchor file.")
                                .text_xs()
                                .into_element()
                        } else {
                            view().into_element()
                        })
                        .child(
                            ui::btn(Variant::Ghost, BtnSize::Sm)
                                .text_color(move || theme().muted_foreground)
                                .on_press(move || {
                                    if let Some(g) = group.get_untracked() {
                                        page.dismiss_group(g);
                                    }
                                })
                                .child(ui::btn_label("Keep all", BtnSize::Sm)),
                        ),
                )
        }))
}

fn row_cover_thumb(
    backend: Backend,
    file_id: i64,
    storage_kind: Option<String>,
    has_local_cache: bool,
) -> AnyElement {
    let loaded = signal(None::<(i64, SharedString)>);
    effect(move || {
        if untracked(|| loaded.with(|l| l.as_ref().is_some_and(|(i, _)| *i == file_id))) {
            return;
        }
        let request = backend.call(move |lib| cover_get(lib, file_id));
        spawn(async move {
            if let Ok(cover) = request.await {
                let uri = format!("data:{};base64,{}", cover.mime_type, cover.data);
                let _ = loaded.try_set(Some((file_id, uri.into())));
            }
        });
    });
    let shown = move || {
        loaded.with(|l| {
            l.as_ref()
                .filter(|(i, _)| *i == file_id)
                .map(|(_, uri)| uri.clone())
        })
    };
    let has_image = computed(move || shown().is_some());
    when(has_image, move || {
        view()
            .w(px(32.0))
            .h(px(44.0))
            .rounded_sm()
            .overflow_hidden()
            .border_1()
            .border_color(move || theme().border)
            .flex_shrink_0()
            .child(
                image(move || nsh_core::element::ImageSrc::from(shown().unwrap_or_default()))
                    .w_full()
                    .h_full()
                    .object_fit(ResizeMode::Cover)
                    .label("Cover"),
            )
    })
    .otherwise(move || {
        let sk = storage_kind.clone();
        card_status(move || sk.clone(), reader(|| false), move || has_local_cache)
    })
    .into_element()
}

fn file_row(page: Page, item: GroupFile, anchor_id: Option<i64>) -> impl IntoElement {
    let entry = item.entry.clone();
    let category = {
        let category_id = entry.category_id;
        move || {
            category_id.and_then(|id| {
                page.app
                    .categories
                    .with(|all| all.iter().find(|c| c.id == id).map(|c| c.name.clone()))
            })
        }
    };
    let meta = {
        let item_for_meta = item.clone();
        move || meta_line(&item_for_meta, category())
    };
    let is_remote = entry.storage_kind.as_deref() == Some("remote");
    let has_local_cache = entry.local_cache_path.is_some();
    let has_local_copy = (!is_remote || has_local_cache) && !item.is_missing_on_disk;
    let has_cover = item.has_cover;
    let name = entry.display_name.clone();
    let id = entry.id;
    let is_anchor = anchor_id == Some(id);
    let is_favorite = entry.is_favorite;
    let storage_kind = entry.storage_kind.clone();
    let backend = page.backend;
    let pending = item.clone();
    let edition_pills: Vec<String> = item.edition_markers.iter().take(3).cloned().collect();

    view()
        .flex_row()
        .items_start()
        .gap_3()
        .px_4()
        .py(px(10.0))
        .border_t_1()
        .border_color(move || theme().border)
        .child(if has_cover {
            row_cover_thumb(backend, id, storage_kind, has_local_cache)
        } else {
            card_status(
                move || storage_kind.clone(),
                reader(|| false),
                move || has_local_cache,
            )
            .into_element()
        })
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap(px(2.0))
                .child(
                    view()
                        .flex_row()
                        .flex_wrap()
                        .items_center()
                        .gap(px(6.0))
                        .child(if is_favorite {
                            ui::icon_sized(Icon::Star, 12.0)
                                .text_color(move || theme().primary)
                                .into_element()
                        } else {
                            view().into_element()
                        })
                        .child(text(name.clone()).text_sm().number_of_lines(1u32))
                        .child(if is_anchor {
                            ui::badge(BadgeVariant::Secondary, "Match anchor").into_element()
                        } else {
                            view().into_element()
                        })
                        .child(if item.is_missing_on_disk {
                            ui::badge(BadgeVariant::Destructive, "Missing").into_element()
                        } else {
                            view().into_element()
                        })
                        .children(
                            edition_pills
                                .into_iter()
                                .map(|marker| ui::badge(BadgeVariant::Outline, marker)),
                        ),
                )
                .child(ui::muted(meta).text_size(px(11.0)).number_of_lines(1u32)),
        )
        .child(
            view()
                .flex_shrink_0()
                .tooltip(ui::hint(if has_local_copy {
                    "Open file"
                } else if item.is_missing_on_disk {
                    "File missing on disk"
                } else {
                    "Download first to open"
                }))
                .child(
                    ui::btn(Variant::Ghost, BtnSize::Icon)
                        .size_8()
                        .text_color(move || theme().muted_foreground)
                        .hover(|s| s.text_color(move || theme().foreground))
                        .disabled(!has_local_copy)
                        .accessibility_label(format!("Open {name}"))
                        .on_press(move || {
                            backend.run(
                                move |lib| cache_open(lib, id),
                                |_| {},
                                |error| log::error!("Failed to open file: {error}"),
                            )
                        })
                        .child(ui::icon_sized(Icon::ExternalLink, 14.0)),
                ),
        )
        .child(
            ui::btn(Variant::Ghost, BtnSize::Icon)
                .size_8()
                .text_color(move || theme().muted_foreground)
                .hover(|s| s.text_color(move || theme().destructive))
                .accessibility_label(format!("Delete {name}"))
                .on_press(move || page.pending_delete.set(Some(pending.clone())))
                .child(ui::icon_sized(Icon::Trash2, 14.0)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: &str = "2026-06-15 12:00:00";

    fn rel(at: &str) -> String {
        relative_time(at, parse_timestamp(NOW).unwrap() as f64)
    }

    #[test]
    fn parses_sqlite_and_iso_timestamps_as_utc() {
        assert_eq!(parse_timestamp("1970-01-01 00:00:00"), Some(0));
        assert_eq!(parse_timestamp("1970-01-02T00:00:00Z"), Some(86_400));
        assert_eq!(parse_timestamp("1970-01-01T01:00:00+01:00"), Some(0));
        assert_eq!(parse_timestamp("2000-03-01 00:00:00"), Some(951_868_800));
        assert_eq!(parse_timestamp("not a date"), None);
    }

    #[test]
    fn relative_time_reads_like_intl() {
        assert_eq!(rel("2026-06-15 11:59:58"), "2 seconds ago");
        assert_eq!(rel("2026-06-15 12:00:00"), "now");
        assert_eq!(rel("2026-06-15 11:55:00"), "5 minutes ago");
        assert_eq!(rel("2026-06-15 10:00:00"), "2 hours ago");
        assert_eq!(rel("2026-06-14 12:00:00"), "yesterday");
        assert_eq!(rel("2026-06-01 12:00:00"), "14 days ago");
        assert_eq!(rel("2026-05-01 12:00:00"), "last month");
        assert_eq!(rel("2026-04-01 12:00:00"), "2 months ago");
        assert_eq!(rel("2025-06-01 12:00:00"), "last year");
        assert_eq!(rel("2023-06-01 12:00:00"), "3 years ago");
        assert_eq!(rel("2026-06-16 12:00:00"), "tomorrow");
        assert_eq!(rel("garbage"), "");
    }

    #[test]
    fn path_tail_keeps_two_segments() {
        assert_eq!(path_tail("/library/comics/a.cbz"), "…/comics/a.cbz");
        assert_eq!(path_tail("C:\\lib\\novels\\b.txt"), "…/novels/b.txt");
        assert_eq!(path_tail("a.txt"), "a.txt");
    }

    #[test]
    fn format_bytes_formats_human_units() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
    }
}
