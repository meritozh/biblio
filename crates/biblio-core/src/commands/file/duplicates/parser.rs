use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CategoryKind {
    Novel,
    Comic,
    Galgame,
    Other,
}

impl CategoryKind {
    pub(crate) fn from_slug(slug: Option<&str>) -> Self {
        match slug.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("novel") => Self::Novel,
            Some(s) if s.eq_ignore_ascii_case("comic") => Self::Comic,
            Some(s) if s.eq_ignore_ascii_case("galgame") => Self::Galgame,
            _ => Self::Other,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum InstallmentKind {
    Volume,
    Chapter,
    Episode,
    Season,
    Subdivision,
    Extra,
    Omnibus,
    Spinoff,
    BareNumber,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) enum InstallmentValue {
    Single { major: u32, minor: Option<String> },
    Range { start: u32, end: u32 },
    Named(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Installment {
    pub kind: InstallmentKind,
    pub value: InstallmentValue,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProgressRange {
    pub start: Option<u32>,
    pub end: Option<u32>,
    pub is_complete: bool,
    pub raw: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProgressRelation {
    EqualOrCompatible,
    Cumulative,
    Disjoint,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ComicProgress {
    Complete(String),
    Installment(Installment),
    RawMarker(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ParsedTitle {
    pub core: String,
    pub display_core: String,
    pub installments: Vec<Installment>,
    pub edition_markers: Vec<String>,
    pub progress: Option<ProgressRange>,
    pub comic_progress: Option<ComicProgress>,
    pub ambiguous_copy_suffix: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SecondaryFilenameEvidence {
    pub core: String,
    pub explicit_installments: Vec<Installment>,
    pub bare_numbers: Vec<Installment>,
    pub edition_markers: Vec<String>,
}

// ── Public helpers ────────────────────────────────────────────────────────────

pub(crate) fn sanitize_progress_field(raw: Option<&str>) -> Option<&str> {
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

pub(crate) fn extract_digit_runs(s: &str) -> Vec<String> {
    let mut runs = Vec::new();
    let mut cur = String::new();
    for ch in s.chars() {
        if ch.is_ascii_digit() {
            cur.push(ch);
        } else if !cur.is_empty() {
            runs.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        runs.push(cur);
    }
    runs
}

pub(crate) fn parse_comic_progress_field(raw: &str, kind: CategoryKind) -> Option<ComicProgress> {
    static RE_CJK_ROUND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^第\s*(\d{1,4}|[零〇一二三四五六七八九十百千]+)\s*(r|幕|夜)$")
            .expect("cjk round progress regex")
    });
    static RE_EN_ROUND: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:r|round)\s*(\d{1,4}(?:\.\d+)?)$").expect("en round progress regex")
    });
    static RE_EN_ACT_STAGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(act|stage)\s*(\d{1,4}(?:\.\d+)?)$").expect("act/stage progress regex")
    });
    static RE_BARE_NUM: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"^(\d{1,4}(?:\.\d+)?)$").expect("bare number progress regex"));

    let norm = nfkc_trim(raw);
    if norm.is_empty() {
        return None;
    }
    let lower = norm.to_lowercase();
    if matches!(
        lower.as_str(),
        "完结" | "完結" | "已完结" | "已完結" | "完" | "全" | "全本" | "complete" | "completed" | "finished"
    ) {
        return Some(ComicProgress::Complete(norm));
    }

    if let Some(caps) = RE_CJK_ROUND.captures(&norm)
        && let Some(num) = parse_arabic_or_cjk(&caps[1])
    {
        let label = match caps[2].to_ascii_lowercase().as_str() {
            "r" => format!("r:{num}"),
            "幕" => format!("act:{num}"),
            "夜" => format!("night:{num}"),
            other => format!("{other}:{num}"),
        };
        return Some(ComicProgress::Installment(Installment {
            kind: InstallmentKind::Episode,
            value: InstallmentValue::Named(label),
        }));
    }

    if let Some(caps) = RE_EN_ROUND.captures(&norm) {
        let num_norm = normalize_decimal_str(&caps[1]);
        return Some(ComicProgress::Installment(Installment {
            kind: InstallmentKind::Episode,
            value: InstallmentValue::Named(format!("r:{num_norm}")),
        }));
    }

    if let Some(caps) = RE_EN_ACT_STAGE.captures(&norm) {
        let prefix = caps[1].to_ascii_lowercase();
        let num_norm = normalize_decimal_str(&caps[2]);
        return Some(ComicProgress::Installment(Installment {
            kind: InstallmentKind::Episode,
            value: InstallmentValue::Named(format!("{prefix}:{num_norm}")),
        }));
    }

    if let Some(inst) = parse_bracket_installment(&norm, kind) {
        return Some(ComicProgress::Installment(inst));
    }

    if RE_BARE_NUM.is_match(&norm)
        && let Some(val) = parse_decimal(&norm)
    {
        let is_year = matches!(
            val,
            InstallmentValue::Single {
                major: 1980..=2099,
                minor: None
            }
        );
        if !is_year {
            return Some(ComicProgress::Installment(Installment {
                kind: InstallmentKind::BareNumber,
                value: val,
            }));
        }
    }

    let raw_marker = canonicalize_core(&norm);
    if raw_marker.is_empty() {
        None
    } else {
        Some(ComicProgress::RawMarker(raw_marker))
    }
}

fn normalize_decimal_str(raw: &str) -> String {
    if let Some((maj, min)) = raw.trim().split_once('.') {
        let maj_num = parse_u32(maj).map(|n| n.to_string()).unwrap_or_else(|| maj.to_string());
        format!("{maj_num}.{min}")
    } else if let Some(n) = parse_u32(raw) {
        n.to_string()
    } else {
        raw.trim().to_string()
    }
}

fn is_plausible_secondary_bare_number(inst: &Installment) -> bool {
    if inst.kind != InstallmentKind::BareNumber {
        return false;
    }
    match &inst.value {
        InstallmentValue::Single { major, minor } => {
            if minor.is_none() && (1980..=2099).contains(major) {
                return false;
            }
            *major < 10_000
        }
        InstallmentValue::Range { start, end } => {
            !((1980..=2099).contains(start) || (1980..=2099).contains(end))
                && *start < 10_000
                && *end < 10_000
        }
        InstallmentValue::Named(_) => false,
    }
}

pub(crate) fn parse_title(
    title: &str,
    kind: CategoryKind,
    progress_field: Option<&str>,
) -> ParsedTitle {
    let normalized = nfkc_trim(title);
    let mut ambiguous_copy_suffix = None;
    let mut edition_markers: Vec<String> = Vec::new();
    let mut installments: Vec<Installment> = Vec::new();
    let mut title_progress: Option<ProgressRange> = None;

    // Pass A: unwrap only conservative, allowlisted brackets & trailing copy suffixes.
    let mut working = strip_brackets(
        &normalized,
        kind,
        &mut ambiguous_copy_suffix,
        &mut edition_markers,
        &mut installments,
        &mut title_progress,
    );
    working = unwrap_outer_book_quotes(&working);

    // Try stripping any trailing bare `(N)` revealed after unwrapping or bracket removal.
    if ambiguous_copy_suffix.is_none()
        && let Some((rest, num)) = strip_trailing_copy_paren(&working)
    {
        working = rest;
        ambiguous_copy_suffix = Some(num);
    }

    // Pass B: peel structured trailing markers right-to-left.
    let mut loop_guard = 0usize;
    while loop_guard < 16 {
        loop_guard += 1;
        let trimmed = trim_trailing_connectors(&working);
        if trimmed != working {
            working = trimmed;
        }
        if let Some(next) = peel_one_trailing_marker(
            &working,
            kind,
            &mut edition_markers,
            &mut installments,
            &mut title_progress,
        ) {
            working = next;
        } else {
            break;
        }
    }

    working = trim_trailing_connectors(&working);
    working = unwrap_outer_book_quotes(&working);

    let display_core = if working.trim().is_empty() {
        normalized.clone()
    } else {
        collapse_spaces(&working)
    };
    let core = canonicalize_core(&display_core);

    installments.sort();
    installments.dedup();
    edition_markers.sort();
    edition_markers.dedup();

    let sanitized_progress = sanitize_progress_field(progress_field);
    let (field_progress, comic_progress) = if kind == CategoryKind::Novel {
        (sanitized_progress.and_then(parse_progress), None)
    } else {
        (
            None,
            sanitized_progress.and_then(|p| parse_comic_progress_field(p, kind)),
        )
    };
    let progress = field_progress.or(title_progress);

    ParsedTitle {
        core,
        display_core,
        installments,
        edition_markers,
        progress,
        comic_progress,
        ambiguous_copy_suffix,
    }
}

pub(crate) fn parse_filename_secondary(
    path: &str,
    kind: CategoryKind,
) -> SecondaryFilenameEvidence {
    let stem = Path::new(path)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(str::trim)
        .unwrap_or("");
    if stem.is_empty() {
        return SecondaryFilenameEvidence::default();
    }
    let parsed = parse_title(stem, kind, None);
    let mut explicit_installments = Vec::new();
    let mut bare_numbers = Vec::new();
    for inst in parsed.installments {
        if inst.kind == InstallmentKind::BareNumber {
            if is_plausible_secondary_bare_number(&inst) {
                bare_numbers.push(inst);
            }
        } else {
            explicit_installments.push(inst);
        }
    }
    SecondaryFilenameEvidence {
        core: parsed.core,
        explicit_installments,
        bare_numbers,
        edition_markers: parsed.edition_markers,
    }
}

pub(crate) fn parse_progress(raw: &str) -> Option<ProgressRange> {
    static RE_RANGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:第\s*)?(\d{1,6})\s*[-~～至到]\s*(\d{1,6})\s*(?:[话話章回节節]|ch\.?)?$")
            .expect("progress range regex")
    });
    static RE_UP_TO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:更新至|至|连载至|連載至)?\s*第?\s*(\d{1,6})\s*(?:[话話章回节節])?$")
            .expect("progress single regex")
    });

    let norm = nfkc_trim(raw);
    if norm.is_empty() {
        return None;
    }
    let lower = norm.to_lowercase();
    if matches!(
        lower.as_str(),
        "完结" | "完結" | "已完结" | "已完結" | "全本" | "complete" | "completed" | "finished"
    ) {
        return Some(ProgressRange {
            start: None,
            end: None,
            is_complete: true,
            raw: norm,
        });
    }
    if let Some(caps) = RE_RANGE.captures(&norm)
        && let (Ok(s), Ok(e)) = (caps[1].parse::<u32>(), caps[2].parse::<u32>())
    {
        return Some(ProgressRange {
            start: Some(s.min(e)),
            end: Some(s.max(e)),
            is_complete: false,
            raw: norm,
        });
    }
    if let Some(caps) = RE_UP_TO.captures(&norm)
        && let Ok(e) = caps[1].parse::<u32>()
    {
        return Some(ProgressRange {
            start: Some(1),
            end: Some(e),
            is_complete: false,
            raw: norm,
        });
    }
    None
}

pub(crate) fn compare_progress(
    a: Option<&ProgressRange>,
    b: Option<&ProgressRange>,
) -> ProgressRelation {
    let (Some(a), Some(b)) = (a, b) else {
        return ProgressRelation::EqualOrCompatible;
    };
    match (a.start, a.end, b.start, b.end) {
        (Some(sa), Some(ea), Some(sb), Some(eb)) => {
            if ea < sb || eb < sa {
                ProgressRelation::Disjoint
            } else if sa == sb && ea == eb && a.is_complete == b.is_complete {
                ProgressRelation::EqualOrCompatible
            } else {
                ProgressRelation::Cumulative
            }
        }
        _ => {
            if a.is_complete && b.is_complete {
                ProgressRelation::EqualOrCompatible
            } else if a.is_complete != b.is_complete
                && (a.start == Some(1) || b.start == Some(1) || a.end.is_some() || b.end.is_some())
            {
                ProgressRelation::Cumulative
            } else {
                ProgressRelation::EqualOrCompatible
            }
        }
    }
}

pub(crate) fn format_installments(installments: &[Installment]) -> Option<String> {
    if installments.is_empty() {
        return None;
    }
    let parts: Vec<String> = installments.iter().map(format_one_installment).collect();
    Some(parts.join(" "))
}

fn format_one_installment(inst: &Installment) -> String {
    let val = match &inst.value {
        InstallmentValue::Single { major, minor } => match minor {
            Some(m) => format!("{major}.{m}"),
            None => major.to_string(),
        },
        InstallmentValue::Range { start, end } => format!("{start}-{end}"),
        InstallmentValue::Named(s) => s.clone(),
    };
    match inst.kind {
        InstallmentKind::Volume => format!("Vol.{val}"),
        InstallmentKind::Chapter => format!("Ch.{val}"),
        InstallmentKind::Episode => format!("Part {val}"),
        InstallmentKind::Season => format!("S{val}"),
        InstallmentKind::BareNumber => format!("#{val}"),
        InstallmentKind::Subdivision
        | InstallmentKind::Extra
        | InstallmentKind::Omnibus
        | InstallmentKind::Spinoff => match &inst.value {
            InstallmentValue::Named(s) => match s.as_str() {
                "fd" => "FD".to_string(),
                "after_story" => "After Story".to_string(),
                "append" => "Append".to_string(),
                "omnibus" => "Omnibus".to_string(),
                "extra" => "Extra".to_string(),
                "special" => "Special".to_string(),
                "side_story" => "Side Story".to_string(),
                "another_story" => "Another Story".to_string(),
                other => other
                    .strip_prefix("omnibus:")
                    .map(|n| format!("Omnibus ({n})"))
                    .unwrap_or_else(|| s.clone()),
            },
            _ => val,
        },
    }
}

// ── Unicode & Core Helpers ────────────────────────────────────────────────────

fn nfkc_trim(s: &str) -> String {
    s.nfkc().collect::<String>().trim().to_string()
}

fn collapse_spaces(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_meaningful_core(s: &str) -> bool {
    s.trim().chars().any(char::is_alphabetic)
}

fn core_alnum_count(s: &str) -> usize {
    s.chars().filter(|c| c.is_alphanumeric()).count()
}

fn is_cjk(c: char) -> bool {
    matches!(
        c as u32,
        0x3040..=0x309F // Hiragana
            | 0x30A0..=0x30FF // Katakana
            | 0x3400..=0x4DBF // CJK Ext A
            | 0x4E00..=0x9FFF // CJK Unified
            | 0xAC00..=0xD7AF // Hangul
            | 0xF900..=0xFAFF // CJK Compatibility
    )
}

fn is_soft_separator(c: char) -> bool {
    c.is_whitespace()
        || matches!(
            c,
            '-' | '_'
                | '–'
                | '—'
                | '－'
                | '＿'
                | '・'
                | '·'
                | '~'
                | '～'
                | ':'
                | '：'
                | '/'
                | '／'
                | '!'
                | '！'
                | '?'
                | '？'
                | ','
                | '，'
                | '.'
                | '。'
        )
}

fn trim_trailing_connectors(s: &str) -> String {
    let trimmed = s.trim();
    // Preserve trailing '!' or '?' that may belong to titles like "Steins;Gate!" or "Yotsuba&!";
    // trim only trailing connector separators.
    trimmed
        .trim_end_matches(|c: char| {
            c.is_whitespace() || matches!(c, '-' | '_' | '–' | '—' | '－' | '＿' | '・' | '·' | ':' | '：' | '/' | '／' | ',')
        })
        .trim()
        .to_string()
}

fn canonicalize_core(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = true;
    for ch in s.nfkc().flat_map(char::to_lowercase) {
        if is_soft_separator(ch) {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out.trim().to_string()
}

fn unwrap_outer_book_quotes(s: &str) -> String {
    let mut cur = s.trim();
    loop {
        let mut unwrapped = None;
        for (open, close) in [('《', '》'), ('「', '」'), ('『', '』')] {
            if let Some(inner) = cur.strip_prefix(open).and_then(|r| r.strip_suffix(close)) {
                // Only unwrap when the outer opener matches the final closer without closing earlier.
                let mut depth = 1i32;
                let mut closed_early = false;
                for ch in inner.chars() {
                    if ch == open {
                        depth += 1;
                    } else if ch == close {
                        depth -= 1;
                        if depth <= 0 {
                            closed_early = true;
                            break;
                        }
                    }
                }
                if !closed_early && has_meaningful_core(inner) {
                    unwrapped = Some(inner.trim());
                    break;
                }
            }
        }
        match unwrapped {
            Some(next) => cur = next,
            None => break,
        }
    }
    cur.to_string()
}

// ── Pass A: Bracket & Copy-Suffix Handling ────────────────────────────────────

fn strip_trailing_copy_paren(s: &str) -> Option<(String, u32)> {
    let trimmed = s.trim();
    let rest = trimmed.strip_suffix(')')?;
    let open = rest.rfind('(')?;
    let num_str = rest[open + 1..].trim();
    if num_str.len() > 2 || !num_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num: u32 = num_str.parse().ok()?;
    if !(1..=99).contains(&num) {
        return None;
    }
    let before = trimmed[..open].trim_end();
    if !has_meaningful_core(before) {
        return None;
    }
    Some((before.to_string(), num))
}

#[derive(Clone, Copy)]
struct BracketSpan {
    start: usize,
    end: usize,
    open: char,
    inner_start: usize,
    inner_end: usize,
}

fn find_top_level_brackets(s: &str) -> Vec<BracketSpan> {
    let mut spans = Vec::new();
    let mut iter = s.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        let close = match ch {
            '[' => ']',
            '(' => ')',
            '【' => '】',
            '〔' => '〕',
            _ => continue,
        };
        let inner_start = idx + ch.len_utf8();
        let mut depth = 1usize;
        let mut found_end = None;
        for (j, cj) in iter.by_ref() {
            if cj == ch {
                depth += 1;
            } else if cj == close {
                depth -= 1;
                if depth == 0 {
                    found_end = Some((j, j + cj.len_utf8()));
                    break;
                }
            }
        }
        if let Some((inner_end, end)) = found_end {
            spans.push(BracketSpan {
                start: idx,
                end,
                open: ch,
                inner_start,
                inner_end,
            });
        } else {
            break;
        }
    }
    spans
}

enum BracketAction {
    Keep,
    Edition(Vec<String>),
    Installment(Installment),
    Progress(ProgressRange),
    CopySuffix(u32),
}

fn strip_brackets(
    input: &str,
    kind: CategoryKind,
    copy_suffix: &mut Option<u32>,
    editions: &mut Vec<String>,
    installments: &mut Vec<Installment>,
    title_progress: &mut Option<ProgressRange>,
) -> String {
    let spans = find_top_level_brackets(input);
    if spans.is_empty() {
        return input.to_string();
    }

    let trailing_cutoff = input.trim_end().len();
    let mut remove = vec![false; spans.len()];
    for (idx, span) in spans.iter().enumerate() {
        let inner = input[span.inner_start..span.inner_end].trim();
        let is_trailing = span.end == trailing_cutoff
            || remove[idx + 1..]
                .iter()
                .zip(spans[idx + 1..].iter())
                .all(|(&r, _)| r);

        // Compute what remains outside this bracket (and any already-marked-removed brackets)
        let action = classify_bracket(inner, span.open, is_trailing, kind);
        match action {
            BracketAction::Keep => {}
            BracketAction::Edition(markers) => {
                if remains_meaningful_without(input, &spans, &remove, idx) {
                    remove[idx] = true;
                    editions.extend(markers);
                }
            }
            BracketAction::Installment(inst) => {
                if remains_meaningful_without(input, &spans, &remove, idx) {
                    remove[idx] = true;
                    installments.push(inst);
                }
            }
            BracketAction::Progress(prog) => {
                if remains_meaningful_without(input, &spans, &remove, idx) {
                    remove[idx] = true;
                    if title_progress.is_none() {
                        *title_progress = Some(prog);
                    }
                }
            }
            BracketAction::CopySuffix(n) => {
                // Only strip trailing bare `(N)` at the end of title (after later trailing removals).
                if span.end == trailing_cutoff
                    && remains_meaningful_without(input, &spans, &remove, idx)
                {
                    remove[idx] = true;
                    if copy_suffix.is_none() {
                        *copy_suffix = Some(n);
                    }
                }
            }
        }
    }

    // Re-check trailing bare `(N)` in case earlier-checked spans didn't capture when nested order differs.
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    for (idx, span) in spans.iter().enumerate() {
        if remove[idx] {
            out.push_str(&input[cursor..span.start]);
            cursor = span.end;
        }
    }
    out.push_str(&input[cursor..]);
    collapse_spaces(&out)
}

fn remains_meaningful_without(
    input: &str,
    spans: &[BracketSpan],
    removed: &[bool],
    candidate: usize,
) -> bool {
    let mut remaining = String::new();
    let mut cursor = 0usize;
    for (i, span) in spans.iter().enumerate() {
        if i == candidate || removed[i] {
            remaining.push_str(&input[cursor..span.start]);
            cursor = span.end;
        }
    }
    remaining.push_str(&input[cursor..]);
    has_meaningful_core(&remaining)
}

fn classify_bracket(
    inner: &str,
    open: char,
    _is_trailing: bool,
    kind: CategoryKind,
) -> BracketAction {
    if inner.is_empty() {
        return BracketAction::Keep;
    }

    // 1. Bare copy number (1)..(99) in ASCII parens.
    if open == '('
        && inner.len() <= 2
        && inner.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = inner.parse::<u32>()
        && (1..=99).contains(&n)
    {
        return BracketAction::CopySuffix(n);
    }

    // 2. Release year (1980..=2099).
    if inner.len() == 4
        && inner.bytes().all(|b| b.is_ascii_digit())
        && let Ok(y) = inner.parse::<u32>()
        && (1980..=2099).contains(&y)
    {
        return BracketAction::Edition(vec![format!("year:{y}")]);
    }

    // 3. Explicit novel progress range inside brackets e.g. [1-244章].
    if kind == CategoryKind::Novel
        && let Some(prog) = parse_novel_bracket_range(inner)
    {
        return BracketAction::Progress(prog);
    }

    // 4. Explicit installment inside brackets.
    if let Some(inst) = parse_bracket_installment(inner, kind) {
        return BracketAction::Installment(inst);
    }

    // 5. Explicit copy marker.
    let lower = inner.to_lowercase();
    if lower == "copy"
        || lower == "副本"
        || lower == "復本"
        || lower
            .strip_prefix("copy ")
            .is_some_and(|rest| rest.trim().chars().all(|c| c.is_ascii_digit()))
    {
        return BracketAction::Edition(vec!["copy".to_string()]);
    }

    // 6. Single or multi-token allowlisted edition / version / scanlation marker.
    if let Some(marker) = canonical_edition_marker(inner, kind) {
        return BracketAction::Edition(vec![marker]);
    }

    // Space/separator-split compound brackets like `[无修正 DL版]` or `[DL版/中文]`
    let parts: Vec<&str> = inner
        .split(|c: char| c.is_whitespace() || matches!(c, '/' | ',' | '+' | '|'))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() >= 2 && parts.len() <= 5 {
        let mut markers = Vec::with_capacity(parts.len());
        for p in parts {
            if let Some(m) = canonical_edition_marker(p, kind) {
                markers.push(m);
            } else {
                markers.clear();
                break;
            }
        }
        if !markers.is_empty() {
            return BracketAction::Edition(markers);
        }
    }

    BracketAction::Keep
}

fn parse_novel_bracket_range(inner: &str) -> Option<ProgressRange> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(\d{1,6})\s*[-~～至到]\s*(\d{1,6})\s*[话話章回节節]$")
            .expect("novel bracket range")
    });
    let caps = RE.captures(inner)?;
    let s: u32 = caps[1].parse().ok()?;
    let e: u32 = caps[2].parse().ok()?;
    Some(ProgressRange {
        start: Some(s.min(e)),
        end: Some(s.max(e)),
        is_complete: false,
        raw: inner.to_string(),
    })
}

fn parse_bracket_installment(inner: &str, kind: CategoryKind) -> Option<Installment> {
    let lower = inner.to_lowercase();
    if let Some(spinoff) = match_spinoff(&lower) {
        return Some(Installment {
            kind: InstallmentKind::Spinoff,
            value: InstallmentValue::Named(spinoff),
        });
    }
    if let Some(omni) = match_omnibus_value(&lower) {
        return Some(Installment {
            kind: InstallmentKind::Omnibus,
            value: InstallmentValue::Named(omni),
        });
    }
    if let Some(extra) = match_extra(&lower) {
        return Some(Installment {
            kind: InstallmentKind::Extra,
            value: InstallmentValue::Named(extra),
        });
    }
    if let Some(sub) = match_subdivision(inner, true) {
        return Some(Installment {
            kind: InstallmentKind::Subdivision,
            value: InstallmentValue::Named(sub),
        });
    }
    if let Some(inst) = match_season(inner) {
        return Some(inst);
    }
    if let Some(inst) = match_volume(inner, kind) {
        return Some(inst);
    }
    if let Some(inst) = match_chapter(inner) {
        return Some(inst);
    }
    if let Some(inst) = match_episode(inner) {
        return Some(inst);
    }
    None
}

fn canonical_edition_marker(raw: &str, kind: CategoryKind) -> Option<String> {
    static RE_VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^v(?:er\.?)?\s*(\d+(?:\.\d+)+[a-z]?)$").expect("version regex")
    });
    static RE_GAL_VERSION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:v(?:er\.?)?\s*(\d+(?:\.\d+)*[a-z]?)|rev\.?\s*(\d+)|build\s*(\d+))$")
            .expect("gal version regex")
    });
    static RE_REV_BUILD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^(?:rev\.?\s*(\d+)|build\s*(\d+))$").expect("rev regex"));

    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_lowercase();

    if kind == CategoryKind::Galgame {
        if let Some(caps) = RE_GAL_VERSION.captures(trimmed) {
            if let Some(v) = caps.get(1) {
                return Some(format!("v:{}", v.as_str().to_lowercase()));
            }
            if let Some(r) = caps.get(2) {
                return Some(format!("rev:{}", r.as_str()));
            }
            if let Some(b) = caps.get(3) {
                return Some(format!("build:{}", b.as_str()));
            }
        }
    } else if let Some(caps) = RE_VERSION.captures(trimmed) {
        return Some(format!("v:{}", caps[1].to_lowercase()));
    } else if let Some(caps) = RE_REV_BUILD.captures(trimmed) {
        if let Some(r) = caps.get(1) {
            return Some(format!("rev:{}", r.as_str()));
        }
        if let Some(b) = caps.get(2) {
            return Some(format!("build:{}", b.as_str()));
        }
    }

    let mapped = match lower.as_str() {
        "dl版" | "dl" | "デジタル版" | "デジタル" | "dl edition" | "電子版" | "电子版" => {
            "dl版"
        }
        "単行本" | "单行本" | "tankoubon" => "单行本",
        "雑誌版" | "杂志版" => "杂志版",
        "web版" | "web" => "web版",
        "無修正" | "无修正" | "无修" | "無修" | "uncensored" | "decensored" | "步兵" | "步兵版" => {
            "无修正"
        }
        "修正版" | "有修正" | "censored" | "騎兵" | "骑兵" => "修正版",
        "体験版" | "体验版" | "trial" | "trial version" | "demo" => "体験版",
        "remake" | "リメイク" | "重制版" | "重製版" => "remake",
        "remaster" | "remastered" | "hd remaster" | "hd" | "fhd" | "4k" | "高清版" | "hd版" => {
            "remaster"
        }
        "全年齢" | "全年龄" | "全年齢版" | "all ages" | "all-ages" => "全年龄",
        "18+" | "r18" | "r-18" | "r18版" => "r18",
        "精校" | "精校版" | "校对版" | "校對版" | "精排" | "精排版" | "文字精校" => "精校版",
        "未删减" | "未删减版" | "未刪減" | "未刪減版" | "完整版" | "全本" | "full" => "完整版",
        "限定版" | "初回限定版" | "豪華版" | "豪华版" | "典藏版" | "珍藏版" | "limited edition" => {
            "限定版"
        }
        "通常版" | "standard edition" => "通常版",
        "全彩" | "全彩版" | "彩色版" | "full color" => "全彩版",
        "黑白版" | "monochrome" => "黑白版",
        "complete edition" => "complete edition",
        "definitive edition" => "definitive edition",
        "goty" => "goty",
        "steam" | "steam版" => "steam",
        "gog" => "gog",
        "dmm" => "dmm",
        "fanza" => "fanza",
        "dlsite" => "dlsite",
        "製品版" | "制品版" => "製品版",
        "生肉" | "raw" => "生肉",
        "机翻" | "機翻" | "ai翻译" | "ai翻譯" => "机翻",
        "官中" | "官方中文" => "官中",
        "简中" | "简体" | "简体中文" | "簡體" | "chs" => "简中",
        "繁中" | "繁体" | "繁體" | "繁体中文" | "繁體中文" | "cht" => "繁中",
        "中文" | "中文版" | "汉化" | "漢化" | "中文化" | "chinese" | "cn" => "中文",
        "english" | "eng" | "英化" | "英文" | "英文版" => "english",
        "japanese" | "jpn" | "日文" | "日版" | "日语" | "日語" => "japanese",
        "plus" | "plus+" if kind == CategoryKind::Galgame => "plus",
        _ => {
            if is_scanlation_group_tag(trimmed) {
                return Some(lower);
            }
            return None;
        }
    };
    Some(mapped.to_string())
}

fn is_scanlation_group_tag(trimmed: &str) -> bool {
    const SUFFIXES: [&str; 22] = [
        "个人汉化",
        "個人漢化",
        "汉化组",
        "漢化組",
        "字幕组",
        "字幕組",
        "汉化",
        "漢化",
        "翻译",
        "翻譯",
        "翻訳",
        "英訳",
        "中訳",
        "漢訳",
        "和訳",
        "嵌字",
        "扫图",
        "掃圖",
        "自扫",
        "自掃",
        "压制",
        "壓制",
    ];
    let chars = trimmed.chars().count();
    chars >= 2
        && chars <= 40
        && SUFFIXES
            .iter()
            .any(|suffix| trimmed.ends_with(suffix) && trimmed.len() > suffix.len())
}

// ── Pass B: Right-to-left Trailing Peeler ─────────────────────────────────────

fn peel_one_trailing_marker(
    s: &str,
    kind: CategoryKind,
    editions: &mut Vec<String>,
    installments: &mut Vec<Installment>,
    title_progress: &mut Option<ProgressRange>,
) -> Option<String> {
    let cur = s.trim();
    if cur.is_empty() {
        return None;
    }

    // 1. Trailing delimited edition/version tokens (e.g. `Title DL版`, `Title - Remake`, `Title v1.02`, `Game Plus`).
    if let Some((prefix, marker)) = strip_trailing_edition_token(cur, kind)
        && has_meaningful_core(&prefix)
    {
        editions.push(marker);
        return Some(prefix);
    }

    // 2. Galgame spinoffs (`FD`, `After Story`, `Append`, `ファンディスク`).
    if let Some((prefix, inst)) = strip_trailing_spinoff(cur)
        && has_meaningful_core(&prefix)
    {
        installments.push(inst);
        return Some(prefix);
    }

    // 3. Omnibus (`総集編`, `合集`, `全12巻`, `Omnibus`).
    if let Some((prefix, inst)) = strip_trailing_omnibus(cur)
        && has_meaningful_core(&prefix)
    {
        installments.push(inst);
        return Some(prefix);
    }

    // 4. Extra (`番外編`, `番外`, `外伝`, `おまけ`, `Extra`, `Side Story`).
    if let Some((prefix, inst)) = strip_trailing_extra(cur)
        && has_meaningful_core(&prefix)
    {
        installments.push(inst);
        return Some(prefix);
    }

    // 5. Subdivision (`上巻`, `下巻`, `前編`, `後編`, delimited bare `上`/`中`/`下`).
    if let Some((prefix, inst)) = strip_trailing_subdivision(cur)
        && has_meaningful_core(&prefix)
    {
        installments.push(inst);
        return Some(prefix);
    }

    // 6. Explicit Season (`S2`, `Season 2`, `第2期`, `第二季`).
    if let Some((prefix, inst)) = strip_trailing_season(cur)
        && has_meaningful_core(&prefix)
    {
        installments.push(inst);
        return Some(prefix);
    }

    // 7. Explicit Volume (`Vol.1`, `第一巻`, `1卷`, comic/novel `v1`).
    if let Some((prefix, inst)) = strip_trailing_volume(cur, kind)
        && has_meaningful_core(&prefix)
    {
        installments.push(inst);
        return Some(prefix);
    }

    // 8. Explicit Chapter (`第01-10話`, `Ch.3.5`, novel cumulative range `1-244章`).
    if let Some((prefix, outcome)) = strip_trailing_chapter(cur, kind)
        && has_meaningful_core(&prefix)
    {
        match outcome {
            ChapterStrip::Installment(inst) => installments.push(inst),
            ChapterStrip::NovelProgress(prog) => {
                if title_progress.is_none() {
                    *title_progress = Some(prog);
                }
            }
        }
        return Some(prefix);
    }

    // 9. Explicit Episode / Part / Issue (`Part 1`, `Ep.2`, `#03`, `第5集`, `第3`).
    if let Some((prefix, inst)) = strip_trailing_episode(cur)
        && has_meaningful_core(&prefix)
    {
        installments.push(inst);
        return Some(prefix);
    }

    // 10. Trailing delimited uppercase Roman numeral (`II`..`X`).
    if let Some((prefix, inst)) = strip_trailing_roman(cur)
        && core_alnum_count(&prefix) >= 2
        && has_meaningful_core(&prefix)
    {
        installments.push(inst);
        return Some(prefix);
    }

    // 11. Trailing bare Arabic number or range (`Alpha 1`, `Steins;Gate 0`, `三体2`, novel `1-244`).
    if let Some((prefix, inst_or_prog)) = strip_trailing_bare_number(cur, kind)
        && has_meaningful_core(&prefix)
    {
        match inst_or_prog {
            BareStrip::Installment(inst) => installments.push(inst),
            BareStrip::NovelProgress(prog) => {
                if title_progress.is_none() {
                    *title_progress = Some(prog);
                }
            }
        }
        return Some(prefix);
    }

    None
}

fn is_token_delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, '-' | '_' | '–' | '—' | '－' | '＿' | '・' | '·' | '/' | '／' | ':')
}

fn has_clear_boundary_before(s: &str, byte_idx: usize) -> bool {
    if byte_idx == 0 {
        return false;
    }
    match s[..byte_idx].chars().next_back() {
        Some(prev) => is_token_delimiter(prev) || is_cjk(prev),
        None => false,
    }
}

fn strip_prefix_and_trim_connector(s: &str, start: usize) -> String {
    trim_trailing_connectors(&s[..start])
}

fn strip_trailing_edition_token(s: &str, kind: CategoryKind) -> Option<(String, String)> {
    static RE_EDITION: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:^|[\s\-_–—－＿・·/:：])(v(?:er\.?)?\s*\d+(?:\.\d+)+[a-z]?|v(?:er\.?)?\s*\d+[a-z]?|rev\.?\s*\d+|dl版|デジタル版|電子版|电子版|単行本|单行本|雑誌版|杂志版|web版|無修正|无修正|无修|無修|uncensored|decensored|修正版|censored|体験版|体验版|trial(?:\s+version)?|demo|remake|リメイク|重制版|重製版|remaster(?:ed)?|hd\s+remaster|精校版|校对版|校對版|精排版|未删减版|完整版|限定版|初回限定版|豪華版|豪华版|通常版|全彩版|彩色版|製品版|制品版|copy|副本|復本|plus\+?)$",
        )
        .expect("trailing edition regex")
    });
    static RE_SINGLE_V: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)^v(?:er\.?)?\s*\d+[a-z]?$").expect("single v regex"));
    let m = RE_EDITION.find(s)?;
    let full_start = m.start();
    let tok = s[full_start..].trim_start_matches(is_token_delimiter).trim();
    // Single-integer `v2` / `Plus` should only strip cleanly as edition in Galgame or explicit edition tags.
    let lower = tok.to_lowercase();
    if RE_SINGLE_V.is_match(tok) && kind != CategoryKind::Galgame {
        return None;
    }
    if (lower == "plus" || lower == "plus+") && kind != CategoryKind::Galgame {
        return None;
    }
    let marker = if lower == "copy" || lower == "副本" || lower == "復本" {
        "copy".to_string()
    } else {
        canonical_edition_marker(tok, kind)?
    };
    let tok_start = full_start + s[full_start..].find(tok)?;
    let tok_first = tok.chars().next()?;
    if !s[..tok_start]
        .chars()
        .next_back()
        .is_some_and(|c| is_token_delimiter(c) || (is_cjk(c) && is_cjk(tok_first)))
    {
        return None;
    }
    Some((strip_prefix_and_trim_connector(s, tok_start), marker))
}

fn match_spinoff(lower: &str) -> Option<String> {
    match lower.trim() {
        "fd" | "fandisc" | "fan disc" | "ファンディスク" | "mini fd" | "ミニファンディスク" => {
            Some("fd".into())
        }
        "after story" | "アフターストーリー" => Some("after_story".into()),
        "append" | "アペンド" => Some("append".into()),
        _ => None,
    }
}

fn strip_trailing_spinoff(s: &str) -> Option<(String, Installment)> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:[\s\-_–—－＿・·/:：]|^)(mini\s*fd|fan\s*disc|fandisc|fd|ファンディスク|ミニファンディスク|after\s*story|アフターストーリー|append|アペンド)$",
        )
        .expect("spinoff regex")
    });
    let caps = RE.captures(s)?;
    let tok = caps.get(1)?;
    if !has_clear_boundary_before(s, tok.start()) {
        return None;
    }
    let canonical = match_spinoff(&tok.as_str().to_lowercase())?;
    Some((
        strip_prefix_and_trim_connector(s, tok.start()),
        Installment {
            kind: InstallmentKind::Spinoff,
            value: InstallmentValue::Named(canonical),
        },
    ))
}

fn match_omnibus_value(lower: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^全\s*(\d+|[零〇一二三四五六七八九十百千]+)\s*[卷巻冊册话話章回集]$")
            .expect("omnibus all-N regex")
    });
    let t = lower.trim();
    if let Some(caps) = RE.captures(t) {
        let count = parse_arabic_or_cjk(&caps[1])?;
        return Some(format!("omnibus:{count}"));
    }
    if matches!(
        t,
        "総集編"
            | "总集篇"
            | "総集篇"
            | "总集编"
            | "合集"
            | "合訂本"
            | "合订本"
            | "合本"
            | "全集"
            | "omnibus"
            | "complete collection"
            | "box set"
    ) {
        return Some("omnibus".to_string());
    }
    None
}

fn strip_trailing_omnibus(s: &str) -> Option<(String, Installment)> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:[\s\-_–—－＿・·/:：]|^)(総集編|总集篇|総集篇|总集编|合集|合訂本|合订本|合本|全集|omnibus|complete\s+collection|box\s+set|全\s*(?:\d+|[零〇一二三四五六七八九十百千]+)\s*[卷巻冊册话話章回集])$",
        )
        .expect("omnibus trailing regex")
    });
    let caps = RE.captures(s)?;
    let tok = caps.get(1)?;
    // ASCII words require delimiter boundary; CJK keywords may immediately follow title.
    let first = tok.as_str().chars().next()?;
    let prev = s[..tok.start()].chars().next_back()?;
    if first.is_ascii_alphabetic() && !is_token_delimiter(prev) {
        return None;
    }
    let val = match_omnibus_value(&tok.as_str().to_lowercase())?;
    Some((
        strip_prefix_and_trim_connector(s, tok.start()),
        Installment {
            kind: InstallmentKind::Omnibus,
            value: InstallmentValue::Named(val),
        },
    ))
}

fn match_extra(lower: &str) -> Option<String> {
    match lower.trim() {
        "番外編" | "番外篇" | "番外" => Some("番外".into()),
        "外伝" | "外传" => Some("外传".into()),
        "おまけ" | "omake" => Some("omake".into()),
        "特典" | "小冊子" | "小册子" => Some("特典".into()),
        "extra" => Some("extra".into()),
        "special" => Some("special".into()),
        "side story" => Some("side_story".into()),
        "another story" => Some("another_story".into()),
        _ => None,
    }
}

fn strip_trailing_extra(s: &str) -> Option<(String, Installment)> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:[\s\-_–—－＿・·/:：]|^)(番外編|番外篇|番外|外伝|外传|おまけ|特典|小冊子|小册子|extra|omake|special|side\s+story|another\s+story)$",
        )
        .expect("extra regex")
    });
    let caps = RE.captures(s)?;
    let tok = caps.get(1)?;
    let first = tok.as_str().chars().next()?;
    let prev = s[..tok.start()].chars().next_back()?;
    if first.is_ascii_alphabetic() && !is_token_delimiter(prev) {
        return None;
    }
    let named = match_extra(&tok.as_str().to_lowercase())?;
    Some((
        strip_prefix_and_trim_connector(s, tok.start()),
        Installment {
            kind: InstallmentKind::Extra,
            value: InstallmentValue::Named(named),
        },
    ))
}

fn match_subdivision(raw: &str, inside_brackets: bool) -> Option<String> {
    let t = raw.trim();
    match t {
        "上巻" | "上卷" | "上冊" | "上册" | "上編" | "上编" | "上篇" | "上部" => Some("上".into()),
        "中巻" | "中卷" | "中冊" | "中册" | "中編" | "中编" | "中篇" | "中部" => Some("中".into()),
        "下巻" | "下卷" | "下冊" | "下册" | "下編" | "下编" | "下篇" | "下部" => Some("下".into()),
        "前編" | "前编" | "前篇" => Some("前篇".into()),
        "後編" | "後编" | "後篇" | "后編" | "后编" | "后篇" => Some("后篇".into()),
        "上" | "中" | "下" if inside_brackets => Some(t.to_string()),
        _ => None,
    }
}

fn strip_trailing_subdivision(s: &str) -> Option<(String, Installment)> {
    static RE_UNIT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"([上中下][卷巻冊册編编篇部]|[前後后][編编篇])$").expect("subdivision regex")
    });
    if let Some(m) = RE_UNIT.find(s)
        && m.start() > 0
    {
        let named = match_subdivision(m.as_str(), false)?;
        return Some((
            strip_prefix_and_trim_connector(s, m.start()),
            Installment {
                kind: InstallmentKind::Subdivision,
                value: InstallmentValue::Named(named),
            },
        ));
    }
    // Bare single-char 上/中/下 ONLY after explicit separator and when core has >= 2 alnum chars.
    if let Some(last) = s.chars().next_back()
        && matches!(last, '上' | '中' | '下')
    {
        let start = s.len() - last.len_utf8();
        let before = &s[..start];
        if before.chars().next_back().is_some_and(is_token_delimiter) && core_alnum_count(before) >= 2
        {
            return Some((
                strip_prefix_and_trim_connector(s, start),
                Installment {
                    kind: InstallmentKind::Subdivision,
                    value: InstallmentValue::Named(last.to_string()),
                },
            ));
        }
    }
    None
}

fn match_season(raw: &str) -> Option<Installment> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^(?:season\s*(\d{1,3})|s(\d{1,3})|第\s*(\d{1,3}|[零〇一二三四五六七八九十百千]+)\s*[季期])$")
            .expect("season match")
    });
    let caps = RE.captures(raw.trim())?;
    let val = caps
        .get(1)
        .or_else(|| caps.get(2))
        .and_then(|m| parse_u32(m.as_str()))
        .or_else(|| caps.get(3).and_then(|m| parse_arabic_or_cjk(m.as_str())))?;
    Some(Installment {
        kind: InstallmentKind::Season,
        value: InstallmentValue::Single {
            major: val,
            minor: None,
        },
    })
}

fn strip_trailing_season(s: &str) -> Option<(String, Installment)> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)(?:[\s\-_–—－＿・·/:：]|^)(season\s*\d{1,3}|s\d{1,3}|第\s*(?:\d{1,3}|[零〇一二三四五六七八九十百千]+)\s*[季期])$",
        )
        .expect("season trailing")
    });
    let caps = RE.captures(s)?;
    let tok = caps.get(1)?;
    let first = tok.as_str().chars().next()?;
    let prev = s[..tok.start()].chars().next_back()?;
    if first.is_ascii_alphabetic() && !is_token_delimiter(prev) {
        return None;
    }
    let inst = match_season(tok.as_str())?;
    Some((strip_prefix_and_trim_connector(s, tok.start()), inst))
}

fn match_volume(raw: &str, kind: CategoryKind) -> Option<Installment> {
    static RE_EN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:vol\.?|volume)\s*(\d{1,4}(?:\.\d+)?)(?:\s*[-~～至到]\s*(?:vol\.?)?(\d{1,4}))?$",
        )
        .expect("vol en")
    });
    static RE_SHORT_V: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^v(\d{1,3})(?:\s*[-~～至到]\s*v?(\d{1,3}))?$").expect("vol short v")
    });
    static RE_CJK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^第?\s*(\d{1,4}|[零〇一二三四五六七八九十百千]+)(?:\s*[-~～至到]\s*(\d{1,4}|[零〇一二三四五六七八九十百千]+))?\s*[卷巻冊册]$",
        )
        .expect("vol cjk")
    });

    let t = raw.trim();
    if let Some(caps) = RE_EN.captures(t) {
        return Some(Installment {
            kind: InstallmentKind::Volume,
            value: build_installment_value(&caps[1], caps.get(2).map(|m| m.as_str()))?,
        });
    }
    if kind != CategoryKind::Galgame
        && let Some(caps) = RE_SHORT_V.captures(t)
    {
        return Some(Installment {
            kind: InstallmentKind::Volume,
            value: build_installment_value(&caps[1], caps.get(2).map(|m| m.as_str()))?,
        });
    }
    if let Some(caps) = RE_CJK.captures(t) {
        let a = parse_arabic_or_cjk(&caps[1])?;
        if let Some(b_m) = caps.get(2) {
            let b = parse_arabic_or_cjk(b_m.as_str())?;
            return Some(Installment {
                kind: InstallmentKind::Volume,
                value: InstallmentValue::Range {
                    start: a.min(b),
                    end: a.max(b),
                },
            });
        }
        return Some(Installment {
            kind: InstallmentKind::Volume,
            value: InstallmentValue::Single {
                major: a,
                minor: None,
            },
        });
    }
    None
}

fn strip_trailing_volume(s: &str, kind: CategoryKind) -> Option<(String, Installment)> {
    static RE_EN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)((?:vol\.?|volume)\s*\d{1,4}(?:\.\d+)?(?:\s*[-~～至到]\s*(?:vol\.?)?\d{1,4})?)$",
        )
        .expect("vol trailing en")
    });
    static RE_SHORT_V: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:[\s\-_–—－＿・·/:：]|^)(v\d{1,3}(?:\s*[-~～至到]\s*v?\d{1,3})?)$")
            .expect("vol trailing short v")
    });
    static RE_CJK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(第?\s*(?:\d{1,4}|[零〇一二三四五六七八九十百千]+)(?:\s*[-~～至到]\s*(?:\d{1,4}|[零〇一二三四五六七八九十百千]+))?\s*[卷巻冊册])$",
        )
        .expect("vol trailing cjk")
    });

    if let Some(m) = RE_EN.find(s)
        && has_clear_boundary_before(s, m.start())
    {
        let inst = match_volume(m.as_str(), kind)?;
        return Some((strip_prefix_and_trim_connector(s, m.start()), inst));
    }
    if kind != CategoryKind::Galgame
        && let Some(caps) = RE_SHORT_V.captures(s)
        && let Some(tok) = caps.get(1)
        && s[..tok.start()].chars().next_back().is_some_and(is_token_delimiter)
    {
        let inst = match_volume(tok.as_str(), kind)?;
        return Some((strip_prefix_and_trim_connector(s, tok.start()), inst));
    }
    if let Some(m) = RE_CJK.find(s) {
        let matched = m.as_str();
        let leading_digit = matched.chars().next().is_some_and(|c| c.is_ascii_digit());
        if leading_digit
            && !has_clear_boundary_before(s, m.start())
        {
            return None;
        }
        let inst = match_volume(matched, kind)?;
        return Some((strip_prefix_and_trim_connector(s, m.start()), inst));
    }
    None
}

enum ChapterStrip {
    Installment(Installment),
    NovelProgress(ProgressRange),
}

fn match_chapter(raw: &str) -> Option<Installment> {
    static RE_EN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:chap(?:ter)?|ch)\.?\s*(\d{1,5}(?:\.\d+)?)(?:\s*[-~～至到]\s*(\d{1,5}))?$",
        )
        .expect("chap en")
    });
    static RE_CJK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"^第?\s*(\d{1,5}(?:\.\d+)?|[零〇一二三四五六七八九十百千]+)(?:\s*[-~～至到]\s*(\d{1,5}(?:\.\d+)?|[零〇一二三四五六七八九十百千]+))?\s*[话話章回节節]$",
        )
        .expect("chap cjk")
    });
    let t = raw.trim();
    if let Some(caps) = RE_EN.captures(t) {
        return Some(Installment {
            kind: InstallmentKind::Chapter,
            value: build_installment_value(&caps[1], caps.get(2).map(|m| m.as_str()))?,
        });
    }
    if let Some(caps) = RE_CJK.captures(t) {
        if caps[1].contains('.') && caps.get(2).is_none() {
            return Some(Installment {
                kind: InstallmentKind::Chapter,
                value: parse_decimal(&caps[1])?,
            });
        }
        let a = parse_arabic_or_cjk(&caps[1])?;
        if let Some(b_m) = caps.get(2) {
            let b = parse_arabic_or_cjk(b_m.as_str())?;
            return Some(Installment {
                kind: InstallmentKind::Chapter,
                value: InstallmentValue::Range {
                    start: a.min(b),
                    end: a.max(b),
                },
            });
        }
        return Some(Installment {
            kind: InstallmentKind::Chapter,
            value: InstallmentValue::Single {
                major: a,
                minor: None,
            },
        });
    }
    None
}

fn strip_trailing_chapter(s: &str, kind: CategoryKind) -> Option<(String, ChapterStrip)> {
    static RE_EN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)((?:chap(?:ter)?|ch)\.?\s*\d{1,5}(?:\.\d+)?(?:\s*[-~～至到]\s*\d{1,5})?)$")
            .expect("chap trailing en")
    });
    static RE_NOVEL_UPTO: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?:更新至|至|连载至|連載至)\s*第?\s*(\d{1,6})\s*[话話章回节節]$")
            .expect("novel up-to")
    });
    static RE_CJK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(第?\s*(?:\d{1,5}(?:\.\d+)?|[零〇一二三四五六七八九十百千]+)(?:\s*[-~～至到]\s*(?:\d{1,5}(?:\.\d+)?|[零〇一二三四五六七八九十百千]+))?\s*[话話章回节節])$",
        )
        .expect("chap trailing cjk")
    });

    if kind == CategoryKind::Novel
        && let Some(caps) = RE_NOVEL_UPTO.captures(s)
        && let Some(full) = caps.get(0)
        && let Ok(end) = caps[1].parse::<u32>()
    {
        return Some((
            strip_prefix_and_trim_connector(s, full.start()),
            ChapterStrip::NovelProgress(ProgressRange {
                start: Some(1),
                end: Some(end),
                is_complete: false,
                raw: full.as_str().trim().to_string(),
            }),
        ));
    }

    if let Some(m) = RE_EN.find(s)
        && has_clear_boundary_before(s, m.start())
    {
        let inst = match_chapter(m.as_str())?;
        return Some((
            strip_prefix_and_trim_connector(s, m.start()),
            wrap_chapter_outcome(inst, m.as_str(), kind),
        ));
    }

    if let Some(m) = RE_CJK.find(s) {
        let matched = m.as_str();
        if matched.chars().next().is_some_and(|c| c.is_ascii_digit())
            && !has_clear_boundary_before(s, m.start())
        {
            return None;
        }
        let inst = match_chapter(matched)?;
        return Some((
            strip_prefix_and_trim_connector(s, m.start()),
            wrap_chapter_outcome(inst, matched, kind),
        ));
    }

    None
}

fn wrap_chapter_outcome(inst: Installment, raw: &str, kind: CategoryKind) -> ChapterStrip {
    if kind == CategoryKind::Novel
        && let InstallmentValue::Range { start, end } = inst.value
    {
        return ChapterStrip::NovelProgress(ProgressRange {
            start: Some(start),
            end: Some(end),
            is_complete: false,
            raw: raw.trim().to_string(),
        });
    }
    ChapterStrip::Installment(inst)
}

fn match_episode(raw: &str) -> Option<Installment> {
    static RE_EN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)^(?:episode|ep|part|pt|no|issue)\.?\s*(\d{1,4}(?:\.\d+)?|[ivx]+)(?:\s*[-~～至到]\s*(\d{1,4}))?$",
        )
        .expect("episode en")
    });
    static RE_HASH: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^#\s*(\d{1,4}(?:\.\d+)?)(?:\s*[-~～至到]\s*(\d{1,4}))?$")
            .expect("episode hash")
    });
    static RE_CJK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"^第\s*(\d{1,4}|[零〇一二三四五六七八九十百千]+)(?:\s*[-~～至到]\s*(\d{1,4}|[零〇一二三四五六七八九十百千]+))?\s*[集部彈弹]?$")
            .expect("episode cjk")
    });

    let t = raw.trim();
    if let Some(caps) = RE_EN.captures(t) {
        let first = &caps[1];
        if let Some(second) = caps.get(2) {
            return Some(Installment {
                kind: InstallmentKind::Episode,
                value: build_installment_value(first, Some(second.as_str()))?,
            });
        }
        if let Some(val) = parse_decimal(first) {
            return Some(Installment {
                kind: InstallmentKind::Episode,
                value: val,
            });
        }
        if let Some(r) = parse_roman(&first.to_uppercase(), true) {
            return Some(Installment {
                kind: InstallmentKind::Episode,
                value: InstallmentValue::Single {
                    major: r,
                    minor: None,
                },
            });
        }
    }
    if let Some(caps) = RE_HASH.captures(t) {
        return Some(Installment {
            kind: InstallmentKind::Episode,
            value: build_installment_value(&caps[1], caps.get(2).map(|m| m.as_str()))?,
        });
    }
    if let Some(caps) = RE_CJK.captures(t) {
        let a = parse_arabic_or_cjk(&caps[1])?;
        if let Some(b_m) = caps.get(2) {
            let b = parse_arabic_or_cjk(b_m.as_str())?;
            return Some(Installment {
                kind: InstallmentKind::Episode,
                value: InstallmentValue::Range {
                    start: a.min(b),
                    end: a.max(b),
                },
            });
        }
        return Some(Installment {
            kind: InstallmentKind::Episode,
            value: InstallmentValue::Single {
                major: a,
                minor: None,
            },
        });
    }
    None
}

fn strip_trailing_episode(s: &str) -> Option<(String, Installment)> {
    static RE_EN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?i)((?:episode|ep|part|pt|no|issue)\.?\s*(?:\d{1,4}(?:\.\d+)?|[ivx]+)(?:\s*[-~～至到]\s*\d{1,4})?|#\s*\d{1,4}(?:\.\d+)?(?:\s*[-~～至到]\s*\d{1,4})?)$",
        )
        .expect("episode trailing en")
    });
    static RE_CJK: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(第\s*(?:\d{1,4}|[零〇一二三四五六七八九十百千]+)(?:\s*[-~～至到]\s*(?:\d{1,4}|[零〇一二三四五六七八九十百千]+))?\s*[集部彈弹]?)$",
        )
        .expect("episode trailing cjk")
    });
    if let Some(m) = RE_EN.find(s)
        && has_clear_boundary_before(s, m.start())
    {
        let inst = match_episode(m.as_str())?;
        return Some((strip_prefix_and_trim_connector(s, m.start()), inst));
    }
    if let Some(m) = RE_CJK.find(s) {
        let inst = match_episode(m.as_str())?;
        return Some((strip_prefix_and_trim_connector(s, m.start()), inst));
    }
    None
}

fn strip_trailing_roman(s: &str) -> Option<(String, Installment)> {
    static RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?:[\s\-_–—－＿・·/:：])(II|III|IV|V|VI|VII|VIII|IX|X)$").unwrap());
    let caps = RE.captures(s)?;
    let tok = caps.get(1)?;
    let num = parse_roman(tok.as_str(), false)?;
    Some((
        strip_prefix_and_trim_connector(s, tok.start()),
        Installment {
            kind: InstallmentKind::BareNumber,
            value: InstallmentValue::Single {
                major: num,
                minor: None,
            },
        },
    ))
}

enum BareStrip {
    Installment(Installment),
    NovelProgress(ProgressRange),
}

fn strip_trailing_bare_number(s: &str, kind: CategoryKind) -> Option<(String, BareStrip)> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(\d{1,4}(?:\.\d+)?(?:\s*[-~～]\s*\d{1,4})?)$").expect("bare number regex")
    });
    let m = RE.find(s)?;
    let start = m.start();
    if start == 0 {
        return None;
    }
    let prev = s[..start].chars().next_back()?;
    if !(is_token_delimiter(prev) || is_cjk(prev)) {
        return None;
    }
    let raw = m.as_str();
    let val = if let Some((a, b)) = split_range(raw) {
        let sa = parse_u32(a)?;
        let sb = parse_u32(b)?;
        let (min_v, max_v) = (sa.min(sb), sa.max(sb));
        if kind == CategoryKind::Novel && min_v == 1 && max_v >= 10 {
            return Some((
                strip_prefix_and_trim_connector(s, start),
                BareStrip::NovelProgress(ProgressRange {
                    start: Some(min_v),
                    end: Some(max_v),
                    is_complete: false,
                    raw: raw.to_string(),
                }),
            ));
        }
        InstallmentValue::Range {
            start: min_v,
            end: max_v,
        }
    } else {
        parse_decimal(raw)?
    };
    Some((
        strip_prefix_and_trim_connector(s, start),
        BareStrip::Installment(Installment {
            kind: InstallmentKind::BareNumber,
            value: val,
        }),
    ))
}

// ── Numeric Parsers ───────────────────────────────────────────────────────────

fn split_range(s: &str) -> Option<(&str, &str)> {
    for sep in ['-', '~', '～'] {
        if let Some((a, b)) = s.split_once(sep) {
            return Some((a.trim(), b.trim()));
        }
    }
    None
}

fn build_installment_value(first: &str, second: Option<&str>) -> Option<InstallmentValue> {
    if let Some(sec) = second {
        let a = parse_u32(first)?;
        let b = parse_u32(sec)?;
        return Some(InstallmentValue::Range {
            start: a.min(b),
            end: a.max(b),
        });
    }
    parse_decimal(first)
}

fn parse_u32(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.is_empty() || !t.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    t.parse::<u32>().ok()
}

fn parse_decimal(s: &str) -> Option<InstallmentValue> {
    let t = s.trim();
    if let Some((maj, min)) = t.split_once('.') {
        if min.is_empty() || !min.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let major = parse_u32(maj)?;
        return Some(InstallmentValue::Single {
            major,
            minor: Some(min.to_string()),
        });
    }
    let major = parse_u32(t)?;
    Some(InstallmentValue::Single { major, minor: None })
}

fn parse_arabic_or_cjk(s: &str) -> Option<u32> {
    parse_u32(s).or_else(|| parse_cjk_number(s))
}

pub(crate) fn parse_cjk_number(s: &str) -> Option<u32> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    let mut total: u32 = 0;
    let mut current: Option<u32> = None;
    for ch in t.chars() {
        let digit = match ch {
            '零' | '〇' => Some(0),
            '一' => Some(1),
            '二' | '两' | '兩' => Some(2),
            '三' => Some(3),
            '四' => Some(4),
            '五' => Some(5),
            '六' => Some(6),
            '七' => Some(7),
            '八' => Some(8),
            '九' => Some(9),
            _ => None,
        };
        if let Some(d) = digit {
            current = Some(d);
            continue;
        }
        let unit = match ch {
            '十' => 10,
            '百' => 100,
            '千' => 1000,
            _ => return None,
        };
        let coeff = current.take().unwrap_or(1);
        total = total.checked_add(coeff.checked_mul(unit)?)?;
    }
    if let Some(d) = current {
        total = total.checked_add(d)?;
    }
    Some(total)
}

fn parse_roman(s: &str, allow_one: bool) -> Option<u32> {
    match s {
        "I" if allow_one => Some(1),
        "II" => Some(2),
        "III" => Some(3),
        "IV" => Some(4),
        "V" => Some(5),
        "VI" => Some(6),
        "VII" => Some(7),
        "VIII" => Some(8),
        "IX" => Some(9),
        "X" => Some(10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separates_series_installments_and_decimal_chapters() {
        let p1 = parse_title("Alpha Part 1", CategoryKind::Comic, None);
        let p2 = parse_title("Alpha Part 2", CategoryKind::Comic, None);
        assert_eq!(p1.core, "alpha");
        assert_eq!(p2.core, "alpha");
        assert_ne!(p1.installments, p2.installments);

        let v1c3 = parse_title("Manga Vol.1 Ch.3", CategoryKind::Comic, None);
        let v2c3 = parse_title("Manga Vol.2 Ch.3", CategoryKind::Comic, None);
        let v1c35 = parse_title("Manga Vol.1 Ch.3.5", CategoryKind::Comic, None);
        assert_eq!(v1c3.core, "manga");
        assert_ne!(v1c3.installments, v2c3.installments);
        assert_ne!(v1c3.installments, v1c35.installments);
        assert_ne!(v2c3.installments, v1c35.installments);
    }

    #[test]
    fn normalizes_volumes_across_cjk_arabic_and_nfkc() {
        let a = parse_title("進撃 Vol.01", CategoryKind::Comic, None);
        let b = parse_title("進撃 第一巻", CategoryKind::Comic, None);
        let c = parse_title("進撃 Ｖｏｌ．１", CategoryKind::Comic, None);
        assert_eq!(a.core, b.core);
        assert_eq!(b.core, c.core);
        assert_eq!(a.installments, b.installments);
        assert_eq!(b.installments, c.installments);

        let c10 = parse_title("Comic 第01-10話", CategoryKind::Comic, None);
        assert_eq!(
            c10.installments,
            vec![Installment {
                kind: InstallmentKind::Chapter,
                value: InstallmentValue::Range { start: 1, end: 10 },
            }]
        );
    }

    #[test]
    fn handles_subdivisions_extras_omnibus_and_galgame_spinoffs() {
        let up = parse_title("Title 上巻", CategoryKind::Comic, None);
        let down = parse_title("Title 下巻", CategoryKind::Comic, None);
        assert_eq!(up.core, "title");
        assert_ne!(up.installments, down.installments);

        let zen = parse_title("Title 前編", CategoryKind::Comic, None);
        let kou = parse_title("Title 後編", CategoryKind::Comic, None);
        assert_eq!(zen.core, "title");
        assert_ne!(zen.installments, kou.installments);

        let extra = parse_title("Title 番外", CategoryKind::Comic, None);
        let base = parse_title("Title", CategoryKind::Comic, None);
        let omnibus = parse_title("Title 総集編", CategoryKind::Comic, None);
        let ch1 = parse_title("Title 第01話", CategoryKind::Comic, None);
        assert_ne!(extra.installments, base.installments);
        assert_ne!(omnibus.installments, ch1.installments);

        let gal = parse_title("Sakura", CategoryKind::Galgame, None);
        let fd = parse_title("Sakura FD", CategoryKind::Galgame, None);
        let after = parse_title("Sakura After Story", CategoryKind::Galgame, None);
        let append = parse_title("Sakura Append", CategoryKind::Galgame, None);
        assert_eq!(fd.core, "sakura");
        assert_eq!(after.core, "sakura");
        assert_eq!(append.core, "sakura");
        assert_ne!(gal.installments, fd.installments);
        assert_ne!(gal.installments, after.installments);
        assert_ne!(fd.installments, after.installments);

        let remake = parse_title("Sakura Remake", CategoryKind::Galgame, None);
        let trial = parse_title("Sakura [体験版]", CategoryKind::Galgame, None);
        let plus = parse_title("Sakura Plus", CategoryKind::Galgame, None);
        assert_eq!(remake.core, "sakura");
        assert_eq!(trial.core, "sakura");
        assert_eq!(plus.core, "sakura");
        assert!(remake.installments.is_empty());
        assert!(trial.installments.is_empty());
        assert!(plus.installments.is_empty());
        assert_eq!(remake.edition_markers, vec!["remake"]);
        assert_eq!(trial.edition_markers, vec!["体験版"]);
        assert_eq!(plus.edition_markers, vec!["plus"]);
    }

    #[test]
    fn protects_numeric_short_cjk_and_ambiguous_word_endings() {
        assert_eq!(parse_title("1984", CategoryKind::Novel, None).core, "1984");
        assert_eq!(parse_title("86", CategoryKind::Novel, None).core, "86");
        assert_eq!(
            parse_title("3月のライオン", CategoryKind::Comic, None).core,
            "3月のライオン"
        );

        let sg = parse_title("Steins;Gate", CategoryKind::Galgame, None);
        let sg0 = parse_title("Steins;Gate 0", CategoryKind::Galgame, None);
        assert_ne!(sg.installments, sg0.installments);

        let fsn_hf = parse_title(
            "Fate/stay night [Heaven's Feel]",
            CategoryKind::Galgame,
            None,
        );
        let fsn_ubw = parse_title(
            "Fate/stay night [Unlimited Blade Works]",
            CategoryKind::Galgame,
            None,
        );
        assert_ne!(fsn_hf.core, fsn_ubw.core);

        assert_eq!(parse_title("天下", CategoryKind::Novel, None).core, "天下");
        assert_eq!(parse_title("月下", CategoryKind::Novel, None).core, "月下");
        assert_eq!(
            parse_title("You and I", CategoryKind::Novel, None).core,
            "you and i"
        );
        assert_eq!(parse_title("三体", CategoryKind::Novel, None).core, "三体");
    }

    #[test]
    fn folds_unicode_dakuten_and_preserves_s2t_by_default() {
        let nfd = parse_title("フ\u{3099}ラント\u{3099}", CategoryKind::Novel, None);
        let nfc = parse_title("ブランド", CategoryKind::Novel, None);
        assert_eq!(nfd.core, nfc.core);

        // Simplified vs Traditional are not automatically folded.
        let simp = parse_title("后宫", CategoryKind::Novel, None);
        let trad = parse_title("後宮", CategoryKind::Novel, None);
        assert_ne!(simp.core, trad.core);
    }

    #[test]
    fn classifies_novel_progress_cumulative_vs_disjoint() {
        let a = parse_title("淫仙路", CategoryKind::Novel, Some("1-244章"));
        let b = parse_title("淫仙路", CategoryKind::Novel, Some("1-300章"));
        let c = parse_title("淫仙路", CategoryKind::Novel, Some("完结"));
        assert_eq!(
            compare_progress(a.progress.as_ref(), b.progress.as_ref()),
            ProgressRelation::Cumulative
        );
        assert_eq!(
            compare_progress(a.progress.as_ref(), c.progress.as_ref()),
            ProgressRelation::Cumulative
        );

        let d1 = parse_title("长篇 1-100章", CategoryKind::Novel, None);
        let d2 = parse_title("长篇 101-200章", CategoryKind::Novel, None);
        assert_eq!(d1.core, "长篇");
        assert_eq!(d2.core, "长篇");
        assert!(d1.installments.is_empty());
        assert_eq!(
            compare_progress(d1.progress.as_ref(), d2.progress.as_ref()),
            ProgressRelation::Disjoint
        );
    }

    #[test]
    fn handles_copy_suffixes_release_years_and_secondary_filenames() {
        let base = parse_title("Bravo", CategoryKind::Comic, None);
        let copy1 = parse_title("Bravo (1)", CategoryKind::Comic, None);
        let copy2 = parse_title("Bravo (2)", CategoryKind::Comic, None);
        assert_eq!(copy1.core, base.core);
        assert_eq!(copy1.ambiguous_copy_suffix, Some(1));
        assert_eq!(copy2.ambiguous_copy_suffix, Some(2));

        let year = parse_title("Bravo (2020) [DL版]", CategoryKind::Galgame, None);
        assert_eq!(year.core, "bravo");
        assert_eq!(year.edition_markers, vec!["dl版", "year:2020"]);

        let sec1 = parse_filename_secondary("storage/Comic/Bravo Vol.1 (1).cbz", CategoryKind::Comic);
        let sec2 = parse_filename_secondary("storage/Comic/Bravo Vol.2 (1).cbz", CategoryKind::Comic);
        assert_ne!(sec1.explicit_installments, sec2.explicit_installments);

        let sec_copy = parse_filename_secondary("storage/Comic/Bravo (1).cbz", CategoryKind::Comic);
        assert!(sec_copy.explicit_installments.is_empty());
        assert!(sec_copy.bare_numbers.is_empty());
    }

    #[test]
    fn parses_comic_progress_sanitizes_null_and_fixes_parser_collisions() {
        assert_eq!(sanitize_progress_field(None), None);
        assert_eq!(sanitize_progress_field(Some("")), None);
        assert_eq!(sanitize_progress_field(Some("  NULL ")), None);
        assert_eq!(sanitize_progress_field(Some("none")), None);
        assert_eq!(sanitize_progress_field(Some("n/a")), None);
        assert_eq!(sanitize_progress_field(Some("-")), None);
        assert_eq!(sanitize_progress_field(Some("第4R")), Some("第4R"));

        let r4 = parse_title("アドマイヤベガ", CategoryKind::Comic, Some("第4R"));
        assert_eq!(
            r4.comic_progress,
            Some(ComicProgress::Installment(Installment {
                kind: InstallmentKind::Episode,
                value: InstallmentValue::Named("r:4".into()),
            }))
        );
        let r4_en = parse_title("アドマイヤベガ", CategoryKind::Comic, Some("Round 4"));
        assert_eq!(r4.comic_progress, r4_en.comic_progress);

        let comp = parse_title("8月の灯", CategoryKind::Comic, Some("完結"));
        assert_eq!(comp.comic_progress, Some(ComicProgress::Complete("完結".into())));

        let null_prog = parse_title("8月の灯", CategoryKind::Comic, Some("null"));
        assert_eq!(null_prog.comic_progress, None);

        let sec_bare1 = parse_filename_secondary("Series 01.cbz", CategoryKind::Comic);
        let sec_bare2 = parse_filename_secondary("Series 02.cbz", CategoryKind::Comic);
        assert_eq!(sec_bare1.core, "series");
        assert_ne!(sec_bare1.bare_numbers, sec_bare2.bare_numbers);
        assert!(
            parse_filename_secondary("Series 2023.cbz", CategoryKind::Comic)
                .bare_numbers
                .is_empty()
        );

        let extra = parse_title("Work Extra", CategoryKind::Comic, None);
        let special = parse_title("Work Special", CategoryKind::Comic, None);
        assert_ne!(extra.installments, special.installments);

        let omni5 = parse_title("Saga 全5巻", CategoryKind::Comic, None);
        let omni10 = parse_title("Saga 全10巻", CategoryKind::Comic, None);
        assert_ne!(omni5.installments, omni10.installments);

        let trans = parse_title("Title [中国翻訳]", CategoryKind::Comic, None);
        assert_eq!(trans.core, "title");
        assert_eq!(trans.edition_markers, vec!["中国翻訳"]);

        assert_eq!(extract_digit_runs("Comiket 2024 Part 3"), vec!["2024", "3"]);
    }
}
