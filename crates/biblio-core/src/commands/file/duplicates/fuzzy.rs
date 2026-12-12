use super::DuplicatePair;
use super::parser::extract_digit_runs;
use std::collections::HashMap;

const MIN_COMPACT_CHARS: usize = 4;
const MAX_POSTING_LIST: usize = 64;
const TOP_K_CANDIDATES: usize = 32;

struct FuzzyEntry<'a> {
    id: i64,
    raw_core: &'a str,
    compact: Vec<char>,
    bigrams: Vec<(char, char)>,
    digit_runs: Vec<String>,
}

fn char_bigrams(chars: &[char]) -> Vec<(char, char)> {
    let mut out: Vec<(char, char)> = chars.windows(2).map(|w| (w[0], w[1])).collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn char_trigrams(chars: &[char]) -> Vec<(char, char, char)> {
    let mut out: Vec<(char, char, char)> = chars.windows(3).map(|w| (w[0], w[1], w[2])).collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn sorted_jaccard<T: Ord>(a: &[T], b: &[T]) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let mut i = 0usize;
    let mut j = 0usize;
    let mut inter = 0usize;
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            std::cmp::Ordering::Less => i += 1,
            std::cmp::Ordering::Greater => j += 1,
            std::cmp::Ordering::Equal => {
                inter += 1;
                i += 1;
                j += 1;
            }
        }
    }
    let union = a.len() + b.len() - inter;
    if union == 0 {
        0.0
    } else {
        inter as f64 / union as f64
    }
}

fn levenshtein_chars(a: &[char], b: &[char]) -> usize {
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let (short, long) = if a.len() <= b.len() { (a, b) } else { (b, a) };
    let mut prev: Vec<usize> = (0..=short.len()).collect();
    let mut curr: Vec<usize> = vec![0; short.len() + 1];
    for (i, &lc) in long.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &sc) in short.iter().enumerate() {
            let cost = usize::from(lc != sc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[short.len()]
}

pub(crate) fn find_fuzzy_title_candidates<'a, F>(
    ids: &[i64],
    core_of: F,
) -> Vec<(DuplicatePair, f64)>
where
    F: Fn(i64) -> &'a str,
{
    let mut entries: Vec<FuzzyEntry<'a>> = Vec::with_capacity(ids.len());
    for &id in ids {
        let raw_core = core_of(id);
        let compact: Vec<char> = raw_core.chars().filter(|c| !c.is_whitespace()).collect();
        if compact.len() < MIN_COMPACT_CHARS {
            continue;
        }
        let bigrams = char_bigrams(&compact);
        if bigrams.is_empty() {
            continue;
        }
        let digit_runs = extract_digit_runs(raw_core);
        entries.push(FuzzyEntry {
            id,
            raw_core,
            compact,
            bigrams,
            digit_runs,
        });
    }

    if entries.len() < 2 {
        return Vec::new();
    }

    let mut postings: HashMap<(char, char), Vec<usize>> = HashMap::new();
    for (idx, entry) in entries.iter().enumerate() {
        for &bg in &entry.bigrams {
            postings.entry(bg).or_default().push(idx);
        }
    }

    let mut out: Vec<(DuplicatePair, f64)> = Vec::new();
    for i in 0..entries.len() {
        let mut shared_counts: HashMap<usize, usize> = HashMap::new();
        for &bg in &entries[i].bigrams {
            let Some(list) = postings.get(&bg) else {
                continue;
            };
            if list.len() > MAX_POSTING_LIST {
                continue;
            }
            for &j in list {
                if j > i {
                    *shared_counts.entry(j).or_insert(0) += 1;
                }
            }
        }
        if shared_counts.is_empty() {
            continue;
        }

        let mut ranked: Vec<(usize, usize)> = shared_counts.into_iter().collect();
        ranked.sort_by(|a, b| b.1.cmp(&a.1).then(entries[a.0].id.cmp(&entries[b.0].id)));
        ranked.truncate(TOP_K_CANDIDATES);

        for (j, _) in ranked {
            let ea = &entries[i];
            let eb = &entries[j];
            if ea.compact == eb.compact {
                continue;
            }
            if ea.digit_runs != eb.digit_runs {
                continue;
            }
            let _ = (ea.raw_core, eb.raw_core);

            let max_len = ea.compact.len().max(eb.compact.len());
            let max_ed = if max_len < 8 { 2 } else { 3 };
            if ea.compact.len().abs_diff(eb.compact.len()) > max_ed {
                continue;
            }

            let bigram_jaccard = sorted_jaccard(&ea.bigrams, &eb.bigrams);
            if bigram_jaccard < 0.60 {
                continue;
            }

            if ea.compact.len() >= 6 && eb.compact.len() >= 6 && bigram_jaccard < 0.72 {
                let ta = char_trigrams(&ea.compact);
                let tb = char_trigrams(&eb.compact);
                let trigram_jaccard = sorted_jaccard(&ta, &tb);
                if trigram_jaccard < 0.45 {
                    continue;
                }
            }

            let ed = levenshtein_chars(&ea.compact, &eb.compact);
            let norm_sim = 1.0 - (ed as f64 / max_len as f64);
            if ed > max_ed || norm_sim < 0.80 {
                continue;
            }

            if let Some(pair) = (DuplicatePair {
                file_a: ea.id,
                file_b: eb.id,
            })
            .canonical()
            {
                out.push((pair, norm_sim));
            }
        }
    }

    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_typos_and_punctuation_while_rejecting_short_digits_and_divergent_titles() {
        let map: HashMap<i64, &str> = HashMap::from([
            (1, "魔法少女まどか☆マギカ"),
            (2, "魔法少女まどかマギカ"),
            (3, "三体"),
            (4, "abc"),
            (5, "abd"),
            (6, "comiket 2023"),
            (7, "comiket 2024"),
            (8, "the legend of heroes sky"),
            (9, "the legend of heroes zero"),
            (10, "book c99"),
            (11, "book c100"),
        ]);
        let mut ids: Vec<i64> = map.keys().copied().collect();
        ids.sort_unstable();

        let matches = find_fuzzy_title_candidates(&ids, |id| map[&id]);
        assert_eq!(matches.len(), 1, "unexpected fuzzy matches: {matches:?}");
        assert_eq!(matches[0].0, DuplicatePair { file_a: 1, file_b: 2 });
        assert!(matches[0].1 >= 0.90);
    }
}
