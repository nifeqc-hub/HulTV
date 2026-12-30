use super::title_key;
use serde::Deserialize;
use std::sync::LazyLock;

#[derive(Deserialize)]
pub(super) struct FavoritesData {
    pub user_pack_name: String,
    pub user_favorites_category: String,
    trim_chars: Vec<char>,
    bracket_pairs: Vec<(char, char)>,
    broadcast_suffixes: Vec<String>,
    suffix_delimiters: Vec<char>,
    noise_tags: Vec<String>,
    episode_prefix: char,
    episode_suffixes: Vec<char>,
    title_prefix_seps: Vec<char>,
    team_seps: Vec<String>,
    year_seps: Vec<char>,
    season_units: Vec<String>,
    stage_markers: Vec<String>,
    team_trim_end_chars: Vec<char>,
    #[cfg(test)]
    test_sports_cases: Vec<CandidateCase>,
    #[cfg(test)]
    test_simple_cases: Vec<CandidateCase>,
    #[cfg(test)]
    pub test_store: StoreTestFixtures,
}

#[cfg(test)]
#[derive(Deserialize)]
struct CandidateCase {
    input: String,
    expected: Vec<String>,
}

#[cfg(test)]
#[derive(Deserialize)]
pub(super) struct StoreTestFixtures {
    pub news_title: String,
    pub focus_title: String,
    pub region_hk: String,
    pub region_mainland: String,
    pub region_intl: String,
    pub provider_general: String,
    pub provider_sports: String,
}

static DATA: LazyLock<FavoritesData> = LazyLock::new(|| {
    serde_json::from_str(include_str!("favorites_data.json"))
        .expect("embedded programme favorites data")
});

pub(super) fn data() -> &'static FavoritesData {
    &DATA
}

pub fn programme_favorite_candidates(title: &str) -> Vec<String> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let cleaned = strip_broadcast_tags(trimmed);
    let mut out: Vec<String> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut push = |raw: &str| {
        let s = raw
            .trim()
            .trim_matches(|c: char| DATA.trim_chars.contains(&c));
        if s.chars().count() < 2 {
            return;
        }
        let key = title_key(s);
        if key.is_empty() || seen.iter().any(|k| k == &key) {
            return;
        }
        seen.push(key);
        out.push(s.to_owned());
    };

    if let Some((prefix, left, right)) = extract_matchup(&cleaned) {
        if let Some(event) = prefix {
            let league = clean_event_prefix(event);
            push(&league);
        }
        push(clean_team_name(left));
        push(clean_team_name(right));
    } else {
        if let Some((head, _)) = split_title_prefix(&cleaned) {
            let base = clean_event_prefix(head);
            push(&base);
        }
        if cleaned != trimmed {
            push(&cleaned);
        }
    }
    push(trimmed);
    out.truncate(5);
    out
}

fn strip_broadcast_tags(input: &str) -> String {
    let mut s = input.trim().to_owned();
    loop {
        let before = s.clone();
        for &(open, close) in &DATA.bracket_pairs {
            if let Some(end) = s.rfind(close) {
                if end + close.len_utf8() == s.len() {
                    if let Some(start) = s[..end].rfind(open) {
                        let inner = s[start + open.len_utf8()..end].trim();
                        if is_noise_tag(inner) {
                            s = s[..start].trim().to_owned();
                        }
                    }
                }
            }
        }
        for suffix in &DATA.broadcast_suffixes {
            if let Some(rest) = s.strip_suffix(suffix.as_str()) {
                if rest
                    .chars()
                    .last()
                    .is_some_and(|c| DATA.suffix_delimiters.contains(&c))
                {
                    s = rest
                        .trim_end_matches(|c: char| DATA.suffix_delimiters.contains(&c))
                        .trim()
                        .to_owned();
                }
            }
        }
        if s == before {
            break;
        }
    }
    s
}

fn is_noise_tag(inner: &str) -> bool {
    let lower = inner.to_ascii_lowercase();
    if DATA.noise_tags.iter().any(|tag| tag == &lower) {
        return true;
    }
    (inner.starts_with(DATA.episode_prefix)
        && inner
            .chars()
            .last()
            .is_some_and(|c| DATA.episode_suffixes.contains(&c)))
        || inner.chars().all(|c| c.is_ascii_digit() || c == '-')
}

fn split_title_prefix(s: &str) -> Option<(&str, &str)> {
    for &sep in &DATA.title_prefix_seps {
        if let Some(idx) = s.find(sep) {
            let head = s[..idx].trim();
            let tail = s[idx + sep.len_utf8()..].trim();
            if !head.is_empty() && !tail.is_empty() {
                return Some((head, tail));
            }
        }
    }
    None
}

fn extract_matchup(s: &str) -> Option<(Option<&str>, &str, &str)> {
    if let Some((head, tail)) = split_title_prefix(s) {
        if let Some((left, right)) = split_teams(tail) {
            return Some((Some(head), left, right));
        }
    }
    if let Some((left, right)) = split_teams(s) {
        if let Some(ws) = left.rfind(|c: char| c.is_whitespace()) {
            let prefix = left[..ws].trim();
            let team_a = left[ws..].trim();
            if prefix.chars().count() >= 2 && team_a.chars().count() >= 2 {
                return Some((Some(prefix), team_a, right));
            }
        }
        return Some((None, left, right));
    }
    None
}

fn split_teams(s: &str) -> Option<(&str, &str)> {
    let lower = s.to_ascii_lowercase();
    for sep in &DATA.team_seps {
        if let Some(pos) = lower.find(sep.as_str()) {
            let left = s[..pos].trim();
            let right = s[pos + sep.len()..].trim();
            if left.chars().count() >= 2 && right.chars().count() >= 2 {
                // Avoid splitting year ranges like "2025-2026" on a bare hyphen.
                if sep == "-"
                    && left.chars().all(|c| c.is_ascii_digit())
                    && right.chars().all(|c| c.is_ascii_digit())
                {
                    continue;
                }
                return Some((left, right));
            }
        }
    }
    None
}

fn clean_event_prefix(raw: &str) -> String {
    let mut s = raw.trim();
    // Strip leading season/year prefixes like "2026", "2025-2026", "2025/26".
    loop {
        let bytes = s.as_bytes();
        if bytes.len() >= 4 && bytes[..4].iter().all(|b| b.is_ascii_digit()) {
            s = s[4..].trim_start();
            for &sep in &DATA.year_seps {
                if let Some(rest) = s.strip_prefix(sep) {
                    let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                    if digits >= 2 {
                        s = rest[digits..].trim_start();
                    }
                }
            }
            for unit in &DATA.season_units {
                if let Some(rest) = s.strip_prefix(unit.as_str()) {
                    s = rest.trim_start();
                }
            }
        } else {
            break;
        }
    }
    // Strip trailing round/stage markers.
    for marker in &DATA.stage_markers {
        if let Some(pos) = s.find(marker.as_str()) {
            let head = s[..pos].trim();
            if head.chars().count() >= 2 {
                s = head;
                break;
            }
        }
    }
    s.trim().to_owned()
}

fn clean_team_name(raw: &str) -> &str {
    raw.trim()
        .trim_end_matches(|c: char| DATA.team_trim_end_chars.contains(&c))
        .trim()
}

#[cfg(test)]
mod favorite_candidate_tests {
    use super::{DATA, programme_favorite_candidates};

    #[test]
    fn extracts_match_candidates_for_sports_titles() {
        for case in &DATA.test_sports_cases {
            assert_eq!(programme_favorite_candidates(&case.input), case.expected);
        }
    }

    #[test]
    fn keeps_simple_titles_single_and_strips_broadcast_tags() {
        for case in &DATA.test_simple_cases {
            assert_eq!(programme_favorite_candidates(&case.input), case.expected);
        }
    }
}
