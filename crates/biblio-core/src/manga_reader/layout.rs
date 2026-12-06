//! Manga layout modes, RTL/LTR spread calculation, and automatic wide-page
//! (見開き) detection.

use serde::{Deserialize, Serialize};

/// Aspect ratio threshold above which a page is treated as a wide spread
/// (見開き) and rendered solo across the full spread width.
pub const WIDE_ASPECT_THRESHOLD: f32 = 1.15;

/// How pages are arranged in the stage viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageMode {
    Single,
    #[default]
    Double,
    Vertical,
}

impl PageMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Double => "double",
            Self::Vertical => "vertical",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "single" => Some(Self::Single),
            "double" => Some(Self::Double),
            "vertical" => Some(Self::Vertical),
            _ => None,
        }
    }
}

/// Reading progression direction (Japanese manga defaults to Right-to-Left).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadingDirection {
    #[default]
    Rtl,
    Ltr,
}

impl ReadingDirection {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rtl => "rtl",
            Self::Ltr => "ltr",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "rtl" => Some(Self::Rtl),
            "ltr" => Some(Self::Ltr),
            _ => None,
        }
    }
}

/// How pages scale inside the viewport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FitMode {
    #[default]
    Contain,
    Width,
    Height,
    Original,
}

impl FitMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Contain => "contain",
            Self::Width => "width",
            Self::Height => "height",
            Self::Original => "original",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "contain" => Some(Self::Contain),
            "width" => Some(Self::Width),
            "height" => Some(Self::Height),
            "original" => Some(Self::Original),
            _ => None,
        }
    }
}

/// Stage backdrop behind manga pages.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StageBackground {
    #[default]
    Theme,
    Black,
    Paper,
}

impl StageBackground {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Black => "black",
            Self::Paper => "paper",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "theme" => Some(Self::Theme),
            "black" => Some(Self::Black),
            "paper" => Some(Self::Paper),
            _ => None,
        }
    }
}

/// Returns `true` when decoded pixel dimensions indicate a landscape/wide
/// double-page spread (見開き).
pub fn is_wide_dimensions(dims: Option<(u32, u32)>) -> bool {
    match dims {
        Some((w, h)) if h > 0 => (w as f32) > (h as f32) * WIDE_ASPECT_THRESHOLD,
        _ => false,
    }
}

/// A single visible step in the reader (one page or a paired spread).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Spread {
    Single(usize),
    Pair { first: usize, second: usize },
}

/// Physical screen slots for a `Spread`: `left` and `right` page indices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VisualSlots {
    pub left: Option<usize>,
    pub right: Option<usize>,
}

impl Spread {
    /// The earliest page index belonging to this spread.
    pub fn primary_page(self) -> usize {
        match self {
            Self::Single(p) | Self::Pair { first: p, .. } => p,
        }
    }

    /// Whether `page` belongs to this spread.
    pub fn contains(self, page: usize) -> bool {
        match self {
            Self::Single(p) => p == page,
            Self::Pair { first, second } => first == page || second == page,
        }
    }

    /// All page indices shown in this spread, in logical reading order.
    pub fn pages(self) -> Vec<usize> {
        match self {
            Self::Single(p) => vec![p],
            Self::Pair { first, second } => vec![first, second],
        }
    }

    /// Human-readable 1-based page label (`"1"` or `"2–3"`).
    pub fn label(self) -> String {
        match self {
            Self::Single(p) => format!("{}", p + 1),
            Self::Pair { first, second } => format!("{}–{}", first + 1, second + 1),
        }
    }

    /// Resolves which page sits on the physical left and right halves of the screen.
    pub fn visual_slots(self, direction: ReadingDirection) -> VisualSlots {
        match self {
            Self::Single(p) => VisualSlots {
                left: Some(p),
                right: None,
            },
            Self::Pair { first, second } => match direction {
                ReadingDirection::Rtl => VisualSlots {
                    left: Some(second),
                    right: Some(first),
                },
                ReadingDirection::Ltr => VisualSlots {
                    left: Some(first),
                    right: Some(second),
                },
            },
        }
    }
}

/// Partitions `0..page_count` into ordered spreads according to `mode`,
/// `first_page_single` cover offset, and known page dimensions.
pub fn compute_spreads(
    page_count: usize,
    dimensions: &[Option<(u32, u32)>],
    mode: PageMode,
    first_page_single: bool,
) -> Vec<Spread> {
    if page_count == 0 {
        return Vec::new();
    }
    if mode != PageMode::Double {
        return (0..page_count).map(Spread::Single).collect();
    }

    let is_wide = |idx: usize| is_wide_dimensions(dimensions.get(idx).copied().flatten());
    let mut spreads = Vec::with_capacity(page_count);
    let mut i = 0;
    while i < page_count {
        if i == 0 && first_page_single {
            spreads.push(Spread::Single(0));
            i += 1;
            continue;
        }
        if is_wide(i) {
            spreads.push(Spread::Single(i));
            i += 1;
            continue;
        }
        if i + 1 < page_count && !is_wide(i + 1) {
            spreads.push(Spread::Pair {
                first: i,
                second: i + 1,
            });
            i += 2;
        } else {
            spreads.push(Spread::Single(i));
            i += 1;
        }
    }
    spreads
}

/// Finds the spread index holding `page`, defaulting to 0 when empty.
pub fn spread_index_for_page(spreads: &[Spread], page: usize) -> usize {
    if spreads.is_empty() {
        return 0;
    }
    spreads
        .iter()
        .position(|s| s.contains(page))
        .unwrap_or(spreads.len() - 1)
}

/// Returns the primary page index of the next spread, if one exists.
pub fn next_spread_page(spreads: &[Spread], current_page: usize) -> Option<usize> {
    let idx = spread_index_for_page(spreads, current_page);
    spreads.get(idx + 1).map(|s| s.primary_page())
}

/// Returns the primary page index of the previous spread, if one exists.
pub fn prev_spread_page(spreads: &[Spread], current_page: usize) -> Option<usize> {
    let idx = spread_index_for_page(spreads, current_page);
    idx.checked_sub(1)
        .and_then(|i| spreads.get(i))
        .map(|s| s.primary_page())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rtl_and_ltr_visual_slots() {
        let spread = Spread::Pair {
            first: 1,
            second: 2,
        };
        assert_eq!(
            spread.visual_slots(ReadingDirection::Rtl),
            VisualSlots {
                left: Some(2),
                right: Some(1)
            }
        );
        assert_eq!(
            spread.visual_slots(ReadingDirection::Ltr),
            VisualSlots {
                left: Some(1),
                right: Some(2)
            }
        );
        assert_eq!(spread.label(), "2–3");
    }

    #[test]
    fn double_mode_handles_cover_offset_and_wide_spreads() {
        let dims = vec![
            Some((600, 900)),  // 0: cover
            Some((600, 900)),  // 1
            Some((600, 900)),  // 2
            Some((1600, 900)), // 3: wide spread (見開き)
            Some((600, 900)),  // 4
            Some((600, 900)),  // 5
        ];

        // Cover solo: [0], [1,2], [3], [4,5]
        let spreads = compute_spreads(6, &dims, PageMode::Double, true);
        assert_eq!(
            spreads,
            vec![
                Spread::Single(0),
                Spread::Pair {
                    first: 1,
                    second: 2
                },
                Spread::Single(3),
                Spread::Pair {
                    first: 4,
                    second: 5
                },
            ]
        );

        // Cover paired (first_page_single = false): [0,1], [2], [3], [4,5]
        // Notice page 2 becomes solo so wide page 3 still gets its own full spread!
        let shifted = compute_spreads(6, &dims, PageMode::Double, false);
        assert_eq!(
            shifted,
            vec![
                Spread::Pair {
                    first: 0,
                    second: 1
                },
                Spread::Single(2),
                Spread::Single(3),
                Spread::Pair {
                    first: 4,
                    second: 5
                },
            ]
        );
    }

    #[test]
    fn double_mode_handles_wide_first_page_and_odd_tail() {
        let dims = vec![Some((1600, 900)), Some((600, 900)), Some((600, 900)), Some((600, 900))];
        let spreads = compute_spreads(4, &dims, PageMode::Double, false);
        assert_eq!(
            spreads,
            vec![
                Spread::Single(0),
                Spread::Pair {
                    first: 1,
                    second: 2
                },
                Spread::Single(3),
            ]
        );
    }

    #[test]
    fn single_and_vertical_modes_and_navigation() {
        let dims = vec![None; 5];
        let single = compute_spreads(5, &dims, PageMode::Single, true);
        assert_eq!(single.len(), 5);
        assert_eq!(compute_spreads(5, &dims, PageMode::Vertical, true), single);

        let double = compute_spreads(5, &dims, PageMode::Double, true);
        assert_eq!(
            double,
            vec![
                Spread::Single(0),
                Spread::Pair {
                    first: 1,
                    second: 2
                },
                Spread::Pair {
                    first: 3,
                    second: 4
                },
            ]
        );
        assert_eq!(spread_index_for_page(&double, 2), 1);
        assert_eq!(next_spread_page(&double, 0), Some(1));
        assert_eq!(next_spread_page(&double, 2), Some(3));
        assert_eq!(next_spread_page(&double, 4), None);
        assert_eq!(prev_spread_page(&double, 0), None);
        assert_eq!(prev_spread_page(&double, 2), Some(0));
        assert_eq!(prev_spread_page(&double, 4), Some(1));
    }

    #[test]
    fn single_page_book_and_wide_aspect_threshold() {
        let one = compute_spreads(1, &[Some((600, 900))], PageMode::Double, false);
        assert_eq!(one, vec![Spread::Single(0)]);
        assert!(!is_wide_dimensions(None));
        assert!(!is_wide_dimensions(Some((100, 0))));
        assert!(!is_wide_dimensions(Some((1100, 1000))));
        assert!(is_wide_dimensions(Some((1200, 1000))));
    }
}
