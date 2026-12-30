//! Per-connection sizing. Measure programme time, never the burst speed of HTTP reads.
use crate::ts::DemuxedTs;

pub(super) const FIRST: u64 = 188 * 512;
pub(super) const RETAINED_LIMIT: usize = 1024 * 1024;
const STEP: u64 = 188 * 64;
const MIN: u64 = STEP * 4;
const MAX: u64 = STEP * 32;
const TARGET_MS: u64 = 500;

// Per-session debugger counters only. No payload capture, logging, or global lock.
// Retained state plus input is a lower bound, not a measurement of process RSS.
#[cfg(debug_assertions)]
#[derive(Default)]
struct WindowCosts {
    rescanned_bytes: u64,
    deferred_windows: u64,
    peak_retained_bytes: usize,
    peak_input_plus_retained: usize,
}

pub(super) struct Window {
    #[cfg(debug_assertions)]
    costs: WindowCosts,
    target: u64,
    estimate: Option<u64>,
    observations: u8,
}

impl Window {
    pub(super) fn with_hint(hint: Option<u64>) -> Self {
        // Never change the first transport cut. Bound only the next read.
        let target = hint.filter(|v| (MIN..=MAX).contains(v))
            .map_or(FIRST, |v| (v / STEP * STEP).clamp(MIN, 2 * FIRST));
        Self {
            target, estimate: None, observations: 0,
            #[cfg(debug_assertions)]
            costs: WindowCosts::default(),
        }
    }

    #[cfg(debug_assertions)]
    pub(super) fn note_read(&mut self, retained: usize, pending: usize, incoming: usize) {
        self.costs.rescanned_bytes = self.costs.rescanned_bytes.saturating_add(pending as u64);
        self.costs.peak_retained_bytes = self.costs.peak_retained_bytes.max(retained);
        self.costs.peak_input_plus_retained = self.costs.peak_input_plus_retained.max(retained.saturating_add(incoming));
    }

    #[cfg(debug_assertions)]
    pub(super) fn note_deferred(&mut self) {
        self.costs.deferred_windows = self.costs.deferred_windows.saturating_add(1);
    }

    pub(super) fn learned(&self) -> Option<u64> {
        (self.observations >= 3).then_some(self.target)
    }

    pub(super) fn observe(&mut self, bytes: usize, tracks: &DemuxedTs) {
        // Codec timestamps can jump at a splice. Sum sample durations instead.
        let duration = |track: &crate::ts::DemuxedTrack| {
            let ticks = track.samples.iter().try_fold(0u64, |sum, s| {
                sum.checked_add(u64::try_from(s.duration).ok()?)
            })?;
            let ms = ticks.checked_mul(1000)?.checked_div(u64::from(track.init.timescale))?;
            (20..=10_000).contains(&ms).then_some(ms)
        };
        let Some(ms) = tracks.audio.as_ref().and_then(duration)
            .or_else(|| tracks.video.as_ref().and_then(duration)) else { return; };
        let sample = ((bytes as u64).saturating_mul(TARGET_MS) / ms).clamp(MIN, MAX);
        let smooth = self.estimate.map_or(sample, |old| (3 * old + sample + 2) / 4);
        self.observations = self.observations.saturating_add(1);
        self.estimate = Some(smooth);
        // Quantize and limit changes so a single large IDR does not dominate subsequent reads.
        if self.target.abs_diff(smooth) < self.target / 5 { return; }
        let rounded = (smooth + STEP / 2) / STEP * STEP;
        self.target = rounded.clamp(self.target / 2, self.target * 2).clamp(MIN, MAX);
    }

    pub(super) fn next(&self, pending: usize, retained: usize, retained_limit: usize, available: u64, queued: u64) -> u64 {
        // A partial PES must get another chance even before a duration estimate exists.
        let desired = if pending == 0 { self.target } else { self.target.max(pending as u64).min(MAX) };
        let pressure = queued >= 12 * 1024 * 1024 || available < 4 * MAX;
        let target = if pressure { desired.min(FIRST) } else { desired };
        target.min(available).min(retained_limit.saturating_sub(retained) as u64)
    }
}
