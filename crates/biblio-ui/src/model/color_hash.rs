//! `src/lib/colorHash.ts`: the procedural novel cover border and tag accent
//! color of a file, seeded from its tag set so files with the same tags share
//! a look.

use biblio_core::commands::Tag;

const FNV_OFFSET_BASIS: u32 = 0x811c_9dc5;
const FNV_PRIME: u32 = 0x0100_0193;

/// `fnv1a` over the string's UTF-16 code units (JS `charCodeAt`).
fn fnv1a(input: &str) -> u32 {
    let mut hash = FNV_OFFSET_BASIS;
    for unit in input.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// `tagSeed`: hashes the sorted tag ids, or `f<fallback_id>` without tags.
pub fn tag_seed(tags: &[Tag], fallback_id: i64) -> u32 {
    let mut ids: Vec<i64> = tags.iter().map(|t| t.id).collect();
    ids.sort_unstable();
    let key = if ids.is_empty() {
        format!("f{fallback_id}")
    } else {
        ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",")
    };
    fnv1a(&key)
}

/// Curated novel-cover accent theme tokens defined in `resources/theme.json`.
pub const ACCENT_TOKENS: [&str; 8] = [
    "novel-accent-ochre",
    "novel-accent-indigo",
    "novel-accent-pine",
    "novel-accent-burgundy",
    "novel-accent-plum",
    "novel-accent-rust",
    "novel-accent-teal",
    "novel-accent-slate",
];

/// Selects one of the curated novel-cover accent theme tokens from `seed`.
pub fn accent_token_from_seed(seed: u32) -> &'static str {
    ACCENT_TOKENS[(seed as usize) % ACCENT_TOKENS.len()]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn tag(id: i64) -> Tag {
        Tag {
            id,
            name: String::new(),
            color: None,
            created_at: String::new(),
        }
    }

    #[test]
    fn fnv1a_matches_the_reference_values() {
        // FNV-1a 32-bit test vectors.
        assert_eq!(fnv1a(""), 0x811c_9dc5);
        assert_eq!(fnv1a("a"), 0xe40c_292c);
        assert_eq!(fnv1a("foobar"), 0xbf9c_f968);
    }

    #[test]
    fn seed_ignores_tag_order_and_falls_back_to_the_file_id() {
        assert_eq!(
            tag_seed(&[tag(3), tag(1)], 9),
            tag_seed(&[tag(1), tag(3)], 2)
        );
        assert_eq!(tag_seed(&[tag(1), tag(3)], 0), fnv1a("1,3"));
        assert_eq!(tag_seed(&[], 42), fnv1a("f42"));
    }

    #[test]
    fn accent_tokens_cover_palette_and_exist_in_theme() {
        let seen: HashSet<&str> = (0..ACCENT_TOKENS.len() as u32)
            .map(accent_token_from_seed)
            .collect();
        assert_eq!(seen.len(), ACCENT_TOKENS.len());

        let (theme, ignored) =
            nsh_base::Theme::from_json_lenient(include_str!("../../resources/theme.json"))
                .expect("theme.json parses");
        assert!(ignored.is_empty(), "ignored theme keys: {ignored:?}");

        for name in ACCENT_TOKENS
            .iter()
            .copied()
            .chain(["novel-cover-top", "novel-cover-bottom"])
        {
            let color = theme
                .color(name)
                .unwrap_or_else(|| panic!("missing theme token {name}"));
            assert_ne!(
                color.light, color.dark,
                "token {name} should adapt between light and dark themes"
            );
        }

        for name in [
            "cover-overlay-bg",
            "cover-overlay-bg-hover",
            "cover-overlay-border",
            "cover-overlay-fg",
            "cover-overlay-star",
        ] {
            assert!(
                theme.color(name).is_some(),
                "missing cover overlay token {name}"
            );
        }
    }
}
