//! Playlist timing belongs to a single source. Dates here are monotonic deadlines.
use crate::{ScheduledPlaylist, RationalTime};

const SECOND: u64 = 1_000_000_000;
const FLOOR: u64 = SECOND / 4;

pub(crate) fn nanos(d: RationalTime) -> Option<u64> {
    if d.ticks <= 0 || d.scale == 0 { return None; }
    Some(((d.ticks as u128 * SECOND as u128) / d.scale as u128).min(u64::MAX as u128) as u64)
}

pub(crate) const LL_PART_BASE: i64 = 1i64 << 40;
pub(crate) const LL_PART_STRIDE: i64 = 1024;

/// True when `next` immediately follows `prev` for either normal HLS MSN or composite LL-HLS part sequences.
pub(crate) fn is_next_sequence(prev: i64, next: i64) -> bool {
    if prev.checked_add(1) == Some(next) { return true; }
    if prev >= LL_PART_BASE && next >= LL_PART_BASE {
        let p_msn = (prev - LL_PART_BASE) / LL_PART_STRIDE;
        let n_off = next - LL_PART_BASE;
        let n_msn = n_off / LL_PART_STRIDE;
        let n_part = n_off % LL_PART_STRIDE;
        return p_msn.checked_add(1) == Some(n_msn) && n_part == 0;
    }
    false
}

#[derive(Clone, Copy, Default)]
pub(crate) struct HlsHints {
    pub target: Option<u64>,
    pub hold_back: Option<u64>,
    pub part_target: Option<u64>,
    pub part_hold_back: Option<u64>,
    pub can_block_reload: bool,
    pub can_skip: bool,
    pub next_msn: Option<i64>,
    pub next_part: Option<u32>,
    pub dated_from_start: bool,
    pub independent_start_idx: Option<usize>,
}

// Work backwards over complete segments. Never pick a hinted, unpublished part.
pub(crate) fn edge_count<'a>(rows: impl Iterator<Item = &'a ScheduledPlaylist>, delay: Option<u64>) -> usize {
    let Some(goal) = delay.filter(|v| *v > 0) else { return 3; };
    let mut span = 0u64;
    let mut count = 0;
    for row in rows.take(12) {
        span = span.saturating_add(nanos(row.duration).unwrap_or(0));
        count += 1;
        if span >= goal { break; }
    }
    count.max(1)
}

#[derive(Default)]
pub(crate) struct Poll {
    pub hints: HlsHints,
    pub due: u64,
    last: Option<i64>,
    unchanged: u8,
}

impl Poll {
    pub fn record(&mut self, row: &ScheduledPlaylist, now: u64) {
        let advanced = self.last.is_none_or(|seq| row.sequence > seq);
        self.unchanged = if advanced { 0 } else { self.unchanged.saturating_add(1) };
        self.last = Some(self.last.map_or(row.sequence, |seq| seq.max(row.sequence)));
        let segment = nanos(row.duration).unwrap_or(2 * SECOND);
        let target = self.hints.target.unwrap_or(segment);
        // Low-latency HLS refreshes at sub-second cadence; when CAN-BLOCK-RELOAD=YES,
        // the origin holds the request until the next part is ready so poll promptly.
        let base_cadence = if let Some(pt) = self.hints.part_target {
            if self.hints.can_block_reload {
                pt.saturating_div(2).clamp(100_000_000, pt.min(segment))
            } else {
                pt.saturating_mul(2).clamp(FLOOR, segment)
            }
        } else {
            segment.clamp(target / 2, target).clamp(FLOOR, 4 * SECOND)
        };
        let cadence = base_cadence.clamp(100_000_000, 4 * SECOND);
        let wait = match self.unchanged {
            0 => cadence,
            1 => cadence / 2,
            2 => cadence * 3 / 4,
            _ => cadence,
        };
        let floor = if self.hints.can_block_reload && self.hints.part_target.is_some() { 100_000_000 } else { FLOOR };
        self.due = if row.end_list { now } else { now.saturating_add(wait.max(floor)) };
    }

    pub fn start(&self, rows: &[ScheduledPlaylist]) -> usize {
        if rows.last().is_some_and(|row| row.end_list) { return 0; }
        if let Some(idx) = self.hints.independent_start_idx.filter(|&i| i < rows.len()) {
            return idx;
        }
        let ll_delay = self.hints.part_hold_back.map(|v|
            v.max(self.hints.part_target.unwrap_or(0).saturating_mul(3)));
        let delay = ll_delay.or_else(|| self.hints.hold_back.map(|v|
            v.max(self.hints.target.unwrap_or(0).saturating_mul(3))));
        let Some(last) = rows.last() else { return 0; };
        let epoch = rows.iter().rev().take_while(|row| row.discontinuity == last.discontinuity);
        let count = epoch.clone().count();
        // Short live TS fragments may be published in multi-second batches.
        // Keep the existing three-segment default for long fragments. Moving
        // the starting sequence back does not gate startup on extra downloads.
        let mut keep = edge_count(epoch.clone(), delay);
        if last.initialization_url.is_empty() && delay.is_none() {
            keep = keep.max(edge_count(epoch, Some(8 * SECOND)));
        }
        rows.len().saturating_sub(keep.min(count))
    }

    // Once playback has actually stopped, a full target-duration backoff
    // can consume the eight-second episode before the next unit arrives.
    pub fn held_ts_retry(&self, now: u64) -> u64 {
        self.retry(now).min(now.saturating_add(750_000_000))
    }

    pub fn retry(&self, now: u64) -> u64 {
        self.due.max(now.saturating_add(FLOOR))
    }
}

pub(crate) fn lookahead(row: &ScheduledPlaylist, max: usize) -> usize {
    let duration = nanos(row.duration).unwrap_or(2 * SECOND).max(1);
    (8 * SECOND).div_ceil(duration).clamp(2, max as u64) as usize
}

pub(crate) fn lead(row: Option<&ScheduledPlaylist>, muxed: bool) -> RationalTime {
    lead_with_backoff(row, muxed, 0)
}

pub(crate) fn lead_with_backoff(row: Option<&ScheduledPlaylist>, muxed: bool, extra_ns: u64) -> RationalTime {
    let segment = row.and_then(|p| nanos(p.duration)).unwrap_or(3 * SECOND);
    let base_floor = if muxed { 4 * SECOND } else { 2 * SECOND };
    let ceiling = if muxed { 12 * SECOND } else { 8 * SECOND };
    let floor = base_floor.saturating_add(extra_ns).min(ceiling);
    let ticks = segment.saturating_mul(2).clamp(floor, ceiling);
    RationalTime { ticks: ticks as i64, scale: SECOND as u32, epoch: 0 }
}

pub(crate) fn dash_due(now: u64, minimum: Option<u64>, row: &ScheduledPlaylist, misses: u8) -> u64 {
    if row.end_list { return now; }
    let segment = nanos(row.duration).unwrap_or(2 * SECOND);
    let base = (segment / 2).clamp(FLOOR, 4 * SECOND);
    let retry = base.saturating_mul(1 + u64::from(misses.min(2))).min(4 * SECOND);
    now.saturating_add(retry.max(minimum.unwrap_or(0)))
}
