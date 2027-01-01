//! A buffered second cue can complete an unfinished first clause. Never wait
//! for a successor, change a visible cue or send extra text to a cloud backend.
use super::Rejection;
use super::{Frame, Identity, Job, Overlay, Reply, Slot, Stage, Text, language_code};
use unicode_segmentation::UnicodeSegmentation;

pub(super) struct Pair {
    first: Identity,
    fallback: Job,
    fallback_first: Option<Job>,
}

impl Pair {
    pub(super) fn pre_merged(first: Identity, fallback_first: Job, fallback: Job) -> Self {
        Self {
            first,
            fallback,
            fallback_first: Some(fallback_first),
        }
    }

    pub(super) fn first_onset(&self) -> Option<i64> {
        match self.first {
            Identity::Cue(_, _, onset) => Some(onset),
            _ => None,
        }
    }
}

fn key(f: &Frame) -> Identity {
    Identity::Cue(f.id, f.revision, f.start_us)
}

fn adjacent<'a>(
    slots: &'a [Slot],
    left: &Identity,
    right: &Identity,
) -> Option<(&'a Frame, &'a Frame, u32)> {
    slots.windows(2).find_map(|w| {
        let a = w[0].frame.as_deref()?;
        let b = w[1].frame.as_deref()?;
        (key(a) == *left
            && key(b) == *right
            && !a.isolated
            && !b.isolated
            && w[0].latest.pause_ms < 800
            && w.iter().all(|s| s.latest.speech_read_until.is_none()))
        .then_some((a, b, w[0].latest.pause_ms))
    })
}

fn infer_join_language(tag: &str, x: &str, y: &str) -> String {
    let code = language_code(tag);
    if !code.is_empty() && code != "auto" && code != "und" {
        return code;
    }
    let combined = x.chars().chain(y.chars());
    let mut has_han = false;
    let mut has_latin = false;
    for ch in combined {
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
        "en".to_owned()
    } else {
        code
    }
}

fn combine(a: &Frame, b: &Frame, pause_ms: u32) -> Option<String> {
    let gap_us = b.start_us.saturating_sub(a.end_us);
    if a.stage != Stage::Final
        || b.stage != Stage::Final
        || b.continues
        || a.speaker != b.speaker
        || a.language != b.language
        || !(-50_000..=1_100_000).contains(&gap_us)
        || b.end_us.saturating_sub(a.start_us) > 5_500_000
        || b.start_us.saturating_sub(a.start_us) > 2_500_000
        || a.end_us.saturating_sub(a.start_us) < 150_000
        || b.end_us.saturating_sub(b.start_us) < 150_000
    {
        return None;
    }
    let p = &*crate::subtitles::text::PUNCT;
    let x = a.text.body.trim();
    let y = b.text.body.trim();
    let b_dur = b.end_us.saturating_sub(b.start_us);
    let y_short_text = y.split_whitespace().count() <= 3 || y.chars().count() <= 6;
    let forced_short_tail = a.continues
        && !b.continues
        && pause_ms < 400
        && gap_us <= 400_000
        && (b_dur <= 1_400_000 || (b_dur <= 2_500_000 && y_short_text));
    if x.ends_with(|c: char| p.join_end_stops.contains(c))
        || x.ends_with("...")
        || x.ends_with(y)
        || y.starts_with(x)
        || (!forced_short_tail && x.contains(|c: char| p.join_inner_stops.contains(c)))
        || y.contains(". ")
        || y.contains(p.join_ja_period_space.as_str())
    {
        return None;
    }
    let join_lang = infer_join_language(&a.language, x, y);
    match join_lang.as_str() {
        lang @ ("en" | "es" | "fr" | "de" | "it") => {
            let first = y.split_whitespace().next()?;
            let last = x.split_whitespace().last()?;
            let first_lower = first.to_lowercase();
            let last_lower = last.trim_end_matches([',', '.']).to_lowercase();
            let y_words = y.split_whitespace().count();
            let starts_lower = first.chars().next().is_some_and(char::is_lowercase);
            let short_tail_ok = forced_short_tail && y_words <= 4 && (starts_lower || y_words <= 3);
            if (!starts_lower && !short_tail_ok)
                || last_lower == first_lower
                || x.split_whitespace().count() < 2
                || x.len() + y.len() > if short_tail_ok { 180 } else { 160 }
                || (!short_tail_ok && x.contains(". "))
                || y_words < 1
            {
                return None;
            }
            // Never drop a period for two independent sentences. A lower
            // case prepositional phrase is a narrow exception at a soft stop.
            // On a mid-clause window cut (no trailing period, brief/no pause,
            // lowercase continuation), allow joining even after content words.
            let dependent = p
                .join_euro_dependent
                .get(lang)
                .is_some_and(|list| list.iter().any(|w| w == &first_lower));
            let unfinished = p
                .join_euro_unfinished
                .get(lang)
                .is_some_and(|list| list.iter().any(|w| w == &last_lower));
            let mid_clause_cut = !x.ends_with('.')
                && pause_ms < 400
                && b.start_us.saturating_sub(a.end_us) <= 400_000;
            if !dependent && !unfinished && !mid_clause_cut && !short_tail_ok {
                return None;
            }
            Some(format!("{} {}", x.strip_suffix('.').unwrap_or(x), y))
        }
        "ja" => {
            let x_len = x.chars().count();
            let y_len = y.chars().count();
            let short_tail_ok = forced_short_tail && x_len >= 4 && (1..=6).contains(&y_len);
            if x_len + y_len > 36 || x.chars().last() == y.chars().next() {
                return None;
            }
            if !short_tail_ok
                && (x_len < 5
                    || y_len < 4
                    || x_len + y_len > 34
                    || !p
                        .join_ja_suffixes
                        .iter()
                        .any(|suffix| x.ends_with(suffix.as_str()))
                    || !p.join_ja_endings.iter().any(|s| {
                        y.trim_end_matches(p.join_ja_period.as_str())
                            .ends_with(s.as_str())
                    }))
            {
                return None;
            }
            Some(format!("{x}{y}"))
        }
        "ko" => {
            let x_len = x.chars().count();
            let y_len = y.chars().count();
            let short_tail_ok = forced_short_tail && x_len >= 4 && (1..=8).contains(&y_len);
            if x_len + y_len > 84 || x.split_whitespace().last() == y.split_whitespace().next() {
                return None;
            }
            if !short_tail_ok
                && (x_len < 4
                    || y_len < 3
                    || x_len + y_len > 80
                    || !p
                        .join_ko_suffixes
                        .iter()
                        .any(|suffix| x.ends_with(suffix.as_str()))
                    || !p
                        .join_ko_endings
                        .iter()
                        .any(|s| y.trim_end_matches(['.', '?', '!']).ends_with(s.as_str())))
            {
                return None;
            }
            Some(format!("{x} {y}"))
        }
        "zh" => {
            let x_len = x.chars().count();
            let y_len = y.chars().count();
            let short_tail_ok = forced_short_tail && x_len >= 4 && (1..=6).contains(&y_len);
            if x_len + y_len > 64 || x.chars().last() == y.chars().next() {
                return None;
            }
            if !short_tail_ok
                && (x_len < 4
                    || y_len < 3
                    || x_len + y_len > 60
                    || !p
                        .join_zh_suffixes
                        .iter()
                        .any(|suffix| x.ends_with(suffix.as_str())))
            {
                return None;
            }
            Some(format!("{x}{y}"))
        }
        _ => None,
    }
}

// Use the existing protected phrase boundaries. If the translation is a
// single compact clause without a safe cut, only a continuous interval may
// hold the same row through both adjacent cues.
fn partition(text: Text, a: &Frame, b: &Frame, pre_merged: bool) -> Option<(Text, Text)> {
    let n = text.body.graphemes(true).count();
    let b_dur = b.end_us.saturating_sub(b.start_us);
    let gap_us = b.start_us.saturating_sub(a.end_us);
    let short_tail = a.continues
        && !b.continues
        && (-50_000..=150_000).contains(&gap_us)
        && (b_dur <= 1_400_000
            || (b_dur <= 2_500_000
                && (b.text.body.split_whitespace().count() <= 3
                    || b.text.body.chars().count() <= 6)));
    let span_ok = pre_merged && (-50_000..=850_000).contains(&gap_us);
    let max_len = if short_tail || span_ok { 96 } else { 84 };
    if !(2..=max_len).contains(&n) {
        return None;
    }
    if !short_tail && !span_ok && n < 3 {
        return None;
    }
    let ideal = n * (a.end_us - a.start_us) as usize / (b.end_us - a.start_us) as usize;
    let split = text
        .phrases
        .iter()
        .copied()
        .filter(|&p| p >= 3 && n - p >= 3 && p.abs_diff(ideal) <= n / 4)
        .min_by_key(|&p| p.abs_diff(ideal));
    if let Some(p) = split {
        let (byte, _) = text.body.grapheme_indices(true).nth(p)?;
        let (l, r) = text.body.split_at(byte);
        return Some((Text::prepare(l)?, Text::prepare(r)?));
    }
    if (a.end_us.abs_diff(b.start_us) <= 50_000 && n <= 26)
        || ((short_tail || span_ok) && n <= 84)
        || (gap_us <= 1_200_000 && n <= 64)
    {
        return Some((Text::prepare(&text.body)?, text));
    }
    None
}

impl Overlay {
    // An admitted reply belongs to this generation. A new configuration
    // resets the history. No extra wait or probe requests are scheduled.
    pub(in crate::subtitles) fn note_service(&mut self, ms: u32) {
        if self.service_ms.len() == 8 {
            self.service_ms.pop_front();
        }
        self.service_ms.push_back(ms);
    }

    pub(super) fn join_budget(&self) -> Option<i64> {
        if self.service_ms.len() < 4 {
            return None;
        }
        let mut costs: Vec<_> = self.service_ms.iter().copied().collect();
        costs.sort_unstable();
        let p90 = i64::from(costs[(9 * costs.len() - 1) / 10]) * 1000;
        Some((p90 + 40_000).max(1_500_000))
    }

    pub(super) fn try_join(&mut self, i: usize, slots: &[Slot], now: Option<i64>) {
        let Some(cfg) = &self.config else { return };
        if !cfg.joined_speech
            || i == 0
            || i + 1 != self.ahead.len()
            || !cfg
                .target
                .as_deref()
                .is_some_and(|t| matches!(language_code(t).as_str(), "zh" | "en"))
        {
            return;
        }
        let (left, first) = &self.ahead[i - 1];
        let (right, _) = &self.ahead[i];
        if first.pending.is_some() || first.paired {
            return;
        }
        let Some((a, b, pause_ms)) = adjacent(slots, left, right) else {
            return;
        };
        let budget = self.join_budget();
        if now.is_none_or(|t| a.start_us.saturating_sub(t) < budget.unwrap_or(1_500_000)) {
            return;
        }
        let Some(text) = combine(a, b, pause_ms) else {
            return;
        };
        let Some(fallback_id) = self.ticket.checked_add(1) else {
            return;
        };
        let target = cfg.target.as_deref().unwrap();
        let Ok(request) = Job::new(cfg.generation, self.ticket, &a.language, target, &text) else {
            return;
        };
        let Ok(fallback) = Job::new(
            cfg.generation,
            fallback_id,
            &b.language,
            target,
            &b.text.body,
        ) else {
            return;
        };
        // Reserve the next ID now; Android only admits increasing tickets.
        self.ticket = fallback_id;
        let second = &mut self.ahead[i].1;
        second.pending = Some(request);
        second.joined = Some(Pair {
            first: key(a),
            fallback,
            fallback_first: None,
        });
    }

    pub(super) fn finish_join(
        &mut self,
        i: usize,
        pair: Pair,
        reply: Reply,
        slots: &[Slot],
        now: Option<i64>,
    ) -> Result<Option<Rejection>, &'static str> {
        let ticket = reply.ticket;
        let work = &mut self.ahead[i].1;
        let (mut rejection, _) = work.receive(reply)?;
        let text = work.staged.take();
        let pre_merged = pair.fallback_first.is_some();
        let split = text.and_then(|(_, text)| {
            rejection = Some(Rejection::JoinExpired);
            let (a, b, _) = adjacent(slots, &pair.first, &self.ahead[i].0)?;
            if now? >= a.start_us || i == 0 || self.ahead[i - 1].0 != pair.first {
                return None;
            }
            rejection = Some(Rejection::JoinPartition);
            partition(text, a, b, pre_merged)
        });
        if let Some((left, right)) = split {
            self.ahead[i - 1].1.staged = Some((ticket, left));
            self.ahead[i].1.staged = Some((ticket, right));
            self.ahead[i].1.paired = true;
            return Ok(None);
        }
        let first_onset = pair.first_onset();
        if let Some(mut fallback_first) = pair.fallback_first
            && i > 0
            && self.ahead[i - 1].0 == pair.first
            && first_onset.is_none_or(|onset| now.is_none_or(|t| t < onset))
        {
            if let Some(next_id) = self.ticket.checked_add(1) {
                self.ticket = next_id;
                fallback_first.ticket = next_id;
            }
            self.ahead[i - 1].1.pending = Some(fallback_first);
            self.ahead[i - 1].1.offered = false;
        }
        // First remains staged (or already visible). Recover only the right
        // half and never offer a second speculative request for this cue.
        // Assign a fresh monotonic ticket so clients never skip retries behind
        // newer dispatched tickets.
        let mut fallback = pair.fallback;
        if let Some(next_id) = self.ticket.checked_add(1) {
            self.ticket = next_id;
            fallback.ticket = next_id;
        }
        self.ahead[i].1.pending = Some(fallback);
        Ok(rejection)
    }
}
