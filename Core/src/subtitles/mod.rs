//! One serial, bounded subtitle timeline per runtime. No timers, audio or I/O.
//! The host samples the render clock again on each media-time wakeup.
pub(crate) mod hls;
mod ocr;
mod source;
mod speech;
mod startup;
pub(crate) mod text;
mod time;
mod translation;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::Arc;
use text::{Text, common_phrase};
use time::WebVtt;

const MAX_BYTES: usize = 4096;
const MAX_CUES: usize = 32;
// Buffered speech follows its audio onset. Live recognition receives a
// bounded reading window when admitted by the speech queue.
pub(super) const MAX_SPEECH_DISPLAY_US: i64 = 1_500_000;
const MIN_SPEECH_TAIL_US: i64 = 200_000;
const MAX_SPEECH_TAIL_US: i64 = 700_000;
// Allow natural live speech/translation arrival while still dropping stale cues
// that would feel noticeably out of sync with the speaker.
const MAX_START_LATE_US: i64 = 2_500_000;
const MIN_DISPLAY_WINDOW_US: i64 = 250_000;
// A reading interval, not preroll. Never move the first frame or the next onset.
const SHORT_REPLY_US: i64 = 750_000;
const RENDER_TICK_US: i64 = 33_000;
// Reveal ready timed preview speech/translation cues slightly before acoustic
// onset to offset wakeup jitter, UI frame latency, and eye-reading lead.
// Clamped so it never cuts into a preceding cue's display deadline.
const SPEECH_PRESENTATION_LEAD_US: i64 = 200_000;
// When live preview lead is shorter than ASR + translation latency, keep a
// late-arriving final cue readable until the next sentence takes over.
const MAX_EAGER_LATE_PAST_END_US: i64 = 2_500_000;
const LATE_SPEECH_MIN_HOLD_US: i64 = 3_000_000;
const LATE_SPEECH_MAX_TAIL_US: i64 = 3_500_000;

/// First presentation and reading duration are independent. A long sentence
/// or borrowed reading tail cannot move its latest acceptable first frame.
fn speech_start_deadline(start_us: i64) -> i64 {
    start_us.saturating_add(MAX_START_LATE_US)
}

// Drop noisy background ASR hallucinations in scripts unsupported by offline
// translation (e.g. Vietnamese diacritic clusters or Arabic) unless that
// language was explicitly requested.
fn has_unsupported_asr_script(text: &str, language: &str) -> bool {
    let lang = crate::language_tags::language_base(language);
    if matches!(lang, "vi" | "ar") {
        return false;
    }
    text.chars().any(|ch| {
        matches!(
            ch,
            '\u{0102}' | '\u{0103}' | '\u{0110}' | '\u{0111}'
                | '\u{01A0}' | '\u{01A1}' | '\u{01AF}' | '\u{01B0}'
                | '\u{1EA0}'..='\u{1EF9}'
                | '\u{0600}'..='\u{06FF}'
        )
    })
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
struct Binding {
    attempt: u64,
    session: u64,
    source_revision: u64,
    epoch: u64,
    track: u64,
    // Assigned in increasing order by the owner, never by async callbacks.
    generation: u64,
}

impl Binding {
    fn same_axis(self, other: Self) -> bool {
        self.attempt == other.attempt
            && self.session == other.session
            && self.epoch == other.epoch
            && self.track == other.track
    }
}

#[derive(Deserialize)]
pub(crate) struct Input {
    binding: Binding,
    #[serde(flatten)]
    event: Event,
}

impl Input {
    pub(crate) fn attempt(&self) -> u64 {
        self.binding.attempt
    }
    pub(crate) fn is_close(&self) -> bool {
        matches!(self.event, Event::Close)
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase")]
enum Event {
    Bind {
        #[serde(default)]
        continuous: bool,
    },
    Clock {
        sequence: u64,
        position_us: Option<i64>,
        running: bool,
        #[serde(default)]
        preroll: bool,
        #[serde(default)]
        calibrating: bool,
        startup_probe: Option<startup::Probe>,
    },
    Cue(Cue),
    Translate(translation::Config),
    Translated {
        #[serde(flatten)]
        reply: crate::translation::Reply,
        service_ms: Option<u32>,
    },
    TranslationLayout {
        generation: u64,
        layout: translation::Layout,
    },
    Speech(Cue),
    Ocr(ocr::Observation),
    OcrRefresh,
    OcrCompanion(ocr::Observation),
    Snapshot(source::Snapshot),
    Renditions {
        source: String,
    },
    Poll(hls::Poll),
    Close,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Stage {
    Track,
    Partial,
    Stable,
    Final,
}

#[derive(Deserialize)]
struct Cue {
    id: u64,
    revision: u64,
    stage: Stage,
    start_us: i64,
    end_us: i64,
    text: String,
    language: String,
    #[serde(default)]
    speaker: Option<u64>,
    #[serde(default)]
    pause_ms: u32,
    // Unrated (legacy) and A may contribute to subsequent captions.
    #[serde(default)]
    cue_grade: u8,
    #[serde(default)]
    continues: bool,
    #[serde(default)]
    semantic_hint: Option<String>,
    min_read_us: Option<i64>,
    #[serde(default)]
    readable_preview: bool,
    #[serde(default)]
    latest_start_us: Option<i64>,
    #[serde(skip)]
    speech_read_until: Option<i64>,
    // Presentation only. Keep the original acoustic end for alignment and joining.
    #[serde(skip)]
    buffered_read_until: Option<i64>,
    web_vtt: Option<WebVtt>,
}

#[derive(Serialize)]
struct Frame {
    id: u64,
    revision: u64,
    start_us: i64,
    end_us: i64,
    language: String,
    speaker: Option<u64>,
    stage: Stage,
    #[serde(skip)]
    isolated: bool,
    #[serde(skip)]
    continues: bool,
    #[serde(skip)]
    semantic_hint: Option<String>,
    #[serde(flatten)]
    text: Text,
}

struct Slot {
    latest: Cue,
    frame: Option<Arc<Frame>>,
    corrected: bool,
}

impl Cue {
    fn start_by(&self) -> Option<i64> {
        if self.stage == Stage::Track {
            return None;
        }
        self.latest_start_us.or_else(|| {
            self.speech_read_until
                .is_none()
                .then(|| speech_start_deadline(self.start_us))
        })
    }

    fn isolated(&self) -> bool {
        self.stage != Stage::Track && self.cue_grade > 1
    }

    fn reading_time(&self) -> i64 {
        self.min_read_us.unwrap_or(if self.stage == Stage::Track {
            0
        } else {
            250_000
        })
    }

    pub(super) fn reading_tail_us(&self) -> i64 {
        let chars = self.text.chars().filter(|c| !c.is_whitespace()).count() as i64;
        (150_000 + chars.saturating_mul(35_000)).clamp(MIN_SPEECH_TAIL_US, MAX_SPEECH_TAIL_US)
    }

    // Target comfortable reading duration (9 CJK chars/s, 20 Latin chars/s)
    // so fast-spoken clauses can borrow silence until the next displayable cue.
    fn min_readable_duration_us(&self) -> i64 {
        let mut us: i64 = 0;
        for c in self.text.chars() {
            if c.is_whitespace() {
                continue;
            }
            let cjk = matches!(
                c,
                '\u{3040}'..='\u{30ff}'
                    | '\u{3400}'..='\u{9fff}'
                    | '\u{ac00}'..='\u{d7af}'
                    | '\u{f900}'..='\u{faff}'
                    | '\u{20000}'..='\u{323af}'
            );
            us = us.saturating_add(if cjk { 111_000 } else { 50_000 });
        }
        us.clamp(SHORT_REPLY_US, 4_500_000)
    }

    fn deadline(&self) -> i64 {
        if let Some(until) = self.speech_read_until {
            return until;
        }
        if let Some(until) = self.buffered_read_until {
            return until;
        }
        if matches!(self.stage, Stage::Track | Stage::Final) {
            return self.end_us;
        }
        // Only unrevised drafts need a separate disposal deadline.
        self.end_us
            .saturating_add(self.reading_tail_us())
            .min(self.start_us.saturating_add(MAX_SPEECH_DISPLAY_US))
    }

    fn minimum_window(&self, now: i64) -> i64 {
        if self.stage == Stage::Track {
            self.reading_time()
        } else if self.buffered_read_until.is_some()
            && now.saturating_sub(self.start_us) <= RENDER_TICK_US
        {
            translation::FRAME_BUDGET_US
        } else if self.stage == Stage::Final && self.start_by().is_some() && now <= self.start_us {
            0
        } else {
            MIN_DISPLAY_WINDOW_US
        }
    }
}

#[derive(Default)]
pub(crate) struct Timeline {
    binding: Option<Binding>,
    generation: u64,
    clock_sequence: Option<u64>,
    source_sequence: Option<u64>,
    reader: Option<hls::Reader>,
    position: Option<i64>,
    running: bool,
    // Ordered by start PTS. A newer visible cue supersedes earlier cues permanently.
    slots: Vec<Slot>,
    speech: speech::Pending,
    ocr: ocr::Stabilizer,
    companion_ocr: ocr::Stabilizer,
    recent_spoken: std::collections::VecDeque<String>,
    translation: translation::Overlay,
    startup_progress: startup::Progress,
    last_startup_probe: Option<(i64, startup::Probe)>,
    retired: Option<Cue>,
    visible: Option<Arc<Frame>>,
    version: u64,
    next_us: Option<i64>,
    expired: u64,
    evicted: u64,
    unreadable: u64,
}

impl Timeline {
    pub(crate) fn apply(&mut self, input: Input) -> Result<Value, &'static str> {
        let mut output = self.process(input)?;
        if output.get("rows").is_some() {
            self.translation.tag(&mut output);
        }
        Ok(output)
    }

    fn process(&mut self, input: Input) -> Result<Value, &'static str> {
        let Input { binding, event } = input;
        let mut drops = speech::Drops::default();
        let fresh_clock = matches!(event, Event::Clock { .. });
        let prime_position = match &event {
            Event::Clock {
                running: false,
                preroll: true,
                position_us,
                ..
            } => *position_us,
            _ => None,
        };
        let calibrating = matches!(
            event,
            Event::Clock {
                running: false,
                preroll: true,
                calibrating: true,
                ..
            }
        );
        let mut startup_phase = None;
        let status = match event {
            Event::Bind { continuous } => {
                if binding.generation <= self.generation {
                    return Err("staleSubtitle");
                }
                if continuous {
                    if !self.binding.is_some_and(|b| b.same_axis(binding)) {
                        return Err("invalidContinuity");
                    }
                    self.speech = speech::Pending::default();
                    self.ocr = ocr::Stabilizer::default();
                    self.companion_ocr = ocr::Stabilizer::default();
                    self.recent_spoken.clear();
                    self.translation = translation::Overlay::default();
                    self.startup_progress = startup::Progress::default();
                    self.last_startup_probe = None;
                    self.reader = None;
                    self.clock_sequence = None;
                    self.source_sequence = None;
                    self.version += 1;
                } else {
                    self.clear();
                }
                self.binding = Some(binding);
                self.generation = binding.generation;
                "bound"
            }
            _ if self.binding != Some(binding) => return Err("staleSubtitle"),
            Event::Close => {
                self.clear();
                "closed"
            }
            Event::Translate(config) => {
                self.translation.configure(config)?;
                self.startup_progress = startup::Progress::default();
                self.last_startup_probe = None;
                if self.translation.eager() {
                    for slot in &self.slots {
                        if let Some(frame) = &slot.frame
                            && self
                                .position
                                .is_none_or(|now| slot.latest.start_by().is_none_or(|d| now <= d))
                        {
                            self.translation.enqueue_final(frame);
                        }
                    }
                }
                self.version += 1;
                "configured"
            }
            Event::TranslationLayout { generation, layout } => {
                self.translation.layout(generation, layout)?;
                self.version += 1;
                "layout"
            }
            Event::Translated { reply, service_ms } => {
                let (reason, warning, preroll_ready) =
                    self.translation
                        .receive(reply, &self.slots, self.position, service_ms)?;
                if let Some(ms) = service_ms {
                    self.translation.note_service(ms);
                }
                self.version += 1;
                let status = if reason.is_some() {
                    "rejected"
                } else {
                    "queued"
                };
                let mut output = json!({"status":status,"refresh_clock":true});
                if let Some(reason) = reason {
                    output["translation_rejection"] = json!(reason);
                }
                if let Some(warning) = warning {
                    output["translation_warning"] = json!(warning);
                }
                if preroll_ready {
                    output["translation_preroll_ready"] = json!(true);
                }
                if !self.running && self.translation.startup_ready(&self.slots) {
                    output["caption_start_ready"] = json!(true);
                }
                if !self.running
                    && self.translation.eager()
                    && let Some((origin, probe)) = self.last_startup_probe
                {
                    let mut preview = self.startup_progress.clone();
                    let phase = preview.assess(origin, probe, &self.slots, |frame| {
                        self.translation.startup_frame_state(frame)
                    });
                    if phase == startup::Phase::Ready {
                        output["caption_start_phase"] = json!(phase.code());
                        self.translation.tag(&mut output);
                    }
                }
                self.translation
                    .offer_eager(&self.slots, self.position, &mut output);
                if self.running
                    && let Some(wake) = self.translation.next_hold_deadline()
                {
                    let next = self.next_us.map_or(wake, |existing| existing.min(wake));
                    self.next_us = Some(next);
                    output["next_us"] = json!(next);
                }
                return Ok(output);
            }
            Event::Renditions { source }
                if self.reader.is_none()
                    && self.source_sequence.is_none()
                    && self.clock_sequence.is_none()
                    && self.speech.empty()
                    && self.slots.is_empty() =>
            {
                self.reader = Some(hls::Reader::new(&source, binding)?);
                "reading"
            }
            Event::Poll(p) => {
                return self
                    .reader
                    .as_mut()
                    .ok_or("invalidSubtitleMode")?
                    .poll(p, &mut self.translation);
            }
            Event::OcrCompanion(obs) => {
                let spoken: Vec<String> = self.recent_spoken.iter().cloned().collect();
                let Some(snapshot) = self.companion_ocr.ingest_with_filter(obs, &spoken)? else {
                    return Ok(json!({"version": self.version, "unchanged": true}));
                };
                self.version += 1;
                let (text, lang) = match snapshot.primary {
                    Some(t) => (Some(t.text), Some(t.language)),
                    None => (None, None),
                };
                return Ok(json!({
                    "version": self.version,
                    "companion_text": text,
                    "companion_language": lang,
                }));
            }
            Event::Renditions { .. } => return Err("invalidSubtitleMode"),
            _ if self.reader.is_some() => return Err("invalidSubtitleMode"),
            Event::Ocr(obs) => {
                if self.clock_sequence.is_some() || !self.speech.empty() || !self.slots.is_empty() {
                    return Err("invalidSubtitleMode");
                }
                let Some(snapshot) = self.ocr.ingest(obs)? else {
                    return Ok(json!({"version": self.version, "unchanged": true}));
                };
                self.version += 1;
                let rows = snapshot.rows(self.translation.enabled())?;
                let mut output = json!({"version": self.version});
                self.translation
                    .snapshot(&snapshot, rows, false, &mut output);
                return Ok(output);
            }
            Event::OcrRefresh => {
                if !self.ocr.active() {
                    return Ok(json!({"version": self.version, "unchanged": true}));
                }
                let snapshot = self.ocr.current_snapshot();
                self.version += 1;
                let rows = snapshot.rows(self.translation.enabled())?;
                let mut output = json!({"version": self.version});
                self.translation
                    .snapshot(&snapshot, rows, false, &mut output);
                return Ok(output);
            }
            Event::Snapshot(snapshot) => {
                if self.clock_sequence.is_some() || !self.speech.empty() || !self.slots.is_empty() {
                    return Err("invalidSubtitleMode");
                }
                if self.source_sequence.is_some_and(|n| n >= snapshot.sequence) {
                    return Err("staleSubtitle");
                }
                self.source_sequence = Some(snapshot.sequence);
                if let Some(primary) = &snapshot.primary {
                    self.record_spoken(&primary.text);
                }
                self.version += 1;
                let rows = snapshot.rows(self.translation.enabled())?;
                let mut output = json!({"version":self.version});
                self.translation
                    .snapshot(&snapshot, rows, false, &mut output);
                return Ok(output);
            }
            _ if self.source_sequence.is_some() => return Err("invalidSubtitleMode"),
            Event::Clock {
                sequence,
                position_us,
                running,
                preroll,
                calibrating: _,
                startup_probe,
            } => {
                if self.clock_sequence.is_some_and(|s| sequence <= s) {
                    return Err("staleClock");
                }
                self.clock_sequence = Some(sequence);
                if preroll && !running {
                    self.running = false;
                    if let (Some(origin), Some(probe)) = (position_us, startup_probe)
                        && self.translation.eager()
                    {
                        self.last_startup_probe = Some((origin, probe));
                        let elapsed_ms = probe.elapsed_ms;
                        let phase = self.startup_progress.assess(origin, probe, &self.slots, |frame| {
                            self.translation.startup_frame_state(frame)
                        });
                        startup_phase = Some((phase, phase.overdue(elapsed_ms)));
                    }
                    "priming"
                } else if position_us
                    .zip(self.position)
                    .is_some_and(|(new, old)| new < old)
                {
                    // A backwards jump needs an explicit new generation.
                    self.clear();
                    "rebind"
                } else {
                    self.position = position_us.or(self.position);
                    self.running = running && position_us.is_some();
                    if self.running {
                        self.last_startup_probe = None;
                    }
                    "clock"
                }
            }
            Event::Speech(cue) => {
                if has_unsupported_asr_script(&cue.text, &cue.language) {
                    "dropped"
                } else {
                    self.speech.push(cue)?
                }
            }
            Event::Cue(mut cue) => {
                if cue.web_vtt.is_none() && has_unsupported_asr_script(&cue.text, &cue.language) {
                    "dropped"
                } else {
                    let start = cue.start_us;
                    if cue.stage == Stage::Final {
                        // Use the final phrase's acoustic interval. A multi-phrase
                        // window's decode budget is not a later phrase's deadline.
                        let mut cap = speech_start_deadline(start);
                        if cue.readable_preview {
                            cap = cap.min(cue.end_us.saturating_add(500_000));
                        }
                        let latest = cue.latest_start_us.unwrap_or(cap).min(cap);
                        if latest < start {
                            return Err("invalidCue");
                        }
                        cue.latest_start_us = Some(latest);
                    }
                    let status = self.insert(cue, &mut drops)?;
                    if status == "ready"
                        && let Ok(i) = self
                            .slots
                            .binary_search_by_key(&start, |slot| slot.latest.start_us)
                        && let Some(frame) = &self.slots[i].frame
                    {
                        self.translation.enqueue_final(frame);
                        if !self.running
                            && self.translation.eager()
                            && let Some((origin, probe)) = self.last_startup_probe
                        {
                            let mut preview = self.startup_progress.clone();
                            let phase = preview.assess(
                                origin,
                                probe,
                                &self.slots,
                                |candidate| self.translation.startup_frame_state(candidate),
                            );
                            if phase == startup::Phase::Ready {
                                startup_phase = Some((phase, false));
                            }
                        }
                    }
                    status
                }
            }
        };
        // A draft can wake the host without replacing the current sentence.
        // Only a presentation boundary limits the translation reading budget.
        let mut visible_until = None;
        let mut translation_until = None;
        if self.running {
            self.present_speech(&mut drops);
            visible_until = self.advance(&mut drops, fresh_clock);
            if let Some(body) = self.visible.as_ref().map(|frame| frame.text.body.clone()) {
                self.record_spoken(&body);
            }
            translation_until = visible_until;
            if let Some(now) = self.position {
                if let Some(next) = self.speech.next_final() {
                    let handoff = next
                        .end_us
                        .max(self.speech_wakeup(now).unwrap_or(next.end_us));
                    translation_until = translation_until.map(|end| end.min(handoff));
                }
                if let Some(next) = self.speech_wakeup(now) {
                    self.next_us = Some(self.next_us.map_or(next, |wake| next.min(wake)));
                }
            }
        } else {
            self.next_us = None;
        }
        let mut output = json!({
            "binding": self.binding, "status": status, "version": self.version,
            "rows": self.visible.as_ref().map(|f| source::prepared_line(&f.text)).into_iter().collect::<Vec<_>>(),
            "speech_end_us": self.visible.as_ref().filter(|f| f.stage != Stage::Track).map(|f| f.end_us),
            "visible": self.visible, "next_us": self.next_us,
            "expired": self.expired, "unreadable": self.unreadable, "evicted":self.evicted
        });
        drops.attach(&mut output);
        if let Some((phase, overdue)) = startup_phase {
            output["caption_start_phase"] = json!(phase.code());
            if overdue {
                output["caption_start_timed_out"] = json!(true);
            }
        }
        if !self.running && self.translation.startup_ready(&self.slots) {
            output["caption_start_ready"] = json!(true);
        }
        if let Some(frame) = &self.visible
            && frame.stage != Stage::Track
            && let Some(slot) = self.slots.iter().find(|s| s.latest.id == frame.id)
        {
            output["speech_natural_until_us"] = json!(slot.latest.deadline());
            if let Some(start_by) = slot.latest.start_by() {
                output["speech_start_us"] = json!(frame.start_us);
                output["speech_start_by_us"] = json!(start_by);
                output["speech_visible_until_us"] = json!(visible_until);
            }
        }
        if self.running
            && let Some(frame) = &self.visible
            && (frame.stage != Stage::Track || self.translation.enabled())
        {
            let presentation_us = self
                .slots
                .iter()
                .position(|s| s.latest.id == frame.id)
                .map_or(frame.start_us, |i| self.reveal_us(i));
            output["caption_presentation_us"] = json!(presentation_us);
        }
        if !self.running && self.translation.enabled() {
            output["rows"] = json!([]);
            if let Some(position) = prime_position.filter(|position| *position >= 0) {
                self.translation
                    .prime(&self.slots, position, calibrating, &mut output);
            }
        } else if self.running
            && self.translation.project(
                self.visible.as_deref(),
                &self.slots,
                translation_until
                    .zip(self.position)
                    .map_or(0, |(end, now)| end.saturating_sub(now)),
                self.position,
                fresh_clock,
                &mut output,
            )
        {
            self.version += 1;
            output["version"] = json!(self.version);
        }
        self.translation
            .offer_eager(&self.slots, self.position, &mut output);
        if self.running
            && let Some(wake) = self.translation.next_hold_deadline()
        {
            let next = self.next_us.map_or(wake, |existing| existing.min(wake));
            self.next_us = Some(next);
            output["next_us"] = json!(next);
        }
        Ok(output)
    }

    fn clear(&mut self) {
        *self = Self {
            generation: self.generation,
            version: self.version + 1,
            ..Self::default()
        };
    }

    fn record_spoken(&mut self, raw: &str) {
        let norm = ocr::normalize_for_match(raw);
        if norm.is_empty() || self.recent_spoken.back().is_some_and(|last| last == &norm) {
            return;
        }
        if self.recent_spoken.len() >= 8 {
            self.recent_spoken.pop_front();
        }
        self.recent_spoken.push_back(norm);
    }

    fn insert(
        &mut self,
        mut cue: Cue,
        drops: &mut speech::Drops,
    ) -> Result<&'static str, &'static str> {
        if cue.text.len() > MAX_BYTES
            || cue.language.is_empty()
            || cue.language.len() > 64
            || cue.start_us >= cue.end_us
            || cue.min_read_us.is_some_and(|duration| duration < 0)
        {
            return Err("invalidCue");
        }
        if let Some(map) = cue.web_vtt.take() {
            if cue.stage != Stage::Track {
                return Err("invalidCue");
            }
            (cue.start_us, cue.end_us) =
                map.interval(cue.start_us, cue.end_us).ok_or("invalidCue")?;
        }
        let start = cue.start_us;
        if cue.stage == Stage::Final
            && let Some(limit) = cue.start_by()
            && self.position.is_some_and(|now| now > limit)
            && !self.visible.as_ref().is_some_and(|f| f.id == cue.id)
        {
            self.unreadable += 1;
            drops.record(&cue, self.position, limit, "late_start");
            return Ok("unreadable");
        }
        // A final from preview ASR can arrive just before its acoustic end.
        // Budget from availability, preserving timestamps and successor priority.
        if cue.readable_preview
            && cue.stage == Stage::Final
            && !self.translation.enabled()
            && cue.speech_read_until.is_none()
        {
            let now = self.position.unwrap_or(start).max(start);
            if now <= cue.end_us.saturating_add(500_000) {
                let dwell = cue.min_readable_duration_us().max(1_200_000);
                let until = now
                    .saturating_add(dwell)
                    .min(cue.end_us.saturating_add(2_000_000));
                if until > cue.end_us {
                    cue.buffered_read_until = Some(until);
                }
            }
        }
        if self.translation.eager()
            && cue.stage == Stage::Final
            && cue.speech_read_until.is_none()
            && let Some(now) = self.position
            && now > start
            && now <= cue.end_us.saturating_add(MAX_EAGER_LATE_PAST_END_US)
        {
            cue.speech_read_until = Some(
                cue.end_us
                    .max(now.saturating_add(LATE_SPEECH_MIN_HOLD_US))
                    .min(cue.end_us.saturating_add(LATE_SPEECH_MAX_TAIL_US)),
            );
        }
        // A window split or fast-spoken sentence can leave less acoustic time
        // than comfortable reading speed (9 CJK/s, 20 Latin/s). Borrow up to
        // 2.0 s of trailing silence, subject to an actual handoff.
        if self.translation.eager() && cue.stage == Stage::Final && cue.speech_read_until.is_none()
        {
            let desired_end = start
                .saturating_add(cue.min_readable_duration_us())
                .min(cue.end_us.saturating_add(2_000_000));
            if desired_end > cue.end_us {
                cue.buffered_read_until = Some(desired_end);
            }
        }
        let deadline = cue.deadline();
        // Under load a partial can expire before the next inference. Only
        // its own newer final, covering more audio, can pass that boundary.
        if self.retired.as_ref().is_some_and(|old| {
            start < old.start_us
                || start == old.start_us
                    && !(old.stage == Stage::Partial
                        && cue.stage == Stage::Final
                        && old.id == cue.id
                        && old.language == cue.language
                        && old.speaker == cue.speaker
                        && old.revision < cue.revision
                        && old.end_us < cue.end_us)
        }) || self.visible.as_ref().is_some_and(|f| start < f.start_us)
            || self.position.is_some_and(|now| deadline <= now)
        {
            self.expired += 1;
            drops.record(&cue, self.position, deadline, "expired");
            return Ok("expired");
        }
        let index = self.slots.partition_point(|s| s.latest.start_us < start);
        let old = self.slots.get(index).filter(|s| s.latest.start_us == start);
        if let Some(slot) = old {
            let prev = &slot.latest;
            if prev.id != cue.id {
                if prev.stage == Stage::Track
                    && cue.stage == Stage::Track
                    && prev.text == cue.text
                    && prev.end_us == cue.end_us
                    && prev.speaker == cue.speaker
                    && prev.language == cue.language
                {
                    return Ok("duplicate");
                }
                return Err("overlappingCue");
            }
            if prev.revision >= cue.revision {
                return Ok("superseded");
            }
            if prev.language != cue.language
                || prev.speaker != cue.speaker
                || (prev.stage == Stage::Track) != (cue.stage == Stage::Track)
                || prev.stage == Stage::Final && cue.stage != Stage::Final
                || cue.stage == Stage::Partial && cue.end_us < prev.end_us
            {
                return Err("invalidRevision");
            }
        } else if self.slots.iter().any(|s| s.latest.id == cue.id) {
            return Err("invalidRevision");
        }

        let body = if cue.stage == Stage::Partial {
            old.map_or("", |s| {
                common_phrase(
                    &s.latest.text,
                    &cue.text,
                    cue.pause_ms,
                    cue.end_us.saturating_sub(start),
                )
            })
        } else if cue.stage == Stage::Final && cue.continues {
            text::without_forced_stop(&cue.text)
        } else {
            cue.text.as_str()
        };
        let previous = old.and_then(|s| s.frame.clone());
        let mut corrected = old.is_some_and(|s| s.corrected);
        let frame = if body.is_empty() && cue.stage == Stage::Partial {
            previous
        } else {
            // A partial can reach this branch only through common_phrase.
            // Publish that stable prefix, keeping the full draft private for
            // the next revision and never sending the unstable tail.
            let stage = match cue.stage {
                Stage::Partial => Stage::Stable,
                stage => stage,
            };
            let text = Text::prepare(body).ok_or("invalidSubtitleText")?;
            if let Some(prior) = &previous {
                if text.body == prior.text.body
                    && cue.end_us == prior.end_us
                    && stage == prior.stage
                    && cue.isolated() == prior.isolated
                    && cue.continues == prior.continues
                {
                    self.slots[index].latest = cue;
                    return Ok("duplicate");
                }
                let rewriting = text.body != prior.text.body
                    && (matches!(prior.stage, Stage::Track | Stage::Final)
                        || !text.body.starts_with(&prior.text.body));
                if text.body != prior.text.body
                    && self.visible.as_ref().is_some_and(|f| f.id == cue.id)
                {
                    if rewriting && (corrected || !matches!(cue.stage, Stage::Final | Stage::Track))
                    {
                        self.slots[index].latest.revision = cue.revision;
                        return Ok("locked");
                    }
                    let until = self.slots[index + 1..]
                        .iter()
                        .find(|s| s.frame.is_some())
                        .map_or(deadline, |s| deadline.min(s.latest.start_us));
                    if self
                        .position
                        .is_some_and(|now| until.saturating_sub(now) < cue.reading_time())
                    {
                        self.slots[index].latest.revision = cue.revision;
                        self.unreadable += 1;
                        drops.record(&cue, self.position, until, "unreadable");
                        return Ok("unreadable");
                    }
                    corrected |= rewriting;
                }
            }
            Some(Arc::new(Frame {
                id: cue.id,
                revision: cue.revision,
                start_us: start,
                end_us: cue.end_us,
                language: cue.language.clone(),
                speaker: cue.speaker,
                stage,
                isolated: cue.isolated(),
                continues: cue.continues,
                semantic_hint: cue.semantic_hint.clone(),
                text,
            }))
        };
        let status = if frame.is_some() { "ready" } else { "pending" };
        let slot = Slot {
            latest: cue,
            frame,
            corrected,
        };
        if old.is_some() {
            self.slots[index] = slot;
        } else {
            if self.slots.len() == MAX_CUES {
                if index == MAX_CUES {
                    return Err("subtitleQueueFull");
                }
                if let Some(old) = self.slots.pop() {
                    drops.record(&old.latest, self.position, old.latest.deadline(), "evicted");
                }
                self.evicted += 1;
            }
            self.slots.insert(index, slot);
        }
        Ok(status)
    }

    fn reveal_us(&self, index: usize) -> i64 {
        let slot = &self.slots[index];
        let start = slot.latest.start_us;
        if !slot.latest.readable_preview
            || slot.latest.stage != Stage::Final
            || slot.latest.start_by().is_none()
        {
            return start;
        }
        let early = start.saturating_sub(SPEECH_PRESENTATION_LEAD_US).max(0);
        let prev_end = if index > 0 {
            Some(self.slots[index - 1].latest.deadline())
        } else if let Some(v) = &self.visible
            && v.id != slot.latest.id
        {
            Some(v.end_us)
        } else {
            self.retired.as_ref().map(Cue::deadline)
        };
        match prev_end {
            Some(end) => early.max(end.min(start)),
            None => early,
        }
    }

    fn advance(&mut self, drops: &mut speech::Drops, fresh_clock: bool) -> Option<i64> {
        let now = self.position?;
        let mut visible_until = None;
        // An expired successor must never evict a still-readable predecessor.
        // The deadline only guards the first frame, not an ongoing display.
        let shown = self.visible.as_deref();
        let ready = |s: &Slot| {
            s.frame.as_deref().is_some_and(|frame| {
                shown.is_some_and(|f| f.id == frame.id) || self.translation.can_present(frame)
            })
        };
        let successor = (0..self.slots.len())
            .find_map(|i| {
                let reveal = self.reveal_us(i);
                (reveal > now && ready(&self.slots[i])).then_some(reveal)
            });
        let unreadable = &mut self.unreadable;
        let expired = &mut self.expired;
        self.slots.retain(|s| {
            let cue = &s.latest;
            if cue.stage != Stage::Final
                || cue.start_us > now
                || shown.is_some_and(|f| f.id == cue.id)
            {
                return true;
            }
            let Some(limit) = cue.start_by() else {
                return true;
            };
            let end = cue.deadline();
            let until = successor.map_or(end, |next| next.min(end));
            if now > limit {
                *unreadable += 1;
                drops.record(cue, Some(now), limit, "late_start");
            } else if end <= now {
                *expired += 1;
                drops.record(cue, Some(now), end, "expired");
            } else if ready(s) && until.saturating_sub(now) < cue.minimum_window(now) {
                *unreadable += 1;
                drops.record(cue, Some(now), until, "unreadable");
            } else {
                return true;
            }
            false
        });
        // Worker callbacks can carry the previous poll's clock. Never retire
        // the displayed line on that clock while a new timed final is arriving.
        let publishable = |s: &Slot| {
            ready(s)
                && (fresh_clock
                    || s.latest.stage != Stage::Final
                    || s.latest.start_by().is_none()
                    || shown.is_some_and(|f| f.id == s.latest.id))
        };
        // Only a publishable successor can cut short the reading interval.
        // Unstable tails have their own disposal deadline, never a display start.
        let published = (0..self.slots.len())
            .rposition(|i| self.reveal_us(i) <= now && publishable(&self.slots[i]));
        let current = published
            .filter(|&i| self.slots[i].latest.deadline() > now)
            .or_else(|| {
                (0..self.slots.len()).rposition(|i| {
                    let s = &self.slots[i];
                    self.reveal_us(i) <= now && (publishable(s) || s.latest.deadline() <= now)
                })
            });
        let mut visible = None;
        let mut retire = 0;
        if let Some(i) = current {
            let slot = &self.slots[i];
            let end = slot.latest.deadline();
            let until = successor.map_or(end, |next| next.min(end));
            let shown = self
                .visible
                .as_ref()
                .is_some_and(|f| f.id == slot.latest.id);
            let min_window = slot.latest.minimum_window(now);
            let late = slot.latest.start_by().is_some_and(|d| now > d);
            if until <= now || !shown && (until.saturating_sub(now) < min_window || late) {
                retire = i + 1;
                if !shown && until > now {
                    self.unreadable += 1;
                    drops.record(
                        &slot.latest,
                        Some(now),
                        until,
                        if late { "late_start" } else { "unreadable" },
                    );
                }
            } else {
                retire = i;
                visible = slot.frame.clone();
                visible_until = Some(until);
            }
        }
        if retire > 0 {
            for (index, mut old) in self.slots.drain(..retire).enumerate() {
                if !self.visible.as_ref().is_some_and(|f| f.id == old.latest.id) {
                    let deadline = old.latest.deadline();
                    if deadline <= now {
                        self.expired += 1;
                        drops.record(&old.latest, Some(now), deadline, "expired");
                    } else if Some(index) != current {
                        drops.record(&old.latest, Some(now), deadline, "superseded");
                    }
                }
                old.latest.text = String::new();
                self.retired = Some(old.latest);
            }
        }
        if match (&self.visible, &visible) {
            (Some(a), Some(b)) => !Arc::ptr_eq(a, b),
            (None, None) => false,
            _ => true,
        } {
            self.version += 1;
        }
        let wake = (0..self.slots.len())
            .filter(|&i| visible.is_none() || self.slots[i].frame.is_some())
            .map(|i| {
                let s = &self.slots[i];
                let reveal = self.reveal_us(i);
                if s.frame.is_some() && reveal > now {
                    reveal
                } else {
                    s.latest.deadline()
                }
            })
            .filter(|&wake| wake > now)
            .chain(visible_until)
            .min();
        self.visible = visible;
        self.next_us = wake;
        visible_until
    }
}

#[cfg(test)]
mod tests;
