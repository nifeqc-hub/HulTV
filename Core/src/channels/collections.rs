// Classify the existing playlist identity. A platform, sport, or city is
// navigation metadata, never a key for merging channels or binding schedules.
use crate::{builtin, catalog::Channel, normalization::fold};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

#[derive(Deserialize)]
struct CollectionLabels {
    sports_events: String,
    uhd: String,
    live: String,
    music: String,
    movies: String,
    carousel: String,
    sports: String,
    mainland: String,
    local_station_suffix: String,
    other_channels: String,
    by_region: String,
    international: String,
    uk: String,
    ca: String,
    au: String,
    us: String,
}

#[derive(Deserialize)]
struct EventData {
    f1_groups: Vec<String>,
    f1_label: String,
    fixture_groups: Vec<String>,
    sports_platforms: Vec<String>,
    timed_markers: Vec<String>,
    replay_word: String,
    replay_group: String,
    replay_label: String,
    sport_tags: Vec<(String, String)>,
    mlb_group: String,
    top5_group_prefix: String,
    football_label: String,
    evidence_group_words: Vec<String>,
    evidence_name_words: Vec<String>,
    default_live_label: String,
}

#[derive(Deserialize)]
struct RawCollectionData {
    now_tv_suffix: String,
    now_tv_groups: Vec<String>,
    platforms: Vec<(Vec<String>, (String, String))>,
    migu_exact_groups: Vec<String>,
    migu_group_prefixes: Vec<String>,
    migu_group_suffixes: Vec<String>,
    tencent_group_prefixes: Vec<String>,
    tencent_group_suffixes: Vec<String>,
    brand_migu: String,
    brand_tencent: String,
    name_platform_prefixes: Vec<(String, String)>,
    carousel_groups: Vec<String>,
    carousel_music_prefix: String,
    local_group_exact: Vec<String>,
    local_group_prefix: String,
    local_now_prefix: String,
    labels: CollectionLabels,
    markets: Vec<(Vec<String>, String)>,
    topics: Vec<(Vec<String>, String)>,
    market_prefixes: Vec<(String, String)>,
    themed_groups: Vec<(Vec<String>, (String, String))>,
    opponent_markers: Vec<String>,
    event: EventData,
    provinces: Vec<String>,
    local_stations: Vec<String>,
}

struct CollectionData {
    raw: RawCollectionData,
    platform_map: HashMap<String, (String, String)>,
    market_map: HashMap<String, String>,
    topic_map: HashMap<String, String>,
    themed_map: HashMap<String, (String, String)>,
    local_station_set: HashSet<String>,
}

static DATA: LazyLock<CollectionData> = LazyLock::new(|| {
    let raw: RawCollectionData =
        serde_json::from_str(include_str!("../../data/channel_collections.json"))
            .expect("embedded channel_collections data");
    let mut platform_map = HashMap::new();
    for (keys, val) in &raw.platforms {
        for k in keys {
            platform_map.insert(k.clone(), val.clone());
        }
    }
    let mut market_map = HashMap::new();
    for (keys, val) in &raw.markets {
        for k in keys {
            market_map.insert(k.clone(), val.clone());
        }
    }
    let mut topic_map = HashMap::new();
    for (keys, val) in &raw.topics {
        for k in keys {
            topic_map.insert(k.clone(), val.clone());
        }
    }
    let mut themed_map = HashMap::new();
    for (keys, val) in &raw.themed_groups {
        for k in keys {
            themed_map.insert(k.clone(), val.clone());
        }
    }
    let local_station_set = raw.local_stations.iter().cloned().collect();
    CollectionData {
        raw,
        platform_map,
        market_map,
        topic_map,
        themed_map,
        local_station_set,
    }
});

// A bare number is not globally unique. Qualify it only with explicit
// network evidence, and pass it through the same single station index.
pub(crate) fn station(folded: &str, source: &str, group: &str) -> u128 {
    let number = folded
        .strip_suffix(DATA.raw.now_tv_suffix.as_str())
        .unwrap_or(folded);
    if number.len() == 3
        && number.bytes().all(|b| b.is_ascii_digit())
        && [group, source]
            .into_iter()
            .any(|s| DATA.raw.now_tv_groups.iter().any(|g| g == &fold(s)))
    {
        return builtin::station_group(&format!("now{number}"));
    }
    builtin::station_group(folded)
}

type Platform = (&'static str, &'static str);

fn platform(label: &str) -> Option<Platform> {
    DATA.platform_map
        .get(label)
        .map(|(brand, market)| (brand.as_str(), market.as_str()))
}

pub(crate) struct Context {
    group: String,
    platform: Option<Platform>,
    source_market: Option<&'static str>,
}

impl Context {
    pub fn new(source: &str, group: &str) -> Self {
        let group = fold(group);
        let folded_source = fold(source);
        let raw = &DATA.raw;
        let platform = platform(&group).or_else(|| {
            if raw.migu_exact_groups.iter().any(|g| g == &group)
                || raw
                    .migu_group_prefixes
                    .iter()
                    .any(|p| group.starts_with(p.as_str()))
                || raw
                    .migu_group_suffixes
                    .iter()
                    .any(|s| group.ends_with(s.as_str()))
            {
                Some((raw.brand_migu.as_str(), ""))
            } else if raw
                .tencent_group_prefixes
                .iter()
                .any(|p| group.starts_with(p.as_str()))
                || raw
                    .tencent_group_suffixes
                    .iter()
                    .any(|s| group.ends_with(s.as_str()))
            {
                Some((raw.brand_tencent.as_str(), ""))
            } else {
                platform(&folded_source)
            }
        });
        let source_market = extract_market_and_topic(&folded_source).map(|(m, _)| m);
        Self {
            group,
            platform,
            source_market,
        }
    }

    pub fn classify(&self, row: &mut Channel, name: &str) {
        let raw = &DATA.raw;
        let labels = &raw.labels;
        let group = self.group.as_str();
        let mut platform = self.platform;
        if platform.is_none() {
            for (prefix, brand) in &raw.name_platform_prefixes {
                if name.starts_with(prefix.as_str()) {
                    platform = Some((brand.as_str(), ""));
                    break;
                }
            }
        }
        if let Some(event) = event(name, group, platform) {
            // One league in navigation, one owner in the rule report.
            let owner = platform.map_or(labels.sports_events.as_str(), |(brand, _)| brand);
            assign(
                row,
                &labels.sports_events,
                event.to_owned(),
                owner.to_owned(),
                true,
            );
        } else if let Some((brand, market)) = platform {
            let provider = if !market.is_empty() {
                market
            } else if brand == raw.brand_migu || brand == raw.brand_tencent {
                if name.contains("4k") {
                    labels.uhd.as_str()
                } else {
                    labels.live.as_str()
                }
            } else if let Some(area) = market_name(group) {
                area
            } else if row.group.is_empty() || matches!(brand, "DAZN" | "Peacock" | "Stan Sport") {
                labels.live.as_str()
            } else {
                row.group
                    .strip_prefix(raw.local_now_prefix.as_str())
                    .unwrap_or(&row.group)
            };
            assign(row, brand, provider.to_owned(), brand.to_owned(), true);
        } else if raw.carousel_groups.iter().any(|g| g == group) {
            let provider = if group.starts_with(raw.carousel_music_prefix.as_str()) {
                labels.music.as_str()
            } else {
                labels.movies.as_str()
            };
            assign(
                row,
                &labels.carousel,
                provider.into(),
                labels.carousel.clone(),
                true,
            );
        } else if let Some(provider) = sports_network(name) {
            // Regional feeds of the same network stay independent, even
            // when their display names are identical.
            let area = market_name(group).unwrap_or_else(|| match name.rsplit_once(' ') {
                Some((_, "uk")) => labels.uk.as_str(),
                Some((_, "ca")) => labels.ca.as_str(),
                Some((_, "au")) => labels.au.as_str(),
                Some((_, "us")) => labels.us.as_str(),
                _ => labels.international.as_str(),
            });
            assign(row, area, provider.to_owned(), labels.sports.clone(), false);
        } else if let Some(area) = local_area(name, group) {
            let provider = format!("{area}{}", labels.local_station_suffix);
            assign(row, &labels.mainland, provider.clone(), provider, false);
        } else if raw.local_group_exact.iter().any(|g| g == group)
            || group.starts_with(raw.local_group_prefix.as_str())
        {
            // The source confirms a local station but doesn't identify its province.
            assign(
                row,
                &labels.mainland,
                labels.local_station_suffix.clone(),
                labels.local_station_suffix.clone(),
                false,
            );
        } else if let Some((area, topic)) = extract_market_and_topic(group) {
            // A market is evidence for browsing only. Never treat all
            // stations in this country as the same broadcast.
            let provider = topic.unwrap_or(labels.other_channels.as_str()).to_owned();
            let grp = topic.unwrap_or(labels.by_region.as_str()).to_owned();
            assign(row, area, provider, grp, false);
        } else if let Some((region, provider)) = themed_group(group) {
            assign(row, region, provider.to_owned(), provider.to_owned(), false);
        } else if let Some((area, topic)) = extract_market_prefix(name) {
            let provider = topic.unwrap_or(labels.other_channels.as_str()).to_owned();
            let grp = topic.unwrap_or(labels.by_region.as_str()).to_owned();
            assign(row, area, provider, grp, false);
        } else if let Some(area) = self.source_market {
            let topic = topic_name(group);
            let provider = topic.unwrap_or(labels.other_channels.as_str()).to_owned();
            let grp = topic.unwrap_or(labels.by_region.as_str()).to_owned();
            assign(row, area, provider, grp, false);
        }
    }
}

fn market_name(group: &str) -> Option<&'static str> {
    DATA.market_map.get(group).map(String::as_str)
}

fn topic_name(label: &str) -> Option<&'static str> {
    let s = label.trim();
    if s.is_empty() {
        return None;
    }
    DATA.topic_map.get(s).map(String::as_str)
}

/// Extract a market and optional topic from structured group labels like
/// `"UK: News"`, `"US | Entertainment"`, `"JP - ..."`.
fn extract_market_and_topic(label: &str) -> Option<(&'static str, Option<&'static str>)> {
    let trimmed = label.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(m) = market_name(trimmed) {
        return Some((m, None));
    }
    let clean = trimmed.trim_start_matches(|c: char| {
        matches!(
            c,
            '[' | '(' | '\u{3010}' | '\u{ff08}' | '\u{2022}' | '\u{00b7}' | ' '
        )
    });
    // Split on common M3U group delimiters.
    for sep in [
        ':', '|', '-', '\u{00b7}', '/', '\u{2022}', ']', ')', '\u{3011}', '\u{ff09}',
    ] {
        if let Some((head, tail)) = clean.split_once(sep) {
            let h = head.trim();
            let t = tail.trim().trim_start_matches(|c: char| {
                matches!(c, ':' | '|' | '-' | '\u{00b7}' | '/' | ' ')
            });
            if let Some(m) = market_name(h) {
                return Some((m, topic_name(t)));
            }
            if let Some(m) = market_name(t) {
                return Some((m, topic_name(h)));
            }
        }
    }
    for (prefix, market) in &DATA.raw.market_prefixes {
        if let Some(rest) = clean.strip_prefix(prefix.as_str()) {
            return Some((market.as_str(), topic_name(rest.trim())));
        }
    }
    if let Some((first, rest)) = clean.split_once(' ')
        && let Some(m) = market_name(first)
    {
        return Some((m, topic_name(rest.trim())));
    }
    None
}

/// Extract an explicit bracketed/colon country tag from a channel name (e.g. `"US: HBO"`, `"[UK] BBC"`).
fn extract_market_prefix(name: &str) -> Option<(&'static str, Option<&'static str>)> {
    let clean = name
        .trim()
        .trim_start_matches(|c: char| matches!(c, '[' | '(' | '\u{3010}' | '\u{ff08}'));
    for sep in [':', '|', ']', ')', '\u{3011}', '\u{ff09}'] {
        if let Some((head, _)) = clean.split_once(sep) {
            let h = head.trim();
            if h.len() <= 16
                && let Some(m) = market_name(h)
            {
                return Some((m, None));
            }
        }
    }
    None
}

fn themed_group(group: &str) -> Option<(&'static str, &'static str)> {
    DATA.themed_map
        .get(group)
        .map(|(region, provider)| (region.as_str(), provider.as_str()))
}

fn assign(row: &mut Channel, region: &str, provider: String, group: String, stream: bool) {
    row.rule_priority = Some(builtin::SUPPLEMENTAL);
    row.region = Some(region.to_owned());
    row.provider = provider;
    row.group = group;
    row.non_regular = stream;
}

fn sports_network(name: &str) -> Option<&'static str> {
    for (prefix, brand) in [
        ("bein sports", "beIN Sports"),
        ("bein sport", "beIN Sports"),
        ("tnt sports", "TNT Sports"),
        ("tnt sport", "TNT Sports"),
        ("sky sports", "Sky Sports"),
        ("fox sports", "FOX Sports"),
        ("eurosport", "Eurosport"),
        ("sportsnet", "Sportsnet"),
        ("tsn", "TSN"),
        ("espn", "ESPN"),
        ("spotv", "SPOTV"),
        ("hub sports", "StarHub"),
        ("hub premier", "StarHub"),
        ("nbc sports", "NBC Sports"),
        ("blue sport", "Blue Sport"),
        ("premier sports", "Premier Sports"),
    ] {
        if let Some(rest) = name.strip_prefix(prefix)
            && (rest.is_empty()
                || rest.starts_with([' ', '+', '\u{300c}', '(', '-'])
                || rest.starts_with(|c: char| c.is_ascii_digit()))
        {
            return Some(brand);
        }
    }
    None
}

// Require opponents on both sides. 'vs' embedded in Latin brands (ViuTVsix)
// or a sports network name alone cannot identify a fixture.
fn opponents(name: &str) -> bool {
    name.match_indices("vs").any(|(index, _)| {
        let (left, right) = (&name[..index], &name[index + 2..]);
        !(left.ends_with(|c: char| c.is_ascii_alphabetic())
            && right.starts_with(|c: char| c.is_ascii_alphabetic()))
            && left.chars().any(char::is_alphanumeric)
            && right.chars().any(char::is_alphanumeric)
    }) || DATA
        .raw
        .opponent_markers
        .iter()
        .any(|s| name.contains(s.as_str()))
}

fn event(name: &str, group: &str, platform: Option<Platform>) -> Option<&'static str> {
    let ev = &DATA.raw.event;
    if ev.f1_groups.iter().any(|g| g == group) && name.contains([':', '\u{ff1a}']) {
        return Some(ev.f1_label.as_str());
    }
    // Branded FAST catalogues contain movie titles and permanent sports
    // networks. Don't reinterpret those as fixtures without an event marker.
    let fixtures = ev.fixture_groups.iter().any(|g| g == group);
    if !fixtures
        && platform.is_some_and(|(brand, _)| !ev.sports_platforms.iter().any(|p| p == brand))
    {
        return None;
    }
    let timed = name.as_bytes().windows(5).any(|s| {
        s[2] == b':'
            && s[..2].iter().all(u8::is_ascii_digit)
            && s[3..].iter().all(u8::is_ascii_digit)
    });
    if !fixtures
        && !opponents(name)
        && !(timed && ev.timed_markers.iter().any(|m| name.contains(m.as_str())))
    {
        return None;
    }
    if name.contains(ev.replay_word.as_str()) || group == ev.replay_group {
        return Some(ev.replay_label.as_str());
    }
    for (tag, sport) in &ev.sport_tags {
        if name.contains(tag.as_str()) || group == tag.as_str() {
            return Some(sport.as_str());
        }
    }
    if group == ev.mlb_group {
        return Some("MLB");
    }
    if group.starts_with(ev.top5_group_prefix.as_str()) {
        return Some(ev.football_label.as_str());
    }
    // A film title such as "Batman vs Superman" isn't evidence of sport.
    (fixtures
        || platform.is_some()
        || ev
            .evidence_group_words
            .iter()
            .any(|w| group.contains(w.as_str()))
        || ev
            .evidence_name_words
            .iter()
            .any(|w| name.contains(w.as_str()))
        || timed)
        .then_some(ev.default_live_label.as_str())
}

fn local_area(name: &str, group: &str) -> Option<&'static str> {
    let raw = &DATA.raw;
    let local = raw.local_group_exact.iter().any(|g| g == group)
        || group.starts_with(raw.local_group_prefix.as_str());
    for province in &raw.provinces {
        if let Some(rest) = name.strip_prefix(province.as_str()) {
            let rest = rest.trim_start_matches(['\u{00b7}', '-', ' ']);
            if !rest.is_empty() && (local || DATA.local_station_set.contains(rest)) {
                return Some(province.as_str());
            }
        }
        if group == province.as_str() && DATA.local_station_set.contains(name) {
            return Some(province.as_str());
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_market_and_topic_from_structured_groups_and_prefixes() {
        assert_eq!(
            extract_market_and_topic("uk: news"),
            Some(("英国", Some("新闻")))
        );
        assert_eq!(
            extract_market_and_topic("us | entertainment"),
            Some(("美国", Some("综艺娱乐")))
        );
        assert_eq!(
            extract_market_and_topic("jp - 地上波"),
            Some(("日本", None))
        );
        assert_eq!(
            extract_market_and_topic("香港·新闻"),
            Some(("香港", Some("新闻")))
        );
        assert_eq!(
            extract_market_and_topic("台湾综合"),
            Some(("台湾", Some("综合")))
        );
        assert_eq!(extract_market_and_topic("korea"), Some(("韩国", None)));
        assert_eq!(extract_market_prefix("[uk] itv 1"), Some(("英国", None)));
        assert_eq!(extract_market_prefix("jp: nhk g"), Some(("日本", None)));
        assert_eq!(themed_group("movies"), Some(("国际", "影视")));
        assert_eq!(themed_group("documentary"), Some(("国际", "纪实")));
    }

    #[test]
    fn group_rule_bundle_parses_and_matches_by_folded_group() {
        let json = r#"{
            "version": 3,
            "kind": "channel",
            "id": "custom.groups",
            "name": "Custom Groups",
            "groups": [{
                "match": ["My News Group"],
                "region": "英国",
                "provider": "新闻",
                "group": "新闻"
            }]
        }"#;
        let bundle = crate::rules::parse_bundle(json).unwrap();
        let idx = crate::rules::RuleIndex::compile(vec![crate::rules::Pack {
            bundle,
            enabled: true,
            priority: 1,
        }]);
        let (_, target) = idx.lookup_group(1, "my news group").unwrap();
        assert_eq!(target.region.as_deref(), Some("英国"));
        assert_eq!(target.provider.as_deref(), Some("新闻"));
    }
}
