// Live subscription labels are short-lived hints, never a schedule or a route.
// Index two complete opponents, not individual team names or platform names.
use crate::{catalog::Channel, normalization::fold, programmes::Programme};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Deserialize)]
struct FixtureData {
    opponent_separators: Vec<String>,
    split_check_separators: Vec<String>,
    bare_fixture_separators: Vec<String>,
    guide_tail_separators: Vec<String>,
    title_wrappers: Vec<String>,
    excluded_listing_words: Vec<String>,
    excluded_programme_words: Vec<String>,
    platform_brands: HashMap<String, String>,
    commentary_cut_words: Vec<String>,
    round_delimiter: String,
    guide_replay_prefixes: Vec<String>,
    sports_region: String,
    top5_leagues: Vec<String>,
    top5_tag: String,
    term_separators: Vec<char>,
    sports_group_markers: Vec<String>,
    generic_episode_subtitles: Vec<String>,
}

static DATA: LazyLock<FixtureData> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../data/programme_fixtures.json"))
        .expect("embedded programme fixtures data")
});

type Pair = (String, String);

#[derive(Default)]
pub(super) struct Hints {
    pairs: HashMap<Pair, Vec<Hint>>,
}

#[derive(PartialEq)]
enum Hint {
    League(String),
    Timed(i64, &'static str),
}

fn clock(text: &str) -> Option<(i64, &str)> {
    let (h, m) = text.get(..5)?.split_once(':')?;
    let (h, m) = (h.parse::<u8>().ok()?, m.parse::<u8>().ok()?);
    (h < 24 && m < 60 && text.as_bytes()[2] == b':')
        .then(|| (i64::from(h) * 60 + i64::from(m), &text[5..]))
}

fn opponents(text: &str) -> Option<Pair> {
    let (left, right) = DATA
        .opponent_separators
        .iter()
        .find_map(|sep| text.split_once(sep.as_str()))?;
    let clean = |s: &str| {
        let name = s.trim().trim_matches(['(', ')', '[', ']']).trim();
        if name.chars().filter(|c| c.is_alphanumeric()).count() < 2
            || name.len() > 80
            || name.contains("://")
            || name.chars().all(|c| c.is_ascii_digit())
        {
            return None;
        }
        Some(name.to_owned())
    };
    let pair = (clean(left)?, clean(right)?);
    (pair.0 != pair.1).then_some(pair)
}

fn listing(name: &str, platform: &str) -> Option<(Pair, Hint)> {
    if DATA
        .excluded_listing_words
        .iter()
        .any(|w| name.contains(w.as_str()))
    {
        return None;
    }
    let (body, hint) = if let Some((minutes, body)) = clock(name) {
        let brand = DATA.platform_brands.get(platform)?.as_str();
        (
            body.trim_start_matches([' ', '-']),
            Hint::Timed(minutes, brand),
        )
    } else {
        // Accept both "<league>-<league> A vs B" and "<league> A vs B".
        let (label, body) = name.split_once(' ')?;
        let prefix = match label.split_once('-') {
            Some((a, b)) if a == b => a,
            Some(_) => return None,
            None => label.trim_matches(['[', ']', ':']),
        };
        if prefix.is_empty() || prefix.chars().count() > 10 {
            return None;
        }
        (body, Hint::League(prefix.to_owned()))
    };
    let body = body
        .rsplit_once(" - ")
        .filter(|(before, _)| {
            DATA.split_check_separators
                .iter()
                .any(|sep| before.contains(sep.as_str()))
        })
        .map_or(body, |(before, _)| before);
    let end = DATA
        .commentary_cut_words
        .iter()
        .filter_map(|word| body.find(word.as_str()))
        .min()
        .unwrap_or(body.len());
    Some((opponents(&body[..end])?, hint))
}

fn guide_pair(text: &str) -> Option<Pair> {
    let text = fold(text);
    let body = text
        .rsplit_once(DATA.round_delimiter.as_str())
        .map_or(text.as_str(), |(_, s)| s)
        .trim();
    let body = body.rsplit_once(':').map_or(body, |(_, s)| s).trim();
    let body = body
        .split_once('(')
        .filter(|(_, tail)| {
            tail.contains(['-', '\u{2014}', '\u{2013}'])
                || DATA
                    .guide_tail_separators
                    .iter()
                    .any(|sep| tail.contains(sep.as_str()))
        })
        .map_or(body, |(_, tail)| tail)
        .split(')')
        .next()?
        .trim();
    let body = DATA
        .guide_replay_prefixes
        .iter()
        .find_map(|prefix| body.strip_prefix(prefix.as_str()))
        .unwrap_or(body);
    opponents(body)
}

impl Hints {
    pub fn new(channels: &[Channel]) -> Self {
        let mut result = Self::default();
        for c in channels
            .iter()
            .filter(|c| c.non_regular && c.region.as_deref() == Some(DATA.sports_region.as_str()))
        {
            if result.pairs.len() >= 2048 {
                break;
            }
            for o in &c.programme_origins {
                if !c.has_live_line(o.slot) {
                    continue;
                }
                let Some((pair, hint)) = listing(o.folded_name(), &c.group) else {
                    continue;
                };
                let hints = result.pairs.entry(pair).or_default();
                if hints.len() < 16 && !hints.contains(&hint) {
                    hints.push(hint);
                }
            }
        }
        result
    }

    pub fn apply(&self, items: &mut [Programme], now: i64) {
        for p in items {
            let Some(hit) = p.recognition.as_ref().filter(|hit| hit.target.is_event) else {
                continue;
            };
            if DATA
                .excluded_programme_words
                .iter()
                .any(|word| p.title.contains(word.as_str()))
            {
                continue;
            }
            let Some(hints) = [&p.title, &p.subtitle]
                .into_iter()
                .filter_map(|text| guide_pair(text))
                .find_map(|pair| self.pairs.get(&pair))
            else {
                continue;
            };
            let mut tags = p.search_tags.to_string();
            for hint in hints {
                match hint {
                    Hint::League(league) => {
                        // Labels without a time can only add a corroborated search alias.
                        if p.channels.iter().any(|c| {
                            let key = crate::builtin::station_group(&fold(&c.name));
                            crate::builtin::curated(key, league)
                                .is_some_and(|t| t.id == hit.target.id)
                        }) {
                            tags.push(' ');
                            tags.push_str(league);
                            if DATA.top5_leagues.iter().any(|l| l == league) {
                                tags.push_str(&DATA.top5_tag);
                            }
                        }
                    }
                    Hint::Timed(minutes, brand) => {
                        // Undated Chinese kickoff labels are in China local time. Never
                        // carry them onto tomorrow's repeat or create a play command.
                        let day = now.saturating_add(8 * 3600).div_euclid(86400);
                        let time = p.start.saturating_add(8 * 3600);
                        if time.div_euclid(86400) == day
                            && (time.rem_euclid(86400) / 60 - minutes).abs() <= 15
                        {
                            if !tags.split_whitespace().any(|s| s == *brand) {
                                tags.push(' ');
                                tags.push_str(brand);
                            }
                        }
                    }
                }
            }
            p.search_tags = tags.into();
        }
    }
}

// Positive user terms only. Full opponents protect short names embedded in
// another club's name. League evidence comes from the listing itself.
pub(crate) fn matches(text: &str, platform: &str, terms: &[String]) -> bool {
    let s = fold(text);
    let body = clock(&s).map_or(s.as_str(), |(_, b)| b.trim());
    // A multi-word opponent is not necessarily prefixed by a competition.
    // Parse the complete EPG title before considering source-specific wrappers.
    let direct = guide_pair(body);
    let parsed = if platform.is_empty() {
        None
    } else {
        listing(&s, platform).map(|(pair, _)| pair)
    };
    terms.iter().any(|term| {
        if !s.contains(term) {
            return false;
        }
        if [direct.as_ref(), parsed.as_ref()]
            .into_iter()
            .flatten()
            .any(|(home, away)| term == home || term == away)
        {
            return true;
        }
        if let Some((home, away)) = parsed.as_ref().or(direct.as_ref())
            && (home.contains(term) || away.contains(term))
        {
            return (home.starts_with(term) && home[term.len()..].starts_with([' ', ':', '-']))
                || s.split_once(home)
                    .is_some_and(|(prefix, _)| prefix.contains(term));
        }
        s.match_indices(term).any(|(pos, _)| {
            crate::programme_rules::Matcher::ascii_word_boundary(&s, pos, pos + term.len())
        })
    })
}

pub(super) fn selected(p: &Programme, terms: &[String]) -> bool {
    if terms.is_empty() {
        return false;
    }
    if matches(&p.title, "", terms) || matches(&p.subtitle, "", terms)
        || ([p.title.as_ref(), p.subtitle.as_ref()].into_iter().any(bare_fixture)
            && matches(&p.search_tags, "", terms))
    {
        return true;
    }
    // A long-form league title can satisfy its user-entered short alias only
    // when both resolve to the same identified competition on this station.
    p.recognition.as_ref().is_some_and(|hit| {
        hit.target.is_event
            && p.channels.iter().any(|c| {
                let station = crate::builtin::station_group(&fold(&c.name));
                terms.iter().any(|term| {
                    crate::builtin::curated(station, term).is_some_and(|t| t.id == hit.target.id)
                })
            })
    })
}

pub(super) fn names(text: &str) -> Vec<String> {
    static ALIASES: LazyLock<Vec<Vec<String>>> = LazyLock::new(|| {
        let groups: Vec<Vec<String>> = serde_json::from_str(include_str!("../../data/fixture_team_aliases.json"))
            .expect("embedded fixture team aliases");
        groups.into_iter().map(|group| group.iter().map(|name| fold(name)).collect()).collect()
    });
    let mut terms = Vec::new();
    for term in text.split(|c: char| DATA.term_separators.contains(&c)).map(fold) {
        if term.is_empty() {
            continue;
        }
        if let Some(aliases) = ALIASES.iter().find(|group| group.contains(&term)) {
            terms.extend(aliases.iter().cloned());
        } else {
            terms.push(term);
        }
    }
    terms.sort_unstable();
    terms.dedup();
    terms
}

pub(super) fn bare_fixture(text: &str) -> bool {
    let s = fold(text);
    DATA.bare_fixture_separators
        .iter()
        .any(|sep| s.contains(sep.as_str()))
        && guide_pair(&s).is_some()
}

// A direct subscription entry has no inferred schedule. The original channel
// remains independently selectable, even for otherwise identical commentators.
pub(crate) fn is_sports_label(text: &str) -> bool {
    DATA.sports_group_markers
        .iter()
        .any(|m| text.contains(m.as_str()))
}

pub(crate) fn is_generic_episode_subtitle(subtitle: &str) -> bool {
    DATA.generic_episode_subtitles.iter().any(|s| s == subtitle)
}

pub(crate) fn strip_title_wrapper(title: &str) -> Option<&str> {
    let clean = title
        .strip_prefix('\u{300a}')
        .and_then(|s| s.strip_suffix('\u{300b}'))
        .or_else(|| {
            DATA.title_wrappers
                .iter()
                .find_map(|prefix| title.strip_prefix(prefix.as_str()))
        })?;
    let trimmed = clean.trim();
    (!trimmed.is_empty() && trimmed != title).then_some(trimmed)
}

pub(super) fn live_channels<'a>(channels: &'a [Channel], input: &str) -> Vec<&'a str> {
    let terms = names(input);
    if terms.is_empty() {
        return vec![];
    }
    channels
        .iter()
        .filter(|c| {
            c.non_regular
                && c.region.as_deref() == Some(DATA.sports_region.as_str())
                && matches(&c.name, &c.group, &terms)
        })
        .map(|c| c.id.as_str())
        .collect()
}
