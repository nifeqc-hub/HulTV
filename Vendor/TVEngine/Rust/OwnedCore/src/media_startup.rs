//! Startup facts, exact render projection and native-context ownership in MediaState.
//! No platform action runs while holding the Ledger lock.
use super::*;

#[derive(Default)]
pub(super) struct Startup {
    pub mapping: Option<MediaRenderMapping>,
    command: Option<MediaStartupCommand>,
    claimed: bool,
    live_preroll: Option<LivePreroll>,
    live_preroll_until: Option<u64>,
    receipt: Option<MediaStartupReceipt>,
    last_fact: Option<MediaOutputFact>,
    video: VideoCoverage,
    audio: Coverage,
}

// Decoder callbacks need not arrive in PTS order. Keep disjoint accepted
// intervals separate until the missing frames actually arrive.
const MAX_VIDEO_INTERVALS: usize = 32;

#[derive(Clone, Copy)]
struct VideoInterval {
    from: RationalTime,
    through: RationalTime,
    samples: u32,
    independent: bool,
    first_token: u64,
}

impl VideoInterval {
    fn join(self, right: Self) -> Result<Self, CoreError> {
        Ok(Self {
            through: right.through,
            samples: self.samples.checked_add(right.samples).ok_or(CoreError::Overflow)?,
            ..self
        })
    }
}

#[derive(Default)]
struct VideoCoverage {
    intervals: [Option<VideoInterval>; MAX_VIDEO_INTERVALS],
    count: usize,
    discarded_before: Option<RationalTime>,
    backend_deadline: Option<u64>,
}

impl VideoCoverage {
    fn contiguous(&self) -> Option<VideoInterval> {
        self.intervals[0]
    }

    fn accept(&mut self, pts: RationalTime, duration: RationalTime, timescale: u32,
              independent: bool, token: u64) -> Result<(), CoreError> {
        let through = map_programme(pts, duration)?;
        if compare_time(pts, through)? >= 0 { return Err(CoreError::InvalidTime); }
        if let Some(floor) = self.discarded_before {
            if compare_time(through, floor)? <= 0 { return Ok(()); }
            if compare_time(pts, floor)? < 0 { return Err(CoreError::InvalidTime); }
        }

        let mut interval = VideoInterval { from: pts, through, samples: 1, independent, first_token: token };
        let mut start = 0;
        while start < self.count {
            let existing = self.intervals[start].unwrap();
            if compare_video_boundary(existing.through, pts, timescale)? >= 0 { break; }
            start += 1;
        }
        let mut end = start;
        if let Some(left) = self.intervals.get(end).copied().flatten() {
            if compare_video_boundary(left.through, pts, timescale)? == 0 {
                if compare_time(left.from, pts)? >= 0 || compare_time(left.through, through)? >= 0 {
                    return Err(CoreError::InvalidTime);
                }
                interval = left.join(interval)?;
                end += 1;
            }
        }
        if let Some(right) = self.intervals.get(end).copied().flatten() {
            match compare_video_boundary(through, right.from, timescale)? {
                1 => return Err(CoreError::InvalidTime),
                0 => {
                    if compare_time(pts, right.from)? >= 0 || compare_time(through, right.through)? >= 0 {
                        return Err(CoreError::InvalidTime);
                    }
                    interval = interval.join(right)?;
                    end += 1;
                }
                _ => {}
            }
        }

        // A new independent frame beyond a genuine gap can establish a new
        // base. Late frames wholly before that base cannot extend coverage.
        let discarded = if independent && interval.from == pts { start } else { 0 };
        let count = start - discarded + 1 + self.count - end;
        if count > MAX_VIDEO_INTERVALS { return Err(CoreError::Budget); }
        if discarded > 0 {
            self.discarded_before = Some(pts);
            self.intervals.copy_within(end..self.count, 1);
            self.intervals[0] = Some(interval);
        } else {
            self.intervals.copy_within(end..self.count, start + 1);
            self.intervals[start] = Some(interval);
        }
        self.intervals[count..].fill(None);
        self.count = count;
        Ok(())
    }
}

// Compare coverage edges without changing packet times. Coarse track clocks
// must not turn the one-tick allowance into a gap large enough to hide a frame.
fn compare_video_boundary(end: RationalTime, start: RationalTime, timescale: u32) -> Result<i8, CoreError> {
    let order = compare_time(end, start)?;
    let delta = i128::from(end.ticks) * i128::from(start.scale)
        - i128::from(start.ticks) * i128::from(end.scale);
    let tick = u128::from(end.scale) * u128::from(start.scale) / u128::from(timescale.max(90_000));
    Ok(if delta.unsigned_abs() <= tick { 0 } else { order })
}

#[derive(Default)]
struct Coverage {
    from: Option<RationalTime>,
    through: Option<RationalTime>,
    samples: u32,
    backend_deadline: Option<u64>,
}
impl Coverage {
    fn accept(&mut self, pts: RationalTime, duration: RationalTime) -> Result<(), CoreError> {
        let end = map_programme(pts, duration)?;
        let max_gap = RationalTime { ticks: 3, scale: 10, epoch: 0 };
        let max_overlap = RationalTime { ticks: 1, scale: 20, epoch: 0 }; // 50ms tolerance for AAC 1024/48kHz fractional-frame segment tails
        match self.through {
            Some(prior) if compare_time(pts, prior)? >= 0
                && compare_time(crate::time::subtract(pts, prior)?, max_gap)? <= 0 => {
                self.through = Some(end);
                self.samples = self.samples.checked_add(1).ok_or(CoreError::Overflow)?;
            }
            Some(prior) if compare_time(pts, prior)? < 0
                && compare_time(crate::time::subtract(prior, pts)?, max_overlap)? <= 0 => {
                if compare_time(end, prior)? > 0 {
                    self.through = Some(end);
                }
                self.samples = self.samples.checked_add(1).ok_or(CoreError::Overflow)?;
            }
            Some(prior) if compare_time(pts, prior)? < 0 => return Err(CoreError::InvalidTime),
            _ => {
                self.from = Some(pts); self.through = Some(end);
                self.samples = 1;
            }
        }
        Ok(())
    }
}
fn binding(m: &MediaState, b: &MediaRendererBinding) -> Result<(), CoreError> {
    let expected = m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?;
    if b.key != expected.binding.key { return Err(CoreError::ForeignScope); }
    if b != &expected.binding { return Err(CoreError::StaleAck); }
    Ok(())
}
fn timing(m: &MediaState, token: &Token, mapping: &MediaRenderMapping) -> Result<MediaRenderTiming, CoreError> {
    let unit = m.units.iter().find(|u| u.id == token.unit).ok_or(CoreError::StaleAck)?;
    let sample = unit.parsed.samples.get(token.ordinal as usize).ok_or(CoreError::StaleAck)?;
    let (pts, dts, duration) = project_sample(unit, sample, mapping)?;
    Ok(MediaRenderTiming { binding: mapping.binding.clone(), token: token.id, pts, dts, duration })
}
pub(super) fn project_sample(unit: &Unit, sample: &ParsedSample, mapping: &MediaRenderMapping)
    -> Result<(RationalTime, RationalTime, RationalTime), CoreError> {
    let project = |ticks: i64| -> Result<RationalTime, CoreError> {
        let raw = RationalTime { ticks, scale: unit.init.timescale, epoch: 0 };
        let delta = crate::time::subtract(raw, unit.parsed.anchor)?;
        crate::time::native_time(crate::time::subtract(map_programme(unit.programme, delta)?, mapping.origin_programme)?)
    };
    Ok((project(sample.pts)?, project(sample.dts)?,
        crate::time::native_time(RationalTime { ticks: sample.duration, scale: unit.init.timescale, epoch: 0 })?))
}
pub(crate) fn bind_renderer(id: u64, b: MediaRendererBinding, now: u64) -> Result<MediaRenderMapping, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; g.gate(i, now)?;
    if b.key != g.scope(i).key { return Err(CoreError::ForeignScope); }
    if b.programme_axis.is_zero() || b.renderer_generation == 0 { return Err(CoreError::InvalidIdentity); }
    let m = state(&g, i)?;
    if let Some(existing) = &m.startup.mapping {
        return if existing.binding == b { Ok(existing.clone()) } else { Err(CoreError::StaleAck) };
    }
    if m.schedule_revision != Some(b.schedule_revision)
        || m.tokens.iter().any(|t| t.state != TokenState::Queued) { return Err(CoreError::InvalidState); }
    let video = m.units.iter().find(|u| u.init.kind == MediaKind::Video);
    let audio = m.units.iter().find(|u| u.init.kind == MediaKind::Audio);
    let expected_units = usize::from(video.is_some()) + usize::from(audio.is_some());
    if expected_units == 0 || m.units.len() != expected_units { return Err(CoreError::InvalidState); }
    if m.units.iter().any(|u| u.binding.playlist_revision != b.schedule_revision) { return Err(CoreError::StaleAck); }
    let anchor_unit = video.or(audio).ok_or(CoreError::InvalidState)?;
    let mapping = MediaRenderMapping { binding: b,
        origin_programme: crate::time::subtract(anchor_unit.programme, anchor_unit.parsed.anchor)? };
    // Qualify the whole operation before any native sample can be admitted.
    for token in &m.tokens { timing(m, token, &mapping)?; }
    state_mut(&mut g, i)?.startup.mapping = Some(mapping.clone());
    Ok(mapping)
}
pub(crate) fn render_timing(id: u64, key: ScopeKey, token: u64, now: u64) -> Result<MediaRenderTiming, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; g.gate(i, now)?;
    if key != g.scope(i).key { return Err(CoreError::ForeignScope); }
    let m = state(&g, i)?;
    let token = m.tokens.iter().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
    let mapping = m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?;
    timing(m, token, mapping)
}
pub(crate) fn record_output(id: u64, mut fact: MediaOutputFact, now: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; let now = g.admission(i, now)?;
    let m = state(&g, i)?; binding(m, &fact.binding)?;
    fact.actual_pts = crate::time::native_time(fact.actual_pts)?;
    fact.actual_duration = crate::time::native_time(fact.actual_duration)?;
    if let Some(prior) = &m.startup.last_fact {
        if fact.sequence == prior.sequence {
            return if fact == *prior { Ok(()) } else { Err(CoreError::AckConflict) };
        }
        if fact.sequence < prior.sequence { return Err(CoreError::StaleAck); }
    }
    if fact.sequence == 0 { return Err(CoreError::InvalidIdentity); }
    let token = m.tokens.iter().find(|t| t.id == fact.token).ok_or(CoreError::StaleAck)?;
    if !matches!(token.state, TokenState::Accepted | TokenState::Returned) { return Err(CoreError::InvalidState); }
    if token.output_bits & VIDEO_DISCARDED != 0 { return Err(CoreError::StaleAck); }
    let expected = timing(m, token, m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?)?;
    if expected.pts != fact.actual_pts || expected.duration != fact.actual_duration { return Err(CoreError::InvalidTime); }
    let unit = m.units.iter().find(|u| u.id == token.unit).ok_or(CoreError::StaleAck)?;
    let sample = &unit.parsed.samples[token.ordinal as usize];
    let independent = sample.independent;
    let timescale = unit.init.timescale;
    let candidate_output = m.recovery.as_ref().is_some_and(|r| r.installed && r.source_revision >= 2 && unit.binding.playlist_revision == r.source_revision);
    let bit = match fact.kind {
        MediaOutputFactKind::VideoDecoded if unit.init.kind == MediaKind::Video => 1,
        MediaOutputFactKind::VideoBackendAccepted if unit.init.kind == MediaKind::Video => 2,
        MediaOutputFactKind::AudioBackendAccepted if unit.init.kind == MediaKind::Audio => 4,
        _ => return Err(CoreError::InvalidIdentity),
    };
    let duplicate = token.output_bits & bit != 0;
    let backend_deadline = now.checked_add(30_000_000_000).ok_or(CoreError::Overflow)?;
    let m = state_mut(&mut g, i)?;
    if !duplicate {
        match fact.kind {
            MediaOutputFactKind::VideoDecoded => {},
            MediaOutputFactKind::VideoBackendAccepted => {
                m.startup.video.accept(fact.actual_pts, fact.actual_duration, timescale, independent, fact.token)?;
                m.startup.video.backend_deadline = Some(backend_deadline);
            }
            MediaOutputFactKind::AudioBackendAccepted => {
                m.startup.audio.accept(fact.actual_pts, fact.actual_duration)?;
                m.startup.audio.backend_deadline = Some(backend_deadline);
            }
        }
        m.tokens.iter_mut().find(|t| t.id == fact.token).ok_or(CoreError::StaleAck)?.output_bits |= bit;
        if candidate_output { recovery::record_candidate_output(m, fact.kind)?; }
    }
    m.startup.last_fact = Some(fact);
    recovery::try_complete(m);
    Ok(())
}
pub(super) fn awaiting_playable_start(m: &MediaState) -> bool {
    if m.startup.command.is_some() || m.startup.receipt.is_some() { return false; }
    // Give the initial samples a chance before fetching extra media. Once
    // any active track has no further input to offer, more coverage can be needed.
    [MediaKind::Video, MediaKind::Audio].into_iter()
        .filter(|&kind| m.inits.iter().any(|init| init.kind == kind))
        .any(|kind| {
            !m.tokens.iter().any(|t| matches!(t.state, TokenState::Queued | TokenState::Reserved)
                && m.units.iter().any(|u| u.id == t.unit && u.init.kind == kind))
        })
}

fn live_caption_source(m: &MediaState) -> bool {
    m.recovery.as_ref().is_some_and(|s| s.direct_active()
        || s.old_rows[0].as_ref().is_some_and(|row| !row.end_list))
}

pub(super) fn preview_requested(m: &MediaState) -> bool {
    matches!(m.startup.live_preroll, Some(LivePreroll::Delay(1..) | LivePreroll::Calibration | LivePreroll::Translation))
}

pub(super) fn caption_preroll_pending(m: &MediaState) -> bool {
    m.startup.command.is_none() && m.startup.receipt.is_none()
        && preview_requested(m)
        && live_caption_source(m)
}

pub(super) fn caption_preroll_deadline(m: &MediaState) -> Option<u64> {
    if caption_preroll_pending(m) { m.startup.live_preroll_until } else { None }
}

#[derive(Clone, Copy)]
enum LivePreroll {
    Delay(u32),
    Calibration,
    Translation,
}

pub(crate) fn translation_preroll(scope: u64, deadline: Option<u64>) -> Result<(), CoreError> {
    let now = clock_now_ns();
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    g.admission(i, now)?;
    let m = state_mut(&mut g, i)?;
    if let Some(deadline) = deadline {
        if m.recovery.is_some() || m.startup.mapping.is_some() {
            return Err(CoreError::InvalidState);
        }
        m.startup.live_preroll = Some(LivePreroll::Translation);
        m.startup.live_preroll_until = Some(deadline.min(now.saturating_add(15_000_000_000)));
    } else if matches!(m.startup.live_preroll, Some(LivePreroll::Translation)) {
        m.startup.live_preroll_until = Some(now);
    }
    Ok(())
}

pub(crate) fn request_live_preroll(id: u64, delay_ms: Option<u32>, now: u64) -> Result<(), CoreError> {
    if delay_ms.is_some_and(|ms| ms > 10_000) { return Err(CoreError::InvalidState); }
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    g.gate(i, now)?;
    let m = state_mut(&mut g, i)?;
    if m.recovery.is_some() || m.startup.mapping.is_some() {
        return Err(CoreError::InvalidState);
    }
    m.startup.live_preroll = Some(delay_ms.map_or(LivePreroll::Calibration, LivePreroll::Delay));
    Ok(())
}

pub(super) fn startup_extension(m: &MediaState) -> u64 {
    match m.startup.live_preroll {
        Some(LivePreroll::Delay(ms)) => u64::from(ms) * 1_000_000,
        Some(LivePreroll::Translation) => 15_000_000_000,
        _ => 0,
    }
}

pub(super) fn has_translation_preroll(m: &MediaState) -> bool {
    matches!(m.startup.live_preroll, Some(LivePreroll::Translation))
}

pub(super) fn preview_window(m: &MediaState) -> RationalTime {
    let millis = match m.startup.live_preroll {
        Some(LivePreroll::Calibration) => 10_000,
        Some(LivePreroll::Translation) => m.recognition_window_ms.unwrap_or(15_000),
        Some(LivePreroll::Delay(ms)) => ms.max(1_000),
        None => m.recognition_window_ms.unwrap_or(4_000),
    };
    RationalTime { ticks: i64::from(millis), scale: 1_000, epoch: 0 }
}

fn preroll_end(ready: u64, startup_deadline: u64, delay_ms: u32) -> u64 {
    let delay = u64::from(delay_ms) * 1_000_000;
    ready.saturating_add(delay).min(startup_deadline.saturating_sub(500_000_000))
}

pub(crate) fn prepare_startup(id: u64, b: MediaRendererBinding, now: u64) -> Result<Option<MediaStartupCommand>, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; g.gate(i, now)?;
    let m = state(&g, i)?; binding(m, &b)?;
    if m.startup.claimed || m.startup.receipt.is_some() { return Ok(None); }
    if let Some(command) = &m.startup.command { return Ok(Some(command.clone())); }
    let has_video = m.inits.iter().any(|init| init.kind == MediaKind::Video);
    let has_audio = m.inits.iter().any(|init| init.kind == MediaKind::Audio);
    if !has_video && !has_audio { return Ok(None); }
    let target = match (has_video, has_audio) {
        (true, true) => {
            let Some(v) = m.startup.video.contiguous() else { return Ok(None); };
            let a = &m.startup.audio;
            let first_decoded = m.tokens.iter().find(|t| t.id == v.first_token).is_some_and(|t| t.output_bits & 1 != 0);
            if !first_decoded || !v.independent || v.samples < 2 || a.samples < 2 { return Ok(None); }
            let (Some(af), Some(at)) = (a.from, a.through) else { return Ok(None); };
            let (vf, vt) = (v.from, v.through);
            let target = if compare_time(vf, af)? >= 0 { vf } else { af };
            if compare_time(target, vt)? >= 0 || compare_time(target, at)? >= 0 { return Ok(None); }
            target
        }
        (true, false) => {
            let Some(v) = m.startup.video.contiguous() else { return Ok(None); };
            let first_decoded = m.tokens.iter().find(|t| t.id == v.first_token).is_some_and(|t| t.output_bits & 1 != 0);
            if !first_decoded || !v.independent || v.samples < 2 { return Ok(None); }
            v.from
        }
        (false, true) => {
            let a = &m.startup.audio;
            if a.samples < 2 { return Ok(None); }
            let (Some(af), Some(_)) = (a.from, a.through) else { return Ok(None); };
            af
        }
        (false, false) => return Ok(None),
    };
    let mapping = m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?;
    let programme = map_programme(mapping.origin_programme, target)?;
    // Calibration scopes never actuate either renderer. The host retires the
    // scope at its wall-time deadline and opens a fresh playback scope.
    if matches!(m.startup.live_preroll, Some(LivePreroll::Calibration)) {
        return Ok(None);
    }
    let preroll_until = m.startup.live_preroll_until.or_else(|| {
        let Some(LivePreroll::Delay(delay_ms)) = m.startup.live_preroll else { return None; };
        let source = m.recovery.as_ref()?;
        // Both tracks already have overlapping renderer coverage above.
        live_caption_source(m).then(|| preroll_end(now, source.startup_limit(), delay_ms))
    });
    if let Some(until) = preroll_until {
        state_mut(&mut g, i)?.startup.live_preroll_until = Some(until);
        if now < until { return Ok(None); }
    }
    let scope_handle = g.scope(i).handle; let deadline_ns = g.scope(i).deadline;
    let command_id = state_mut(&mut g, i)?.next()?;
    let command = MediaStartupCommand { binding: b, scope_handle, command_id, deadline_ns,
        programme_target: programme, render_target: crate::time::native_time(target)? };
    state_mut(&mut g, i)?.startup.command = Some(command.clone());
    Ok(Some(command))
}
pub(crate) fn claim_startup(id: u64, command: MediaStartupCommand, now: u64) -> Result<MediaStartupCommand, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; g.gate(i, now)?;
    let m = state_mut(&mut g, i)?; binding(m, &command.binding)?;
    if m.startup.command.as_ref() != Some(&command) || m.startup.claimed { return Err(CoreError::StaleAck); }
    m.startup.claimed = true;
    Ok(command)
}
pub(crate) fn ack_startup(id: u64, mut receipt: MediaStartupReceipt) -> Result<MediaStartupAck, CoreError> {
    let mut g = ledger::lock(true)?;
    let i = g.index(id)?;
    g.reconcile_poison(i); g.scope_mut(i).expire(clock_now_ns());
    let revoked = g.scope(i).revoked;
    let m = state(&g, i)?; binding(m, &receipt.binding)?;
    receipt.actual_target = crate::time::native_time(receipt.actual_target)?;
    let command = m.startup.command.as_ref().ok_or(CoreError::StaleAck)?;
    if !m.startup.claimed || receipt.command_id != command.command_id { return Err(CoreError::StaleAck); }
    if receipt.actual_target != command.render_target || receipt.actuation_sequence == 0 { return Err(CoreError::AckConflict); }
    if let Some(prior) = &m.startup.receipt {
        return if prior == &receipt { Ok(MediaStartupAck::DuplicateIgnored) } else { Err(CoreError::AckConflict) };
    }
    let succeeded = receipt.requested_rate_is_one && receipt.returned_rate_is_one;
    state_mut(&mut g, i)?.startup.receipt = Some(receipt);
    if revoked { return Ok(MediaStartupAck::LateCleanupOnly); }
    if !succeeded { g.scope_mut(i).revoke(Some(CoreError::HostFailure)); return Err(CoreError::HostFailure); }
    Ok(MediaStartupAck::Applied)
}
pub(crate) fn block_admit(scope_handle: u64, key: ScopeKey, token: u64, lease: u64, bytes: u32, now: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope_handle)?; g.gate(i, now)?;
    if key != g.scope(i).key { return Err(CoreError::ForeignScope); }
    if !(144..=256).contains(&bytes) { return Err(CoreError::Budget); }
    let t = state(&g, i)?.tokens.iter().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
    if !matches!(t.state, TokenState::Reserved | TokenState::Accepted) || t.lease != Some(lease)
        || t.native_context_bytes != 0 || !g.handles.is_live(lease) { return Err(CoreError::InvalidState); }
    g.check_media_metadata(i, u64::from(bytes))?;
    let m = state_mut(&mut g, i)?;
    m.tokens.iter_mut().find(|t| t.id == token).ok_or(CoreError::StaleAck)?.native_context_bytes = bytes;
    m.reaccount();
    Ok(())
}
pub(crate) fn block_finish(scope_handle: u64, key: ScopeKey, token: u64, lease: u64, bytes: u32, status: i32) -> Result<(), CoreError> {
    let (id, retired) = {
        let mut g = ledger::lock(true)?;
        let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.handle == scope_handle && s.key == key)).ok_or(CoreError::StaleAck)?;
        g.reconcile_poison(i); g.scope_mut(i).expire(clock_now_ns());
        let t = state(&g, i)?.tokens.iter().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
        if (t.native_context_bytes == 0 && t.lease.is_none()) || t.lease != Some(lease) { return Err(CoreError::StaleAck); }
        if bytes == 0 || t.native_context_bytes != bytes || g.handles.is_live(lease) {
            return Err(CoreError::InvalidState);
        }
        let m = state_mut(&mut g, i)?;
        m.tokens.iter_mut().find(|t| t.id == token).ok_or(CoreError::StaleAck)?.native_context_bytes = 0;
        m.reaccount();
        if status != 0 { g.scope_mut(i).revoke(Some(CoreError::HostFailure)); }
        return_token(&mut g, i, &key, token, status == 0)?;
        (g.scope(i).id, recovery::retire_initial_pair(&mut g, i))
    };
    drop(retired);
    cleanup(id)?;
    ledger::lock(true)?.reap();
    if status == 0 { Ok(()) } else { Err(CoreError::HostFailure) }
}

pub(super) fn applied(m: &MediaState) -> bool {
    m.startup.receipt.as_ref().is_some_and(|r| r.requested_rate_is_one && r.returned_rate_is_one)
}
pub(super) fn backend_deadline(m: &MediaState, kind: MediaKind) -> Option<u64> {
    if kind == MediaKind::Video { m.startup.video.backend_deadline } else { m.startup.audio.backend_deadline }
}
#[cfg(test)]
pub(super) fn set_audio_backend_deadline(m: &mut MediaState, deadline: u64) {
    m.startup.audio.backend_deadline = Some(deadline);
}
pub(super) fn last_output_sequence(m: &MediaState) -> Option<u64> {
    m.startup.last_fact.as_ref().map(|fact| fact.sequence)
}
pub(super) fn output_coverage(m: &MediaState, kind: MediaKind) -> Option<(RationalTime,RationalTime)> {
    if kind == MediaKind::Video {
        return m.startup.video.contiguous().map(|span| (span.from, span.through));
    }
    Some((m.startup.audio.from?, m.startup.audio.through?))
}
pub(super) fn render_timing_for(m: &MediaState, token: &Token) -> Result<MediaRenderTiming,CoreError> {
    timing(m, token, m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?)
}

#[cfg(test)]
mod m3_deadline_tests {
    use super::*;
    use crate::tests::v1_scope::*;

    #[test]
    fn m3_health_and_withdrawal_use_original_track_deadlines() {
        idle();
        let assets = read_inputs(); // Same pinned reader, before acquiring a scope.
        for (number, stalled) in [(3400, MediaKind::Video), (3401, MediaKind::Audio),
            (3403, MediaKind::Video), (3404, MediaKind::Video),
            (3405, MediaKind::Video), (3406, MediaKind::Video)] {
            let mut f = Fixture::media_session(number, limits());
            let mut step = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap();
            let mut count = 0;
            while let Some(request) = step.fetch.clone() {
                assert!(count < 7);
                step = m2_complete(&mut f, &request, &m2_source_bytes(&request, &assets, false));
                count += 1;
            }
            assert_eq!(count, 7);
            let binding = renderer_binding(&f);
            f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
            f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
            f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
            let startup = ready_startup(&mut f, &binding);
            // D02: cut the real initialization deadline after the actual
            // startup command exists, on either side of its native claim.
            if number == 3404 {
                {
                    let mut g = ledger::lock(true).unwrap();
                    let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                    g.scope_mut(i).deadline = clock_now_ns().checked_sub(1).unwrap();
                }
                assert!(matches!(f.scope.claim_media_startup(startup, clock_now_ns()), Err(CoreError::Expired)));
                assert_eq!(f.scope.snapshot().first_error, Some(CoreError::Expired));
                f.finish(); idle(); continue;
            }
            f.scope.claim_media_startup(startup.clone(), clock_now_ns()).unwrap();
            if number == 3405 || number == 3406 {
                {
                    let mut g = ledger::lock(true).unwrap();
                    let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                    g.scope_mut(i).deadline = clock_now_ns().checked_sub(1).unwrap();
                }
                let mut receipt = startup_receipt(&startup);
                receipt.returned_rate_is_one = number == 3405;
                assert_eq!(f.scope.ack_media_startup(receipt.clone()), Ok(MediaStartupAck::LateCleanupOnly));
                assert_eq!(f.scope.ack_media_startup(receipt.clone()), Ok(MediaStartupAck::DuplicateIgnored));
                assert!(matches!(f.scope.prepare_media_startup(binding.clone(), clock_now_ns()), Err(CoreError::Expired)));
                assert_eq!(f.scope.snapshot().first_error, Some(CoreError::Expired));
                assert!(f.scope.snapshot().revoked);
                {
                    let g = ledger::lock(true).unwrap();
                    let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                    assert_eq!(state(&g, i).unwrap().startup.receipt, Some(receipt));
                }
                f.finish(); idle(); continue;
            }
            if number == 3403 {
                f.stop();
                let mut receipt = startup_receipt(&startup); receipt.returned_rate_is_one = false;
                assert_eq!(f.scope.ack_media_startup(receipt.clone()), Ok(MediaStartupAck::LateCleanupOnly));
                assert_eq!(f.scope.ack_media_startup(receipt), Ok(MediaStartupAck::DuplicateIgnored));
                assert_eq!(f.scope.snapshot().first_error, None);
                f.finish(); idle(); continue;
            }
            assert_eq!(f.scope.ack_media_startup(startup_receipt(&startup)), Ok(MediaStartupAck::Applied));
            let progressing = if stalled == MediaKind::Video { MediaKind::Audio } else { MediaKind::Video };
            let packet = accept_returned(&mut f, progressing);
            let kind = if progressing == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted }
                       else { MediaOutputFactKind::AudioBackendAccepted };
            let fact = output_fact(&f, &binding, &packet, kind, 20);
            let stalled_before = {
                let g = ledger::lock(true).unwrap(); let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                backend_deadline(state(&g, i).unwrap(), stalled).unwrap()
            };
            f.scope.record_media_output(fact.clone(), clock_now_ns()).unwrap();
            let after_progress = {
                let g = ledger::lock(true).unwrap(); let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                let m = state(&g, i).unwrap();
                assert_eq!(backend_deadline(m, stalled), Some(stalled_before));
                backend_deadline(m, progressing).unwrap()
            };
            f.scope.record_media_output(fact.clone(), clock_now_ns()).unwrap();
            let mut repeated_bit = fact.clone(); repeated_bit.sequence += 1;
            f.scope.record_media_output(repeated_bit.clone(), clock_now_ns()).unwrap();
            {
                let g = ledger::lock(true).unwrap();
                let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                let m = state(&g, i).unwrap();
                assert_eq!(backend_deadline(m, stalled), Some(stalled_before));
                assert_eq!(backend_deadline(m, progressing), Some(after_progress));
                assert_eq!(m.startup.last_fact.as_ref(), Some(&repeated_bit));
            }
            f.scope.advance_media(MediaControlEvent::Platform { fact: m2_platform(&binding, 1, time(1, 100)) }, clock_now_ns()).unwrap();
            let _ = f.scope.media_member_snapshot().unwrap();
            {
                let mut g = ledger::lock(true).unwrap(); let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                let m = state_mut(&mut g, i).unwrap();
                assert_eq!(backend_deadline(m, stalled), Some(stalled_before));
                assert_eq!(backend_deadline(m, progressing), Some(after_progress));
                let past = clock_now_ns().checked_sub(1).unwrap();
                if stalled == MediaKind::Video { m.startup.video.backend_deadline = Some(past); }
                else { m.startup.audio.backend_deadline = Some(past); }
            }
            assert!(matches!(f.scope.record_media_output(fact, clock_now_ns()), Err(CoreError::Expired)));
            assert_eq!(f.scope.snapshot().first_error, Some(CoreError::Expired));
            assert!(f.scope.media_member_snapshot().unwrap().stopped);
            f.finish(); idle();
        }
        // H0: the attempt is still live on entry, but switching back to a
        // genuinely stalled track must expire in that same claim call.
        let (f, binding, delayed) = m2_running(Fixture::media_session(3402, limits()), &assets);
        let hold = f.scope.advance_media(MediaControlEvent::Platform { fact: m2_platform(&binding, 1, time(141, 10)) }, clock_now_ns()).unwrap().effect.unwrap();
        let packet = delayed.last().unwrap();
        let timing = f.scope.media_render_timing(f.key.clone(), packet.token, clock_now_ns()).unwrap();
        let mut restored = m2_platform(&binding, 2, time(141, 10));
        restored.video_pending = Some(MediaPendingSample { token: packet.token, pts: timing.pts, duration: timing.duration });
        {
            let mut g = ledger::lock(true).unwrap(); let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
            state_mut(&mut g, i).unwrap().startup.video.backend_deadline = Some(clock_now_ns().checked_sub(1).unwrap());
        }
        assert!(matches!(f.scope.claim_media_effect(hold, restored, clock_now_ns()), Err(CoreError::Expired)));
        assert_eq!(f.scope.snapshot().first_error, Some(CoreError::Expired));
        f.finish(); idle();
    }
}

#[cfg(test)]
mod video_coverage_tests {
    use super::*;

    fn frame(n: i64) -> RationalTime {
        RationalTime { ticks: n, scale: 25, epoch: 0 }
    }

    #[test]
    fn reordered_video_only_extends_the_contiguous_range() {
        let mut coverage = VideoCoverage::default();
        for (time, token) in [(0, 10), (4, 11), (2, 12)] {
            coverage.accept(frame(time), frame(1), 25, time == 0, token).unwrap();
        }
        let span = coverage.contiguous().unwrap();
        assert_eq!((span.through, span.samples), (frame(1), 1));

        coverage.accept(frame(1), frame(1), 25, false, 13).unwrap();
        let span = coverage.contiguous().unwrap();
        assert_eq!((span.through, span.samples), (frame(3), 3));
        assert!(span.independent);
        assert_eq!(span.first_token, 10);

        coverage.accept(frame(3), frame(1), 25, false, 14).unwrap();
        assert_eq!(coverage.count, 1);
        assert_eq!(compare_time(coverage.contiguous().unwrap().through, frame(5)), Ok(0));
        assert!(matches!(coverage.accept(frame(2), frame(1), 25, false, 15), Err(CoreError::InvalidTime)));
    }

    #[test]
    fn video_coverage_accepts_one_tick_rounding_in_either_output_order() {
        let time = |ticks| RationalTime { ticks, scale: 90_000, epoch: 0 };
        let samples = [(0, 1502), (1502, 1502), (3004, 1501),
                       (4505, 1501), (6007, 1502), (7508, 1502)];
        for order in [[0, 1, 2, 3, 4, 5], [0, 4, 2, 1, 3, 5], [0, 5, 4, 3, 2, 1]] {
            let mut coverage = VideoCoverage::default();
            for index in order {
                let (pts, duration) = samples[index];
                coverage.accept(time(pts), time(duration), 90_000, index == 0, index as u64 + 1).unwrap();
            }
            let span = coverage.contiguous().unwrap();
            assert_eq!((coverage.count, span.samples, span.from), (1, 6, time(0)));
            assert_eq!(compare_time(span.through, time(9010)), Ok(0));
            assert!(matches!(coverage.accept(time(9008), time(1501), 90_000, false, 7), Err(CoreError::InvalidTime)));
        }
    }

    #[test]
    fn a_new_independent_span_can_restart_without_bridging_a_gap() {
        let mut coverage = VideoCoverage::default();
        coverage.accept(frame(0), frame(1), 25, true, 10).unwrap();
        coverage.accept(frame(6), frame(1), 25, false, 11).unwrap();
        coverage.accept(frame(5), frame(1), 25, true, 12).unwrap();
        coverage.accept(frame(2), frame(1), 25, false, 13).unwrap();
        let span = coverage.contiguous().unwrap();
        assert_eq!((span.from, span.through, span.samples), (frame(5), frame(7), 2));
        assert_eq!(span.first_token, 12);
        assert!(span.independent);
    }
}

#[cfg(test)]
#[test]
fn live_preroll_respects_the_existing_startup_budget() {
    assert_eq!(preroll_end(1_000_000_000, 10_000_000_000, 4_000), 5_000_000_000);
    assert_eq!(preroll_end(8_000_000_000, 10_000_000_000, 4_000), 9_500_000_000);
    assert!(preroll_end(9_900_000_000, 10_000_000_000, 4_000) < 9_900_000_000);
}

#[cfg(test)]
#[test]
fn translation_preroll_has_a_bounded_deadline_and_can_release_early() {
    use crate::tests::v1_scope;
    v1_scope::idle();
    let f = v1_scope::Fixture::media_session(769, v1_scope::limits());
    let handle = f.scope.resource_scope_handle();
    let start = clock_now_ns();
    translation_preroll(handle, Some(start + 25_000_000_000)).unwrap();
    {
        let g = ledger::lock(false).unwrap();
        let m = state(&g, g.scope_from_handle(handle).unwrap()).unwrap();
        let until = m.startup.live_preroll_until.unwrap();
        assert!(until >= start + 15_000_000_000 && until <= clock_now_ns() + 15_000_000_000);
        assert_eq!(startup_extension(m), 15_000_000_000);
        assert!(m.startup.command.is_none() && m.startup.receipt.is_none());
    }
    let about_to_release = clock_now_ns();
    translation_preroll(handle, None).unwrap();
    {
        let g = ledger::lock(false).unwrap();
        let m = state(&g, g.scope_from_handle(handle).unwrap()).unwrap();
        let until = m.startup.live_preroll_until.unwrap();
        assert!(until >= about_to_release && until <= clock_now_ns());
        assert!(m.startup.command.is_none() && m.startup.receipt.is_none());
    }
    f.finish();
}
