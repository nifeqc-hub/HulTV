//! Startup admission uses progress on the same media timeline as the subtitles.
use super::Slot;
use serde::Deserialize;

#[derive(Clone, Copy, Deserialize)]
pub(super) struct Probe {
    pub elapsed_ms: u32,
    pub audio_end_us: Option<i64>,
    pub video_end_us: Option<i64>,
    pub expects_video: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum FrameState {
    Pending,
    Ready,
    Rejected,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase {
    Media,
    Recognition,
    Translation,
    Assessing,
    Ready,
}

impl Phase {
    pub fn overdue(self, elapsed_ms: u32) -> bool {
        self != Self::Ready && elapsed_ms >= 8_000
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Media => "caption-start-media",
            Self::Recognition => "caption-start-recognition",
            Self::Translation => "caption-start-unavailable",
            Self::Assessing => "caption-start-unstable",
            Self::Ready => "ready",
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct Progress {
    first_ready: Option<Observation>,
}

#[derive(Clone, Copy)]
struct Observation {
    elapsed_ms: u32,
    audio_lead: i64,
    recognized: i64,
    translated: i64,
}

impl Progress {
    pub fn assess(
        &mut self,
        origin_us: i64,
        probe: Probe,
        slots: &[Slot],
        state: impl Fn(&super::Frame) -> FrameState,
    ) -> Phase {
        let ahead = |end: i64| end.saturating_sub(origin_us).clamp(0, 30_000_000);
        let audio_lead = probe.audio_end_us.map(ahead).unwrap_or(0);
        let video_lead = probe.video_end_us.map(ahead);
        if probe.expects_video == Some(true) && video_lead.is_none() {
            return Phase::Media;
        }
        let elapsed = i64::from(probe.elapsed_ms.max(250)) * 1_000;
        if audio_lead == 0 || (audio_lead < 1_200_000 && audio_lead * 100 < elapsed * 75) {
            return Phase::Media;
        }
        let audio_only = probe.expects_video == Some(false)
            || (probe.expects_video.is_none() && video_lead.is_none());
        let video_has_output = audio_only || video_lead.is_some_and(|lead| lead > 0);
        let video_has_runway = audio_only || video_lead.is_some_and(|lead| lead >= 250_000);
        let finals = slots
            .iter()
            .filter(|slot| {
                slot.latest.end_us > origin_us && slot.latest.stage != super::Stage::Track
            })
            .map(|slot| {
                slot.frame
                    .as_deref()
                    .filter(|frame| frame.stage == super::Stage::Final)
            });
        let recognized = finals
            .clone()
            .flatten()
            .map(|frame| ahead(frame.end_us))
            .max()
            .unwrap_or(0);
        if recognized == 0 {
            // Opening silence, music, or ad break with healthy media: release
            // playback at the deadline instead of killing a working stream.
            if probe.elapsed_ms >= 8_000 && video_has_runway && audio_lead * 100 >= elapsed * 85 {
                return Phase::Ready;
            }
            return Phase::Recognition;
        }
        // Later translations can finish first. Only count coverage up to the
        // first still-pending cue; skip terminally rejected cues so a valid
        // successor can release startup instead of stalling until timeout.
        let mut translated: i64 = 0;
        for frame in finals {
            let Some(frame) = frame else { break };
            match state(frame) {
                FrameState::Ready => translated = translated.max(ahead(frame.end_us)),
                FrameState::Rejected => continue,
                FrameState::Pending => break,
            }
        }
        translated = translated.min(audio_lead);
        if translated == 0 {
            return Phase::Translation;
        }

        // The decoder's queue is bounded while paused. Read the available
        // video runway without treating a full queue as a transport stall.
        let video_fast = audio_only
            || video_lead
                .is_some_and(|lead| lead >= 650_000 || (lead >= 250_000 && lead >= elapsed));
        let source_fast = audio_lead * 100 >= elapsed * 115;
        let recognition_fast = recognized * 100 >= elapsed * 110;
        let captions_fast = translated * 100 >= elapsed * 110;
        if video_fast && source_fast && recognition_fast && captions_fast && translated >= 650_000 {
            return Phase::Ready;
        }

        // A cold model can start slowly and subsequently keep up with live.
        // Evaluate improvement only after a meaningful second observation.
        let first = self.first_ready.get_or_insert(Observation {
            elapsed_ms: probe.elapsed_ms,
            audio_lead,
            recognized,
            translated,
        });
        let observed_us = i64::from(probe.elapsed_ms.saturating_sub(first.elapsed_ms)) * 1_000;
        let keeps_up = |lead, initial| {
            lead * 100 >= elapsed * 98
                || (observed_us >= 500_000 && (lead - initial) * 100 >= observed_us * 98)
        };
        let captions_sustained = keeps_up(translated, first.translated);
        let source_sustained = keeps_up(audio_lead, first.audio_lead);
        let recognition_sustained = keeps_up(recognized, first.recognized);
        // Platform startup still requires a native media receipt. A renderer
        // that stops taking frames while paused can prove output without
        // reaching a fixed video duration. Require sustained caption/audio
        // progress for this path independently of the renderer's capacity.
        if video_has_output
            && source_sustained
            && recognition_sustained
            && captions_sustained
            && translated >= 2_500_000
        {
            return Phase::Ready;
        }
        // On a 1.0x live stream where translation already caught up to the latest
        // recognized sentence and the speaker paused or is mid-sentence, release
        // once sufficient real-time runway has elapsed instead of timing out.
        if probe.elapsed_ms >= 5_000
            && video_has_output
            && source_sustained
            && recognized.saturating_sub(translated) < 500_000
        {
            return Phase::Ready;
        }
        // Allow buffered output at the deadline when audio continued to arrive
        // and the first translation is already available.
        if probe.elapsed_ms >= 8_000 && video_has_output && audio_lead * 100 >= elapsed * 85 {
            return Phase::Ready;
        }
        if !video_has_output || !source_sustained {
            Phase::Media
        } else if !recognition_sustained && audio_lead.saturating_sub(recognized) > 1_500_000 {
            Phase::Recognition
        } else if recognized.saturating_sub(translated) >= 250_000 {
            Phase::Translation
        } else if audio_lead.saturating_sub(recognized) > 1_500_000 {
            Phase::Recognition
        } else {
            Phase::Assessing
        }
    }
}
