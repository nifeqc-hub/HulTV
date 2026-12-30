//! Shared on-screen OCR subtitle stabilizer for tvOS (Vision) and Android TV (ONNX PP-OCRv4).
//! Filters station logos/watermarks, clocks, and fade-in jitter before handing stable cues
//! to the existing subtitle translation and rendering pipeline.
use super::source::{Snapshot, Track};
use serde::Deserialize;
use std::collections::{HashMap, VecDeque};
use std::sync::LazyLock;

const MIN_CONFIDENCE: f32 = 0.35;
const INSTANT_CONFIDENCE: f32 = 0.90;
const SAME_ACTIVE_SIMILARITY: f32 = 0.85;
const CANDIDATE_MATCH_SIMILARITY: f32 = 0.80;
const CLEAR_GRACE_US: i64 = 400_000;
const WATERMARK_HOLD_US: i64 = 18_000_000;
const WATERMARK_MIN_HITS: u32 = 12;
const MAX_WATERMARKS: usize = 32;

#[derive(Deserialize)]
pub(super) struct Observation {
    /// A companion reader can restart while the main subtitle binding survives.
    #[serde(default)]
    pub reader_id: u64,
    pub sequence: u64,
    pub observed_us: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub language: String,
    #[serde(default = "default_confidence")]
    pub confidence: f32,
}

fn default_confidence() -> f32 {
    1.0
}

struct Active {
    text: String,
    norm: String,
    language: String,
    callback: u64,
    first_seen_us: i64,
    last_seen_us: i64,
    hits: u32,
}

struct Candidate {
    norm: String,
}

#[derive(Default)]
pub(super) struct Stabilizer {
    reader_id: u64,
    last_sequence: Option<u64>,
    next_callback: u64,
    snapshot_seq: u64,
    active: Option<Active>,
    candidate: Option<Candidate>,
    empty_since_us: Option<i64>,
    watermarks: VecDeque<String>,
}

impl Stabilizer {
    pub(super) fn active(&self) -> bool {
        self.last_sequence.is_some()
    }

    /// Ingest a raw OCR frame observation and produce a Snapshot if the displayed text changed
    /// (or should be cleared). Returns `Ok(None)` when the active subtitle is unchanged.
    pub(super) fn ingest(&mut self, obs: Observation) -> Result<Option<Snapshot>, &'static str> {
        self.ingest_with_filter(obs, &[])
    }

    /// Ingest an OCR observation while suppressing text that duplicates recent spoken/track subtitles.
    pub(super) fn ingest_with_filter(
        &mut self,
        obs: Observation,
        recent_spoken: &[String],
    ) -> Result<Option<Snapshot>, &'static str> {
        if obs.reader_id < self.reader_id {
            return Err("staleSubtitle");
        }
        if obs.reader_id > self.reader_id {
            // A new reader must publish its first headline even if it is
            // identical to the previous reader's last visible headline.
            self.reader_id = obs.reader_id;
            self.last_sequence = None;
            self.active = None;
            self.candidate = None;
            self.empty_since_us = None;
        }
        if self.last_sequence.is_some_and(|s| obs.sequence <= s) {
            return Err("staleSubtitle");
        }
        self.last_sequence = Some(obs.sequence);

        let usable = clean_text(&obs.text)
            .filter(|t| obs.confidence >= MIN_CONFIDENCE && !is_noise(t))
            .map(|text| {
                let norm = normalize_for_match(&text);
                (text, norm)
            })
            .filter(|(_, norm)| {
                !norm.is_empty()
                    && !self.is_watermark(norm)
                    && !overlaps_spoken(norm, recent_spoken)
            });

        // A frame containing only suppressed text is an empty frame too.
        let Some((text, norm)) = usable else {
            self.candidate = None;
            if self.active.is_some() {
                let since = *self.empty_since_us.get_or_insert(obs.observed_us);
                if obs.observed_us.saturating_sub(since) >= CLEAR_GRACE_US {
                    self.active = None;
                    self.empty_since_us = None;
                    return Ok(Some(self.build_snapshot()));
                }
            }
            return Ok(None);
        };

        self.empty_since_us = None;

        if let Some(active) = &mut self.active {
            if similarity(&active.norm, &norm) >= SAME_ACTIVE_SIMILARITY {
                active.last_seen_us = obs.observed_us;
                active.hits = active.hits.saturating_add(1);
                self.candidate = None;
                // Suppress static station logos / chyrons that never change.
                if active.hits >= WATERMARK_MIN_HITS
                    && active.last_seen_us.saturating_sub(active.first_seen_us) >= WATERMARK_HOLD_US
                {
                    let wm = active.norm.clone();
                    self.record_watermark(wm);
                    self.active = None;
                    return Ok(Some(self.build_snapshot()));
                }
                return Ok(None);
            }
        }

        // Different text: promote immediately if coming from silence with high confidence,
        // or after 2 consecutive agreeing observations.
        let instant = self.active.is_none() && obs.confidence >= INSTANT_CONFIDENCE;
        let confirmed = instant
            || self
                .candidate
                .as_ref()
                .is_some_and(|c| similarity(&c.norm, &norm) >= CANDIDATE_MATCH_SIMILARITY);

        if confirmed {
            self.candidate = None;
            self.next_callback += 1;
            let language = match obs.language.as_str() {
                "" | "auto" | "und" => infer_language(&text).to_owned(),
                _ => obs.language,
            };
            self.active = Some(Active {
                text,
                norm,
                language,
                callback: self.next_callback,
                first_seen_us: obs.observed_us,
                last_seen_us: obs.observed_us,
                hits: 1,
            });
            return Ok(Some(self.build_snapshot()));
        }

        self.candidate = Some(Candidate { norm });
        Ok(None)
    }

    /// Re-emit the current stabilized subtitle (used when an async translation finishes).
    pub(super) fn current_snapshot(&mut self) -> Snapshot {
        self.build_snapshot()
    }

    fn build_snapshot(&mut self) -> Snapshot {
        self.snapshot_seq += 1;
        let (callback, primary) = match &self.active {
            Some(a) => (
                Some(a.callback),
                Some(Track {
                    text: a.text.clone(),
                    language: a.language.clone(),
                    start_us: None,
                    end_us: None,
                    speaker: None,
                }),
            ),
            None => (None, None),
        };
        Snapshot {
            sequence: self.snapshot_seq,
            callback,
            primary,
            secondary: Vec::new(),
            position_us: None,
        }
    }

    fn is_watermark(&self, norm: &str) -> bool {
        self.watermarks
            .iter()
            .any(|w| similarity(w, norm) >= SAME_ACTIVE_SIMILARITY)
    }

    fn record_watermark(&mut self, norm: String) {
        if self.watermarks.len() >= MAX_WATERMARKS {
            self.watermarks.pop_front();
        }
        self.watermarks.push_back(norm);
    }
}

// Local fallback for recognizers that report text without a language.
// Resolve only stabilized observations and leave ambiguous text untranslated.
fn infer_language(text: &str) -> &'static str {
    let mut kana = 0;
    let mut hangul = 0;
    let mut han = 0;
    let mut latin = 0;
    for c in text.chars().filter(|c| c.is_alphabetic()) {
        match c as u32 {
            0x3040..=0x30ff | 0xff66..=0xff9d => kana += 1,
            0xac00..=0xd7af | 0x1100..=0x11ff | 0x3130..=0x318f => hangul += 1,
            0x3400..=0x9fff | 0x20000..=0x2fa1f => han += 1,
            0x41..=0x7a | 0xc0..=0x024f => latin += 1,
            _ => return "und",
        }
    }
    if han + kana + hangul > 0 {
        return match (kana, hangul) {
            (1.., 0) if kana + han >= 2 && kana + han > latin => "ja",
            (0, 1..) if hangul >= 2 && hangul + han > latin => "ko",
            (0, 0) if han >= 3 && han > latin => "zh",
            _ => "und",
        };
    }
    if latin < 4 {
        return "und";
    }

    #[derive(Deserialize)]
    struct Markers {
        tag: String,
        common: Vec<String>,
        distinctive: Vec<String>,
    }
    static MARKERS: LazyLock<Vec<Markers>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("ocr-language.json")).expect("invalid OCR language data")
    });
    let normalized = text.to_lowercase();
    let words: std::collections::HashSet<_> = normalized
        .split(|c: char| !c.is_alphabetic())
        .filter(|word| word.len() > 1)
        .collect();
    let mut detected = None;
    for entry in MARKERS.iter() {
        let distinctive = entry
            .distinctive
            .iter()
            .any(|word| words.contains(word.as_str()));
        let common = entry
            .common
            .iter()
            .filter(|word| words.contains(word.as_str()))
            .take(2)
            .count();
        if distinctive || common >= 2 {
            if detected.is_some() {
                return "und";
            }
            detected = Some(entry.tag.as_str());
        }
    }
    detected.unwrap_or("und")
}

fn clean_text(raw: &str) -> Option<String> {
    let lines: Vec<String> = raw
        .lines()
        .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|l| !l.is_empty())
        .collect();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join("\n"))
    }
}

pub(super) fn normalize_for_match(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

fn overlaps_spoken(norm: &str, recent_spoken: &[String]) -> bool {
    const SPOKEN_OVERLAP_SIMILARITY: f32 = 0.65;
    recent_spoken.iter().any(|spoken| {
        !spoken.is_empty()
            && (similarity(norm, spoken) >= SPOKEN_OVERLAP_SIMILARITY
                || (norm.chars().count() >= 4 && spoken.contains(norm)))
    })
}

fn is_noise(s: &str) -> bool {
    let trimmed = s.trim();
    let alnum: String = trimmed.chars().filter(|c| c.is_alphanumeric()).collect();
    if alnum.is_empty() {
        return true;
    }
    // Single ASCII character / digit noise (e.g. stray channel number or artifact).
    if alnum.chars().count() == 1 && alnum.is_ascii() {
        return true;
    }
    // Pure clock timestamps like "12:34" or "22:45:01".
    if trimmed
        .chars()
        .all(|c| c.is_ascii_digit() || c == ':' || c == '.' || c == ' ')
        && trimmed.contains(':')
    {
        return true;
    }
    let upper = alnum.to_ascii_uppercase();
    matches!(
        upper.as_str(),
        "HD" | "UHD" | "4K" | "8K" | "LIVE" | "REC" | "SD" | "1080P" | "720P"
    )
}

/// Sørensen–Dice similarity over character bigrams (works uniformly for CJK and Latin).
pub(super) fn similarity(a: &str, b: &str) -> f32 {
    if a == b {
        return 1.0;
    }
    let ca: Vec<char> = a.chars().collect();
    let cb: Vec<char> = b.chars().collect();
    if ca.len() < 2 || cb.len() < 2 {
        return if ca == cb { 1.0 } else { 0.0 };
    }
    let mut counts: HashMap<(char, char), usize> = HashMap::new();
    for pair in ca.windows(2) {
        *counts.entry((pair[0], pair[1])).or_default() += 1;
    }
    let mut shared = 0usize;
    for pair in cb.windows(2) {
        if let Some(n) = counts.get_mut(&(pair[0], pair[1]))
            && *n > 0
        {
            *n -= 1;
            shared += 1;
        }
    }
    (2.0 * shared as f32) / ((ca.len() - 1 + cb.len() - 1) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn obs(seq: u64, ms: i64, text: &str, conf: f32) -> Observation {
        Observation {
            reader_id: 0,
            sequence: seq,
            observed_us: ms * 1_000,
            text: text.to_string(),
            language: "en".to_string(),
            confidence: conf,
        }
    }

    #[test]
    fn debounce_and_dedup_prevent_flicker_and_retranslation() {
        let mut s = Stabilizer::default();
        // Mid-confidence first frame waits for confirmation.
        assert!(s.ingest(obs(1, 0, "Hello world", 0.72)).unwrap().is_none());
        // Second agreeing frame promotes to active.
        let snap = s
            .ingest(obs(2, 400, "Hello world!", 0.78))
            .unwrap()
            .unwrap();
        assert_eq!(snap.primary.as_ref().unwrap().text, "Hello world!");
        // Minor OCR jitter stays stable (no new snapshot).
        assert!(
            s.ingest(obs(3, 800, "Hello world", 0.80))
                .unwrap()
                .is_none()
        );
        // Brief single-frame empty (< 400ms) does not clear.
        assert!(s.ingest(obs(4, 1000, "", 0.0)).unwrap().is_none());
        // Sustained empty (>= 400ms) clears cleanly.
        let cleared = s.ingest(obs(5, 1450, "", 0.0)).unwrap().unwrap();
        assert!(cleared.primary.is_none());
    }

    #[test]
    fn filters_clocks_badges_and_static_watermarks() {
        let mut s = Stabilizer::default();
        assert!(s.ingest(obs(1, 0, "LIVE", 0.99)).unwrap().is_none());
        assert!(s.ingest(obs(2, 400, "22:45", 0.99)).unwrap().is_none());
        assert!(s.ingest(obs(3, 800, "HD", 0.99)).unwrap().is_none());
        // Static station text that never changes for 20s gets suppressed as watermark.
        let first = s.ingest(obs(4, 1_000, "BBC WORLD NEWS", 0.95)).unwrap();
        assert!(first.is_some());
        let mut cleared = false;
        for i in 0..14u64 {
            if let Some(snap) = s
                .ingest(obs(
                    5 + i,
                    2_500 + (i as i64) * 1_500,
                    "BBC WORLD NEWS",
                    0.95,
                ))
                .unwrap()
            {
                assert!(snap.primary.is_none());
                cleared = true;
                break;
            }
        }
        assert!(cleared);
        // Subsequent sightings of the same watermark stay suppressed.
        assert!(
            s.ingest(obs(30, 30_000, "BBC WORLD NEWS", 0.95))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn only_filtered_frames_clear_after_grace_and_do_not_interrupt_recovery() {
        let mut s = Stabilizer::default();
        let logo = "Evening network channel";
        for i in 1..=22 {
            s.ingest(obs(i, i as i64 * 1000, logo, 0.99)).unwrap();
        }
        let line = "Here is a new sentence.";
        assert!(
            s.ingest(obs(23, 23000, line, 0.99))
                .unwrap()
                .unwrap()
                .primary
                .is_some()
        );
        assert!(s.ingest(obs(24, 24000, logo, 0.99)).unwrap().is_none());
        assert!(s.ingest(obs(25, 24399, logo, 0.99)).unwrap().is_none());
        assert!(
            s.ingest(obs(26, 24400, logo, 0.99))
                .unwrap()
                .unwrap()
                .primary
                .is_none()
        );
        assert!(s.current_snapshot().primary.is_none());
        assert!(
            s.ingest(obs(27, 25000, line, 0.99))
                .unwrap()
                .unwrap()
                .primary
                .is_some()
        );
        let spoken = [normalize_for_match(line)];
        assert!(
            s.ingest_with_filter(obs(28, 25600, line, 0.99), &spoken)
                .unwrap()
                .is_none()
        );
        assert!(
            s.ingest_with_filter(obs(29, 26000, line, 0.99), &spoken)
                .unwrap()
                .unwrap()
                .primary
                .is_none()
        );
    }

    #[test]
    fn restarting_a_companion_preserves_the_main_session_and_rejects_old_callbacks() {
        let mut s = Stabilizer::default();
        let frame = |reader_id, seq| Observation {
            reader_id,
            ..obs(seq, 1000, "Breaking news", 0.99)
        };
        let first = s.ingest(frame(1, 100)).unwrap().unwrap();
        let restarted = s.ingest(frame(2, 1)).unwrap().unwrap();
        assert!(restarted.callback > first.callback);
        assert!(matches!(s.ingest(frame(1, 101)), Err("staleSubtitle")));
        assert!(matches!(s.ingest(frame(2, 1)), Err("staleSubtitle")));
        assert!(s.ingest(frame(2, 2)).unwrap().is_none());
    }

    #[test]
    fn automatic_reading_submits_real_jobs_and_preserves_ambiguous_originals() {
        use super::super::Timeline;
        use serde_json::json;
        let binding = json!({"attempt":1,"session":4,"source_revision":10,"epoch":1,"track":3,"generation":1});
        for (text, source, expected) in [
            ("The train is on time.", "und", "en"),
            ("Welcome to the news.", "auto", "en"),
            ("Good morning everyone.", "", "en"),
            ("Guten Morgen", "und", "de"),
            ("Bonjour tout le monde", "und", "fr"),
            ("Buongiorno a tutti", "auto", "it"),
            ("Hola mundo", "auto", "es"),
            ("The train is on time.", "es", "es"),
            ("NASA 2026", "und", ""),
            ("Hello mundo", "und", ""),
        ] {
            let mut t = Timeline::default();
            let mut call = |mut event: serde_json::Value| {
                event["binding"] = binding.clone();
                t.apply(serde_json::from_value(event).unwrap()).unwrap()
            };
            call(json!({"action":"bind"}));
            call(
                json!({"action":"translate","generation":1,"target":"zh-Hans","layout":"translatedOnly","fallback":true}),
            );
            let frame = call(
                json!({"action":"ocr","sequence":1,"observed_us":10000,"text":text,"language":source}),
            );
            if expected.is_empty() {
                assert!(frame["translation_job"].is_null());
                assert_eq!(frame["rows"][0]["body"], text);
            } else {
                assert_eq!(frame["translation_job"]["source"], expected, "{text}");
                assert_eq!(frame["translation_job"]["text"], text);
            }
        }
    }

    #[test]
    fn companion_suppresses_spoken_overlap_and_keeps_unique_headlines() {
        let mut s = Stabilizer::default();
        let spoken = vec![normalize_for_match(
            "The central bank announced a rate cut today.",
        )];
        // Repeating spoken content is suppressed.
        assert!(
            s.ingest_with_filter(
                obs(1, 0, "The central bank announced a rate cut today", 0.96),
                &spoken
            )
            .unwrap()
            .is_none()
        );
        // Distinct screen headline passes through immediately on high confidence.
        let headline = s
            .ingest_with_filter(obs(2, 500, "BREAKING: GDP GROWS 3.2%", 0.96), &spoken)
            .unwrap()
            .unwrap();
        assert_eq!(
            headline.primary.as_ref().unwrap().text,
            "BREAKING: GDP GROWS 3.2%"
        );
    }
}
