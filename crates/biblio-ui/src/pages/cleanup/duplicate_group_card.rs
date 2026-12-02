//! v0.10.0's `cleanup/DuplicateGroupCard`: one collapsible group of
//! similar names, a row per file with its storage badge, a meta line,
//! open and delete, and "Keep all" for the session.

use super::{Group, Page};
use crate::{
    file_list::{card_status, reader},
    model::FileEntry,
    ui::{self, BtnSize, Icon, Variant},
};
use biblio_core::commands::cache::cache_open;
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
    // The zone: `Z`, `±hh:mm`, `±hhmm`, or none (UTC).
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

/// `Intl.RelativeTimeFormat('en', { numeric: 'auto' }).format(value, unit)`.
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

/// JavaScript's `Math.round` (halves toward +∞).
fn js_round(x: f64) -> i64 {
    (x + 0.5).floor() as i64
}

/// `relativeTime`: "2 weeks ago" / "yesterday" / "5 months ago", relative
/// to `now` (Unix seconds); empty when the timestamp does not parse.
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

/// `pathTail`: the last two path segments after `…/`, splitting on both
/// separators.
pub fn path_tail(path: &str) -> String {
    let parts: Vec<&str> = path.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    if parts.len() <= 1 {
        return path.to_owned();
    }
    format!("…/{}", parts[parts.len() - 2..].join("/"))
}

fn now_seconds() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// The meta line: category → relative date → progress → path tail.
fn meta_line(file: &FileEntry, category: Option<String>) -> String {
    let mut parts = Vec::new();
    if let Some(cat) = category.filter(|c| !c.is_empty()) {
        parts.push(cat);
    }
    let rel = relative_time(&file.created_at, now_seconds());
    if !rel.is_empty() {
        parts.push(rel);
    }
    if let Some(progress) = file.progress.clone().filter(|p| !p.is_empty()) {
        parts.push(progress);
    }
    parts.push(path_tail(&file.path));
    parts.join(" · ")
}

/// The card of the group in a list cell; follows the cell's group.
pub(super) fn duplicate_group_card(page: Page, group: Memo<Option<Group>>) -> impl IntoElement {
    let prefix = move || group.with(|g| g.as_ref().map(|g| g.prefix.clone()).unwrap_or_default());
    let expanded = computed(move || {
        let p = prefix();
        page.is_expanded(&p)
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
                .items_center()
                .gap_2()
                .px_4()
                .py_3()
                .hover(|s| s.bg(move || theme().muted.opacity(0.4)))
                .focus_visible(|s| s.outline(px(2.0)).outline_color(move || theme().ring))
                .on_press(move || page.toggle_expanded(&prefix()))
                .child(
                    view()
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
                    text(prefix)
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .number_of_lines(1u32)
                        .flex_shrink(1.0),
                )
                .child(
                    ui::muted(move || format!("· {} files", files.with(Vec::len)))
                        .text_xs()
                        .flex_shrink_0(),
                ),
        )
        .child(when(expanded, move || {
            view()
                .child(each(
                    files,
                    |f: &FileEntry| f.id,
                    move |file, _| file_row(page, file.get_untracked()),
                ))
                .child(
                    view()
                        .flex_row()
                        .justify_end()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(move || theme().border)
                        .bg(move || theme().muted.opacity(0.2))
                        .child(
                            ui::btn(Variant::Ghost, BtnSize::Sm)
                                .h_7()
                                .text_color(move || theme().muted_foreground)
                                .on_press(move || page.dismiss(prefix()))
                                .child(ui::btn_label("Keep all", BtnSize::Sm)),
                        ),
                )
        }))
}

/// One file of the group.
fn file_row(page: Page, file: FileEntry) -> impl IntoElement {
    let category = move || {
        file.category_id.and_then(|id| {
            page.app
                .categories
                .with(|all| all.iter().find(|c| c.id == id).map(|c| c.name.clone()))
        })
    };
    let meta = {
        let file = file.clone();
        move || meta_line(&file, category())
    };
    // A remote file with no cached copy opens only after a download.
    let is_remote = file.storage_kind.as_deref() == Some("remote");
    let has_local_cache = file.local_cache_path.is_some();
    let has_local_copy = !is_remote || has_local_cache;
    let name = file.display_name.clone();
    let id = file.id;
    let storage_kind = file.storage_kind.clone();
    let backend = page.backend;
    let pending = file.clone();

    view()
        .flex_row()
        .items_start()
        .gap_3()
        .px_4()
        .py(px(10.0))
        .border_t_1()
        .border_color(move || theme().border)
        .child(card_status(
            move || storage_kind.clone(),
            reader(|| false),
            move || has_local_cache,
        ))
        .child(
            view()
                .flex_1()
                .min_w_0()
                .gap(px(2.0))
                .child(text(name.clone()).text_sm().number_of_lines(1u32))
                .child(ui::muted(meta).text_size(px(11.0)).number_of_lines(1u32)),
        )
        .child(
            view()
                .flex_shrink_0()
                .tooltip(ui::hint(if has_local_copy {
                    "Open file"
                } else {
                    "Download first to open"
                }))
                .child(
                    ui::btn(Variant::Ghost, BtnSize::Icon)
                        .size_7()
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
                .size_7()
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
}
