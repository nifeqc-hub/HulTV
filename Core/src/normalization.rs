use std::collections::HashMap;
use std::sync::LazyLock;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

struct NormalizationData {
    traditional_to_simplified: HashMap<char, char>,
    broadcast_tags: Vec<String>,
    tag_openers: Vec<char>,
}

static DATA: LazyLock<NormalizationData> = LazyLock::new(|| {
    let raw: serde_json::Value = serde_json::from_str(include_str!("../data/normalization.json"))
        .expect("embedded normalization data");
    let traditional_to_simplified = raw["traditional_to_simplified"]
        .as_object()
        .expect("traditional_to_simplified map")
        .iter()
        .map(|(k, v)| {
            (
                k.chars().next().expect("trad char"),
                v.as_str()
                    .expect("simp str")
                    .chars()
                    .next()
                    .expect("simp char"),
            )
        })
        .collect();
    let broadcast_tags = raw["broadcast_tags"]
        .as_array()
        .expect("broadcast_tags array")
        .iter()
        .map(|v| v.as_str().expect("tag str").to_owned())
        .collect();
    let tag_openers = raw["tag_openers"]
        .as_array()
        .expect("tag_openers array")
        .iter()
        .map(|v| {
            v.as_str()
                .expect("opener str")
                .chars()
                .next()
                .expect("opener char")
        })
        .collect();
    NormalizationData {
        traditional_to_simplified,
        broadcast_tags,
        tag_openers,
    }
});

pub(crate) fn simplify_cjk(ch: char) -> char {
    DATA.traditional_to_simplified
        .get(&ch)
        .copied()
        .unwrap_or(ch)
}

fn strip_broadcast_tags(input: &str) -> String {
    let mut out = input.to_owned();
    for tag in &DATA.broadcast_tags {
        if out.contains(tag.as_str()) {
            out = out.replace(tag.as_str(), " ");
        }
    }
    out
}

pub(crate) fn fold(value: &str) -> String {
    let raw = if value.is_ascii() {
        let mut s = value.to_ascii_lowercase();
        if s.contains('(') || s.contains('[') {
            s = strip_broadcast_tags(&s);
        }
        let mut words = s.split_ascii_whitespace();
        let Some(first) = words.next() else {
            return String::new();
        };
        let mut result = String::with_capacity(s.len());
        result.push_str(first);
        for word in words {
            result.push(' ');
            result.push_str(word);
        }
        return result;
    } else {
        let mut lowered = String::with_capacity(value.len());
        for ch in value
            .nfkd()
            .filter(|ch| !is_combining_mark(*ch))
            .flat_map(char::to_lowercase)
            .map(simplify_cjk)
        {
            lowered.push(ch);
        }
        if DATA.tag_openers.iter().any(|&c| lowered.contains(c)) {
            strip_broadcast_tags(&lowered)
        } else {
            lowered
        }
    };
    let mut result = String::with_capacity(raw.len());
    let mut space = false;
    for ch in raw.chars() {
        if ch.is_whitespace() {
            space = !result.is_empty();
        } else {
            if space {
                result.push(' ');
            }
            result.push(ch);
            space = false;
        }
    }
    result
}
