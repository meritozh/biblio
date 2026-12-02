//! `src/lib/colorHash.ts`: the procedural cover gradient of a file, seeded
//! from its tag set so files with the same tags share a look.

use biblio_core::commands::Tag;
use nsh_core::Color;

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

/// `CoverGradient`: draw with `.bg_linear(deg(angle)).gradient_from(from)
/// .gradient_to(to)`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct CoverGradient {
    /// `oklch(0.92 0.075 hueA)`.
    pub from: Color,
    /// `oklch(0.78 0.10 hueB)`.
    pub to: Color,
    /// CSS degrees, a multiple of 15 in `0..=165`.
    pub angle: f32,
}

/// The two hues and the angle `gradientFromSeed` derives from a seed.
fn gradient_parts(seed: u32) -> (u32, u32, u32) {
    let hue_a = seed % 360;
    let hue_b = (hue_a + 30 + ((seed >> 8) % 60)) % 360;
    let angle = ((seed >> 16) % 12) * 15;
    (hue_a, hue_b, angle)
}

/// `gradientFromSeed`.
pub fn gradient_from_seed(seed: u32) -> CoverGradient {
    let (hue_a, hue_b, angle) = gradient_parts(seed);
    let oklch = |css: String| Color::parse(&css).unwrap_or(Color::TRANSPARENT);
    CoverGradient {
        from: oklch(format!("oklch(0.92 0.075 {hue_a})")),
        to: oklch(format!("oklch(0.78 0.10 {hue_b})")),
        angle: angle as f32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn gradient_parts_follow_the_ts_formula() {
        let seed = 0x1234_5678_u32;
        let (a, b, angle) = gradient_parts(seed);
        assert_eq!(a, seed % 360);
        assert_eq!(b, (a + 30 + ((seed >> 8) % 60)) % 360);
        assert_eq!(angle, ((seed >> 16) % 12) * 15);
        let g = gradient_from_seed(seed);
        assert_eq!(g.angle, angle as f32);
        assert!(!g.from.is_transparent() && !g.to.is_transparent());
        assert_ne!(g.from, g.to);
    }
}
