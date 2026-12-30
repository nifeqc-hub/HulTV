//! Byte offsets stay private. Native layout receives extended-grapheme indices.
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::LazyLock;
use unicode_linebreak::{BreakClass as Class, break_property, linebreaks};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Deserialize)]
pub(crate) struct Punctuation {
    pub closing: String,
    pub opening: String,
    pub terminal: String,
    pub forced_trailing: String,
    pub sentence_closing_quotes: String,
    pub sentence_end: String,
    pub negation_guard: String,
    pub numeric_units: String,
    pub numeric_separators: String,
    pub abbreviations: Vec<String>,
    pub negation_words: Vec<String>,
    pub join_end_stops: String,
    pub join_inner_stops: String,
    pub join_ja_period: String,
    pub join_ja_period_space: String,
    pub join_ja_suffixes: Vec<String>,
    pub join_ja_endings: Vec<String>,
    pub join_ko_suffixes: Vec<String>,
    pub join_ko_endings: Vec<String>,
    pub join_zh_suffixes: Vec<String>,
    pub join_euro_unfinished: HashMap<String, Vec<String>>,
    pub join_euro_dependent: HashMap<String, Vec<String>>,
    pub ja_context_prefixes: Vec<String>,
    pub context_prefixes: HashMap<String, Vec<String>>,
    pub context_prev_ends: String,
}

pub(crate) static PUNCT: LazyLock<Punctuation> = LazyLock::new(|| {
    serde_json::from_str(include_str!("punctuation.json"))
        .expect("embedded subtitle punctuation rules")
});

#[derive(Clone, Debug, PartialEq, Serialize)]
pub(super) struct Text {
    pub body: String,
    pub breaks: Vec<usize>,
    pub phrases: Vec<usize>,
    pub sentences: Vec<usize>,
}

fn closing(c: char) -> bool {
    matches!(
        break_property(c as u32),
        Class::ClosePunctuation
            | Class::CloseParenthesis
            | Class::Exclamation
            | Class::InfixSeparator
            | Class::NonStarter
    ) || PUNCT.closing.contains(c)
}

fn opening(c: char) -> bool {
    break_property(c as u32) == Class::OpenPunctuation || PUNCT.opening.contains(c)
}

fn terminal(c: char) -> bool {
    PUNCT.terminal.contains(c)
}

pub(super) fn without_forced_stop(text: &str) -> &str {
    text.trim_end_matches(|c: char| c.is_whitespace() || PUNCT.forced_trailing.contains(c))
}

fn sentence_end(left: &str) -> bool {
    let core = left
        .trim_end_matches(|c: char| invisible_edge(c) || PUNCT.sentence_closing_quotes.contains(c));
    let Some(last) = core.chars().next_back() else {
        return false;
    };
    if PUNCT.sentence_end.contains(last) {
        true
    } else if last == '.' {
        !abbreviation(core)
    } else {
        false
    }
}

fn is_latin(c: char) -> bool {
    c.is_ascii_alphabetic() || ('\u{00C0}'..='\u{024F}').contains(&c)
}

fn abbreviation(left: &str) -> bool {
    let word = left
        .rsplit(|c: char| !is_latin(c) && c != '.')
        .next()
        .unwrap_or("");
    PUNCT.abbreviations.iter().any(|abbr| abbr == word)
        || (word.ends_with('.')
            && word
                .split_terminator('.')
                .all(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_alphabetic()))
}

fn protected(left: &str, right: &str) -> bool {
    let (Some(a), Some(b)) = (left.chars().next_back(), right.chars().next()) else {
        return true;
    };
    if opening(a)
        || closing(b)
        || "\u{2026}\u{2014}".contains(a) && a == b
        || "\u{2212}-+".contains(a) && b.is_numeric()
        || a == '.' && abbreviation(left)
        || left
            .chars()
            .rev()
            .take(2)
            .any(|c| PUNCT.negation_guard.contains(c))
            && !terminal(a)
    {
        return true;
    }
    if a.is_numeric()
        && (b.is_numeric()
            || PUNCT.numeric_units.contains(b)
            || matches!(
                right
                    .split(|c: char| !c.is_ascii_alphabetic() && c != '/')
                    .next()
                    .unwrap_or(""),
                "kg" | "g" | "km" | "km/h" | "m" | "cm" | "ms" | "s" | "mph" | "Hz"
            ))
    {
        return true;
    }
    if b.is_numeric()
        && PUNCT.numeric_separators.contains(a)
        && left.chars().rev().nth(1).is_some_and(char::is_numeric)
    {
        return true;
    }
    if a.is_alphabetic() || a == '\'' {
        if let Some(word) = left
            .rsplit(|c: char| !c.is_alphabetic() && c != '\'')
            .next()
        {
            let lower = word.to_lowercase();
            if PUNCT.negation_words.iter().any(|w| w == &lower) {
                return true;
            }
        }
    }
    false
}

fn valid(body: &str) -> bool {
    let body = body.trim_matches(invisible_edge);
    !body.starts_with(closing)
        && !body.ends_with(opening)
        && body.chars().any(|c| {
            c.is_alphanumeric()
                || matches!(
                    break_property(c as u32),
                    Class::EmojiBase | Class::Ideographic
                )
        })
}

// Directional marks may surround an RTL run. Keep them in the displayed
// string, but never let them conceal a dangling punctuation mark.
fn invisible_edge(c: char) -> bool {
    c.is_whitespace()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' |
        '\u{202a}'..='\u{202e}' | '\u{2060}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

// Keep a legal, complete phrase on partial results. A final cue may lack punctuation.
// Intersect UAX #14 opportunities with grapheme boundaries, including on mixed scripts.
impl Text {
    pub fn prepare(raw: &str) -> Option<Self> {
        // A hard break can separate punctuation from its phrase in the source.
        // Keep word separation, but never insert a gap inside a punctuation pair.
        let mut joined = String::with_capacity(raw.len());
        for part in raw
            .split(['\n', '\r', '\t', '\u{2028}', '\u{2029}'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if !joined.is_empty()
                && !joined.trim_end_matches(invisible_edge).ends_with(opening)
                && !part.trim_start_matches(invisible_edge).starts_with(closing)
            {
                joined.push(' ');
            }
            joined.push_str(part);
        }
        let body = joined.as_str();
        if !valid(body) || body.chars().any(char::is_control) {
            return None;
        }
        let mut breaks = Vec::new();
        let mut phrases = Vec::new();
        let mut sentences = Vec::new();
        let mut glyphs = body.grapheme_indices(true).enumerate().peekable();
        for (byte, _) in linebreaks(body) {
            if byte == body.len() {
                break;
            }
            while glyphs.peek().is_some_and(|(_, (i, _))| *i < byte) {
                glyphs.next();
            }
            let Some(&(index, (i, _))) = glyphs.peek() else {
                break;
            };
            let left = body[..byte].trim_end_matches(invisible_edge);
            let right = body[byte..].trim_start_matches(invisible_edge);
            if i != byte || protected(left, right) {
                continue;
            }
            breaks.push(index);
            if left.ends_with(terminal) {
                phrases.push(index);
            }
            if sentence_end(left) {
                sentences.push(index);
            }
        }
        Some(Self {
            body: joined,
            breaks,
            phrases,
            sentences,
        })
    }
}

pub(super) fn common_phrase<'a>(
    previous: &str,
    next: &'a str,
    pause_ms: u32,
    span_us: i64,
) -> &'a str {
    let mut end = 0;
    let mut phrase = 0;
    let mut boundary = 0;
    let mut legal = linebreaks(next).map(|(i, _)| i).peekable();
    for (old, new) in previous.graphemes(true).zip(next.graphemes(true)) {
        if old != new {
            break;
        }
        end += new.len();
        while legal.peek().is_some_and(|i| *i < end) {
            legal.next();
        }
        if legal.peek() != Some(&end) {
            continue;
        }
        let left = next[..end].trim_end();
        let right = next[end..].trim_start();
        if right.is_empty() {
            if !left.ends_with(terminal) || abbreviation(left) {
                continue;
            }
        } else if protected(left, right) {
            continue;
        }
        boundary = end;
        if left.ends_with(terminal) {
            phrase = end;
        }
    }
    let cut = if phrase > 0 {
        phrase
    } else if pause_ms >= 500 || span_us >= 2_500_000 {
        boundary
    } else {
        0
    };
    next[..cut].trim_end()
}

// The acoustic windows overlap by at most 800 ms. Require a complete phrase
// or multiple ideographs at both ends, never a fragment of a Latin word.
pub(super) fn without_overlap<'a>(previous: &str, next: &'a str) -> &'a str {
    let previous = previous.trim_end_matches(|c: char| c.is_whitespace() || terminal(c));
    let next = next.trim_start();
    let cjk = |c: char| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{3041}'..='\u{30ff}' | '\u{ac00}'..='\u{d7a3}');
    let mut cut = 0;
    for (i, glyph) in next.grapheme_indices(true).take(25).skip(2) {
        let prefix = &next[..i];
        let word = prefix.trim_end();
        let Some(left) = previous.strip_suffix(word) else {
            continue;
        };
        let right = &next[i..];
        if word.chars().all(cjk) && word.chars().count() <= 8
            || word.split_whitespace().count() >= 2
                && (left.is_empty() || left.ends_with(char::is_whitespace))
                && (prefix != word
                    || glyph.starts_with(char::is_whitespace)
                    || glyph.starts_with(terminal))
        {
            cut = next.len()
                - right
                    .trim_start_matches(|c: char| c.is_whitespace() || terminal(c))
                    .len();
        }
    }
    &next[cut..]
}
