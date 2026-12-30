// An index belongs to one visible catalogue, XMLTV generation or programme
// window. Only public display fields are indexed. No stream URLs or vault data.
use crate::normalization::fold;

pub(crate) const TIERS: usize = 5;
const BUCKETS: usize = 4096;
const MAX_POSTINGS: usize = 1 << 20;

pub(crate) struct Index {
    documents: Vec<String>,
    postings: Vec<Vec<u32>>,
}

// Keep field boundaries, time shifts, plus signs and edition numbers. Ignore
// formatting between a station label and its number, e.g. CCTV-1 / CCTV 1.
fn normalize(text: &str) -> String {
    let mut s = fold(text);
    if !s.contains(['-', '_', ' ', '\u{00b7}', '\u{2013}', '\u{ff0d}']) {
        return s;
    }
    let mut result = String::with_capacity(s.len());
    let mut chars = s.drain(..).peekable();
    let mut previous = None::<char>;
    while let Some(ch) = chars.next() {
        if matches!(ch, '-' | '_' | ' ' | '\u{00b7}' | '\u{2013}' | '\u{ff0d}') {
            if ch != ' '
                || previous.is_some_and(|c| !c.is_ascii() || c.is_ascii_digit() || c == '\0')
                || chars
                    .peek()
                    .is_some_and(|c| !c.is_ascii() || c.is_ascii_digit() || *c == '\0')
            {
                continue;
            }
        }
        previous = Some(ch);
        result.push(ch);
    }
    result
}

// A hash collision merely adds candidates. Exact field checks below always
// decide the result. A single character falls back to the folded strings.
fn pairs(text: &str) -> impl Iterator<Item = usize> + '_ {
    let mut last = 0usize;
    text.chars().filter_map(move |ch| {
        let a = last;
        last = ch as usize;
        (a != 0 && last != 0).then_some((a.wrapping_mul(131) ^ last) & (BUCKETS - 1))
    })
}

fn contains(field: &str, word: &str) -> bool {
    // The numbered label "CCTV1" is not a match for CCTV10. An unqualified
    // prefix such as "CCTV" can still find the whole family.
    if word.ends_with(|c: char| c.is_ascii_digit()) && word.chars().any(char::is_alphabetic) {
        field.match_indices(word).any(|(at, _)| {
            !field
                .as_bytes()
                .get(at + word.len())
                .is_some_and(u8::is_ascii_digit)
        })
    } else {
        field.contains(word)
    }
}

impl Index {
    // The primary label comes first. Other fields are NUL-separated so an
    // accidental join across two labels cannot produce a new name.
    pub fn new(rows: impl Iterator<Item = String>) -> Self {
        let documents: Vec<_> = rows.map(|fields| normalize(&fields)).collect();
        let mut postings = Vec::new();
        if documents.len() >= 128 && documents.len() <= u32::MAX as usize {
            postings.resize_with(BUCKETS, Vec::new);
            let mut count = 0;
            'build: for (i, text) in documents.iter().enumerate() {
                for bucket in pairs(text) {
                    let ids = &mut postings[bucket];
                    if ids.last() != Some(&(i as u32)) {
                        if count == MAX_POSTINGS {
                            // Never use a partial index on an oversized guide.
                            postings = Vec::new();
                            break 'build;
                        }
                        ids.push(i as u32);
                        count += 1;
                    }
                }
            }
        }
        Self {
            documents,
            postings,
        }
    }

    pub fn matches(&self, text: &str, primary_only: bool) -> Vec<usize> {
        self.ranked(text, primary_only)
            .into_iter()
            .flatten()
            .collect()
    }

    pub(crate) fn ranked(&self, text: &str, primary_only: bool) -> [Vec<usize>; TIERS] {
        let mut tiers: [Vec<usize>; TIERS] = Default::default();
        let query = normalize(text.trim());
        if query.is_empty() || query.contains('\0') {
            return tiers;
        }
        let mut words: Vec<String> = Vec::new();
        for word in text
            .split_whitespace()
            .map(normalize)
            .filter(|s| !s.is_empty())
        {
            // Keep numbered channel names together in mixed queries such as
            // "CCTV 1 新闻", even when different fields satisfy the other words.
            if word.bytes().all(|c| c.is_ascii_digit())
                && let Some(label) = words.last_mut()
                && label.ends_with(|c: char| c.is_ascii_alphabetic())
            {
                label.push_str(&word);
            } else {
                words.push(word);
            }
        }
        if words.is_empty() {
            return tiers;
        }
        let rarest = if self.postings.is_empty() {
            None
        } else {
            words
                .iter()
                .flat_map(|word| pairs(word))
                .map(|id| &self.postings[id])
                .min_by_key(|ids| ids.len())
        };

        let mut inspect = |i: usize| {
            let fields = self.documents[i].as_str();
            let name = fields.split_once('\0').map_or(fields, |v| v.0);
            let scope = if primary_only { name } else { fields };
            let rank = if name == query {
                0
            } else if contains(name, &query) {
                if name.starts_with(&query) { 1 } else { 2 }
            } else if words.len() > 1 && words.iter().all(|w| contains(name, w)) {
                3
            } else if !primary_only && words.iter().all(|w| contains(scope, w)) {
                4
            } else {
                return;
            };
            tiers[rank].push(i);
        };
        if let Some(ids) = rarest {
            for &id in ids {
                inspect(id as usize);
            }
        } else {
            for i in 0..self.documents.len() {
                inspect(i);
            }
        }
        // Equal scores retain the original directory / airing order.
        tiers
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn station_numbers_scripts_and_ranks() {
        let index = Index::new(
            [
                "CCTV-10",
                "CCTV1 HD",
                "ＣＣＴＶ－１",
                "BBC One+1",
                "BBC One",
                "晚間新聞",
                "新聞聯播",
                "東京電視臺\0新聞",
                "新聞",
            ]
            .into_iter()
            .map(String::from),
        );
        for q in ["cctv1", "CCTV 1", "CCTV-1", "ＣＣＴＶ１"] {
            assert_eq!(index.matches(q, false), [2, 1]);
        }
        let numbered = Index::new(
            ["CCTV-10\0新闻", "CCTV-1\0新闻"]
                .into_iter()
                .map(String::from),
        );
        assert_eq!(numbered.matches("CCTV 1 新闻", false), [1]);
        assert_eq!(index.matches("BBC One+1", false), [3]);
        assert_eq!(index.matches("新闻", false), [8, 6, 5, 7]);
        assert_eq!(index.matches("新闻", true), [8, 6, 5]);
        assert_eq!(index.matches("新闻 东京", false), [7]);
        assert_eq!(index.matches("台新", false), Vec::<usize>::new());
        assert_eq!(index.matches("闻", false), [5, 6, 8, 7]);
    }

    #[test]
    fn postings_match_scan_including_collisions_and_short_terms() {
        let mut index = Index::new((0..1024).map(|i| format!("Channel {i} 新聞\0Sports {i}\0BBC")));
        assert!(!index.postings.is_empty());
        // Even the worst possible collision must never introduce an extra match.
        index.postings[pairs("ab").next().unwrap()] = (0..1024).collect();
        let terms = [
            "Channel 100",
            "bbc 新闻",
            "闻",
            "Sports",
            "ab",
            "频道",
            "999",
            "0",
            "",
        ];
        let hits = terms.map(|q| index.matches(q, false));
        index.postings.clear();
        assert_eq!(hits, terms.map(|q| index.matches(q, false)));
        assert_eq!(hits[0], [100]);
        assert!(hits[4].is_empty());
    }
}
