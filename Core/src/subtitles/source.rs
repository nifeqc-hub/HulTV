//! Player-scheduled text. A replacement/clear callback is authoritative.
//! Do not invent an end PTS for callbacks that provide only the current text.
use super::{MAX_BYTES, Text};
use serde::Deserialize;
use serde_json::{Value, json};
use unicode_segmentation::UnicodeSegmentation;

#[derive(Deserialize)]
pub(super) struct Snapshot {
    pub sequence: u64,
    // A new callback is a new utterance even when it repeats the same words.
    // Repainting that callback increments sequence but retains its identity.
    #[serde(default)]
    pub(super) callback: Option<u64>,
    pub(super) primary: Option<Track>,
    #[serde(default)]
    pub(super) secondary: Vec<Track>,
    pub(super) position_us: Option<i64>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub(super) struct Track {
    pub(super) text: String,
    pub(super) language: String,
    pub(super) start_us: Option<i64>,
    pub(super) end_us: Option<i64>,
    pub(super) speaker: Option<u64>,
}

impl Track {
    pub(super) fn active(&self, now: i64) -> bool {
        self.start_us
            .zip(self.end_us)
            .is_some_and(|(a, b)| a <= now && now < b)
    }
}
pub(super) fn language_code(language: &str) -> String {
    let code = crate::language_tags::language_alias(language);
    match code.as_str() {
        "und" | "mul" | "zxx" => String::new(),
        _ => code,
    }
}

fn han(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '\u{3400}'..='\u{9fff}' | '\u{20000}'..='\u{2fa1f}'))
}

fn line(raw: &str) -> Option<Value> {
    Text::prepare(raw).map(|text| prepared_line(&text))
}

pub(super) fn prepared_line(t: &Text) -> Value {
    // Android's text measurement APIs consume UTF-16, not Rust byte indices.
    let mut utf16 = 0;
    let mut offsets = Vec::new();
    let mut sentence_offsets = Vec::new();
    let mut allowed = t.breaks.iter().peekable();
    let mut sentences = t.sentences.iter().peekable();
    for (index, glyph) in t.body.graphemes(true).enumerate() {
        if allowed.peek() == Some(&&index) {
            offsets.push(utf16);
            allowed.next();
        }
        if sentences.peek() == Some(&&index) {
            sentence_offsets.push(utf16);
            sentences.next();
        }
        utf16 += glyph.encode_utf16().count();
    }
    json!({
        "body": t.body,
        "breaks": t.breaks,
        "utf16": offsets,
        "sentences_utf16": sentence_offsets,
    })
}

pub(super) enum Rows {
    Empty,
    Single(Value),
    // Keep the authored order unless a selected target identifies the translation.
    Pair([Value; 2], [String; 2]),
}

impl Snapshot {
    pub fn rows(&self, translating: bool) -> Result<Rows, &'static str> {
        let Some(primary) = &self.primary else {
            return Ok(Rows::Empty);
        };
        if self.secondary.len() > 16
            || std::iter::once(primary)
                .chain(&self.secondary)
                .any(|t| t.text.len() > MAX_BYTES || t.language.len() > 64)
        {
            return Err("invalidCue");
        }
        if primary.text.trim().is_empty() {
            return Ok(Rows::Empty);
        }
        if primary.end_us.is_some() && !self.position_us.is_some_and(|now| primary.active(now)) {
            return Ok(Rows::Empty);
        }
        // At most one unambiguous counterpart at the current playhead. As the
        // playhead advances, one primary may pair with several consecutive cues.
        if let Some(now) = self.position_us.filter(|&now| primary.active(now)) {
            let language = language_code(&primary.language);
            let mut candidates = self.secondary.iter().filter(|s| {
                let other = language_code(&s.language);
                s.active(now)
                    && s.speaker == primary.speaker
                    && !language.is_empty()
                    && !other.is_empty()
                    && language != other
                    && s.text.trim() != primary.text.trim()
            });
            if let (Some(other), None) = (candidates.next(), candidates.next())
                && let (Some(one), Some(two)) = (line(&primary.text), line(&other.text))
            {
                return Ok(Rows::Pair(
                    [one, two],
                    [language, language_code(&other.language)],
                ));
            }
        }
        // A single authored bilingual track can also carry two explicit lines.
        // Only attach language hints to a recognizable pair. Never split on punctuation.
        let mut parts = primary
            .text
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let (Some(a), Some(b), None) = (parts.next(), parts.next(), parts.next())
            && let (Some(first), Some(second)) = (line(a), line(b))
        {
            let english = |s: &str| {
                s.chars().any(|c| c.is_ascii_alphabetic())
                    && s.chars()
                        .all(|c| !c.is_alphabetic() || c.is_ascii_alphabetic())
            };
            let languages = if han(a) && english(b) {
                ["zh".into(), "en".into()]
            } else if english(a) && han(b) {
                ["en".into(), "zh".into()]
            } else if translating {
                // A line break alone does not identify a translation. Submit
                // a wrapped single-language cue as one timed request.
                return line(&primary.text)
                    .map(Rows::Single)
                    .ok_or("invalidSubtitleText");
            } else {
                [String::new(), String::new()]
            };
            return Ok(Rows::Pair([first, second], languages));
        }
        line(&primary.text)
            .map(Rows::Single)
            .ok_or("invalidSubtitleText")
    }
}
