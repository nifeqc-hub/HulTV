use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::sync::LazyLock;

struct FingerprintData {
    delivery_tags: HashSet<String>,
    hours_catchup_suffix: String,
    line_prefix: String,
    node_suffix: String,
    quality_suffixes: Vec<String>,
    quality_guard_prefix: String,
    bracket_pairs: Vec<(char, char)>,
}

static DATA: LazyLock<FingerprintData> = LazyLock::new(|| {
    let raw: serde_json::Value = serde_json::from_str(include_str!("../data/fingerprint.json"))
        .expect("embedded fingerprint data");
    let delivery_tags = raw["delivery_tags"]
        .as_array()
        .expect("delivery_tags array")
        .iter()
        .map(|v| v.as_str().expect("delivery tag").to_owned())
        .collect();
    let quality_suffixes = raw["quality_suffixes"]
        .as_array()
        .expect("quality_suffixes array")
        .iter()
        .map(|v| v.as_str().expect("quality suffix").to_owned())
        .collect();
    let bracket_pairs = raw["bracket_pairs"]
        .as_array()
        .expect("bracket_pairs array")
        .iter()
        .map(|pair| {
            let arr = pair.as_array().expect("bracket pair");
            (
                arr[0]
                    .as_str()
                    .expect("close")
                    .chars()
                    .next()
                    .expect("close char"),
                arr[1]
                    .as_str()
                    .expect("open")
                    .chars()
                    .next()
                    .expect("open char"),
            )
        })
        .collect();
    FingerprintData {
        delivery_tags,
        hours_catchup_suffix: raw["hours_catchup_suffix"]
            .as_str()
            .expect("hours suffix")
            .to_owned(),
        line_prefix: raw["line_prefix"].as_str().expect("line prefix").to_owned(),
        node_suffix: raw["node_suffix"].as_str().expect("node suffix").to_owned(),
        quality_suffixes,
        quality_guard_prefix: raw["quality_guard_prefix"]
            .as_str()
            .expect("guard prefix")
            .to_owned(),
        bracket_pairs,
    }
});

// Domain separation ensures the same text cannot match a different kind of record.
// These are deterministic lookup keys, not encryption or a secret.
pub fn digest(domain: u8, value: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(b"iptv-index-v1")
        .chain_update([domain])
        .chain_update(value.as_bytes())
        .finalize()
        .into()
}

// Only peel complete delivery tags. Country, language, time-shift and edition
// labels are part of the station identity unless an explicit alias says otherwise.
fn delivery_tag(tag: &str) -> bool {
    DATA.delivery_tags.contains(tag)
        || tag
            .strip_suffix(DATA.hours_catchup_suffix.as_str())
            .is_some_and(|n| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()))
        || tag
            .strip_prefix(DATA.line_prefix.as_str())
            .map(str::trim)
            .is_some_and(|n| !n.is_empty() && n.len() <= 3 && n.bytes().all(|b| b.is_ascii_digit()))
        || (tag.ends_with(DATA.node_suffix.as_str()) && tag.len() > DATA.node_suffix.len())
}

pub(crate) fn strip_line_suffix(folded: &str) -> Option<&str> {
    let trimmed = folded.trim_end();
    let digits = trimmed.bytes().rev().take_while(u8::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return None;
    }
    let before_digits = trimmed[..trimmed.len() - digits].trim_end();
    let before_line = before_digits.strip_suffix(DATA.line_prefix.as_str())?;
    let base = before_line.trim_end_matches([
        ' ', '\u{00b7}', '\u{2022}', '\u{30fb}', '\u{2027}', '\u{22c5}', '\u{2219}', '-', '_', '|',
        '/',
    ]);
    (!base.is_empty() && base.len() < before_line.len()).then_some(base)
}

fn suffix(label: &str) -> Option<(&str, &str)> {
    let close = label.chars().next_back()?;
    if let Some(&(_, open)) = DATA.bracket_pairs.iter().find(|&&(c, _)| c == close) {
        let (base, tag) = label[..label.len() - close.len_utf8()].rsplit_once(open)?;
        return Some((base, tag.trim()));
    }
    label.rsplit_once([' ', '-', '_'])
}

pub(crate) fn strip_delivery_suffixes(mut folded: &str) -> (&str, &'static str) {
    const SEP: &[char] = &[
        ' ', '\u{00b7}', '\u{2022}', '\u{30fb}', '\u{2027}', '\u{22c5}', '\u{2219}',
    ];
    let mut edition = "";
    loop {
        if let Some(base) = strip_line_suffix(folded) {
            folded = base;
            continue;
        }
        if let Some(base) = DATA
            .quality_suffixes
            .iter()
            .find_map(|s| folded.strip_suffix(s.as_str()))
            && !base.ends_with(DATA.quality_guard_prefix.as_str())
        {
            folded = base.trim_end_matches(SEP);
            continue;
        }
        if let Some((base, tag)) = suffix(folded) {
            if delivery_tag(tag) && !base.is_empty() {
                folded = base.trim_end_matches(SEP);
                continue;
            }
            if edition.is_empty() && matches!(tag, "2160p" | "uhd" | "4k" | "8k") {
                edition = if tag == "8k" { "8k" } else { "4k" };
                folded = base.trim_end_matches(SEP);
                continue;
            }
        }
        break;
    }
    (folded, edition)
}

pub fn channel_label(folded: &str) -> String {
    let (folded, edition) = strip_delivery_suffixes(folded);
    let mut key: String = folded.chars().filter(|c| !matches!(c, ' ' | '-')).collect();
    if let Some(prefix) = key.strip_suffix("mcp").and_then(|s| s.strip_prefix("cctv"))
        && !prefix.is_empty()
        && prefix.bytes().all(|b| b.is_ascii_digit())
    {
        key.truncate(key.len() - 3);
    }
    if !edition.is_empty() && !key.ends_with(edition) {
        key.push_str(edition);
    }
    key
}

pub fn station_group(label: &str, lookup: impl FnOnce(&str) -> Option<u128>) -> u128 {
    let label = channel_label(label);
    lookup(&label)
        .unwrap_or_else(|| u128::from_be_bytes(digest(b'S', &label)[..16].try_into().unwrap()))
}

// Length-delimited fields keep absent metadata distinct from an empty string.
pub fn content(version: &[u8], parts: &[Option<&str>]) -> [u8; 32] {
    let mut hash = Sha256::new().chain_update(version);
    for field in parts {
        hash.update(field.map_or(u64::MAX, |s| s.len() as u64).to_be_bytes());
        if let Some(value) = field {
            hash.update(value.as_bytes());
        }
    }
    hash.finalize().into()
}
