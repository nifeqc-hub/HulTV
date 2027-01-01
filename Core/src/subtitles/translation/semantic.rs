//! Pre-dispatch semantic completeness evaluator and dynamic hold budget.
//! Operates on speech recognition finals before issuing translation requests so
//! incomplete clauses, dangling negations, and split numeric ranges can wait
//! within the live display budget and merge into one clean translation job.
use super::{Frame, language_code};
use serde::Deserialize;
use std::collections::HashMap;
use std::sync::LazyLock;

#[derive(Deserialize)]
struct SemanticRules {
    strong_end_stops: String,
    soft_end_stops: String,
    open_pairs: Vec<[String; 2]>,
    numeric_prefixes: Vec<String>,
    negation_tails: HashMap<String, Vec<String>>,
    clause_connectors: HashMap<String, Vec<String>>,
    new_thought_heads: HashMap<String, Vec<String>>,
}

static RULES: LazyLock<SemanticRules> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../semantic_boundary.json"))
        .expect("embedded semantic boundary rules")
});

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    Complete,
    Continue(&'static str),
}

pub(super) fn infer_language(tag: &str, text: &str) -> String {
    let code = language_code(tag);
    if !code.is_empty() && code != "auto" && code != "und" {
        return code;
    }
    let mut has_han = false;
    let mut has_latin = false;
    for ch in text.chars() {
        if ('\u{3040}'..='\u{30ff}').contains(&ch) {
            return "ja".to_owned();
        }
        if ('\u{ac00}'..='\u{d7a3}').contains(&ch) {
            return "ko".to_owned();
        }
        if ('\u{4e00}'..='\u{9fff}').contains(&ch) {
            has_han = true;
        } else if ch.is_ascii_alphabetic() || ('\u{00c0}'..='\u{024f}').contains(&ch) {
            has_latin = true;
        }
    }
    if has_han {
        "zh".to_owned()
    } else if has_latin {
        // Do not assume English for unknown Latin scripts (e.g. Spanish/French/German/Italian).
        // Returning "auto" keeps cross-language universal rules active without misapplying English word lists.
        "auto".to_owned()
    } else {
        code
    }
}

fn strip_trailing_soft(text: &str) -> &str {
    let mut s = text.trim();
    while let Some(last) = s.chars().next_back() {
        if RULES.soft_end_stops.contains(last) {
            s = s[..s.len() - last.len_utf8()].trim_end();
        } else {
            break;
        }
    }
    s
}

fn has_unclosed_pair(text: &str) -> bool {
    for [open, close] in &RULES.open_pairs {
        let opens = text.matches(open.as_str()).count();
        let closes = text.matches(close.as_str()).count();
        if opens > closes {
            return true;
        }
    }
    false
}

fn is_spaced_lang(lang: &str) -> bool {
    matches!(lang, "en" | "es" | "fr" | "de" | "it" | "ko")
}

fn ends_with_token(bare: &str, list: &[String], spaced: bool) -> bool {
    if bare.is_empty() {
        return false;
    }
    if spaced {
        let Some(last) = bare.split_whitespace().last() else {
            return false;
        };
        let lower = last.to_lowercase();
        list.iter().any(|item| item == &lower)
    } else {
        list.iter()
            .any(|item| bare.len() > item.len() && bare.ends_with(item.as_str()))
    }
}

fn has_dangling_numeric_tail(bare: &str, spaced: bool) -> bool {
    if bare.is_empty() {
        return false;
    }
    if spaced {
        let words: Vec<&str> = bare.split_whitespace().collect();
        let Some(&last) = words.last() else {
            return false;
        };
        let has_digit = last.chars().any(|c| c.is_ascii_digit());
        let all_num = has_digit
            && last
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | '-' | '/' | '$' | '%'));
        if all_num {
            return true;
        }
        let lower = last.to_lowercase();
        if RULES.numeric_prefixes.iter().any(|p| p == &lower) {
            return true;
        }
        false
    } else {
        if bare.chars().next_back().is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
        RULES
            .numeric_prefixes
            .iter()
            .any(|p| bare.len() > p.len() && bare.ends_with(p.as_str()))
    }
}

fn starts_new_thought(lang: &str, text: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return false;
    }
    let Some(heads) = RULES.new_thought_heads.get(lang) else {
        return false;
    };
    if is_spaced_lang(lang) {
        let lower = trimmed.to_lowercase();
        heads.iter().any(|h| {
            lower == *h
                || lower.starts_with(h.as_str())
                    && lower[h.len()..]
                        .chars()
                        .next()
                        .is_some_and(|c| c.is_whitespace() || RULES.soft_end_stops.contains(c))
        })
    } else {
        heads.iter().any(|h| trimmed.starts_with(h.as_str()))
    }
}

/// Evaluate whether a text fragment is semantically ready to translate
/// immediately or should wait briefly in the pre-dispatch buffer.
pub(super) fn assess_text(
    raw_text: &str,
    language: &str,
    pause_ms: u32,
    continues: bool,
    semantic_hint: Option<&str>,
) -> Verdict {
    let text = raw_text.trim();
    if text.is_empty() {
        return Verdict::Complete;
    }
    let lang_cap = infer_language(language, text);
    let too_long_to_hold = if matches!(lang_cap.as_str(), "zh" | "ja") {
        text.chars().count() >= 32
    } else {
        text.len() >= 90
    };
    if too_long_to_hold {
        return Verdict::Complete;
    }
    if pause_ms >= 800 && !continues {
        return Verdict::Complete;
    }
    let strong_stop = text
        .chars()
        .next_back()
        .is_some_and(|c| RULES.strong_end_stops.contains(c));
    if !continues && strong_stop {
        return Verdict::Complete;
    }
    if has_unclosed_pair(text) {
        return Verdict::Continue("unclosed_quote");
    }
    let lang = infer_language(language, text);
    let spaced = is_spaced_lang(&lang);
    let bare = strip_trailing_soft(text);
    if has_dangling_numeric_tail(bare, spaced) {
        return Verdict::Continue("numeric_tail");
    }
    if RULES
        .negation_tails
        .get(&lang)
        .is_some_and(|list| ends_with_token(bare, list, spaced))
    {
        return Verdict::Continue("negation_tail");
    }
    if RULES
        .clause_connectors
        .get(&lang)
        .is_some_and(|list| ends_with_token(bare, list, spaced))
    {
        return Verdict::Continue("clause_connector");
    }
    if let Some(hint) = semantic_hint {
        if hint.eq_ignore_ascii_case("continue") {
            return Verdict::Continue("model_continue");
        }
        if hint.eq_ignore_ascii_case("complete") {
            return Verdict::Complete;
        }
    }
    if continues && pause_ms < 250 && !strong_stop {
        let short_forced_cut = if matches!(lang.as_str(), "zh" | "ja") {
            text.chars().count() < 18
        } else {
            text.len() < 48
        };
        if short_forced_cut {
            return Verdict::Continue("forced_cut_open");
        }
    }
    Verdict::Complete
}

/// Evaluate whether a final speech cue is ready to translate immediately or
/// should wait briefly in the pre-dispatch buffer for its continuation.
pub(super) fn assess(frame: &Frame, pause_ms: u32) -> Verdict {
    assess_text(
        &frame.text.body,
        &frame.language,
        pause_ms,
        frame.continues,
        frame.semantic_hint.as_deref(),
    )
}

/// Merge two adjacent final cues in the pre-dispatch buffer before issuing
/// a single translation request. Returns `None` if an acoustic or topic
/// boundary separates them.
pub(super) fn merge_held_pair(a: &Frame, b: &Frame, pause_ms: u32) -> Option<String> {
    let gap_us = b.start_us.saturating_sub(a.end_us);
    if a.speaker != b.speaker
        || a.isolated
        || b.isolated
        || pause_ms >= 800
        || !(-50_000..=1_100_000).contains(&gap_us)
        || b.end_us.saturating_sub(a.start_us) > 8_000_000
    {
        return None;
    }
    let a_lang = language_code(&a.language);
    let b_lang = language_code(&b.language);
    if a_lang != b_lang
        && a_lang != "auto"
        && b_lang != "auto"
        && !a_lang.is_empty()
        && !b_lang.is_empty()
    {
        return None;
    }
    let x = a.text.body.trim();
    let y = b.text.body.trim();
    if x.is_empty() || y.is_empty() || x.ends_with(y) || y.starts_with(x) {
        return None;
    }
    let lang = infer_language(
        if a_lang == "auto" {
            &b.language
        } else {
            &a.language
        },
        &format!("{x} {y}"),
    );
    if pause_ms >= 450 && starts_new_thought(&lang, y) {
        return None;
    }
    if matches!(lang.as_str(), "zh" | "ja") {
        if x.chars().count() + y.chars().count() > 52 {
            return None;
        }
        let left = super::super::text::without_forced_stop(x);
        return Some(format!("{left}{y}"));
    }
    if x.len() + y.len() > 135 {
        return None;
    }
    let left = x.strip_suffix('.').unwrap_or(x);
    Some(format!("{left} {y}"))
}

/// Latest media-clock timestamp by which a held cue must be dispatched so
/// translation finishes before its audio onset.
pub(super) fn dispatch_deadline_us(onset_us: i64, est_service_us: i64, in_flight: usize) -> i64 {
    let queue_us = (in_flight as i64).saturating_mul(200_000);
    let render_margin_us = 800_000;
    onset_us.saturating_sub(
        est_service_us
            .saturating_add(queue_us)
            .saturating_add(render_margin_us),
    )
}
