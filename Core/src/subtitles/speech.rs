// Only timed recognition updates pass through this gate. A decoder may be
// several seconds ahead of the presentation clock, including during a hold.
use super::{Cue, MAX_BYTES, MAX_CUES, MAX_SPEECH_DISPLAY_US, Stage, Timeline, text};
use serde_json::{Value, json};
use std::collections::VecDeque;

const MAX_LIVE_SPEECH_LAG_US: i64 = 1_500_000;
const CATCH_UP_MIN_US: i64 = 400_000;
const LIVE_MIN_US: i64 = 650_000;

// Local to one request, bounded by the live and buffered queues. Most clocks
// have nothing to report and do not allocate or serialize an extra field.
#[derive(Default)]
pub(super) struct Drops(Vec<Value>);

impl Drops {
    pub(super) fn record(&mut self, cue: &Cue, now: Option<i64>, deadline: i64, reason: &str) {
        if cue.stage == Stage::Final {
            self.0.push(json!({
                "cue_id": cue.id, "cue_revision": cue.revision,
                "start_us": cue.start_us, "end_us": cue.end_us,
                "clock_us": now, "deadline_us": deadline, "reason": reason,
            }));
        }
    }

    pub(super) fn attach(self, output: &mut Value) {
        if !self.0.is_empty() {
            output["speech_drops"] = Value::Array(self.0);
        }
    }
}

#[derive(Default)]
pub(super) struct Pending {
    queue: VecDeque<Cue>,
    last: Option<(i64, i64, String, String)>,
    // Only an already overdue burst needs pacing between successive finals.
    hold: Option<(u64, i64, bool)>,
}

impl Pending {
    pub fn empty(&self) -> bool {
        self.queue.is_empty()
    }

    pub fn push(&mut self, cue: Cue) -> Result<&'static str, &'static str> {
        if !matches!(cue.stage, Stage::Partial | Stage::Final)
            || cue.web_vtt.is_some()
            || cue.start_us < 0
            || cue.end_us <= cue.start_us
            || cue.text.len() > MAX_BYTES
            || cue.language.is_empty()
            || cue.language.len() > 64
        {
            return Err("invalidCue");
        }
        if self.queue.len() >= MAX_CUES {
            return Err("subtitleQueueFull");
        }
        let index = self.queue.partition_point(|c| c.start_us <= cue.start_us);
        self.queue.insert(index, cue);
        Ok("queued")
    }

    pub fn next_final(&self) -> Option<&Cue> {
        self.queue.iter().find(|c| c.stage == Stage::Final)
    }
}

impl Timeline {
    pub(super) fn speech_wakeup(&self, now: i64) -> Option<i64> {
        let cue = self.speech.queue.front()?;
        let hold = self
            .speech
            .hold
            .filter(|&(id, until, burst)| {
                id != cue.id && until > now && (burst || cue.stage != Stage::Final)
            })
            .map_or(cue.end_us, |(_, until, _)| until);
        // A live decoder may read ahead of playback. Wait until the audio
        // covered by the hypothesis has reached the render clock.
        Some(cue.end_us.max(hold))
    }

    pub(super) fn present_speech(&mut self, drops: &mut Drops) {
        let Some(now) = self.position else { return };
        while self.speech_wakeup(now).is_some_and(|start| start <= now) {
            let mut cue = self.speech.queue.pop_front().unwrap();
            if now.saturating_sub(cue.end_us) > MAX_LIVE_SPEECH_LAG_US {
                self.expired += 1;
                drops.record(
                    &cue,
                    Some(now),
                    cue.end_us.saturating_add(MAX_LIVE_SPEECH_LAG_US),
                    "expired",
                );
                continue;
            }
            let next = self.speech.queue.front();
            // A recognizer window can repeat trailing words. If playback has
            // already reached the end of the replacement, keep the earlier
            // text for trimming without briefly showing the older window.
            if cue.stage == Stage::Final
                && !cue.isolated()
                && now.saturating_sub(cue.end_us) > 900_000
                && next.is_some_and(|next| {
                    next.stage == Stage::Final
                        && !next.isolated()
                        && next.language == cue.language
                        && cue.start_us < next.start_us
                        && next.start_us < cue.end_us
                        && cue.end_us - next.start_us <= 800_000
                        && next.end_us <= now
                        && text::without_overlap(&cue.text, &next.text) != next.text
                })
            {
                drops.record(&cue, Some(now), cue.end_us, "superseded");
                self.speech.last = Some((cue.start_us, cue.end_us, cue.language, cue.text));
                continue;
            }
            if let Some((start, end, lang, previous)) = &self.speech.last
                && !cue.isolated()
                && *start < cue.start_us
                && *end > cue.start_us
                && *end - cue.start_us <= 800_000
                && lang == &cue.language
            {
                cue.text = text::without_overlap(previous, &cue.text).to_owned();
            }
            let catching_up = next.is_some_and(|next| next.id != cue.id && next.end_us <= now);
            let dwell = if catching_up {
                cue.reading_tail_us().max(CATCH_UP_MIN_US)
            } else if self.translation.enabled() {
                MAX_SPEECH_DISPLAY_US
            } else {
                cue.reading_tail_us().max(LIVE_MIN_US)
            };
            let dwell = dwell.max(cue.reading_time()).min(MAX_SPEECH_DISPLAY_US);
            cue.speech_read_until = Some(now.saturating_add(dwell));
            let final_cue = cue.stage == Stage::Final;
            let remember = (final_cue && !cue.isolated()).then(|| {
                (
                    cue.start_us,
                    cue.end_us,
                    cue.language.clone(),
                    cue.text.clone(),
                )
            });
            let hold_until = now.saturating_add(if catching_up {
                dwell
            } else {
                super::MIN_DISPLAY_WINDOW_US
            });
            let id = cue.id;
            if matches!(self.insert(cue, drops), Ok("ready")) {
                self.speech.hold = Some((id, hold_until, catching_up));
                if final_cue {
                    self.speech.last = remember;
                }
                // Advance between different sentences instead of inserting
                // the full burst and immediately superseding its first lines.
                if self.speech.queue.front().is_none_or(|next| next.id != id) {
                    break;
                }
            }
        }
    }
}
