use crate::catalog::{Channel, RawChannel};
use aho_corasick::AhoCorasick;
use serde::Deserialize;
use std::collections::HashSet;
use std::sync::OnceLock;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

#[derive(Default, PartialEq)]
pub(crate) struct Display {
    pub language: Option<String>,
    pub show_adult: bool,
}

pub(crate) fn supported(language: &str) -> bool {
    matches!(
        language,
        "zh-Hans" | "zh-Hant" | "en" | "es" | "ko" | "de" | "fr" | "it" | "ja"
    )
}

#[derive(Deserialize)]
struct RestrictedList {
    keywords: Vec<String>,
    channels: Vec<String>,
}

fn fold_restricted(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.nfkd()
        // Keep Japanese voiced marks: stripping them changes ダ to タ.
        .filter(|c| !is_combining_mark(*c) || matches!(c, '\u{3099}' | '\u{309a}'))
        .nfc()
        .flat_map(char::to_lowercase)
        .collect()
}

fn restricted_matcher() -> &'static AhoCorasick {
    static MATCHER: OnceLock<AhoCorasick> = OnceLock::new();
    MATCHER.get_or_init(|| {
        let list: RestrictedList = serde_json::from_str(include_str!(
            "../../../Rules/Builtin/restricted-channels.json"
        ))
        .expect("valid builtin restricted-channels.json");
        let patterns: Vec<String> = list
            .keywords
            .into_iter()
            .chain(list.channels)
            .map(|s| fold_restricted(&s))
            .filter(|s| !s.is_empty())
            .collect();
        AhoCorasick::new(patterns).expect("valid restricted channel matcher")
    })
}

pub(crate) fn adult(text: &str) -> bool {
    if text.is_empty() {
        return false;
    }
    let folded = fold_restricted(text);
    restricted_matcher().is_match(&folded)
}

impl Display {
    pub fn filter(
        &self,
        rows: &mut Vec<Channel>,
        raw: &mut Vec<RawChannel>,
        restricted: &HashSet<String>,
    ) {
        if restricted.is_empty() {
            return;
        }
        for row in rows.iter_mut() {
            row.adult = restricted.contains(&row.id);
        }
        for row in raw.iter_mut() {
            row.adult = restricted.contains(&row.canonical_id);
        }
        if !self.show_adult {
            rows.retain(|c| !restricted.contains(&c.id));
            raw.retain(|c| !restricted.contains(&c.canonical_id));
        } else {
            // Move only wholly restricted regions behind the other regions.
            let mixed: HashSet<_> = rows
                .iter()
                .filter(|c| !restricted.contains(&c.id))
                .map(|c| {
                    (
                        c.non_regular,
                        crate::directory::location(c).0.map(str::to_owned),
                    )
                })
                .collect();
            for row in rows.iter_mut() {
                row.restricted_region = !mixed.contains(&(
                    row.non_regular,
                    crate::directory::location(row).0.map(str::to_owned),
                ));
            }
            rows.sort_by_key(|row| row.restricted_region);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricted_list_matches_age_restricted_labels_and_known_channels() {
        for sample in [
            "年龄限制",
            "直播来源年龄限制组",
            "刺激频道",
            "18+ Movies",
            "R18 专区",
            "Playboy TV HD",
            "Dorcel TV",
            "Hustler HD",
            "Brazzers TV Europe",
            "Penthouse Gold",
            "Beate-Uhse.TV",
            "松视1台",
            "彩虹频道",
            "レインボーチャンネル",
            "ミッドナイトブルー",
            "성인영화",
        ] {
            assert!(adult(sample), "expected restricted match for: {sample}");
        }
    }

    #[test]
    fn restricted_list_does_not_false_positive_on_ordinary_channels() {
        for sample in [
            "CCTV-18",
            "BBC News",
            "Red Bull TV",
            "Blue Sport 1",
            "Pink Floyd Radio",
            "Sussex Local TV",
            "Channel 18",
            "2018 World Cup",
            "Discovery Science",
            "ESPN 2",
            "NHK World",
            "TVB 翡翠台",
        ] {
            assert!(!adult(sample), "unexpected false positive for: {sample}");
        }
    }
}
