//! One source/recovery controller inside MediaState. No platform work under Ledger.
use super::*;
use crate::media_schedule as schedule;

#[path = "media_history.rs"]
mod history;
pub(crate) use history::update as playback_history;

#[path = "media_abr.rs"]
pub(super) mod abr;

#[path = "media_hls_follow.rs"]
mod hls_follow;

#[path = "media_continuation_log.rs"]
mod continuation_log;
use continuation_log::ContinuationLog;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Job { PairedMap, FollowVideo, FollowAudio, DirectWindow, DashRefresh, Master, VideoChild, AudioChild, VideoInit, AudioInit, VideoKey, AudioKey, VideoUnit, AudioUnit,
    RefreshVideo, RefreshAudio, CandidateVideoInit, CandidateAudioInit, CandidateVideoKey, CandidateAudioKey,
    CandidateVideo, CandidateAudio, VerifyVideoInit, VerifyAudioInit, ContinuousVideoKey, ContinuousAudioKey, ContinuousVideo, ContinuousAudio,
    PrefetchTsRefresh, PrefetchTsKey, PrefetchTsUnit, PrefetchTsTail, PrefetchCachedTsTail }
#[derive(Clone)]
pub(super) struct PartialTsTail {
    pub url: String,
    pub offset: u64,
    pub total_bytes: u64,
    pub continuation: Option<([u8; 16], [u8; 16])>,
    pub ts_state: crate::ts::TsStreamTailState,
    pub base_programme: RationalTime,
    pub video_anchor: RationalTime,
    pub audio_anchor: RationalTime,
}
struct Work { job: Job, id: u64, resource_id: Option<u64>, superseded_by_hold: bool, retried: bool }
impl Work {
    fn is_continuous(&self) -> bool {
        matches!(self.job, Job::ContinuousVideo | Job::ContinuousAudio)
    }
    fn is_continuous_any(&self) -> bool {
        matches!(self.job, Job::ContinuousVideoKey | Job::ContinuousAudioKey | Job::ContinuousVideo | Job::ContinuousAudio)
    }
}
struct HeaderDrain {
    request_id: u64,
    expected_bytes: u64,
    admitted_ns: u64,
    refusal: ContinuousHeaderReject,
    settling: bool,
}
struct Effect { command: MediaEffectCommand, claimed: bool }
#[path = "media_window.rs"]
mod window;
#[derive(Clone, Copy, PartialEq, Eq)]
enum DirectKind { Ts, Flv, Audio, Mkv, IsoBmff }

enum StreamTail {
    Ts(Option<crate::ts::TsStreamTailState>),
    Flv(Option<crate::flv::FlvTail>),
    Audio(Option<crate::ts::AudioStreamTail>),
    Mkv(Option<crate::mkv::MkvStreamTail>),
    IsoBmff(Option<crate::fmp4::IsoBmffStreamTail>),
}
struct DirectStream {
    window: window::Window,
    deferred_bytes: usize,
    tail: StreamTail,
    pending: Vec<u8>,
    origin: Option<(RationalTime, RationalTime, RationalTime)>,
}
impl DirectStream {
    fn retained_limit(&self) -> usize {
        match &self.tail {
            StreamTail::Ts(_) => PARSE_RESERVATION as usize,
            StreamTail::IsoBmff(_) => 40 * 1024 * 1024,
            StreamTail::Flv(_) | StreamTail::Audio(_) | StreamTail::Mkv(_) => window::RETAINED_LIMIT,
        }
    }

    fn retain(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        if bytes.len() > self.retained_limit().saturating_sub(self.usage()) {
            return Err(CoreError::Budget);
        }
        self.pending.try_reserve_exact(bytes.len()).map_err(|_| CoreError::Allocation)?;
        self.pending.extend_from_slice(bytes);
        Ok(())
    }

    fn retry(&mut self, bytes: &[u8]) -> Result<(), CoreError> {
        if self.pending.is_empty() { self.retain(bytes)?; }
        if self.usage() >= self.retained_limit() { return Err(CoreError::Budget); }
        Ok(())
    }

    fn usage(&self) -> usize {
        self.pending.capacity() + match &self.tail {
            StreamTail::Ts(Some(t)) => t.retained_bytes(),
            StreamTail::Flv(Some(t)) => t.retained_bytes(),
            StreamTail::Audio(Some(t)) => t.retained_bytes(),
            StreamTail::Mkv(Some(t)) => t.retained_bytes(),
            StreamTail::IsoBmff(Some(t)) => t.retained_bytes(),
            _ => 0,
        }
    }
}
struct DashCursor {
    misses: u8,
    rows: [std::collections::VecDeque<ScheduledPlaylist>; 2],
    refresh: [bool; 2],
    earliest: u64,
}

fn row_end(row: &ScheduledPlaylist) -> Result<RationalTime, CoreError> {
    map_programme(row.programme_date_time, row.duration)
}

impl DashCursor {
    // Each cursor advances only when its own media is published. At a common
    // boundary retain the atomic pair path, otherwise extend the shorter track.
    fn next_track(&self, old: &[Option<ScheduledPlaylist>; 2]) -> Result<Option<usize>, CoreError> {
        let [Some(v), Some(a)] = old else { return Err(CoreError::InvalidState); };
        let skew = crate::time::subtract(row_end(v)?, row_end(a)?)?;
        let shorter = if skew.ticks < 0 { 0 } else { 1 };
        if skew.ticks.unsigned_abs() as u128 * 1000 <= skew.scale as u128 * 100
            && self.rows.iter().all(|q| !q.is_empty()) {
            return Ok(None);
        }
        if self.rows[shorter].is_empty() && !self.refresh[shorter] {
            return Ok(Some(1 - shorter));
        }
        Ok(Some(shorter))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CaptionTsPrefetch {
    Available,
    Fetching { until: u64 },
    Finished,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CachedTsTail {
    Waiting,
    Ready,
    Attempted { until: u64 },
}

pub(super) struct Recovery {
    history: history::Session,
    retry_start_rate: Option<u64>,
    direct: Option<DirectStream>,
    dash: Option<DashCursor>,
    follow: Option<hls_follow::Follow>,
    pub phase: MediaRecoveryPhase,
    pub installed: bool,
    pub(super) source_revision: u64,
    next_job: Option<Job>,
    pending: Option<Work>,
    header_drain: Option<HeaderDrain>,
    local_index: Option<crate::fmp4::IsoBmffStreamTail>,
    indexed_file: Option<u64>,
    vod_duration_ms: u64,
    pub(super) old_rows: [Option<ScheduledPlaylist>; 2],
    pub(super) candidate_rows: [Option<ScheduledPlaylist>; 2],
    pub(super) continuous_rows: [Option<ScheduledPlaylist>; 2],
    // Number of verified audio continuations whose video rows are still
    // at the front of the source queue, in their original order.
    audio_ahead: usize,
    retry_after_fact: Option<u64>,
    continuous_attempted: bool,
    continuous_committed: bool,
    effect: Option<Effect>,
    receipts: [Option<MediaEffectReceipt>; 3],
    pub(super) episode: Option<u64>,
    born: Option<u64>,
    deadline: u64,
    pub(super) admission_floor_ns: u64,
    startup_extension_ns: u64,
    rebuffer_holds: u8,
    held: Option<RationalTime>,
    target: Option<RationalTime>,
    boundary: Option<RationalTime>,
    first_reject: Option<MediaRecoveryReject>,
    fact: Option<MediaPlatformFact>,
    platform_observed_ns: Option<u64>,
    next_refresh: u64,
    configure_issued: bool,
    functional: bool,
    resume_applied: bool,
    last_receipt_slot: Option<usize>,
    last_ack: Option<MediaStartupAck>,
    pub(super) last_source_error: Option<CoreError>,
    video_outputs: u32,
    audio_outputs: u32,
    has_more: bool,
    pub(super) format_changed: bool,
    pub(super) variants: Vec<crate::source::MasterVariant>,
    pub(super) variant_idx: usize,
    pub(super) startup_failovers: u8,
    pub(super) startup_retry_variant: bool,
    abr: abr::Controller,
    pub(super) abr_boundary: Option<u64>,
    fetch_started_ns: u64,
    pub(super) skipped_ts: bool,
    ts_queue: std::collections::VecDeque<ScheduledPlaylist>,
    caption_ts_prefetch: CaptionTsPrefetch,
    cached_ts_tail: CachedTsTail,
    pub(super) polls: [schedule::Poll; 2],
    ts_more_listed: bool,
    resume_final_tail: bool,
    first_ts_replay: Option<FirstTsReplay>,
    pub(super) partial_ts_tail: Option<PartialTsTail>,
    pub(super) completed: bool,
}
impl Recovery {
    pub(super) fn start_rate(&self, top: &crate::source::MasterVariant) -> Option<u64> {
        self.retry_start_rate.or_else(|| self.history.start_rate(top))
    }

    pub(super) fn trial_url(&self) -> Option<&str> {
        if !matches!(self.next_job, Some(Job::PrefetchTsRefresh | Job::FollowVideo)) { return None; }
        Some(self.variants.get(self.abr.pending?)?.selected.video.as_str())
    }

    pub(super) fn note_playlist(&mut self, kind: MediaKind, hints: schedule::HlsHints,
        last: &ScheduledPlaylist, now: u64) {
        let poll = &mut self.polls[track(kind)];
        poll.hints = hints;
        poll.record(last, now);
    }

    pub(super) fn reset_audio_follow(&mut self) {
        if let Some(follow) = self.follow.as_mut() {
            follow.rows[1].clear();
        }
        self.polls[1].due = 0;
    }

    fn new(deadline: u64, admission_floor_ns: u64) -> Self {
        Self { history: Default::default(), retry_start_rate: None, direct: None, dash: None, follow: None, phase: MediaRecoveryPhase::Loading, installed: false, source_revision: 1,
            next_job: Some(Job::Master), pending: None, header_drain: None, vod_duration_ms: 0, local_index: None, indexed_file: None, old_rows: [None, None], candidate_rows: [None, None],
            continuous_rows: [None, None], audio_ahead: 0, retry_after_fact: None, continuous_attempted: false, continuous_committed: false, rebuffer_holds: 0,
            effect: None, receipts: [None, None, None], episode: None, born: None, deadline, admission_floor_ns, startup_extension_ns: 0,
            held: None, target: None, boundary: None, first_reject: None, fact: None, platform_observed_ns: None, next_refresh: 0,
            configure_issued: false, functional: false, resume_applied: false, last_receipt_slot: None, last_ack: None, last_source_error: None, video_outputs: 0, audio_outputs: 0, has_more: false, format_changed: false, variants: Vec::new(), variant_idx: 0, startup_failovers: 0, startup_retry_variant: false, abr: Default::default(), abr_boundary: None, fetch_started_ns: 0, skipped_ts: false, ts_queue: std::collections::VecDeque::new(), caption_ts_prefetch: CaptionTsPrefetch::Available, cached_ts_tail: CachedTsTail::Waiting, polls: Default::default(), ts_more_listed: false, resume_final_tail: false, first_ts_replay: None, partial_ts_tail: None, completed: false }
    }
    // Bound each operation within the containing startup or recovery attempt.
    // The clock is monotonic; wakeups and duplicate playlist reads never renew it.
    pub(super) fn startup_limit(&self) -> u64 {
        self.admission_floor_ns.saturating_add(10_000_000_000).saturating_add(self.startup_extension_ns)
    }

    pub(super) fn request_budget(&self, kind: FetchKind) -> u64 {
        let media = self.continuous_rows.iter().chain(self.old_rows.iter()).flatten()
            .filter_map(|row| {
                let d = row.duration;
                if d.ticks <= 0 || d.scale == 0 { return None; }
                Some((d.ticks as u128 * 1_000_000_000 / u128::from(d.scale)).min(8_000_000_000) as u64)
            }).max().unwrap_or(3_000_000_000);
        match kind {
            FetchKind::Master => 5_000_000_000,
            FetchKind::VideoPlaylist | FetchKind::AudioPlaylist | FetchKind::Key => 5_000_000_000,
            FetchKind::Initialization => 5_000_000_000,
            FetchKind::Media if self.direct_active() => 5_000_000_000,
            FetchKind::Media => (media + media / 2 + 1_000_000_000).clamp(4_000_000_000, 8_000_000_000),
        }
    }

    pub(super) fn active_episode_deadline(&self) -> Option<u64> {
        if self.completed || self.episode.is_none()
            || (self.phase == MediaRecoveryPhase::Resumed && self.functional) { return None; }
        // A withdrawn, never-actuated Hold remains history, not a live lease.
        if self.phase == MediaRecoveryPhase::Running && self.effect.is_none()
            && self.held.is_none() && self.target.is_none() { return None; }
        Some(self.deadline)
    }
    pub(super) fn direct_window_bytes(&self, available: u64, queued: u64) -> Option<u64> {
        let d = self.direct.as_ref()?;
        Some(d.window.next(d.pending.len() + d.deferred_bytes, d.usage(), d.retained_limit(), available, queued))
    }
    pub(super) fn direct_active(&self) -> bool { self.direct.is_some() }
    pub(super) fn dash_active(&self) -> bool { self.dash.is_some() }
    fn continuation_ready(&self) -> bool {
        !self.continuous_attempted && self.continuous_rows.iter().any(Option::is_some)
    }
    fn final_hls_audio(&self) -> bool {
        self.audio_ahead == 0 && self.follow.is_some() && self.continuous_rows[0].is_none() && self.continuous_rows[1].is_some()
    }
    fn has_final_hls_audio(&self) -> bool {
        self.follow.as_ref().zip(self.old_rows[1].as_ref())
            .is_some_and(|(follow, audio)| follow.has_final_audio(audio))
    }
    pub(super) fn usage(&self) -> u64 {
        self.direct.as_ref().map_or(0, DirectStream::usage) as u64
        + self.dash.as_ref().map_or(0, |d| d.rows.iter().map(|q| q.capacity()).sum::<usize>() * size_of::<ScheduledPlaylist>()) as u64
        + self.partial_ts_tail.as_ref().map_or(0, |t| t.url.capacity() + t.ts_state.retained_bytes()) as u64
        + self.follow.iter().flat_map(|f| f.rows.iter()).map(|q| q.capacity() * size_of::<ScheduledPlaylist>()).sum::<usize>() as u64
        + (self.ts_queue.capacity() * size_of::<ScheduledPlaylist>()) as u64
        + (self.abr.tail.capacity() * size_of::<ScheduledPlaylist>()) as u64
        + (self.variants.capacity() * size_of::<crate::source::MasterVariant>()) as u64
        + self.variants.iter().filter_map(|v| v.subtitle_group.as_deref()).map(str::len).sum::<usize>() as u64
        + self.variants.iter().map(|v| v.selected.video.capacity() + v.selected.audio.capacity()).sum::<usize>() as u64
        + self.old_rows.iter().chain(self.candidate_rows.iter()).chain(self.continuous_rows.iter()).flatten().chain(self.ts_queue.iter()).chain(self.abr.tail.iter()).chain(self.follow.iter().flat_map(|f| f.rows.iter().flatten())).chain(self.dash.iter().flat_map(|d| d.rows.iter().flatten())).map(|p|
            p.url.capacity() + p.digest.capacity() + p.media_url.capacity() + p.initialization_url.capacity()
            + p.key_uri.as_ref().map(|u| u.capacity()).unwrap_or(0)
            + p.key_iv.as_ref().map(|v| v.capacity()).unwrap_or(0)).sum::<usize>() as u64
    }
    pub(super) fn effects_returned(&self) -> bool { self.effect.as_ref().is_none_or(|e| !e.claimed) }
    pub(super) fn permits_continuous_request(&self, url: &str, start: Option<u64>, length: Option<u64>) -> bool {
        self.phase == MediaRecoveryPhase::Running && self.continuous_attempted
            && self.continuous_rows.iter().flatten().any(|row| {
                row.media_url == url && row.range_start == start && row.range_length == length
            })
    }
    pub(super) fn permits_continuous_key(&self, url: &str) -> bool {
        self.phase == MediaRecoveryPhase::Running && self.continuous_attempted
            && self.continuous_rows.iter().flatten().any(|row| {
                row.key_uri.as_deref() == Some(url)
            })
    }
    pub(super) fn stop(&mut self) {
        if self.phase == MediaRecoveryPhase::Returned { return; }
        self.direct = None; self.dash = None; self.follow = None;
        self.partial_ts_tail = None;
        self.ts_queue = std::collections::VecDeque::new();
        self.abr.tail = std::collections::VecDeque::new();
        self.variants = Vec::new();
        self.abr = Default::default();
        self.abr_boundary = None;
        self.phase = MediaRecoveryPhase::Stopping; self.next_job = None;
        if self.effects_returned() { self.effect = None; }
        self.old_rows = [None, None]; self.candidate_rows = [None, None];
        self.continuous_rows = [None, None];
    }
    pub(super) fn returned(&mut self) { self.stop(); self.pending = None; self.header_drain = None; self.phase = MediaRecoveryPhase::Returned; }
}
fn r(g: &ledger::Ledger, i: usize) -> Result<&Recovery, CoreError> { state(g, i)?.recovery.as_ref().ok_or(CoreError::InvalidState) }
fn rm(g: &mut ledger::Ledger, i: usize) -> Result<&mut Recovery, CoreError> { state_mut(g, i)?.recovery.as_mut().ok_or(CoreError::InvalidState) }
fn track(k: MediaKind) -> usize { if k == MediaKind::Video { 0 } else { 1 } }
fn blank(phase: MediaRecoveryPhase) -> MediaAdvance {
    MediaAdvance { phase, fetch: None, effect: None, observe_at_ns: None, initializations: vec![], cancel_native: false, rejected: None }
}
fn reject(g: &mut ledger::Ledger, i: usize, reason: MediaRecoveryReject) -> Result<(), CoreError> {
    rm(g, i)?.first_reject.get_or_insert(reason); Ok(())
}
fn same_row(a: &ScheduledPlaylist, b: &ScheduledPlaylist) -> bool {
    a.sequence == b.sequence && a.discontinuity == b.discontinuity
        && a.same_initialization(b)
        && a.duration == b.duration
        && a.range_start == b.range_start && a.range_length == b.range_length
}
// Stack-only parse facts, never persisted as recovery policy or authority.
pub(super) struct PlaylistParseObservation {
    pub key: ScopeKey,
    pub request_id: u64,
    pub request_kind: FetchKind,
    pub core_now_ns: u64,
    pub core_domain: Id128,
    pub revoked: bool,
}

#[cfg(any(debug_assertions, test))]
fn quality_missing_record(source: &Recovery, binding: Option<&MediaRendererBinding>,
    kind: MediaKind, old: &ScheduledPlaylist, next: i64, observation: &PlaylistParseObservation) -> Option<String> {
    let binding = binding?;
    let receipt = source.receipts[0].as_ref()?;
    let held = source.held?;
    let command = &receipt.command;
    let pending = source.pending.as_ref()?;
    // Preparing is the actual refresh/parse phase after Applied Hold.
    // Historical first_reject is deliberately not a witness input.
    if observation.revoked || source.completed || source.phase != MediaRecoveryPhase::Preparing
        || kind != MediaKind::Video || old.sequence != 0 || next != 1
        || observation.request_kind != FetchKind::VideoPlaylist || observation.request_id == 0
        || pending.job != Job::RefreshVideo || pending.id != observation.request_id
        || observation.key != binding.key || observation.core_domain != binding.key.clock_domain
        || source.fact.as_ref().is_none_or(|fact| fact.binding != *binding)
        || command.binding != *binding || command.kind != MediaEffectKind::Hold
        || Some(command.episode) != source.episode || command.source_revision != source.source_revision
        || command.deadline_ns != source.deadline || observation.core_now_ns >= source.deadline
        || source.born.is_none_or(|born| observation.core_now_ns < born)
        || !receipt.succeeded || !receipt.rate_is_zero || receipt.rate_is_one
        || receipt.actuation_sequence == 0 || receipt.actual_clock != held
        || source.last_receipt_slot != Some(0) || source.last_ack != Some(MediaStartupAck::Applied) {
        return None;
    }
    let key = &binding.key;
    Some(format!(concat!("TVE_QUALITY_GATE {{\"schema\":1,\"event\":\"video_missing\",",
        "\"pid\":{},\"source_hi\":{},\"source_lo\":{},\"source_generation\":{},",
        "\"request_hi\":{},\"request_lo\":{},\"host_generation\":{},\"key_clock_hi\":{},\"key_clock_lo\":{},",
        "\"renderer_generation\":{},\"axis_hi\":{},\"axis_lo\":{},\"schedule_revision\":{},",
        "\"episode\":{},\"hold_command_id\":{},\"source_revision\":{},\"deadline_core_ns\":{},",
        "\"core_domain_hi\":{},\"core_domain_lo\":{},\"core_now_ns\":{},",
        "\"held_ticks\":{},\"held_scale\":{},\"held_epoch\":{},",
        "\"phase\":\"preparing\",\"track\":\"video\",\"old_msn\":0,\"next_msn\":1,",
        "\"parse\":\"missing-next-row\",\"parse_request_id\":{},\"request_kind\":\"video-playlist\",\"revoked\":false}}\n"),
        std::process::id(), key.source.hi, key.source.lo, key.source_generation,
        key.request.hi, key.request.lo, key.host_generation, key.clock_domain.hi, key.clock_domain.lo,
        binding.renderer_generation, binding.programme_axis.hi, binding.programme_axis.lo, binding.schedule_revision,
        command.episode, command.command_id, source.source_revision, source.deadline,
        observation.core_domain.hi, observation.core_domain.lo, observation.core_now_ns,
        held.ticks, held.scale, held.epoch, observation.request_id))
}

// Consecutive muxed TS segments can cross one or more discontinuity tags
// without a new initialization map. The demuxed random-access point is checked at publish.
fn adjacent_ts(old: &ScheduledPlaylist, next: &ScheduledPlaylist) -> bool {
    old.initialization_url.is_empty() && next.initialization_url.is_empty()
        && schedule::is_next_sequence(old.sequence, next.sequence)
        && next.discontinuity > old.discontinuity
}

fn live_ts_discontinuity(old: &ScheduledPlaylist, next: &ScheduledPlaylist) -> bool {
    old.initialization_url.is_empty() && next.initialization_url.is_empty()
        && !next.end_list
        && next.sequence > old.sequence
        && next.discontinuity > old.discontinuity
}

fn muxed_hls(m: &MediaState) -> bool {
    m.selected.as_ref().is_some_and(|s| s.video == s.audio)
        && m.playlists.iter().any(|(k, _)| *k == MediaKind::Video)
        && m.recovery.as_ref().is_some_and(|s| !s.direct_active() && !s.dash_active())
}

fn split_ts_hls(m: &MediaState) -> bool {
    m.selected.as_ref().is_some_and(|s| s.video != s.audio)
        && m.playlists.iter().any(|(_, p)| p.initialization_url.is_empty())
        && m.recovery.as_ref().is_some_and(|s| !s.direct_active() && !s.dash_active())
}

fn align_audio_start(video: &ScheduledPlaylist, rows: &[ScheduledPlaylist]) -> Option<usize> {
    if let Some(vpdt) = video.source_programme_time {
        let vend = map_programme(vpdt, video.duration).ok()?;
        let mut best: Option<(u128, bool, usize)> = None;
        for (idx, row) in rows.iter().enumerate() {
            let Some(apdt) = row.source_programme_time else { continue; };
            let Ok(aend) = map_programme(apdt, row.duration) else { continue; };
            if compare_time(aend, vpdt).unwrap_or(-1) <= 0 || compare_time(apdt, vend).unwrap_or(1) >= 0 {
                continue;
            }
            let Ok(delta) = crate::time::subtract(apdt, vpdt) else { continue; };
            let dist_ns = u128::from(delta.ticks.unsigned_abs()) * 1_000_000_000 / u128::from(delta.scale);
            let same_seq = row.sequence == video.sequence && row.discontinuity == video.discontinuity;
            let key = (dist_ns, !same_seq, idx);
            if best.is_none_or(|b| key < b) { best = Some(key); }
        }
        if let Some((_, _, idx)) = best { return Some(idx); }
    }
    rows.iter().position(|row| row.sequence == video.sequence && row.discontinuity == video.discontinuity)
}

// Resume the local presentation axis after dropping a live TS segment.
pub(super) fn skipped_ts_floor(
    m: &MediaState,
    mapping: &MediaRenderMapping,
    now: u64,
) -> Result<Option<RationalTime>, CoreError> {
    let Some(source) = m.recovery.as_ref().filter(|s| {
        s.skipped_ts && s.phase == MediaRecoveryPhase::Running
    }) else { return Ok(None); };
    let Some(fact) = source.fact.as_ref().filter(|f| {
        f.rate_is_one && !f.configuring && f.binding == mapping.binding
    }) else { return Ok(None); };
    let Some(observed) = source.platform_observed_ns else { return Ok(None); };
    resume_programme_floor(mapping.origin_programme, fact.clock, observed, now)
}

fn resume_programme_floor(
    origin: RationalTime,
    clock: RationalTime,
    observed: u64,
    now: u64,
) -> Result<Option<RationalTime>, CoreError> {
    // Use the Rust clock for observation age. Native monotonic timestamps use
    // a different origin. Avoid extrapolating a clock we have not seen recently.
    let Some(age) = now.checked_sub(observed).filter(|&age| age <= 500_000_000)
    else { return Ok(None); };
    if clock.scale == 0 { return Err(CoreError::InvalidTime); }
    // Round the synthetic floor up once to the MPEG-TS clock grid. Mixing
    // arbitrary nanoseconds with 90 kHz packet offsets otherwise creates
    // denominators that cannot be passed to CMTime. Packet PTS and DTS
    // remain exact, and both tracks receive the same shift.
    const NS_PER_SECOND: i128 = 1_000_000_000;
    let scale = i128::from(clock.scale);
    let elapsed = i128::from(age) + 250_000_000;
    let numerator = (i128::from(clock.ticks) * NS_PER_SECOND + elapsed * scale)
        * i128::from(crate::ts::TS_TIMESCALE);
    let denominator = scale * NS_PER_SECOND;
    let rounded = numerator.div_euclid(denominator)
        + i128::from(numerator.rem_euclid(denominator) != 0);
    let target = RationalTime {
        ticks: i64::try_from(rounded).map_err(|_| CoreError::Overflow)?,
        scale: crate::ts::TS_TIMESCALE,
        epoch: clock.epoch,
    };
    Ok(Some(map_programme(origin, target)?))
}

#[cfg(test)]
#[test]
fn skipped_ts_recovery_uses_fresh_clock_with_decode_lead() {
    let origin = RationalTime { ticks: 100, scale: 1, epoch: 0 };
    let clock = RationalTime { ticks: 1376, scale: 1, epoch: 0 };
    let result = resume_programme_floor(origin, clock, 10_000_000_000, 10_050_000_000).unwrap();
    assert_eq!(result, Some(RationalTime { ticks: 14763, scale: 10, epoch: 0 }));
    assert_eq!(resume_programme_floor(origin, clock, 10, 500_000_011).unwrap(), None);
    assert_eq!(resume_programme_floor(origin, clock, 10, 9).unwrap(), None);
}

#[cfg(test)]
#[test]
fn skipped_ts_recovery_preserves_native_pts_and_dts() {
    // A one-nanosecond difference is normal for a host clock observation.
    // A TS packet's PTS and DTS must still fit the native signed timescale.
    let origin = RationalTime { ticks: 100, scale: 1, epoch: 0 };
    let clock = RationalTime { ticks: 5806, scale: 1, epoch: 0 };
    let floor = resume_programme_floor(origin, clock, 10_000_000_000, 10_050_000_001)
        .unwrap().unwrap();
    let render_base = crate::time::subtract(floor, origin).unwrap();
    for ticks in [3003, -3003, 1920] {
        let shift = RationalTime { ticks, scale: 90_000, epoch: 0 };
        let projected = map_programme(render_base, shift).unwrap();
        assert!(crate::time::native_time(projected).is_ok(), "unusable native time: {projected:?}");
    }
    let threshold = map_programme(clock, RationalTime { ticks: 300_000_001, scale: 1_000_000_000, epoch: 0 }).unwrap();
    assert!(compare_time(render_base, threshold).unwrap() >= 0);
    assert!(compare_time(
        render_base,
        map_programme(clock, RationalTime { ticks: 300_012, scale: 1_000_000, epoch: 0 }).unwrap()
    ).unwrap() <= 0);
}

// A sliding manifest or a new epoch can reset the playlist clock or
// introduce a wall-clock PDT. Preserve the source timestamp for diagnostics;
// the renderer follows consecutive segment durations on the existing axis.
fn align_ts(old: &ScheduledPlaylist, next: &mut ScheduledPlaylist) -> Result<(), CoreError> {
    if schedule::is_next_sequence(old.sequence, next.sequence) {
        next.programme_date_time = map_programme(old.programme_date_time, old.duration)?;
    }
    Ok(())
}

fn queue_ts(source: &mut Recovery, row: &ScheduledPlaylist, next: &[ScheduledPlaylist]) -> Result<(), CoreError> {
    source.has_more = !row.end_list || !next.is_empty();
    source.ts_queue.clear();
    source.ts_more_listed = false;
    for item in next.iter().take(schedule::lookahead(row, 6)) {
        let prev = source.ts_queue.back().unwrap_or(row);
        if !schedule::is_next_sequence(prev.sequence, item.sequence) || item.discontinuity < prev.discontinuity
            || !item.same_initialization(prev)
            || (!prev.initialization_url.is_empty() && item.discontinuity != prev.discontinuity) { break; }
        let mut entry = item.clone();
        align_ts(prev, &mut entry)?;
        source.ts_queue.push_back(entry);
    }
    source.ts_more_listed = next.len() > source.ts_queue.len();
    Ok(())
}

pub(super) fn try_startup_variant_failover(m: &mut MediaState) -> bool {
    let Some(source) = m.recovery.as_mut() else { return false; };
    if source.phase != MediaRecoveryPhase::Loading || !m.units.is_empty()
        || source.startup_failovers >= 2 || source.variants.len() < 2
    {
        return false;
    }
    let current_video = source.variants.get(source.variant_idx).map(|v| v.selected.video.as_str());
    let len = source.variants.len();
    let next_idx = (1..len)
        .map(|step| (source.variant_idx + step) % len)
        .find(|&idx| Some(source.variants[idx].selected.video.as_str()) != current_video);
    let Some(next_idx) = next_idx else { return false; };
    source.variant_idx = next_idx;
    source.startup_failovers += 1;
    source.startup_retry_variant = true;
    source.old_rows = [None, None];
    source.follow = None;
    source.ts_queue.clear();
    source.continuous_rows = [None, None];
    m.playlists.clear();
    m.selected = Some(source.variants[next_idx].selected.clone());
    m.reaccount();
    true
}

pub(super) fn select_playlist(m: &mut MediaState, kind: MediaKind, rows: Vec<ScheduledPlaylist>,
    _observation: PlaylistParseObservation) -> Result<(ScheduledPlaylist, Option<String>), CoreError> {
    #[cfg(debug_assertions)]
    let binding = m.startup.mapping.as_ref().map(|mapping| &mapping.binding);
    let ts = kind == MediaKind::Video && muxed_hls(m);
    let is_split = m.selected.as_ref().is_some_and(|s| s.video != s.audio);
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    let n = track(kind);
    if source.phase == MediaRecoveryPhase::Loading {
        if rows.is_empty() { return Err(CoreError::Unsupported); }
        if kind == MediaKind::Video {
            source.vod_duration_ms = if rows.last().is_some_and(|row| row.end_list) {
                rows.iter().fold(0u64, |n, r| n.saturating_add(schedule::nanos(r.duration).unwrap_or(0))) / 1_000_000
            } else { 0 };
        }
        let start_idx = if kind == MediaKind::Audio {
            source.old_rows[0].as_ref()
                .and_then(|video| align_audio_start(video, &rows))
                .unwrap_or_else(|| source.polls[n].start(&rows))
        } else {
            source.polls[n].start(&rows)
        };
        let row = rows[start_idx].clone();
        if kind == MediaKind::Video && !is_split {
            if !row.initialization_url.is_empty() { source.old_rows[1] = Some(row.clone()); }
            queue_ts(source, &row, &rows[start_idx + 1..])?;
        }
        else if kind == MediaKind::Video { source.has_more = !row.end_list || start_idx + 1 < rows.len(); }
        if kind == MediaKind::Video && is_split {
            let follow = source.follow.get_or_insert_with(Default::default);
            follow.ingest(n, &row, &rows)?;
            if let Some(pair) = follow.pair() { source.continuous_rows = pair; }
        } else if kind == MediaKind::Audio {
            if is_split && source.follow.is_some() {
                let follow = source.follow.as_mut().unwrap();
                follow.ingest(n, &row, &rows)?;
                if let Some(pair) = follow.pair() { source.continuous_rows = pair; }
            } else {
                source.follow = None;
            }
        }
        source.old_rows[n] = Some(row.clone()); return Ok((row, None));
    }
    let old = source.old_rows[n].as_ref().ok_or(CoreError::InvalidIdentity)?.clone();
    let switching_video = n == 0
        && source.pending.as_ref().is_some_and(|work| work.job == Job::FollowVideo)
        && source.abr.pending.is_some();
    if !switching_video {
        if let Some(prior) = rows.iter().find(|p| p.sequence == old.sequence) {
            if prior.discontinuity > old.discontinuity
                || (prior.discontinuity == old.discontinuity && !prior.same_initialization(&old)) {
                return Err(CoreError::InvalidTime);
            }
            if !same_row(&old, prior) { return Err(CoreError::InvalidIdentity); }
        }
    }
    if source.pending.as_ref().is_some_and(|work| matches!(work.job, Job::FollowVideo | Job::FollowAudio)) {
        if source.phase != MediaRecoveryPhase::Running || source.source_revision != 1 {
            return Err(CoreError::StaleAck);
        }
        let follow = source.follow.as_mut().ok_or(CoreError::InvalidState)?;
        follow.ingest(n, &old, &rows)?;
        if switching_video {
            let committed = !follow.rows[0].is_empty();
            let next_idx = source.abr.pending.ok_or(CoreError::InvalidState)?;
            let was_downshift = source.abr.is_downshift(&source.variants, source.variant_idx);
            let now = _observation.core_now_ns;
            if committed {
                source.variant_idx = next_idx;
                let new_video_url = source.variants[next_idx].selected.video.clone();
                if let Some(sel) = m.selected.as_mut() {
                    sel.video = new_video_url;
                }
            }
            let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
            source.abr.settled(now, committed, was_downshift);
        }
        return Ok((old, None));
    }
    let next = old.sequence.checked_add(1).ok_or(CoreError::Overflow)?;
    let candidate_idx = rows.iter().position(|p| schedule::is_next_sequence(old.sequence, p.sequence)).or_else(|| {
        // Live window jumped past old.sequence + 1: recover by picking near live edge.
        if !rows.is_empty() && !rows[0].end_list && rows[0].sequence > next {
            let idx = source.polls[n].start(&rows);
            let jump = &rows[idx];
            if jump.discontinuity >= old.discontinuity {
                return Some(idx);
            }
        }
        None
    });
    if let Some(idx) = candidate_idx {
        let mut value = rows[idx].clone();
        if value.discontinuity < old.discontinuity { return Err(CoreError::Unsupported); }
        let ts_track = old.initialization_url.is_empty() && value.initialization_url.is_empty();
        let split_change = !ts && !ts_track && (!value.same_initialization(&old)
            || value.discontinuity != old.discontinuity);
        if ts && !old.initialization_url.is_empty() && !value.initialization_url.is_empty()
            && value.sequence == next && value.discontinuity.saturating_sub(old.discontinuity) <= 1 {
            align_ts(&old, &mut value)?;
        } else if split_change {
            // A held refresh is only a proposal. Both inits and the actual
            // samples are checked again before InstallContinuation.
            if source.phase != MediaRecoveryPhase::Preparing || source.held.is_none()
                || !source.old_rows.iter().all(|r| r.as_ref().is_some_and(clear_split))
                || !adjacent_split(&old, &value) {
                return Err(CoreError::InvalidTime);
            }
            value.programme_date_time = map_programme(old.programme_date_time, old.duration)?;
        } else if !value.same_initialization(&old)
            || (value.discontinuity > old.discontinuity && !adjacent_ts(&old, &value) && !live_ts_discontinuity(&old, &value)) {
            return Err(CoreError::InvalidTime);
        } else if ts && source.skipped_ts {
            // One unpublished live unit was abandoned. Do not insert its
            // duration into the playback clock or alter the source PDT.
            if value.sequence != next && !live_ts_discontinuity(&old, &value) {
                return Err(CoreError::InvalidTime);
            }
            if value.discontinuity < old.discontinuity {
                return Err(CoreError::InvalidTime);
            }
            value.programme_date_time = old.programme_date_time;
        } else if ts && value.sequence == next {
            align_ts(&old, &mut value)?;
        } else if compare_time(value.programme_date_time, old.programme_date_time)? <= 0 {
            value.programme_date_time = map_programme(old.programme_date_time, old.duration)?;
        }
        if kind == MediaKind::Video && !is_split { queue_ts(source, &value, &rows[idx + 1..])?; }
        else if kind == MediaKind::Video { source.has_more = !value.end_list || idx + 1 < rows.len(); }
        source.candidate_rows[n] = Some(value.clone()); Ok((value, None))
    } else {
        #[cfg(debug_assertions)]
        let diagnostic = quality_missing_record(source, binding, kind, &old, next, &_observation);
        #[cfg(not(debug_assertions))]
        let diagnostic = None;
        source.candidate_rows[n] = None;
        if rows.last().is_some_and(|p| p.end_list && p.sequence == old.sequence) {
            if let Some(row) = &mut source.old_rows[n] { row.end_list = true; }
            if kind == MediaKind::Video { source.has_more = false; }
        }
        source.first_reject.get_or_insert(MediaRecoveryReject::SourceNotPublished);
        // No external IO under Ledger. Keep the decision's original clock and
        // identity while its value travels to the successful parse return.
        Ok((old.clone(), diagnostic))
    }
}
fn request(g: &mut ledger::Ledger, i: usize, job: Job, now: u64) -> Result<FetchRequest, CoreError> {
    let selected = state(g, i)?.selected.as_ref();
    let (kind, url, range) = match job {
        Job::Master => return Err(CoreError::InvalidState),
        Job::PrefetchTsRefresh if r(g,i)?.trial_url().is_some() =>
            (FetchKind::VideoPlaylist, r(g,i)?.trial_url().ok_or(CoreError::InvalidState)?.to_owned(), (None,None)),
        Job::FollowVideo => {
            let source = r(g, i)?;
            let base = if let Some(next_idx) = source.abr.pending {
                source.variants.get(next_idx).map(|v| v.selected.video.clone())
                    .unwrap_or_else(|| selected.map(|s| s.video.clone()).unwrap_or_default())
            } else {
                selected.ok_or(CoreError::InvalidState)?.video.clone()
            };
            let url = if source.abr.pending.is_some() {
                base
            } else {
                crate::source::blocking_reload_url(&base, &source.polls[0].hints)
            };
            (FetchKind::VideoPlaylist, url, (None, None))
        }
        Job::PrefetchTsRefresh => {
            let base = selected.ok_or(CoreError::InvalidState)?.video.clone();
            let url = crate::source::blocking_reload_url(&base, &r(g, i)?.polls[0].hints);
            (FetchKind::VideoPlaylist, url, (None, None))
        }
        Job::DashRefresh | Job::VideoChild | Job::RefreshVideo => (FetchKind::VideoPlaylist, selected.ok_or(CoreError::InvalidState)?.video.clone(), (None,None)),
        Job::FollowAudio => {
            let base = selected.ok_or(CoreError::InvalidState)?.audio.clone();
            let url = crate::source::blocking_reload_url(&base, &r(g, i)?.polls[1].hints);
            (FetchKind::AudioPlaylist, url, (None, None))
        }
        Job::AudioChild | Job::RefreshAudio => (FetchKind::AudioPlaylist, selected.ok_or(CoreError::InvalidState)?.audio.clone(), (None,None)),
        Job::ContinuousVideoKey | Job::ContinuousAudioKey => {
            let n = if job == Job::ContinuousAudioKey { 1 } else { 0 };
            let row = r(g, i)?.continuous_rows[n].as_ref().ok_or(CoreError::InvalidState)?;
            (FetchKind::Key, row.key_uri.clone().ok_or(CoreError::InvalidState)?, (None, None))
        }
        Job::ContinuousVideo | Job::ContinuousAudio => {
            let n = if job == Job::ContinuousAudio { 1 } else { 0 };
            let row = r(g, i)?.continuous_rows[n].as_ref().ok_or(CoreError::InvalidState)?;
            (FetchKind::Media, row.media_url.clone(), (row.range_start, row.range_length))
        }
        Job::PrefetchTsTail | Job::PrefetchCachedTsTail => {
            let tail = r(g, i)?.partial_ts_tail.as_ref().ok_or(CoreError::InvalidState)?;
            let rem = tail.total_bytes.checked_sub(tail.offset).ok_or(CoreError::Extent)?;
            const TAIL_CHUNK: u64 = 512 * 752; // 385,024 B (~1s of 1080p), aligned to lcm(188, 16)
            // Follow a shorter opening window without waiting for the entire
            // remainder. Keep enough aligned data for the final demux window.
            let chunk_len = if job == Job::PrefetchCachedTsTail {
                rem
            } else if tail.offset < 256 * 752 && rem > 2 * tail.offset + 128 * 752 {
                2 * tail.offset
            } else if rem > TAIL_CHUNK + 256 * 752 { TAIL_CHUNK } else { rem };
            (FetchKind::Media, tail.url.clone(), (Some(tail.offset), Some(chunk_len)))
        }
        _ => {
            let video = matches!(job, Job::DirectWindow | Job::PairedMap | Job::VideoInit | Job::VerifyVideoInit | Job::VideoKey | Job::VideoUnit
                | Job::CandidateVideoInit | Job::CandidateVideoKey | Job::CandidateVideo
                | Job::PrefetchTsKey | Job::PrefetchTsUnit);
            let k = if video { MediaKind::Video } else { MediaKind::Audio };
            let row = state(g,i)?.playlists.iter().find(|(t,_)| *t == k).ok_or(CoreError::InvalidState)?.1.clone();
            if matches!(job, Job::PairedMap | Job::VideoInit | Job::AudioInit | Job::VerifyVideoInit | Job::VerifyAudioInit | Job::CandidateVideoInit | Job::CandidateAudioInit) {
                if row.row.initialization_url.is_empty() { return Err(CoreError::Unsupported); }
                let (start, length) = row.initialization_range.map_or((None, None), |(start, length)| (Some(start), Some(length)));
                (FetchKind::Initialization, row.row.initialization_url, (start, length))
            } else if matches!(job, Job::VideoKey | Job::AudioKey | Job::CandidateVideoKey | Job::CandidateAudioKey | Job::PrefetchTsKey) {
                (FetchKind::Key, row.row.key_uri.ok_or(CoreError::InvalidState)?, (None, None))
            } else {
                (FetchKind::Media, row.row.media_url, (row.row.range_start, row.row.range_length))
            }
        }
    };
    plan_locked(g, i, kind, url, range.0, range.1, now)
}
fn continuous_unit_room(m: &MediaState, count: usize) -> bool {
    // Reserve one extra pair for a subscribed reader. Do not revoke
    // publication slots for an in-flight pair if its demand expires.
    let limit = if m.preview_target.is_some() { CAPTION_UNIT_CAPACITY } else if m.recovery.as_ref().is_some_and(|s| s.follow.is_some()) { 6 } else { 4 };
    m.units.len() + count <= m.units.capacity().min(limit)
}

pub(crate) fn note_cached_ts_tail(scope: u64, total: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    g.admission(i, clock_now_ns())?;
    let source = rm(&mut g, i)?;
    if source.cached_ts_tail == CachedTsTail::Waiting
        && source.partial_ts_tail.as_ref().is_some_and(|t| t.total_bytes == total)
    {
        source.cached_ts_tail = CachedTsTail::Ready;
    }
    Ok(())
}

pub(crate) fn prepare_local(scope: u64, request: u64, file: &std::fs::File, target: u64) -> Result<u64, CoreError> {
    let (index, offset) = crate::fmp4::local_index(file, target)?;
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    if g.scope(i).revoked { return Err(CoreError::Revoked); }
    if !state(&g,i)?.fetches.iter().any(|f| f.id == request && f.kind == FetchKind::Master && f.url.starts_with("file://")) {
        return Err(CoreError::StaleAck);
    }
    let s = rm(&mut g,i)?;
    if s.indexed_file.is_some() || !s.pending.as_ref().is_some_and(|w| w.id == request && w.job == Job::Master) {
        return Err(CoreError::InvalidState);
    }
    s.vod_duration_ms = index.duration_ms().unwrap_or(0);
    s.indexed_file = index.position_ms();
    s.local_index = Some(index);
    Ok(offset)
}

pub(crate) fn local_seekable(scope: u64) -> Result<u64, CoreError> {
    let g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    if g.scope(i).revoked { return Err(CoreError::Revoked); }
    r(&g, i)?.indexed_file.ok_or(CoreError::Unsupported)
}

pub(crate) fn media_duration_ms(scope: u64) -> Result<u64, CoreError> {
    let g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    if g.scope(i).revoked { return Err(CoreError::Revoked); }
    let source = r(&g, i)?;
    if let Some(d) = &source.direct {
        return Ok(match &d.tail {
            StreamTail::IsoBmff(Some(t)) => t.duration_ms().unwrap_or(0),
            StreamTail::Mkv(Some(t)) => t.duration_ms().unwrap_or(0),
            _ => 0,
        });
    }
    if source.vod_duration_ms > 0 { return Ok(source.vod_duration_ms); }
    if source.old_rows[0].as_ref().is_some_and(|row| row.end_list) {
        let mut total_ns: u64 = 0;
        if let Some(first) = &source.old_rows[0] {
            total_ns = total_ns.saturating_add(schedule::nanos(first.duration).unwrap_or(0));
        }
        for row in &source.ts_queue {
            total_ns = total_ns.saturating_add(schedule::nanos(row.duration).unwrap_or(0));
        }
        if let Some(follow) = &source.follow {
            for row in &follow.rows[0] {
                total_ns = total_ns.saturating_add(schedule::nanos(row.duration).unwrap_or(0));
            }
        }
        return Ok(total_ns / 1_000_000);
    }
    Ok(0)
}

pub(crate) fn media_seek_ms(scope: u64, target_ms: u64) -> Result<u64, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    if g.scope(i).revoked { return Err(CoreError::Revoked); }
    let source = rm(&mut g, i)?;
    if let Some(d) = &mut source.direct {
        if let StreamTail::IsoBmff(Some(t)) = &mut d.tail {
            let offset = t.seek_ms(target_ms)?;
            d.pending.clear();
            d.deferred_bytes = 0;
            return Ok(offset);
        }
    }
    Err(CoreError::Unsupported)
}

pub(crate) fn cached_ts_tail_deadline(scope: u64, request: u64) -> Result<u64, CoreError> {
    let g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    let source = r(&g, i)?;
    let CachedTsTail::Attempted { until } = source.cached_ts_tail else { return Err(CoreError::StaleAck); };
    if !source.pending.as_ref().is_some_and(|w| w.id == request && w.job == Job::PrefetchCachedTsTail) {
        return Err(CoreError::StaleAck);
    }
    let fetch = state(&g, i)?.fetches.iter().find(|f| f.id == request).ok_or(CoreError::StaleAck)?;
    Ok(until.min(fetch.deadline_ns.saturating_sub(300_000_000)))
}

fn queue_cached_ts_tail(m: &mut MediaState, now: u64) -> Result<(), CoreError> {
    const MAX_CACHED_TAIL_BYTES: u64 = 2 * 1024 * 1024;
    let Some(until) = startup::caption_preroll_deadline(m) else { return Ok(()); };
    if until.saturating_sub(now) <= 300_000_000 || !continuous_unit_room(m, 2)
        || m.tokens.len() >= 6000 || m.queued_bytes >= m.prefetch_limit() {
        return Ok(());
    }
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    if source.cached_ts_tail != CachedTsTail::Ready || source.pending.is_some()
        || source.next_job.is_some() || source.effect.is_some() || source.format_changed
        || source.abr_boundary.is_some()
        || !source.partial_ts_tail.as_ref().is_some_and(|tail| {
            (1..=MAX_CACHED_TAIL_BYTES).contains(&tail.total_bytes.saturating_sub(tail.offset))
        })
    {
        return Ok(());
    }
    source.cached_ts_tail = CachedTsTail::Attempted { until };
    source.next_job = Some(Job::PrefetchCachedTsTail);
    Ok(())
}

fn queue_caption_ts(m: &mut MediaState, now: u64) -> Result<(), CoreError> {
    let Some(until) = startup::caption_preroll_deadline(m) else { return Ok(()); };
    if until.saturating_sub(now) < 1_000_000_000 || !muxed_hls(m)
        || m.units.len() != 2 || !continuous_unit_room(m, 2)
        || m.tokens.len() >= 6000 || m.queued_bytes >= m.prefetch_limit() {
        return Ok(());
    }
    let source = m.recovery.as_ref().ok_or(CoreError::InvalidState)?;
    if source.caption_ts_prefetch != CaptionTsPrefetch::Available || source.pending.is_some()
        || source.next_job.is_some() || source.effect.is_some() || source.format_changed
        || source.abr_boundary.is_some() || source.abr.pending.is_some() || source.partial_ts_tail.is_some()
        || source.skipped_ts {
        return Ok(());
    }
    let (Some(old), Some(next)) = (source.old_rows[0].as_ref(), source.ts_queue.front())
        else { return Ok(()); };
    if !schedule::is_next_sequence(old.sequence, next.sequence)
        || old.discontinuity != next.discontinuity || next.range_start.is_some() {
        return Ok(());
    }
    let next = next.clone();
    let need_key = row_needs_key(m, &next);
    let (_, row) = m.playlists.iter_mut().find(|(k, _)| *k == MediaKind::Video)
        .ok_or(CoreError::InvalidState)?;
    *row = next;
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    source.caption_ts_prefetch = CaptionTsPrefetch::Fetching { until };
    source.next_job = Some(if need_key { Job::PrefetchTsKey } else { Job::PrefetchTsUnit });
    m.reaccount();
    Ok(())
}

pub(super) fn caption_ts_fetching(m: &MediaState) -> bool {
    m.recovery.as_ref().is_some_and(|s| matches!(s.caption_ts_prefetch, CaptionTsPrefetch::Fetching { .. }))
}

pub(super) fn finish_caption_ts(m: &mut MediaState, published: bool) -> Result<(), CoreError> {
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    let (_, row) = m.playlists.iter_mut().find(|(k, _)| *k == MediaKind::Video)
        .ok_or(CoreError::InvalidState)?;
    if published {
        if source.ts_queue.pop_front().is_none_or(|next| next.sequence != row.sequence) {
            return Err(CoreError::InvalidState);
        }
        source.old_rows = [Some(row.clone()), Some(row.clone())];
        source.has_more = !row.end_list || !source.ts_queue.is_empty() || source.ts_more_listed;
    } else {
        *row = source.old_rows[0].as_ref().ok_or(CoreError::InvalidState)?.clone();
    }
    source.caption_ts_prefetch = CaptionTsPrefetch::Finished;
    source.next_job = None;
    m.pending_key = None;
    m.reaccount();
    Ok(())
}

// Preview demand is refreshed by a live subscriber, independently of
// renderer readiness. Never extend it past a revision change or a stop.
fn wants_audio(m: &MediaState, now: u64) -> bool {
    let Some(source) = &m.recovery else { return false; };
    if source.phase != MediaRecoveryPhase::Running || source.format_changed
        || source.abr_boundary.is_some() || source.effect.is_some() { return false; }
    let Some(audio) = m.units.iter().rev().find(|u| u.init.kind == MediaKind::Audio
        && u.binding.playlist_revision == source.source_revision) else { return false; };
    if let Some((revision, target, expiry)) = m.preview_target {
        if revision != source.source_revision || now >= expiry { return false; }
        let Some(last) = audio.parsed.samples.last() else { return false; };
        let Some(end) = last.pts.checked_add(last.duration) else { return false; };
        return crate::time::subtract(RationalTime { ticks: end, scale: audio.init.timescale, epoch: 0 }, audio.parsed.anchor)
            .and_then(|delta| map_programme(audio.programme, delta))
            .and_then(|through| compare_time(through, target)).is_ok_and(|order| order < 0);
    }
    // Before the first callback, prime one adjacent unit for captions.
    startup::preview_requested(m) && !startup::applied(m) && m.units.len() == 2
}

fn stable_row(old: &ScheduledPlaylist, next: &ScheduledPlaylist) -> bool {
    schedule::is_next_sequence(old.sequence, next.sequence) && old.discontinuity == next.discontinuity
        && old.same_initialization(next)
}

fn follows_tail(m: &MediaState, kind: MediaKind, row: &ScheduledPlaylist, dash: bool) -> bool {
    m.units.iter().rev().find(|u| u.init.kind == kind)
        .and_then(|u| extent(u).ok())
        .and_then(|(_, tail)| crate::time::subtract(tail, row.programme_date_time).ok())
        .is_some_and(|delta| paired_boundary_matches(delta, dash))
}

fn aligned_rows(video: &ScheduledPlaylist, audio: &ScheduledPlaylist) -> bool {
    let close = |v, a| crate::time::subtract(v, a).is_ok_and(|delta| paired_boundary_matches(delta, false));
    close(video.programme_date_time, audio.programme_date_time)
        && matches!((row_end(video), row_end(audio)), (Ok(v), Ok(a)) if close(v,a))
}

impl Recovery {
    fn split_queue(&self) -> Option<&[std::collections::VecDeque<ScheduledPlaylist>; 2]> {
        self.follow.as_ref().map(|f| &f.rows).or_else(|| self.dash.as_ref().map(|d| &d.rows))
    }

    fn split_queue_mut(&mut self) -> Option<&mut [std::collections::VecDeque<ScheduledPlaylist>; 2]> {
        if let Some(f) = &mut self.follow { Some(&mut f.rows) }
        else { self.dash.as_mut().map(|d| &mut d.rows) }
    }

    // A budget refusal cannot discard a picture whose audio was published.
    // Wait for a fresh capacity observation before retrying the exact row.
    fn restore_split(&mut self, rows: [Option<ScheduledPlaylist>; 2]) -> Result<(), CoreError> {
        if self.retry_after_fact.is_some() { return Err(CoreError::Budget); }
        let queues = self.split_queue_mut().ok_or(CoreError::InvalidState)?;
        for (queue, row) in queues.iter_mut().zip(rows) {
            if let Some(row) = row { queue.push_front(row); }
        }
        self.retry_after_fact = Some(self.fact.as_ref().map_or(0, |fact| fact.sequence));
        Ok(())
    }

    fn detachable_pair(&self) -> bool {
        let [Some(v), Some(a)] = &self.continuous_rows else { return false; };
        let [Some(pv), Some(pa)] = &self.old_rows else { return false; };
        self.split_queue().is_some() && stable_row(pv, v) && stable_row(pa, a) && aligned_rows(v, a)
    }
}

// Keep room for all deferred video. Only take a second short audio segment
// when the first picture is already buffered or playback has not started.
fn schedule_split_lead(g: &mut ledger::Ledger, i: usize, now: u64) -> Result<(), CoreError> {
    let source = r(g,i)?;
    let lead = source.audio_ahead;
    if source.retry_after_fact.is_some_and(|seq| source.fact.as_ref().is_none_or(|f| f.sequence <= seq)) {
        return Ok(());
    }
    let m = state(g,i)?;
    if !continuous_unit_room(m, 1) || m.tokens.len() >= 8192 { return Ok(()); }
    let queues = source.split_queue().ok_or(CoreError::InvalidState)?;
    let protected = !startup::applied(m) || source.fact.as_ref().is_some_and(|fact| {
        startup::output_coverage(m, MediaKind::Video).is_some_and(|(_,end)| {
            crate::time::subtract(end, fact.clock).is_ok_and(|d| d.ticks > i64::from(d.scale))
        })
    });
    let extra = source.retry_after_fact.is_none() && lead < 2 && protected && wants_audio(m, now)
        && continuous_unit_room(m, lead + 2) && m.tokens.len() < 4000 && m.queued_bytes < m.prefetch_limit()
        && source.abr.pending.is_none()
        && queues[0].get(lead).zip(queues[1].front()).is_some_and(|(video, audio)| {
            queues[0].get(lead - 1).is_some_and(|v| stable_row(v, video))
                && source.old_rows[1].as_ref().is_some_and(|a| stable_row(a, audio))
                && aligned_rows(video, audio)
                && follows_tail(m, MediaKind::Audio, audio, source.dash_active())
                && schedule::nanos(audio.duration).is_some_and(|ns| ns <= 2_000_000_000)
        });
    let index = usize::from(extra);
    let source = rm(g,i)?;
    let row = source.split_queue_mut().ok_or(CoreError::InvalidState)?[index]
        .pop_front().ok_or(CoreError::InvalidState)?;
    source.continuous_rows[index] = Some(row);
    source.continuous_attempted = false;
    source.continuous_committed = false;
    Ok(())
}

fn queue_media(g: &mut ledger::Ledger, i: usize, now: u64, clock: Option<RationalTime>) -> Result<(), CoreError> {
    let source = r(g,i)?;
    if source.format_changed { return Ok(()); }
    if (source.direct_active() || source.dash_active() || (g.scope(i).media_session() && source.follow.is_some()))
        && source.pending.is_none()
        && source.next_job.is_none() && source.effect.is_none() && source.abr_boundary.is_none() && source.continuous_rows.iter().all(Option::is_none) {
        let m = state(g,i)?;
        let source = r(g, i)?;
        if source.audio_ahead != 0 { return schedule_split_lead(g, i, now); }
        let lead_target = if source.direct_active() {
            RationalTime { ticks: 6, scale: 1, epoch: 0 }
        } else if source.follow.is_some() {
            RationalTime { ticks: 10, scale: 1, epoch: 0 }
        } else { schedule::lead(source.old_rows[0].as_ref(), false) };
        let short_track = |kind| clock.is_none_or(|clock| startup::output_coverage(m, kind)
            .and_then(|(_, end)| crate::time::subtract(end, clock).ok())
            .is_none_or(|lead| compare_time(lead, lead_target).unwrap_or(-1) < 0));
        let final_audio = source.has_final_hls_audio();
        let has_video = m.inits.iter().any(|init| init.kind == MediaKind::Video);
        let short = wants_audio(m, now) || (has_video && short_track(MediaKind::Video))
            || ((!has_video || source.dash_active() || final_audio) && short_track(MediaKind::Audio));
        let next = source.dash.as_ref().map(|d| d.next_track(&source.old_rows)).transpose()?;
        let needed = if final_audio || next.flatten().is_some() { 1 } else { 2 };
        // Only live preview demand may open the additional pair. Existing
        // byte, token and storage limits remain authoritative.
        let preview_room = m.units.len() + needed <= 6 || wants_audio(m, now);
        if short && preview_room && continuous_unit_room(m, needed) && m.tokens.len() < 6000 && m.queued_bytes < m.prefetch_limit() {
            let source = rm(g,i)?;
            if let Some(dash) = &mut source.dash {
                if let Some(n) = next.flatten() {
                    if let Some(row) = dash.rows[n].pop_front() {
                        source.continuous_rows[n] = Some(row);
                    } else if dash.refresh[n] && now >= dash.earliest {
                        source.next_job = Some(Job::DashRefresh);
                    }
                } else {
                    source.continuous_rows = [dash.rows[0].pop_front(), dash.rows[1].pop_front()];
                }
                source.continuous_attempted = false;
                source.continuous_committed = false;
            } else if let Some(follow) = source.follow.as_mut() {
                if follow.waiting_for_capacity() {
                    if clock.is_none() { return Ok(()); }
                    follow.retry_on_clock();
                }
                if let Some(rows) = follow.take_next(source.old_rows[1].as_ref()) {
                    source.continuous_rows = rows;
                    source.continuous_attempted = false;
                } else {
                    source.next_job = follow.reload(&source.polls, now);
                }
            } else { source.next_job = Some(Job::DirectWindow); }
        }
    }
    let shared_media = {
        let m = state(g,i)?;
        muxed_hls(m)
    };
    let source = r(g, i)?;
    let caption_can_yield = clock.is_some() || source.caption_ts_prefetch == CaptionTsPrefetch::Available
        || (wants_audio(state(g, i)?, now) && !caption_ts_fetching(state(g, i)?));
    if shared_media && caption_can_yield && source.abr_boundary.is_none() && source.pending.is_none() && source.effect.is_none() && source.next_job.is_none() && (source.has_more || source.partial_ts_tail.is_some()) {
        if r(g,i)?.partial_ts_tail.is_some() {
            let m = state(g, i)?;
            if m.units.len() <= 4 && m.tokens.len() < 6000 && m.queued_bytes < m.prefetch_limit() {
                rm(g,i)?.next_job = Some(Job::PrefetchTsTail);
            }
        } else {
            let (should_prefetch, dual_lead_ns) = {
                let m = state(g,i)?;
                let source = r(g,i)?;
                let old_row = source.old_rows[0].as_ref();
                let extra_ns = u64::from(source.rebuffer_holds.min(2)) * 1_000_000_000;
                let lead_target = schedule::lead_with_backoff(old_row, true, extra_ns);
                let track_lead = |kind| {
                    clock.and_then(|c| {
                        let (_, end) = startup::output_coverage(m, kind)?;
                        crate::time::subtract(end, c).ok()
                    })
                };
                let dual_lead = match (track_lead(MediaKind::Video), track_lead(MediaKind::Audio)) {
                    (Some(v), Some(a)) => Some(if compare_time(v, a).unwrap_or(-1) <= 0 { v } else { a }),
                    (Some(v), None) => Some(v),
                    (None, Some(a)) => Some(a),
                    (None, None) => None,
                };
                let lead_short = wants_audio(m, now) || clock.is_none_or(|_| dual_lead.is_none_or(|lead| compare_time(lead, lead_target).unwrap_or(-1) < 0));
                let unit_limit = if clock.is_some() || wants_audio(m, now) {
                    old_row.map_or(4, |row| schedule::lookahead(row, 6).saturating_mul(2)).max(4)
                } else {
                    2
                };
                let ok = m.units.len() <= unit_limit && m.tokens.len() < 6000 && m.queued_bytes < m.prefetch_limit() && lead_short;
                (ok, dual_lead.and_then(schedule::nanos))
            };
            let defer_upshift = {
                let source = r(g,i)?;
                let is_upshift = source.abr.pending
                    .and_then(|cand| source.variants.get(cand).zip(source.variants.get(source.variant_idx)))
                    .is_some_and(|(cand, cur)| cand.bandwidth > cur.bandwidth);
                is_upshift && !source.ts_queue.is_empty() && dual_lead_ns.is_some_and(|ns| ns < 2_000_000_000)
            };
            if should_prefetch && r(g,i)?.abr.pending.is_some() && !defer_upshift {
                rm(g,i)?.next_job = Some(Job::PrefetchTsRefresh);
            } else if should_prefetch {
                let next_queued = rm(g,i)?.ts_queue.pop_front();
                if let Some(next_row) = next_queued {
                    if r(g, i)?.old_rows[0].as_ref().is_some_and(|old| {
                        old.discontinuity != next_row.discontinuity
                            && !adjacent_ts(old, &next_row)
                            && !live_ts_discontinuity(old, &next_row)
                    }) {
                        return Err(CoreError::InvalidTime);
                    }
                    {
                        let m = state_mut(g,i)?;
                        if let Some(slot) = m.playlists.iter_mut().find(|(k, _)| *k == MediaKind::Video) {
                            slot.1 = next_row.clone();
                        }
                    }
                    let needs_k = needs_key(state(g,i)?, MediaKind::Video);
                    let source = rm(g,i)?;
                    source.has_more = !next_row.end_list || !source.ts_queue.is_empty() || source.ts_more_listed;
                    source.old_rows = [Some(next_row.clone()), Some(next_row)];
                    source.next_job = Some(if needs_k { Job::PrefetchTsKey } else { Job::PrefetchTsUnit });
                } else if now >= r(g,i)?.polls[0].due {
                    rm(g,i)?.next_job = Some(Job::PrefetchTsRefresh);
                }
            }
        }
    }
    Ok(())
}

// Authorize only a consecutive clear HLS pair. The two media sequence
// Discontinuity tags belong to each rendition. Verify both initializations
// and let the paired sample coverage check establish a common render boundary.
fn clear_split(row: &ScheduledPlaylist) -> bool {
    !row.initialization_url.is_empty() && row.key_uri.is_none()
}

fn adjacent_split(old: &ScheduledPlaylist, new: &ScheduledPlaylist) -> bool {
    clear_split(old) && clear_split(new) && schedule::is_next_sequence(old.sequence, new.sequence)
        && matches!(new.discontinuity.checked_sub(old.discontinuity), Some(0 | 1))
}

fn split_change(source: &Recovery, rows: &[Option<ScheduledPlaylist>; 2]) -> Result<bool, CoreError> {
    let mut changed = false;
    for (old, new) in source.old_rows.iter().zip(rows) {
        let old = old.as_ref().ok_or(CoreError::InvalidIdentity)?;
        let new = new.as_ref().ok_or(CoreError::InvalidIdentity)?;
        if !adjacent_split(old, new) { return Err(CoreError::InvalidIdentity); }
        changed |= new.discontinuity != old.discontinuity
            || !new.same_initialization(old);
    }
    Ok(changed)
}

fn verify_split_boundary(m: &mut MediaState) -> Result<bool, CoreError> {
    let Some(source) = m.recovery.as_ref().filter(|s| s.follow.is_some() && !s.final_hls_audio()) else { return Ok(false); };
    if source.audio_ahead != 0 || source.continuous_rows.iter().any(|r| r.as_ref().is_some_and(|r| r.initialization_url.is_empty() || r.key_uri.is_some())) {
        return Ok(false);
    }
    if !split_change(source, &source.continuous_rows)? { return Ok(false); }
    for kind in [MediaKind::Video, MediaKind::Audio] {
        let slot = m.playlists.iter_mut().find(|(k, _)| *k == kind).ok_or(CoreError::InvalidIdentity)?;
        slot.1 = source.continuous_rows[track(kind)].clone().ok_or(CoreError::InvalidIdentity)?;
    }
    m.reaccount();
    Ok(true)
}

fn advance_locked(g: &mut ledger::Ledger, i: usize, now: u64) -> Result<MediaAdvance, CoreError> {
    let phase = r(g,i)?.phase;
    let mut out = blank(phase);
    if g.scope(i).revoked { out.cancel_native = true; return Ok(out); }
    if let Some(effect) = &r(g,i)?.effect {
        if !effect.claimed { out.effect = Some(effect.command.clone()); }
        return Ok(out);
    }
    if phase == MediaRecoveryPhase::Running && g.scope(i).media_session() {
        // The startup watchdog is a wake, not a permanent cap on the next
        // fragment. On wake, admission re-reads the actual startup receipt.
        if !startup::applied(state(g, i)?) {
            out.observe_at_ns = g.scope(i).admission_deadline()?;
        }
        queue_cached_ts_tail(state_mut(g, i)?, now)?;
        queue_caption_ts(state_mut(g, i)?, now)?;
        let m = state(g, i)?;
        // A known pair can use available publication slots while the clock
        // is held. Keep playlist reload and the running path independent.
        let caption_pair = startup::caption_preroll_pending(m)
            && continuous_unit_room(m, 2)
            && r(g, i)?.follow.as_ref().is_some_and(|f| f.has_pair() && !f.waiting_for_capacity());
        let audio_demand = wants_audio(m, now) && continuous_unit_room(m, 2)
            && !r(g, i)?.follow.as_ref().is_some_and(|f| f.waiting_for_capacity());
        if startup::awaiting_playable_start(m) || caption_pair || audio_demand || r(g,i)?.audio_ahead != 0 {
            queue_media(g, i, now, None)?;
        }
    }
    if let (None, Some(job)) = (&r(g,i)?.pending, r(g,i)?.next_job) {
        match request(g, i, job, now) {
            Ok(fetch) => {
                let source = rm(g, i)?;
                source.pending = Some(Work { job, id:fetch.id, resource_id: None, superseded_by_hold: false, retried: false });
                source.next_job = None;
                source.fetch_started_ns = now;
                out.fetch = Some(fetch);
                if source.skipped_ts {
                    // The renderer can stop signalling capacity once its
                    // queue runs dry. Keep sampling while the replacement loads.
                    let next = now.checked_add(250_000_000).ok_or(CoreError::Overflow)?;
                    out.observe_at_ns = Some(g.scope(i).admission_deadline()?.map_or(next, |deadline| deadline.min(next)));
                }
                state_mut(g, i)?.reaccount();
                return Ok(out);
            }
            Err(CoreError::Budget | CoreError::LedgerFull) if caption_ts_fetching(state(g, i)?) => {
                finish_caption_ts(state_mut(g, i)?, false)?;
            }
            Err(CoreError::Budget | CoreError::LedgerFull) if job == Job::PrefetchCachedTsTail => {
                rm(g, i)?.next_job = None;
            }
            Err(error) => return Err(error),
        }
    }
    if phase == MediaRecoveryPhase::Running && g.scope(i).media_session()
        && r(g,i)?.abr_boundary.is_none() && !r(g,i)?.format_changed
        && r(g,i)?.pending.is_none() && r(g,i)?.continuation_ready()
    {
        let verify = verify_split_boundary(state_mut(g, i)?)?;
        let audio_first = !verify && wants_audio(state(g, i)?, now)
            && r(g,i)?.continuous_rows.iter().zip(&r(g,i)?.old_rows).all(|(next, prior)| {
                next.as_ref().zip(prior.as_ref()).is_some_and(|(a,b)|
                    a.discontinuity == b.discontinuity && a.same_initialization(b))
            });
        let m_ref = state(g, i)?;
        let source_ref = r(g, i)?;
        let job = if verify { Job::VerifyVideoInit }
            else if audio_first {
                if source_ref.continuous_rows[1].as_ref().is_some_and(|a| row_needs_key(m_ref, a)) {
                    Job::ContinuousAudioKey
                } else { Job::ContinuousAudio }
            }
            else if let Some(v) = source_ref.continuous_rows[0].as_ref() {
                if row_needs_key(m_ref, v) { Job::ContinuousVideoKey } else { Job::ContinuousVideo }
            } else if let Some(a) = source_ref.continuous_rows[1].as_ref() {
                if row_needs_key(m_ref, a) { Job::ContinuousAudioKey } else { Job::ContinuousAudio }
            } else { return Err(CoreError::InvalidState); };
        let source = rm(g,i)?;
        source.continuous_attempted = true;
        source.continuous_committed = false;
        match schedule_continuous(g, i, job, now) {
            Ok(fetch) => { out.fetch = Some(fetch); return Ok(out); }
            Err(CoreError::Budget | CoreError::LedgerFull) => {
                let source = rm(g,i)?;
                let rows = std::mem::take(&mut source.continuous_rows);
                if source.audio_ahead != 0 { source.restore_split(rows)?; }
                else if source.dash_active() { return Err(CoreError::Budget); }
                else if let Some(f) = source.follow.as_mut() { f.blocked = true; }
                state_mut(g,i)?.reaccount();
                out.rejected = Some(MediaRecoveryReject::PlatformNotReady);
            }
            Err(error) => return Err(error),
        }
    }
    // Keep the old renderer until queued samples have crossed the ingress boundary.
    let drained = match r(g,i)?.abr_boundary {
        None => true,
        Some(last) => !state(g,i)?.tokens.iter().any(|t|
            t.unit <= last && matches!(t.state, TokenState::Queued | TokenState::Reserved)),
    };
    if (phase == MediaRecoveryPhase::Configuring && !r(g,i)?.configure_issued)
        || (phase == MediaRecoveryPhase::Running && r(g,i)?.format_changed && drained)
    {
        out.initializations = state(g,i)?.inits.clone();
        rm(g,i)?.configure_issued = true;
        rm(g,i)?.format_changed = false;
    }
    if g.scope(i).media_session() && r(g,i)?.completed && !final_input(r(g,i)?) { return Ok(out); }
    let next = now.checked_add(250_000_000).ok_or(CoreError::Overflow)?;
    out.observe_at_ns = Some(g.scope(i).admission_deadline()?.map_or(next, |deadline| deadline.min(next)));
    Ok(out)
}
pub(crate) fn begin_source(id:u64, master:String, now:u64) -> Result<MediaAdvance,CoreError> {
    use sha2::{Digest, Sha256};
    let fingerprint = Sha256::digest(master.as_bytes());
    let mut g=ledger::lock(false)?; let i=g.index(id)?; let now=g.admission(i,now)?;
    if state(&g,i)?.recovery.is_some() || state(&g,i)?.selected.is_some() { return Err(CoreError::InvalidState); }
    let mut source=Recovery::new(g.scope(i).deadline, now);
    source.startup_extension_ns = startup::startup_extension(state(&g, i)?);
    source.history.source.copy_from_slice(&fingerprint);
    source.next_job=None;
    state_mut(&mut g,i)?.recovery=Some(source);
    let f=plan_locked(&mut g,i,FetchKind::Master,master,None,None,now)?;
    rm(&mut g,i)?.pending=Some(Work { job:Job::Master,id:f.id,resource_id:None, superseded_by_hold: false, retried: false }); state_mut(&mut g,i)?.reaccount();
    g.check_metadata(i,0,0)?;
    let mut out=blank(MediaRecoveryPhase::Loading); out.fetch=Some(f); Ok(out)
}
pub(crate) fn open_body(id:u64,response:MediaBodyResponse,observed:u64)->Result<u64,CoreError>{
    match open_body_with_disposition(id, response, observed, false)? {
        MediaBodyDisposition::Opened { buffer } => Ok(buffer),
        MediaBodyDisposition::DrainWithoutBody { .. } => Err(CoreError::InvalidState),
    }
}
pub(crate) fn open_body_with_disposition(id:u64,response:MediaBodyResponse,observed:u64, allow_drain: bool)
    -> Result<MediaBodyDisposition,CoreError>
{
    let mut g=ledger::lock(false)?;
    let i=g.index(id)?;
    // Admission rejection is not a newly observed source failure. In
    // particular an already stopped scope keeps its original optional cause.
    let now=match g.admission(i,observed) {
        Ok(now) => now,
        Err(error) => {
            if let Some(source)=state_mut(&mut g,i)?.recovery.as_mut() { source.last_source_error=Some(error); }
            return Err(error);
        }
    };
    let result=(|| {
        let f=state(&g,i)?.fetches.iter().find(|f|f.id==response.request_id).ok_or(CoreError::StaleAck)?.clone();
        if state(&g,i)?.body_requests.contains(&f.id) { return Err(CoreError::AckConflict); }
        let capacity=f.range_length.or(response.content_length).unwrap_or(f.maximum_bytes);
        let delayed_start = {
            let media = state(&g, i)?;
            startup::has_translation_preroll(media) && !startup::applied(media)
        };
        if delayed_start && f.kind == FetchKind::Media && matches!(response.status, 200 | 206)
            && capacity > f.maximum_bytes {
            return Err(CoreError::Budget);
        }
        response_shape(&f,&response,capacity,now)?;
        if state(&g,i)?.recovery.as_ref().is_some_and(|source| source.header_drain.is_some()) {
            return Err(CoreError::AckConflict);
        }
        let exact_candidate = allow_drain && !delayed_start && (f.range_length.is_some() || response.content_length.is_some())
            && state(&g,i)?.recovery.as_ref().is_some_and(|source| {
                source.pending.as_ref().is_some_and(|work| work.id == f.id && work.is_continuous())
                    && source.continuous_attempted && source.next_job.is_none()
            });
        let handle = match resource::create_locked_classified(&mut g,i,capacity,now) {
            Ok(handle) => handle,
            Err(resource::BufferOpenError::Other(error)) => return Err(error),
            Err(resource::BufferOpenError::Capacity(error)) => {
                let reason = match (exact_candidate, error) {
                    (true, CoreError::Budget) => ContinuousHeaderReject::Budget,
                    (true, CoreError::LedgerFull) => ContinuousHeaderReject::LedgerFull,
                    _ => return Err(error),
                };
                rm(&mut g,i)?.header_drain = Some(HeaderDrain {
                    request_id: f.id, expected_bytes: capacity, admitted_ns: now, refusal: reason, settling: false,
                });
                return Ok(MediaBodyDisposition::DrainWithoutBody {
                    key: f.key.clone(), request_id: f.id, expected_bytes: capacity, reason,
                });
            }
        };
        state_mut(&mut g,i)?.body_requests.push(f.id);
        state_mut(&mut g,i)?.reaccount();
        Ok(MediaBodyDisposition::Opened { buffer: handle })
    })();
    if let Err(error)=result {
        if let Some(source)=state_mut(&mut g,i)?.recovery.as_mut() { source.last_source_error=Some(error); }
        if !g.scope(i).revoked && !matches!(error,CoreError::ForeignScope|CoreError::StaleAck|CoreError::AckConflict) {
            // A real active header/allocation failure commits in this same
            // publication lock, before a competing normal Stop can win.
            g.scope_mut(i).revoke(Some(error));
        }
    }
    result
}
fn unit_binding(g:&mut ledger::Ledger,i:usize,job:Job,c:&HttpCompletion)->Result<UnitBinding,CoreError>{
    let kind=if matches!(job,Job::VideoUnit|Job::CandidateVideo){MediaKind::Video}else{MediaKind::Audio};
    let row=state(g,i)?.playlists.iter().find(|(k,_)|*k==kind).ok_or(CoreError::InvalidIdentity)?.1.clone();
    let init=state(g,i)?.inits.iter().find(|v|v.kind==kind).ok_or(CoreError::InvalidIdentity)?.clone();
    let revision=r(g,i)?.source_revision;
    let resource_id=state_mut(g,i)?.next()?;
    rm(g,i)?.pending.as_mut().ok_or(CoreError::StaleAck)?.resource_id=Some(resource_id);
    let n=track(kind) as u64+1;
    Ok(UnitBinding{source:g.scope(i).key.source,generation:g.scope(i).key.source_generation,
        track:Id128{hi:1,lo:n},playlist:Id128{hi:2,lo:n},playlist_revision:revision,msn:row.sequence,dsn:row.discontinuity,
        init_digest:init.digest,config_digest:init.configuration_digest,resource:Id128{hi:revision,lo:resource_id},
        byte_origin:row.range_start.unwrap_or(0),byte_count:c.actual_bytes})
}
pub(super) fn validate_binding(m: &MediaState, request: u64, binding: &UnitBinding) -> Result<(), CoreError> {
    let source = m.recovery.as_ref().ok_or(CoreError::InvalidState)?;
    let work = source.pending.as_ref().ok_or(CoreError::StaleAck)?;
    let kind = match work.job {
        Job::VideoUnit | Job::CandidateVideo => MediaKind::Video,
        Job::AudioUnit | Job::CandidateAudio => MediaKind::Audio,
        _ => return Err(CoreError::InvalidState),
    };
    let n = track(kind) as u64 + 1;
    if work.id != request || binding.track != (Id128 { hi: 1, lo: n })
        || binding.playlist != (Id128 { hi: 2, lo: n }) || binding.playlist_revision != source.source_revision
        || binding.resource.hi != source.source_revision || Some(binding.resource.lo) != work.resource_id {
        return Err(CoreError::InvalidIdentity);
    }
    Ok(())
}
fn schedule_continuous(g: &mut ledger::Ledger, i: usize, job: Job, now: u64) -> Result<FetchRequest, CoreError> {
    let fetch = request(g, i, job, now)?;
    let source = rm(g, i)?;
    source.pending = Some(Work { job, id: fetch.id, resource_id: None, superseded_by_hold: false, retried: false });
    source.fetch_started_ns = now;
    state_mut(g, i)?.reaccount();
    Ok(fetch)
}

fn staged_metadata(unit: &Unit) -> u64 {
    (unit.parsed.samples.capacity() * size_of::<ParsedSample>()
        + unit.parsed.samples.iter().map(|sample| sample.digest.capacity()).sum::<usize>()
        + unit.init.configuration.capacity() + unit.init.digest.capacity()
        + unit.init.configuration_digest.capacity()
        + unit.init.color_info.as_ref().map(|c| c.mastering_display.as_ref().map(|v| v.capacity()).unwrap_or(0)
            + c.content_light_level.as_ref().map(|v| v.capacity()).unwrap_or(0)
            + c.dolby_vision_config.as_ref().map(|v| v.capacity()).unwrap_or(0)).unwrap_or(0)
        + unit.binding.init_digest.capacity() + unit.binding.config_digest.capacity()) as u64
}

fn changes_clear_audio_map(source: &Recovery) -> bool {
    let (Some(previous), Some(next)) = (&source.old_rows[1], &source.continuous_rows[1]) else {
        return false;
    };
    source.follow.is_some()
        && previous.key_uri.is_none() && next.key_uri.is_none()
        && !previous.initialization_url.is_empty() && !next.initialization_url.is_empty()
        && schedule::is_next_sequence(previous.sequence, next.sequence)
        && !previous.same_initialization(next)
}

fn canonical_aac_config(bytes: &[u8]) -> &[u8] {
    // Strip explicit ISO 14496-3 syncExtensionType 0x2b7 with sbrPresentFlag=0
    // (56 e5 00) so plain AAC-LC [11 90] and [11 90 56 e5 00] match identically.
    if bytes.len() == 5 && bytes[2] == 0x56 && bytes[3] == 0xe5 && bytes[4] == 0x00 {
        &bytes[..2]
    } else {
        bytes
    }
}

fn same_aac_decoder(previous: &MediaInitialization, next: &MediaInitialization) -> bool {
    previous.codec == MediaCodec::Aac && next.codec == MediaCodec::Aac
        && previous.kind == MediaKind::Audio && next.kind == MediaKind::Audio
        && previous.sample_rate == next.sample_rate && previous.channels == next.channels
        && canonical_aac_config(&previous.configuration) == canonical_aac_config(&next.configuration)
}

pub(super) fn allows_init_replacement(
    m: &MediaState, previous: &MediaInitialization, next: &MediaInitialization,
) -> bool {
    m.recovery.as_ref().is_some_and(|source| {
        source.follow.is_some() && source.phase == MediaRecoveryPhase::Running
            && source.pending.as_ref().is_some_and(|work| match work.job {
                Job::VerifyVideoInit => next.kind == MediaKind::Video,
                Job::VerifyAudioInit => changes_clear_audio_map(source) && same_aac_decoder(previous, next),
                _ => false,
            })
    })
}

fn eligible_extent(old: &Unit, new: &Unit, source: &Recovery)
    -> Result<RationalTime, (&'static str, CoreError)>
{
    let split = source.follow.is_some();
    let split_video_abr = split
        && old.init.kind == MediaKind::Video
        && new.init.kind == MediaKind::Video
        && new.parsed.samples.first().is_some_and(|s| s.independent);
    // A different map gets its own parsed initialization and packet binding.
    // Existing units still carry the identity of their original map.
    // `same_aac_decoder` compares canonical AAC-LC configs (ignoring trailing
    // `56 e5 00` sbrPresentFlag=0 extensions), so raw `config_digest` may differ.
    let split_audio_map = changes_clear_audio_map(source) && same_aac_decoder(&old.init, &new.init);
    if !schedule::is_next_sequence(old.binding.msn, new.binding.msn) {
        return Err(("track_media_sequence", CoreError::InvalidIdentity));
    }
    if old.binding.dsn != new.binding.dsn && !(split && old.binding.dsn.checked_add(1) == Some(new.binding.dsn)) {
        return Err(("track_discontinuity_sequence", CoreError::InvalidIdentity));
    }
    if old.binding.track != new.binding.track || old.binding.playlist != new.binding.playlist {
        return Err(("track_identity", CoreError::InvalidIdentity));
    }
    if !split_video_abr && !split_audio_map && (old.binding.init_digest != new.binding.init_digest
        || old.binding.config_digest != new.binding.config_digest)
    {
        return Err(("track_decoder_configuration", CoreError::InvalidIdentity));
    }
    let (_, tail) = extent(old).map_err(|error| ("track_old_extent", error))?;
    let (head, _) = extent(new).map_err(|error| ("track_next_extent", error))?;
    if compare_time(tail, head).map_err(|error| ("track_timeline", error))? != 0 {
        return Err(("track_end_to_start", CoreError::InvalidTime));
    }
    Ok(head)
}

// Split HLS can use a common programme cadence while AAC cuts only at
// complete frames. The actual audio samples must meet exactly.
fn hls_rounding_matches(
    delta: RationalTime, previous_end: i64, next_start: i64, audio_frame: Option<RationalTime>,
) -> bool {
    if previous_end != next_start { return false; }
    let offset = u128::from(delta.ticks.unsigned_abs());
    offset * 1000 <= u128::from(delta.scale) || audio_frame.is_some_and(|frame| {
        frame.ticks > 0 && paired_boundary_matches(delta, false)
            && offset * u128::from(frame.scale) <= frame.ticks as u128 * u128::from(delta.scale)
    })
}

fn paired_boundary_matches(skew: RationalTime, dash: bool) -> bool {
    // HLS audio and video fragments need not end on the same sample.
    let limit_ms = if dash { 100 } else { 50 };
    skew.ticks.unsigned_abs() as u128 * 1000 <= skew.scale as u128 * limit_ms
}

fn paired_coverage_overlaps(
    video: (RationalTime, RationalTime), audio: (RationalTime, RationalTime),
) -> Result<bool, CoreError> {
    Ok(compare_time(video.0, audio.1)? < 0 && compare_time(audio.0, video.1)? < 0)
}

fn paired_live_fmp4_coverage_matches(
    video: (RationalTime, RationalTime), audio: (RationalTime, RationalTime),
) -> Result<bool, CoreError> {
    let skew = crate::time::subtract(video.0, audio.0)?;
    let within_live_skew = u128::from(skew.ticks.unsigned_abs()) * 10 <= u128::from(skew.scale);
    Ok(within_live_skew && paired_coverage_overlaps(video, audio)?)
}

fn paired_live_fmp4_discontinuity_matches(
    video: (RationalTime, RationalTime), audio: (RationalTime, RationalTime),
) -> Result<bool, CoreError> {
    let skew = crate::time::subtract(video.0, audio.0)?;
    let within_discontinuity_skew = u128::from(skew.ticks.unsigned_abs()) * 4 <= u128::from(skew.scale);
    Ok(within_discontinuity_skew && paired_coverage_overlaps(video, audio)?)
}

fn live_fmp4_dsn_aligned(old_video: i64, video: i64, old_audio: i64, audio: i64) -> Option<bool> {
    let v_step = video.checked_sub(old_video)?;
    let a_step = audio.checked_sub(old_audio)?;
    if !(0..=1).contains(&v_step) || !(0..=1).contains(&a_step) {
        return None;
    }
    if video.abs_diff(audio) > 1 {
        return None;
    }
    Some(v_step > 0 || a_step > 0)
}

fn stage_or_commit_continuous(
    g: &mut ledger::Ledger, i: usize, id: u64, ctx: &ParseContext, mut unit: Unit,
    owned_payload: Option<Box<[u8]>>, diagnostic: &mut ContinuationLog,
) -> Result<Option<MediaRecoveryReject>, CoreError> {
    let source = r(g, i)?;
    if source.phase != MediaRecoveryPhase::Running || source.effect.is_some()
        || source.pending.as_ref().is_some_and(|work| work.superseded_by_hold)
    {
        return Ok(Some(MediaRecoveryReject::PlatformNotReady));
    }
    let m = state(g, i)?;
    let kind = unit.init.kind;
    let reject_coverage = |diagnostic: &mut ContinuationLog, check, track, candidate: &Unit| {
        diagnostic.running(check, track, m, source, candidate);
        Ok(Some(MediaRecoveryReject::NoCommonProgrammeCoverage))
    };
    let row_is_ts = source.continuous_rows[track(kind)].as_ref()
        .is_some_and(|row| row.initialization_url.is_empty());
    let old = m.units.iter().rev().find(|old| old.init.kind == kind).ok_or(CoreError::InvalidState)?;
    if source.follow.is_some() && old.binding.dsn != unit.binding.dsn {
        // Restart the local decode timeline only at a random-access point.
        // Never rewrite source PTS, dates or identities. Publication remains
        // atomic and the audio and video tails must pass the normal skew test.
        if kind == MediaKind::Video && !unit.parsed.samples.first().is_some_and(|s| s.independent) {
            return reject_coverage(diagnostic, "discontinuity_video_not_independent", Some(kind), &unit);
        }
        let (_, tail) = extent(old)?;
        let (head, _) = extent(&unit)?;
        unit.programme = map_programme(unit.programme, crate::time::subtract(tail, head)?)?;
    } else if source.follow.is_some() && row_is_ts
        && old.init.timescale == crate::ts::TS_TIMESCALE
        && unit.init.timescale == crate::ts::TS_TIMESCALE
    {
        if kind == MediaKind::Video
            && (old.binding.init_digest != unit.binding.init_digest
                || old.binding.config_digest != unit.binding.config_digest)
            && !unit.parsed.samples.first().is_some_and(|s| s.independent)
        {
            return reject_coverage(diagnostic, "ts_configuration_video_not_independent", Some(kind), &unit);
        }
        let (_, tail) = extent(old)?;
        let prev_end_pts = old.parsed.samples.iter()
            .filter_map(|s| s.pts.checked_add(s.duration)).max();
        if prev_end_pts.is_some_and(|end| {
            crate::ts::unwrap_ts_33_diff(unit.parsed.anchor.ticks, end).unsigned_abs() <= 27_000
        }) {
            unit.programme = tail;
        }
    } else if source.dash_active() {
        // MPD nominal segment boundaries can fall between two audio frames.
        // Anchor only small rounding errors to the actual previous track end.
        let (_, end) = extent(old)?;
        let (start, _) = extent(&unit)?;
        let delta = crate::time::subtract(end, start)?;
        if delta.ticks.unsigned_abs() as u128 * 1000 > delta.scale as u128 * 50 {
            return Err(CoreError::InvalidTime);
        }
        unit.programme = map_programme(unit.programme, delta)?;
    } else if source.follow.is_some()
        && kind == MediaKind::Video
        && (old.binding.init_digest != unit.binding.init_digest
            || old.binding.config_digest != unit.binding.config_digest)
    {
        if !unit.parsed.samples.first().is_some_and(|s| s.independent) {
            return reject_coverage(diagnostic, "video_configuration_not_independent", Some(kind), &unit);
        }
        let (_, tail) = extent(old)?;
        let (head, _) = extent(&unit)?;
        let delta = crate::time::subtract(tail, head)?;
        if delta.ticks != 0 {
            if delta.ticks.unsigned_abs() as u128 * 1000 > delta.scale as u128 * 50 {
                return reject_coverage(diagnostic, "video_configuration_boundary_skew", Some(kind), &unit);
            }
            unit.programme = map_programme(unit.programme, delta)?;
        }
    } else if old.init.timescale == unit.init.timescale {
        let (_, tail) = extent(old)?;
        let delta = crate::time::subtract(tail, unit.programme)?;
        if delta.ticks != 0 {
            if let Some(last) = old.parsed.samples.iter().max_by_key(|sample| sample.pts) {
                let clear_split_aac = source.follow.is_some() && kind == MediaKind::Audio
                    && old.init.codec == MediaCodec::Aac && unit.init.codec == MediaCodec::Aac
                    && !row_is_ts && source.continuous_rows[track(kind)].as_ref()
                        .is_some_and(|row| row.key_uri.is_none());
                let frame = clear_split_aac.then_some(RationalTime {
                    ticks: last.duration, scale: old.init.timescale, epoch: 0,
                });
                if last.pts.checked_add(last.duration)
                    .is_some_and(|end| hls_rounding_matches(delta, end, unit.parsed.anchor.ticks, frame))
                {
                    // Shift only the render programme axis.
                    unit.programme = tail;
                }
            }
        }
    }
    let head = match eligible_extent(old, &unit, source) {
        Ok(head) => head,
        Err((check, _)) => return reject_coverage(diagnostic, check, Some(kind), &unit),
    };
    let final_audio = source.final_hls_audio();
    let detached = source.audio_ahead != 0 || (kind == MediaKind::Audio && m.staged_continuous_track.is_none()
        && source.detachable_pair()
        && source.continuous_rows.iter().zip([MediaKind::Video, MediaKind::Audio]).all(|(row, track)|
            row.as_ref().is_some_and(|row| follows_tail(m, track, row, source.dash_active()))));
    let single = detached || final_audio || (source.dash_active() && source.continuous_rows.iter().any(Option::is_none));
    let staged = m.staged_continuous_track.as_ref();
    if detached {
        // Validate against the programme axis, never rebase one track
        // onto the other's decoder or the time at which HTTP completed.
        let row = source.continuous_rows[track(kind)].as_ref().ok_or(CoreError::InvalidState)?;
        let skew = crate::time::subtract(head, row.programme_date_time)?;
        if !paired_boundary_matches(skew, source.dash_active()) {
            return reject_coverage(diagnostic, "detached_track_playlist_skew", Some(kind), &unit);
        }
    }
    if final_audio {
        let last_video = m.units.iter().rev().find(|unit| unit.init.kind == MediaKind::Video)
            .ok_or(CoreError::InvalidState)?;
        // Only append a continuous audio tail that meets the final picture.
        // The render clock and the previous video unit remain in place.
        let (video_head, video_end) = extent(last_video)?;
        let (_, audio_end) = extent(&unit)?;
        if compare_time(head, video_end)? > 0 || compare_time(audio_end, video_head)? <= 0 {
            return reject_coverage(diagnostic, "final_audio_video_no_overlap", None, &unit);
        }
    }
    if let Some(first) = staged {
        if single || first.init.kind == kind { return Err(CoreError::InvalidState); }
        let (video, audio) = if kind == MediaKind::Video { (&unit, first) } else { (first, &unit) };
        let old_audio = m.units.iter().rev().find(|u| u.init.kind == MediaKind::Audio)
            .ok_or(CoreError::InvalidState)?;
        let audio_head = eligible_extent(old_audio, audio, source).map_err(|(check, error)| {
            diagnostic.running(check, Some(MediaKind::Audio), m, source, &unit);
            error
        })?;
        let old_video = m.units.iter().rev().find(|old| old.init.kind == MediaKind::Video)
            .ok_or(CoreError::InvalidState)?;
        let video_head = eligible_extent(old_video, video, source).map_err(|(check, error)| {
            diagnostic.running(check, Some(MediaKind::Video), m, source, &unit);
            error
        })?;
        let skew = crate::time::subtract(video_head, audio_head)?;
        if !paired_boundary_matches(skew, source.dash_active()) {
            let video_extent = extent(video)?;
            let audio_extent = extent(audio)?;
            let split_ts_overlap = source.follow.is_some() && source.continuous_rows[1].as_ref().is_some_and(|a| a.initialization_url.is_empty())
                && u128::from(skew.ticks.unsigned_abs()) * 4 <= u128::from(skew.scale)
                && paired_coverage_overlaps(video_extent, audio_extent)?;
            // A clear live pair can put the next frame on opposite sides of
            // the nominal split. The confirmed per-track ends already meet,
            // so keep both timelines when the new fragments also overlap.
            let dsn_step = live_fmp4_dsn_aligned(
                old_video.binding.dsn, video.binding.dsn, old_audio.binding.dsn, audio.binding.dsn,
            );
            let clear_live_fmp4 = source.follow.is_some()
                && dsn_step.is_some()
                && source.old_rows.iter().chain(&source.continuous_rows).all(|row| {
                    row.as_ref().is_some_and(|row| {
                        !row.end_list && row.key_uri.is_none() && !row.initialization_url.is_empty()
                    })
                });
            let split_live_overlap = clear_live_fmp4
                && if dsn_step == Some(true) {
                    paired_live_fmp4_discontinuity_matches(video_extent, audio_extent)?
                } else {
                    paired_live_fmp4_coverage_matches(video_extent, audio_extent)?
                };
            // Finite, relative HLS tracks can have different frame-aligned
            // segment lengths. Each track has already passed its continuity
            // check. Allow overlapping coverage without shifting either clock.
            let relative_vod = source.follow.is_some() && source.continuous_rows.iter().all(|row| {
                row.as_ref().is_some_and(|row| row.end_list
                    && row.programme_time_origin == ProgrammeTimeOrigin::HlsRelative)
            }) && old_video.binding.dsn == video.binding.dsn
                && old_video.binding.init_digest == video.binding.init_digest
                && old_video.binding.config_digest == video.binding.config_digest
                && old_audio.binding.dsn == audio.binding.dsn;
            if !split_ts_overlap && !split_live_overlap
                && (!relative_vod || !paired_coverage_overlaps(video_extent, audio_extent)?)
            {
                let check = if paired_coverage_overlaps(video_extent, audio_extent).unwrap_or(false) {
                    "pair_boundary_skew"
                } else {
                    "pair_no_overlap"
                };
                return reject_coverage(diagnostic, check, None, &unit);
            }
        }
    }
    let units = staged.into_iter().chain(std::iter::once(&unit));
    let mapping = m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?;
    let mut bytes = 0u64;
    let mut tokens = 0usize;
    for candidate in units {
        tokens = tokens.checked_add(candidate.parsed.samples.len()).ok_or(CoreError::Overflow)?;
        for sample in &candidate.parsed.samples {
            if startup::project_sample(candidate, sample, mapping).is_err() {
                return reject_coverage(diagnostic, "render_clock_projection", Some(candidate.init.kind), &unit);
            }
            bytes = bytes.checked_add(sample.length).ok_or(CoreError::Overflow)?;
        }
    }
    // Every fallible capacity/identity check precedes sample publication.
    // finish has decremented the active parser, but m.metadata still
    // holds the pre-publication reservation. usage() includes the first
    // staged track. Its move to an already allocated Unit slot adds nothing.
    // The second track adds exactly its dynamic Unit charge; move of the
    // selected rows only decreases usage. Token/Unit vectors never grow.
    let projected = m.usage().checked_add(staged_metadata(&unit)).ok_or(CoreError::Overflow)?;
    let added = if single { 1 } else { 2 };
    if projected > m.metadata
        || !continuous_unit_room(m, added)
        || tokens > 8192 - m.tokens.len() || tokens > m.tokens.capacity() - m.tokens.len()
        || bytes > m.queue_limit().saturating_sub(m.queued_bytes)
    {
        return Ok(Some(MediaRecoveryReject::PlatformNotReady));
    }
    let id_count = u64::try_from(tokens).map_err(|_| CoreError::Overflow)? + 2;
    m.next_id.checked_add(id_count).ok_or(CoreError::Overflow)?;
    let length = usize::try_from(unit.binding.byte_count).map_err(|_| CoreError::Extent)?;
    // insert_lease / publish_payload checks the actual ledger formula with one
    // additional handle while metadata is still at the reserved upper bound.
    unit.lease = match owned_payload {
        Some(payload) => match publish_payload(g, i, id, payload) {
            Ok(lease) => lease,
            Err(CoreError::Budget | CoreError::LedgerFull) => return Ok(Some(MediaRecoveryReject::PlatformNotReady)),
            Err(error) => return Err(error),
        },
        None => match resource::insert_lease(g, i, Arc::clone(&ctx.backing), 0, length) {
            Ok(lease) => lease,
            Err(CoreError::Budget | CoreError::LedgerFull) => return Ok(Some(MediaRecoveryReject::PlatformNotReady)),
            Err(error) => return Err(error),
        },
    };
    let m = state_mut(g, i)?;
    if !single && m.staged_continuous_track.is_none() {
        // Reserve stable preview IDs. Playback publication still waits for
        // the matching track and the cross-track timeline check.
        unit.id = m.next_id;
        m.next_id += 1 + unit.parsed.samples.len() as u64;
        m.staged_continuous_track = Some(unit);
    } else {
        let first = m.staged_continuous_track.take();
        let old_last = m.units.last().map(|u| u.id);
        let video_format_changed = first.iter().chain(std::iter::once(&unit)).find(|v| v.init.kind == MediaKind::Video).is_some_and(|new_v| {
            m.units.iter().rev().find(|u| u.init.kind == MediaKind::Video).is_some_and(|old_v| {
                old_v.binding.init_digest != new_v.binding.init_digest
                    || old_v.binding.config_digest != new_v.binding.config_digest
            })
        });
        for mut ready in first.into_iter().chain(std::iter::once(unit)) {
            if video_format_changed && ready.init.kind == MediaKind::Video {
                if let Some(idx) = m.inits.iter().position(|existing| existing.kind == MediaKind::Video) {
                    if m.inits[idx].digest != ready.init.digest
                        || m.inits[idx].configuration_digest != ready.init.configuration_digest
                    {
                        m.inits[idx] = ready.init.clone();
                    }
                }
            }
            if ready.id == 0 {
                ready.id = m.next_id;
                m.next_id += 1 + ready.parsed.samples.len() as u64;
            }
            for sample in &ready.parsed.samples {
                let id = ready.id + 1 + u64::from(sample.ordinal);
                m.tokens.push(Token { id, unit: ready.id, ordinal: sample.ordinal,
                    state: TokenState::Queued, lease: None, bytes: sample.length,
                    native_context_bytes: 0, output_bits: 0 });
            }
            m.units.push(ready);
        }
        m.queued_bytes += bytes;
        let source = m.recovery.as_mut().expect("source checked above");
        source.continuous_committed = true;
        if video_format_changed {
            source.format_changed = true;
            source.abr_boundary = old_last;
        }
        if detached {
            source.retry_after_fact = None;
            if kind == MediaKind::Audio {
                if let Some(video) = source.continuous_rows[0].take() {
                    source.split_queue_mut().expect("validated split queue")[0].push_front(video);
                }
                source.audio_ahead += 1;
            } else {
                source.audio_ahead -= 1;
            }
        }
        for n in 0..2 {
            if let Some(row) = source.continuous_rows[n].take() { source.old_rows[n] = Some(row); }
        }
    }
    m.reaccount();
    Ok(None)
}

// Live retirement removes only the two owner leases. Unit and token metadata
// stay available to late output and platform timing validation.
pub(super) fn retire_initial_pair(g: &mut ledger::Ledger, i: usize) -> Option<[crate::handles::Entry; 2]> {
    let scope = g.scope(i);
    if scope.revoked || !scope.media_session() { return None; }
    let m = scope.media.as_ref()?;
    let source = m.recovery.as_ref().filter(|source| source.continuous_committed)?;
    let mut selected = [(0, 0); 2];
    for kind in [MediaKind::Video, MediaKind::Audio] {
        let mut units = m.units.iter().filter(|unit| unit.init.kind == kind && unit.binding.playlist_revision == 1);
        let old = units.next()?;
        let tail = units.next()?;
        let row = source.old_rows[track(kind)].as_ref()?;
        if units.next().is_some() || old.lease == 0 || tail.lease == 0
            || !schedule::is_next_sequence(old.binding.msn, tail.binding.msn)
            || tail.binding.msn != row.sequence || tail.binding.dsn != row.discontinuity
            || old.binding.source != scope.key.source || old.binding.generation != scope.key.source_generation
            || tail.binding.source != old.binding.source || tail.binding.generation != old.binding.generation
            || tail.binding.track != old.binding.track || tail.binding.playlist != old.binding.playlist
            || old.parsed.samples.is_empty()
        { return None; }
        let mut members = m.tokens.iter().filter(|token| token.unit == old.id);
        for sample in &old.parsed.samples {
            let member = members.next()?;
            if member.ordinal != sample.ordinal || member.state != TokenState::Returned
                || member.lease.is_some() || member.native_context_bytes != 0
            { return None; }
        }
        if members.next().is_some() { return None; }
        match g.handles.get(old.lease).ok()? {
            crate::handles::Entry::Lease(backing, 0, len) if backing.owner == scope.id
                && u64::try_from(*len).ok()? == old.binding.byte_count => {},
            _ => return None,
        }
        selected[track(kind)] = (old.id, old.lease);
    }
    let [(video, video_lease), (audio, audio_lease)] = selected;
    if video == audio || video_lease == audio_lease { return None; }
    // The same lock owns validation and transfer. Distinct, validated leases
    // cannot disappear between these operations.
    let video_entry = resource::take_lease_for_return(g, i, video_lease).expect("validated video owner lease");
    let audio_entry = resource::take_lease_for_return(g, i, audio_lease).expect("validated audio owner lease");
    let m = g.scope_mut(i).media.as_mut().expect("validated media state");
    for unit in &mut m.units {
        if unit.id == video || unit.id == audio { unit.lease = 0; }
    }
    Some([video_entry, audio_entry])
}

fn complete_continuous_key(
    id: u64, buffer: u64, completion: HttpCompletion, now: u64, job: Job,
) -> Result<MediaAdvance, CoreError> {
    let request_id = completion.request_id;
    parse_key(id, buffer, completion, now)?;
    let next_media = if job == Job::ContinuousVideoKey { Job::ContinuousVideo } else { Job::ContinuousAudio };
    let discarded_lease = {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?;
        let now = g.admission(i, now)?;
        let source = r(&g, i)?;
        let work = source.pending.as_ref().ok_or(CoreError::StaleAck)?;
        if work.id != request_id || work.job != job { return Err(CoreError::StaleAck); }
        if source.phase == MediaRecoveryPhase::Running && source.effect.is_none() && !work.superseded_by_hold {
            match schedule_continuous(&mut g, i, next_media, now) {
                Ok(fetch) => {
                    let mut advance = blank(MediaRecoveryPhase::Running);
                    if !startup::applied(state(&g, i)?) {
                        advance.observe_at_ns = g.scope(i).admission_deadline()?;
                    }
                    advance.fetch = Some(fetch);
                    return Ok(advance);
                }
                Err(CoreError::Budget | CoreError::LedgerFull) => {}
                Err(error) => return Err(error),
            }
        }
        let m = state_mut(&mut g, i)?;
        m.pending_key = None;
        let discarded = m.staged_continuous_track.take().map(|unit| unit.lease);
        m.reaccount();
        discarded
    };
    if let Some(lease) = discarded_lease { resource::release(lease, true, None)?; }
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    let now = g.admission(i, now)?;
    let source = rm(&mut g, i)?;
    let work = source.pending.as_ref()
        .filter(|work| work.id == request_id && work.job == job)
        .ok_or(CoreError::StaleAck)?;
    let rows = std::mem::take(&mut source.continuous_rows);
    let defer = source.phase == MediaRecoveryPhase::Running && source.effect.is_none() && !work.superseded_by_hold;
    source.pending = None;
    if source.audio_ahead != 0 && defer { source.restore_split(rows)?; }
    else if let Some(f) = source.follow.as_mut() {
        if !defer || !f.defer_continuation(rows) { f.blocked = true; }
    }
    state_mut(&mut g, i)?.reaccount();
    let mut advance = advance_locked(&mut g, i, now)?;
    advance.rejected = Some(MediaRecoveryReject::PlatformNotReady);
    Ok(advance)
}

fn complete_continuous(
    id: u64, buffer: u64, completion: HttpCompletion, now: u64, job: Job,
) -> Result<MediaAdvance, CoreError> {
    let kind = if job == Job::ContinuousVideo { MediaKind::Video } else { MediaKind::Audio };
    let ctx = begin(id, buffer, &completion, now)?;
    let (row, init, decrypt, edit) = {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?;
        let row = r(&g, i)?.continuous_rows[track(kind)].clone();
        let init = state(&g, i)?.inits.iter().find(|init| init.kind == kind).cloned();
        let decrypt = match row.as_ref() {
            Some(row) => take_key_iv_for_row(state_mut(&mut g, i)?, row)?,
            None => None,
        };
        let edit = match (&row, &init) {
            (Some(row), Some(init)) if !row.initialization_url.is_empty() => state(&g, i)?.split_edit(init),
            _ => RationalTime { ticks: 0, scale: 1, epoch: 0 },
        };
        (row, init, decrypt, edit)
    };
    let parsed = read(&ctx, &completion, |bytes, cancel| {
        let row = row.as_ref().ok_or(CoreError::InvalidState)?;
        if !completion.task_returned || ctx.request().kind != FetchKind::Media
            || ctx.request().url != row.media_url
            || ctx.request().range_start != row.range_start || ctx.request().range_length != row.range_length
        { return Err(CoreError::InvalidIdentity); }
        if row.initialization_url.is_empty() {
            let fb_video = if kind == MediaKind::Video { init.as_ref() } else { None };
            let track = if let Some((key, iv)) = decrypt {
                let plain = crate::aes128::decrypt_cbc_pkcs7(bytes, &key, &iv)?;
                demux_single_ts_track(&plain, kind, fb_video, cancel)?
            } else {
                demux_single_ts_track(bytes, kind, fb_video, cancel)?
            };
            if track.init.kind != kind || track.samples.is_empty() {
                return Err(CoreError::Unsupported);
            }
            let byte_count = track.payload.len() as u64;
            let parsed = crate::fmp4::ParsedUnit {
                samples: track.samples,
                fragments: 1,
                anchor: track.anchor,
                index: track.anchor,
            };
            Ok((track.init, parsed, Some(track.payload), byte_count))
        } else {
            let init = init.as_ref().ok_or(CoreError::InvalidState)?.clone();
            if let Some((key, iv)) = decrypt {
                let plain = crate::aes128::decrypt_cbc_pkcs7(bytes, &key, &iv)?;
                let byte_count = plain.len() as u64;
                let parsed = crate::fmp4::split_unit(&plain, row.range_start.unwrap_or(0), &init, edit, cancel)?;
                Ok((init, parsed, Some(plain.into_boxed_slice()), byte_count))
            } else {
                let parsed = crate::fmp4::split_unit(bytes, row.range_start.unwrap_or(0), &init, edit, cancel)?;
                Ok((init, parsed, None, completion.actual_bytes))
            }
        }
    });
    let mut diagnostic = ContinuationLog::default();
    let mut rejected = finish(id, &ctx, parsed, now, |g, i, (init, parsed, owned_payload, byte_count)| {
        let row = row.ok_or(CoreError::InvalidState)?;
        let source = r(g, i)?;
        let work = source.pending.as_ref().ok_or(CoreError::StaleAck)?;
        if work.id != completion.request_id || work.job != job { return Err(CoreError::StaleAck); }
        let key = &g.scope(i).key;
        let track = track(kind) as u64 + 1;
        let binding = UnitBinding { source: key.source, generation: key.source_generation,
            track: Id128 { hi: 1, lo: track }, playlist: Id128 { hi: 2, lo: track },
            playlist_revision: 1, msn: row.sequence, dsn: row.discontinuity,
            init_digest: init.digest.clone(), config_digest: init.configuration_digest.clone(),
            resource: Id128 { hi: 1, lo: completion.request_id },
            byte_origin: if owned_payload.is_some() { 0 } else { row.range_start.unwrap_or(0) },
            byte_count };
        stage_or_commit_continuous(g, i, id, &ctx, Unit {
            id: 0, binding, init, parsed, lease: 0, programme: map_programme(row.programme_date_time, edit)?,
            source_programme_time: row.source_programme_time,
            programme_time_origin: row.programme_time_origin,
        }, owned_payload, &mut diagnostic)
    })?;
    drop(diagnostic);
    drop(ctx);

    let (discarded_lease, retired) = {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?;
        let now = g.admission(i, now)?;
        let source = r(&g, i)?;
        let work = source.pending.as_ref().ok_or(CoreError::StaleAck)?;
        if work.id != completion.request_id || work.job != job { return Err(CoreError::StaleAck); }

        if job == Job::ContinuousVideo && rejected.is_none() && !work.superseded_by_hold {
            abr::sample_split_fmp4(state_mut(&mut g, i)?, completion.actual_bytes, now);
        }
        let source = r(&g, i)?;
        let work = source.pending.as_ref().ok_or(CoreError::StaleAck)?;
        let needs_companion = state(&g, i)?.staged_continuous_track.is_some();
        if rejected.is_none() && needs_companion
            && source.phase == MediaRecoveryPhase::Running && source.effect.is_none()
            && !work.superseded_by_hold
        {
            let m_ref = state(&g, i)?;
            let companion = if job == Job::ContinuousAudio {
                if source.continuous_rows[0].as_ref().is_some_and(|r| row_needs_key(m_ref, r)) {
                    Job::ContinuousVideoKey
                } else { Job::ContinuousVideo }
            } else if source.continuous_rows[1].as_ref().is_some_and(|r| row_needs_key(m_ref, r)) {
                Job::ContinuousAudioKey
            } else {
                Job::ContinuousAudio
            };
            match schedule_continuous(&mut g, i, companion, now) {
                Ok(fetch) => {
                    let mut advance = blank(MediaRecoveryPhase::Running);
                    if !startup::applied(state(&g, i)?) {
                        advance.observe_at_ns = g.scope(i).admission_deadline()?;
                    }
                    advance.fetch = Some(fetch);
                    return Ok(advance);
                }
                Err(CoreError::Budget | CoreError::LedgerFull) => {}
                Err(error) => return Err(error),
            }
        }
        if needs_companion && rejected.is_none() {
            rejected = Some(MediaRecoveryReject::PlatformNotReady);
        }
        let committed = r(&g, i)?.continuous_committed;
        let m = state_mut(&mut g, i)?;
        let discarded = m.staged_continuous_track.take().map(|unit| unit.lease);
        // Leave the exact request pending while its private staged lease
        // returns. A concurrent Held wake cannot dispatch a refresh here.
        m.reaccount();
        let retired = if rejected.is_none() && (job == Job::ContinuousAudio || committed) {
            retire_initial_pair(&mut g, i)
        } else { None };
        (discarded, retired)
    };
    drop(retired);
    if let Some(lease) = discarded_lease { resource::release(lease, true, None)?; }

    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    let now = g.admission(i, now)?;
    let source = rm(&mut g, i)?;
    let work = source.pending.as_ref()
        .filter(|work| work.id == completion.request_id && work.job == job)
        .ok_or(CoreError::StaleAck)?;
    let rows = std::mem::take(&mut source.continuous_rows);
    let defer_continuation = matches!(rejected, Some(MediaRecoveryReject::PlatformNotReady))
        && source.phase == MediaRecoveryPhase::Running && source.effect.is_none() && !work.superseded_by_hold;
    source.pending = None;
    let restoring = rejected.is_some() && source.audio_ahead != 0 && source.effect.is_none();
    if restoring {
        if !defer_continuation { return Err(CoreError::InvalidTime); }
        source.restore_split(rows)?;
    } else if let Some(f) = source.follow.as_mut() {
        if rejected.is_some() {
            if !defer_continuation || !f.defer_continuation(rows) { f.blocked = true; }
        } else {
            f.committed_continuation();
        }
    }
    if !restoring && rejected.is_some() && source.dash_active() { return Err(CoreError::InvalidTime); }
    state_mut(&mut g, i)?.reaccount();
    let mut advance = advance_locked(&mut g, i, now)?;
    advance.rejected = rejected;
    Ok(advance)
}

fn header_drain_work(m: &MediaState, id: u64, settling: bool) -> Result<&HeaderDrain, CoreError> {
    let source = m.recovery.as_ref().ok_or(CoreError::InvalidState)?;
    let drain = source.header_drain.as_ref().ok_or(CoreError::StaleAck)?;
    if drain.request_id != id || drain.settling != settling
        || !source.pending.as_ref().is_some_and(|work| work.id == id && work.is_continuous())
        || m.body_requests.contains(&id)
        || !source.continuous_attempted || source.next_job.is_some()
    {
        return Err(CoreError::StaleAck);
    }
    Ok(drain)
}

pub(crate) fn finish_header_drain(id: u64, returned: ContinuousHeaderDrain, observed: u64)
    -> Result<(), CoreError>
{
    let detached = {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?;
        if g.scope(i).key != returned.key { return Err(CoreError::ForeignScope); }
        let now = g.admission(i, observed)?;
        let m = state(&g,i)?;
        let drain = header_drain_work(m, returned.request_id, false)?;
        let fetch = m.fetches.iter().find(|f| f.id == returned.request_id && f.key == returned.key)
            .ok_or(CoreError::StaleAck)?;
        if returned.reason != drain.refusal { return Err(CoreError::AckConflict); }
        if returned.actual_bytes != drain.expected_bytes { return Err(CoreError::Extent); }
        if returned.completed_ns == 0 || returned.completed_ns < drain.admitted_ns || returned.completed_ns > now {
            return Err(CoreError::InvalidTime);
        }
        if returned.completed_ns >= fetch.deadline_ns || now >= fetch.deadline_ns {
            return Err(CoreError::Expired);
        }
        let detached = m.staged_continuous_track.as_ref().map(|unit| unit.lease)
            .map(|lease| resource::take_lease_for_return(&mut g, i, lease)).transpose()?;
        let m = state_mut(&mut g,i)?;
        m.staged_continuous_track = None;
        let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
        source.header_drain.as_mut().ok_or(CoreError::StaleAck)?.settling = true;
        let rows = std::mem::take(&mut source.continuous_rows);
        if source.audio_ahead != 0 { source.restore_split(rows)?; }
        else if let Some(f) = source.follow.as_mut() { f.blocked = true; }
        m.reaccount();
        detached
    };
    drop(detached); // Actual backing return uses the Ledger. Keep pending until this is complete.
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    let now = g.admission(i, observed)?;
    let m = state_mut(&mut g,i)?;
    header_drain_work(m, returned.request_id, true)?;
    let fetch = m.fetches.iter().find(|f| f.id == returned.request_id && f.key == returned.key)
        .ok_or(CoreError::StaleAck)?;
    if now >= fetch.deadline_ns { return Err(CoreError::Expired); }
    m.fetches.retain(|f| f.id != returned.request_id);
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    source.header_drain = None;
    source.pending = None;
    m.reaccount();
    Ok(()) // Settle only. Host control requests the next advance after the FFI call returns.
}

fn row_needs_key(m: &MediaState, row: &ScheduledPlaylist) -> bool {
    let Some(uri) = row.key_uri.as_deref() else { return false; };
    !m.has_cached_key(uri)
}

fn needs_key(m: &MediaState, kind: MediaKind) -> bool {
    let Some((_, row)) = m.playlists.iter().find(|(k, _)| *k == kind) else {
        return false;
    };
    row_needs_key(m, row)
}

fn direct_window(id: u64, buffer: u64, c: HttpCompletion, now: u64, first: Option<DirectKind>)
    -> Result<MediaAdvance, CoreError>
{
    let ctx = begin(id, buffer, &c, now)?;
    let mut stream = if let Some(kind) = first {
        let hint = {
            let g = ledger::lock(false)?;
            r(&g, g.index(id)?)?.history.window(kind == DirectKind::Flv)
        };
        let tail = match kind {
            DirectKind::Ts => StreamTail::Ts(None),
            DirectKind::Flv => StreamTail::Flv(None),
            DirectKind::Audio => StreamTail::Audio(None),
            DirectKind::Mkv => StreamTail::Mkv(None),
            DirectKind::IsoBmff => {
                let mut g = ledger::lock(false)?;
                let i = g.index(id)?;
                StreamTail::IsoBmff(rm(&mut g,i)?.local_index.take())
            },
        };
        DirectStream { window: window::Window::with_hint(hint), deferred_bytes: 0, tail,
            pending: Vec::new(), origin: None }
    } else {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?;
        rm(&mut g, i)?.direct.take().ok_or(CoreError::InvalidState)?
    };
    let mut eof = false;
    let parsed = read(&ctx, &c, |bytes, cancel| {
        let expected = if first.is_some() { window::FIRST } else { ctx.request().maximum_bytes };
        let finite_container = matches!(stream.tail, StreamTail::Mkv(_) | StreamTail::IsoBmff(_));
        // A known final window may be exactly full. Both transports mark it
        // with its own length, never the size of the enclosing file.
        let last_window = (first.is_none() || finite_container) && c.content_length == Some(c.actual_bytes);
        let size_ok = if last_window || (first.is_none() && finite_container) {
            c.actual_bytes <= expected
        } else {
            c.actual_bytes == expected
        };
        if !size_ok || !c.task_returned || (c.content_length.is_some() && !last_window)
            || (first.is_none() && c.final_url != ctx.request().url) { return Err(CoreError::Extent); }
        if last_window || (first.is_none() && finite_container && c.actual_bytes < expected) { eof = true; }
        #[cfg(debug_assertions)]
        {
            let retained = stream.usage();
            stream.window.note_read(retained, stream.pending.len(), bytes.len());
        }
        // Borrow a normal window. Only incomplete windows need owned retry storage.
        let input = if stream.pending.is_empty() { bytes } else {
            stream.retain(bytes)?;
            stream.pending.as_slice()
        };
        let input_len = input.len().checked_add(stream.deferred_bytes).ok_or(CoreError::Overflow)?;
        let result = match &stream.tail {
            StreamTail::Ts(t) => crate::ts::direct_window(input, t.as_ref(), cancel)
                .map(|(tracks, tail)| (tracks, StreamTail::Ts(Some(tail)))),
            StreamTail::Flv(t) => crate::flv::stream_window(input, t.as_ref(), cancel)
                .map(|(tracks, tail)| (Some(tracks), StreamTail::Flv(Some(tail)))),
            StreamTail::Audio(t) => crate::ts::demux_audio_window(input, t.as_ref(), cancel)
                .map(|(tracks, tail)| (tracks, StreamTail::Audio(Some(tail)))),
            StreamTail::Mkv(t) => crate::mkv::demux_mkv_window(input, t.as_ref(), cancel)
                .map(|(tracks, tail)| (tracks, StreamTail::Mkv(Some(tail)))),
            StreamTail::IsoBmff(t) => crate::fmp4::demux_isobmff_window(input, t.as_ref(), cancel)
                .map(|(tracks, tail)| (tracks, StreamTail::IsoBmff(Some(tail)))),
        };
        match result {
            Ok((None, tail)) => {
                // Bound work even for a stream of null packets with tiny retained state.
                if input_len >= stream.retained_limit() { return Err(CoreError::Budget); }
                #[cfg(debug_assertions)]
                stream.window.note_deferred();
                stream.deferred_bytes = input_len;
                stream.pending = Vec::new();
                stream.tail = tail;
                if stream.usage() >= stream.retained_limit() { return Err(CoreError::Budget); }
                Ok(None)
            }
            Ok((Some(mut tracks), tail)) => {
                let initial = stream.origin.is_none();
                if initial {
                    match (&mut tracks.video, &mut tracks.audio) {
                        (Some(video), Some(audio)) => {
                            let Some(start) = video.samples.iter().position(|s| s.independent) else {
                                // Keep the decoder configuration, never start on a dependent frame.
                                stream.tail = tail;
                                stream.deferred_bytes = 0;
                                stream.pending = Vec::new();
                                if stream.usage() >= stream.retained_limit() { return Err(CoreError::Budget); }
                                return Ok(None);
                            };
                            video.samples.drain(..start);
                            let first = video.samples.iter().map(|s| s.pts).min().ok_or(CoreError::InvalidTime)?;
                            video.anchor.ticks = first;
                            if video.anchor.scale == audio.anchor.scale {
                                audio.samples.retain(|s| s.pts.saturating_add(s.duration) > first);
                            }
                            if video.samples.len() < 2 || audio.samples.len() < 2 {
                                stream.retry(bytes)?;
                                return Ok(None);
                            }
                            audio.anchor.ticks = audio.samples.iter().map(|s| s.pts).min().ok_or(CoreError::InvalidTime)?;
                            for track in [video, audio] {
                                for (n, sample) in track.samples.iter_mut().enumerate() { sample.ordinal = n as u32; }
                            }
                        }
                        (Some(video), None) => {
                            let Some(start) = video.samples.iter().position(|s| s.independent) else {
                                stream.tail = tail;
                                stream.deferred_bytes = 0;
                                stream.pending = Vec::new();
                                if stream.usage() >= stream.retained_limit() { return Err(CoreError::Budget); }
                                return Ok(None);
                            };
                            video.samples.drain(..start);
                            if video.samples.len() < 2 {
                                stream.retry(bytes)?;
                                return Ok(None);
                            }
                            video.anchor.ticks = video.samples.iter().map(|s| s.pts).min().ok_or(CoreError::InvalidTime)?;
                            for (n, sample) in video.samples.iter_mut().enumerate() { sample.ordinal = n as u32; }
                        }
                        (None, Some(audio)) => {
                            if audio.samples.len() < 2 {
                                stream.retry(bytes)?;
                                return Ok(None);
                            }
                            audio.anchor.ticks = audio.samples.iter().map(|s| s.pts).min().ok_or(CoreError::InvalidTime)?;
                            for (n, sample) in audio.samples.iter_mut().enumerate() { sample.ordinal = n as u32; }
                        }
                        (None, None) => return Err(CoreError::Unsupported),
                    }
                }
                // The startup sample list may have been trimmed up to an IDR.
                if !initial { stream.window.observe(input_len, &tracks); }
                stream.deferred_bytes = 0;
                stream.tail = tail;
                stream.pending = Vec::new();
                if stream.usage() >= stream.retained_limit() { return Err(CoreError::Budget); }
                Ok(Some(tracks))
            }
            Err(CoreError::Unsupported | CoreError::Extent) => {
                stream.retry(bytes)?;
                Ok(None)
            }
            Err(e) => Err(e),
        }
    });
    finish(id, &ctx, parsed, now, |g, i, tracks| {
        let ready = tracks.is_some();
        if let Some(tracks) = tracks {
            if stream.origin.is_none() {
                let (v_anchor, a_anchor) = match (&tracks.video, &tracks.audio) {
                    (Some(v), Some(a)) => (v.anchor, a.anchor),
                    (Some(v), None) => (v.anchor, v.anchor),
                    (None, Some(a)) => (a.anchor, a.anchor),
                    (None, None) => return Err(CoreError::Unsupported),
                };
                stream.origin = Some((RationalTime { ticks: 0, scale: 1, epoch: 0 }, v_anchor, a_anchor));
            } else {
                let row = &mut state_mut(g,i)?.playlists[0].1;
                row.sequence = row.sequence.checked_add(1).ok_or(CoreError::Overflow)?;
            }
            publish_muxed_demuxed(g, i, id, tracks, 1, stream.origin)?;
        }
        if eof {
            if stream.origin.is_none() || !stream.pending.is_empty() { return Err(CoreError::Extent); }
            let duration = match &stream.tail {
                StreamTail::IsoBmff(Some(t)) => t.duration_ms(),
                StreamTail::Mkv(Some(t)) => t.duration_ms(),
                _ => None,
            };
            let m = state_mut(g, i)?;
            for (_, row) in &mut m.playlists { row.end_list = true; }
            if let Some(source) = m.recovery.as_mut() {
                for slot in source.old_rows.iter_mut().flatten() { slot.end_list = true; }
                if let Some(ms) = duration { source.vod_duration_ms = ms; }
                source.direct = None;
                source.pending = None;
                if ready && source.phase == MediaRecoveryPhase::Loading {
                    source.phase = MediaRecoveryPhase::Configuring;
                }
            }
            m.reaccount();
        } else {
            let source = rm(g, i)?;
            source.direct = Some(stream);
            source.pending = None;
            if !ready { source.next_job = Some(Job::DirectWindow); }
            else if source.phase == MediaRecoveryPhase::Loading { source.phase = MediaRecoveryPhase::Configuring; }
            state_mut(g, i)?.reaccount();
        }
        Ok(())
    })?;
    drop(ctx);
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    let now = g.admission(i, now)?;
    advance_locked(&mut g, i, now)
}

pub(super) fn install_dash(m: &mut MediaState, url: String, dash: crate::dash::ParsedDash, now: u64)
    -> Result<(), CoreError>
{
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    let initial = source.dash.is_none();
    let live = !dash.is_static;
    if !live { source.vod_duration_ms = dash.duration_ms.unwrap_or(0); }
    if dash.is_muxed {
        if !initial { return Err(CoreError::InvalidState); }
        let vrows = dash.video;
        if vrows.is_empty() { return Err(CoreError::Unsupported); }
        let start_idx = if live {
            let keep = schedule::edge_count(vrows.iter().rev(), dash.suggested_delay_ns).max(1);
            vrows.len().saturating_sub(keep)
        } else { 0 };
        let row = vrows[start_idx].clone();
        source.old_rows = [Some(row.clone()), Some(row.clone())];
        queue_ts(source, &row, &vrows[start_idx + 1..])?;
        m.playlists.push((MediaKind::Video, row));
        m.selected = Some(SelectedPlaylists { video: url.clone(), audio: url });
        m.reaccount();
        return Ok(());
    }
    let refresh = [dash.video.len(), dash.audio.len()].map(|len| live || len >= crate::dash::PAGE);
    let mut rows = [std::collections::VecDeque::new(), std::collections::VecDeque::new()];
    for (n, page) in [dash.video, dash.audio].into_iter().enumerate() {
        let old = source.old_rows[n].as_ref();
        rows[n].extend(page.into_iter().filter(|p| old.is_none_or(|prev| p.sequence > prev.sequence)));
        if let (Some(prev), Some(next)) = (old, rows[n].front()) {
            if !schedule::is_next_sequence(prev.sequence, next.sequence) || !prev.same_initialization(next) {
                // If the previous page can bridge the gap, keep consuming it.
                // Otherwise reopen from the current window using the existing retry path.
                if let Some(cursor) = &mut source.dash {
                    if !cursor.rows[n].is_empty() {
                        rows[n] = std::mem::take(&mut cursor.rows[n]);
                        continue;
                    }
                }
                return Err(CoreError::InvalidTime);
            }
        }
        // A stalled refresh must not discard already advertised media.
        if let Some(cursor) = &mut source.dash {
            if rows[n].len() < cursor.rows[n].len() {
                rows[n] = std::mem::take(&mut cursor.rows[n]);
            }
        }
    }
    if initial {
        if live {
            let keep = schedule::edge_count(rows[0].iter().rev(), dash.suggested_delay_ns).max(1);
            let skip = rows[0].len().saturating_sub(keep);
            // Never start beyond the audio live edge.
            let limit = row_end(rows[1].back().ok_or(CoreError::Unsupported)?)?;
            for _ in 0..skip {
                if compare_time(rows[0][1].programme_date_time, limit)? >= 0 { break; }
                rows[0].pop_front();
            }
        }
        loop {
            let v = rows[0].front().ok_or(CoreError::Unsupported)?;
            let a = rows[1].front().ok_or(CoreError::Unsupported)?;
            if compare_time(row_end(v)?, a.programme_date_time)? <= 0 { rows[0].pop_front(); }
            else if compare_time(row_end(a)?, v.programme_date_time)? <= 0 { rows[1].pop_front(); }
            else { break; }
        }
        for (n, kind) in [MediaKind::Video, MediaKind::Audio].into_iter().enumerate() {
            let row = rows[n].pop_front().ok_or(CoreError::Unsupported)?;
            source.old_rows[n] = Some(row.clone());
            m.playlists.push((kind, row));
        }
    }
    m.selected = Some(SelectedPlaylists { video: url.clone(), audio: url });
    let misses = if rows.iter().any(|q| q.is_empty()) {
        source.dash.as_ref().map_or(0, |d| d.misses.saturating_add(1))
    } else { 0 };
    let reference = rows[0].back().or(source.old_rows[0].as_ref()).ok_or(CoreError::InvalidState)?;
    let earliest = schedule::dash_due(now, dash.minimum_update_ns, reference, misses);
    source.dash = Some(DashCursor { rows, refresh, earliest, misses });
    m.reaccount();
    Ok(())
}

// A failed prefix has published no samples. A host retaining byte zero can
// try one larger window from the same download, or always return the full body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FirstTsReplay {
    Extend { bytes: u64, total: u64 },
    Whole,
}

impl FirstTsReplay {
    fn after_prefix(bytes: u64, total: u64) -> Self {
        // Keep the TS/CBC alignment and cap both parser work and prefix memory.
        const ALIGN: u64 = 752;
        let limit = (total / (2 * ALIGN)).min(1280) * ALIGN;
        let next = bytes.saturating_mul(2).min(limit);
        if next > bytes { Self::Extend { bytes: next, total } } else { Self::Whole }
    }

    fn target(self, total: u64) -> u64 {
        match self {
            Self::Extend { bytes, total: expected } if total == expected => bytes,
            _ => 0,
        }
    }
}

impl Recovery {
    pub(super) fn replay_prefix(&self, request: u64, total: u64) -> Option<u64> {
        let retry = self.first_ts_replay?;
        Some(if self.pending.as_ref().is_some_and(|w| w.job == Job::VideoUnit && w.id == request) {
            retry.target(total)
        } else { 0 })
    }
}

pub(super) fn retry_first_ts(m: &mut MediaState, bytes: u64, total: u64) -> Result<(), CoreError> {
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    if source.partial_ts_tail.is_some() || !m.units.is_empty()
        || !source.pending.as_ref().is_some_and(|w| w.job == Job::VideoUnit) {
        return Err(CoreError::Extent);
    }
    source.first_ts_replay = Some(match source.first_ts_replay {
        None => FirstTsReplay::after_prefix(bytes, total),
        Some(FirstTsReplay::Extend { .. }) => FirstTsReplay::Whole,
        Some(FirstTsReplay::Whole) => return Err(CoreError::Extent),
    });
    Ok(())
}

#[test]
fn first_ts_replay_is_bounded_and_tied_to_the_original_length() {
    let next = FirstTsReplay::after_prefix(296_288, 4_853_220);
    assert_eq!(next.target(4_853_220), 592_576);
    assert_eq!(next.target(4_853_221), 0);
    assert_eq!(FirstTsReplay::after_prefix(128 * 752, 256 * 752), FirstTsReplay::Whole);
    assert_eq!(FirstTsReplay::after_prefix(128 * 752, 333 * 752).target(333 * 752), 166 * 752);
    assert_eq!(FirstTsReplay::after_prefix(640 * 752, 16 << 20).target(16 << 20), 1280 * 752);
    assert_eq!(FirstTsReplay::Whole.target(4_853_220), 0);
}

// Overlap only exact same-origin whole resources. The pending ledger
// request remains the sole authority for publication and deadlines.
pub(crate) fn split_startup_plan(scope: u64, request: u64) -> Result<String, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    let now = g.admission(i, clock_now_ns())?;
    let m = state(&g, i)?;
    let source = r(&g, i)?;
    let work = source.pending.as_ref().filter(|work| work.id == request).ok_or(CoreError::StaleAck)?;
    let fetch = m.fetches.iter().find(|fetch| fetch.id == request).ok_or(CoreError::StaleAck)?;
    if !g.scope(i).media_session()
        || !matches!(source.phase, MediaRecoveryPhase::Loading | MediaRecoveryPhase::Running)
        || source.direct_active() || now >= fetch.deadline_ns {
        return Err(CoreError::Unsupported);
    }
    if !matches!(work.job, Job::ContinuousAudio | Job::ContinuousVideo)
        && (source.dash_active() || !m.selected.as_ref().is_some_and(|pair| pair.video != pair.audio)) {
        return Err(CoreError::Unsupported);
    }
    let mut entries = Vec::with_capacity(1);
    let mut push = |kind: &str, url: &str, maximum: usize| -> Result<(), CoreError> {
        if url != fetch.url && crate::source::same_origin(&fetch.url, url)? {
            entries.push(serde_json::json!({ "kind": kind, "url": url, "maximum": maximum }));
        }
        Ok(())
    };
    match work.job {
        Job::VideoChild | Job::RefreshVideo | Job::FollowVideo => {
            push("audioPlaylist", &m.selected.as_ref().ok_or(CoreError::Unsupported)?.audio, crate::source::PLAYLIST_LIMIT)?
        }
        Job::ContinuousAudio | Job::ContinuousVideo if source.detachable_pair()
            && m.staged_continuous_track.is_none() => {
            let video = work.job == Job::ContinuousAudio;
            let row = source.continuous_rows[usize::from(!video)].as_ref().ok_or(CoreError::InvalidState)?;
            if row.range_start.is_some() || row.range_length.is_some() { return Err(CoreError::Unsupported); }
            push("media", &row.media_url, if video { 8 << 20 } else { 512 << 10 })?;
        }
        Job::VideoInit | Job::VideoUnit => {
            let row = |kind| m.playlists.iter().find(|(track, _)| *track == kind).map(|(_, row)| row)
                .ok_or(CoreError::InvalidState);
            let (video, audio) = (row(MediaKind::Video)?, row(MediaKind::Audio)?);
            if [video, audio].iter().any(|row| row.initialization_url.is_empty() || row.key_uri.is_some()
                || row.initialization_range.is_some() || row.range_start.is_some() || row.range_length.is_some()) {
                return Err(CoreError::Unsupported);
            }
            if work.job == Job::VideoInit {
                push("initialization", &audio.initialization_url, 256 * 1024)?;
            } else {
                // Overlap the paired split audio segment with the video segment
                // during both startup and steady-state live playback.
                push("media", &audio.media_url, 512 * 1024)?;
            }
        }
        _ => return Err(CoreError::Unsupported),
    }
    Ok(serde_json::Value::Array(entries).to_string())
}

// The key and ciphertext are independent GETs. Authorize only the exact
// initial whole unit selected by the playlist parser, never a guessed index.
// No new logical fetch or body exists until the key is validated.
pub(crate) fn startup_ts_url(scope: u64, request: u64) -> Result<String, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    let now = g.admission(i, clock_now_ns())?;
    let m = state(&g, i)?;
    let source = r(&g, i)?;
    let work = source.pending.as_ref().ok_or(CoreError::StaleAck)?;
    if !g.scope(i).media_session() || source.phase != MediaRecoveryPhase::Loading
        || work.job != Job::VideoKey || work.id != request || !muxed_hls(m)
        || m.parsing != 0 || m.pending_key.is_some() || !m.units.is_empty() {
        return Err(CoreError::InvalidState);
    }
    let fetch = m.fetches.iter().find(|f| f.id == request && f.kind == FetchKind::Key)
        .ok_or(CoreError::StaleAck)?;
    if now >= fetch.deadline_ns { return Err(CoreError::Expired); }
    let (_, row) = m.playlists.iter().find(|(kind, row)| *kind == MediaKind::Video
        && row.key_uri.as_deref() == Some(fetch.url.as_str())
        && row.initialization_url.is_empty() && row.range_start.is_none()
        && row.range_length.is_none()).ok_or(CoreError::Unsupported)?;
    Ok(crate::source::url(&row.media_url)?.to_string())
}

// This hint is local to a replacement session and never changes playback history.
pub(crate) fn set_retry_start_rate(scope: u64, rate: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    let now = g.admission(i, clock_now_ns())?;
    let source = rm(&mut g, i)?;
    if rate == 0 || source.phase != MediaRecoveryPhase::Loading
        || source.pending.as_ref().is_none_or(|work| work.job != Job::Master)
        || !source.variants.is_empty() || now >= source.deadline {
        return Err(CoreError::InvalidState);
    }
    source.retry_start_rate = Some(rate);
    Ok(())
}

pub(crate) fn slow_video_recovery_rate(scope: u64, request: u64) -> Result<u64, CoreError> {
    let g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    let source = r(&g, i)?;
    let eligible = source.pending.as_ref().is_some_and(|work| {
        work.id == request && !work.superseded_by_hold
            && matches!(work.job, Job::VideoUnit | Job::PrefetchTsUnit | Job::ContinuousVideo)
    });
    if !eligible || source.abr.pending.is_some() || source.effect.is_some()
        || caption_ts_fetching(state(&g, i)?) || g.scope(i).revoked {
        return Ok(0);
    }
    Ok(abr::recovery_rate(&source.variants, source.variant_idx).unwrap_or(0))
}

// Native may replace one slow, whole TS transfer. Keep the same fetch,
// key, sequence, parse identity and absolute deadline. Action 1 is a receipt:
// the old task has completed and its unsealed body has been returned.
pub(crate) fn ts_retry(scope: u64, request: u64, action: u32) -> Result<u64, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    let now = g.admission(i, clock_now_ns())?;
    if !g.scope(i).media_session() { return Err(CoreError::Unsupported); }
    let m = state_mut(&mut g, i)?;
    if !muxed_hls(m) || !startup::applied(m) || abr::probing(m) || caption_ts_fetching(m)
        || m.parsing != 0 || m.parsing_request.is_some() {
        return Err(CoreError::InvalidState);
    }
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    let work = source.pending.as_mut().ok_or(CoreError::StaleAck)?;
    if source.phase != MediaRecoveryPhase::Running || work.job != Job::PrefetchTsUnit
        || work.id != request || work.retried != (action == 2) || work.superseded_by_hold {
        return Err(CoreError::StaleAck);
    }
    let fetch = m.fetches.iter().find(|f| f.id == request).ok_or(CoreError::StaleAck)?;
    if fetch.range_start.is_some() || fetch.range_length.is_some() || fetch.kind != FetchKind::Media {
        return Err(CoreError::Unsupported);
    }
    let budget = fetch.deadline_ns.saturating_sub(source.fetch_started_ns);
    let seg_ns = source.old_rows[0].as_ref()
        .and_then(|row| schedule::nanos(row.duration))
        .unwrap_or(4_000_000_000);
    let half = if seg_ns <= 2_500_000_000 {
        (budget / 2).min(2_400_000_000)
    } else {
        budget / 2
    };
    let checkpoint = source.fetch_started_ns.saturating_add(half);
    // Allow native early slow-segment rescue (e.g. 2.0s severely-slow check)
    // before the midpoint checkpoint while still keeping >= 800ms for the retry.
    let early_checkpoint = source.fetch_started_ns.saturating_add(half.min(1_800_000_000));
    let left = fetch.deadline_ns.saturating_sub(now);
    if budget < 3_000_000_000 || left == 0 || (action != 2 && left < 800_000_000) {
        return Err(CoreError::Expired);
    }
    match action {
        0 => Ok(checkpoint),
        1 if now >= early_checkpoint => {
            work.retried = true;
            let last_check = if !source.skipped_ts && source.abr.pending.is_none()
                && source.old_rows[0].as_ref().is_some_and(|row| !row.end_list) {
                fetch.deadline_ns.saturating_sub(400_000_000)
            } else { 0 };
            m.body_requests.retain(|id| *id != request);
            m.reaccount();
            Ok(last_check)
        }
        // Both native tasks joined. Reload the live playlist, never skip
        // twice in a row, and require a random access point before publish.
        2 if left <= 400_000_000 && !source.skipped_ts && source.abr.pending.is_none()
            && source.old_rows[0].as_ref().is_some_and(|row| !row.end_list) => {
            source.pending = None;
            source.skipped_ts = true;
            source.ts_queue.clear();
            source.ts_more_listed = false;
            source.next_job = Some(Job::PrefetchTsRefresh);
            m.pending_key = None;
            m.fetches.retain(|f| f.id != request);
            m.body_requests.retain(|id| *id != request);
            m.reaccount();
            Ok(0)
        }
        _ => Err(CoreError::InvalidState),
    }
}

// Action zero queries the current job. A failure can be settled only after
// native transport has joined and the host has discharged its body handle.
pub(crate) fn abr_probe(scope: u64, request: u64, action: u32) -> Result<u64, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    let now = g.admission(i, clock_now_ns())?;
    let m = state_mut(&mut g, i)?;
    let source = m.recovery.as_ref().ok_or(CoreError::InvalidState)?;
    let cached_tail = source.pending.as_ref().is_some_and(|w| w.job == Job::PrefetchCachedTsTail);
    let caption_until = match (source.caption_ts_prefetch, source.cached_ts_tail, cached_tail) {
        (_, CachedTsTail::Attempted { until }, true)
        | (CaptionTsPrefetch::Fetching { until }, _, false) => Some(until),
        _ => None,
    };
    if source.phase != MediaRecoveryPhase::Running || (!abr::probing(m) && caption_until.is_none())
        || !source.pending.as_ref().is_some_and(|w| w.id == request)
        || !m.fetches.iter().any(|f| f.id == request)
        || m.parsing != 0 || m.parsing_request.is_some() {
        return Err(CoreError::StaleAck);
    }
    if let Some(until) = caption_until {
        if action == 0 {
            let fetch = m.fetches.iter().find(|f| f.id == request).ok_or(CoreError::StaleAck)?;
            return Ok(until.min(fetch.deadline_ns.saturating_sub(300_000_000)));
        }
        if action != 1 && !(400..600).contains(&action) { return Err(CoreError::Unsupported); }
        let m = state_mut(&mut g, i)?;
        if !cached_tail { finish_caption_ts(m, false)?; }
        m.recovery.as_mut().ok_or(CoreError::InvalidState)?.pending = None;
        m.fetches.retain(|f| f.id != request);
        m.body_requests.retain(|id| *id != request);
        m.reaccount();
        return Ok(0);
    }
    match action {
        0 => {
            // Keep a margin for fetching the original rendition. Upshift probes stay
            // bounded at 2 s; downshift probes are survival fallbacks and get nearly
            // the full fetch deadline so slow links can complete the lower tier.
            let fetch = m.fetches.iter().find(|f| f.id == request).ok_or(CoreError::StaleAck)?;
            if source.abr.is_downshift(&source.variants, source.variant_idx) {
                let cap = fetch.deadline_ns.saturating_sub(500_000_000);
                let floor = source.fetch_started_ns.saturating_add(2_000_000_000).min(fetch.deadline_ns);
                return Ok(cap.max(floor));
            }
            let budget = fetch.deadline_ns.saturating_sub(source.fetch_started_ns) / 2;
            return Ok(source.fetch_started_ns.saturating_add(budget.min(2_000_000_000)));
        }
        1 | 404 | 408 | 410 | 429 | 500 | 502 | 503 | 504 => {}
        _ => return Err(CoreError::Unsupported),
    }
    abr::settle(m, now, false)?;
    let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
    source.pending = None;
    source.candidate_rows = [None, None];
    m.pending_key = None;
    m.fetches.retain(|f| f.id != request);
    m.body_requests.retain(|id| *id != request);
    m.reaccount();
    Ok(0)
}

pub(crate) fn complete_fetch(id:u64,buffer:u64,c:HttpCompletion,now:u64)->Result<MediaAdvance,CoreError>{
    let mut continuation_diagnostic = ContinuationLog::default();
    let completed_bytes = c.actual_bytes;
    let partial_body = c.content_length.is_some_and(|total| total > completed_bytes);
    let received = now;
    let (job, caption_prefetch)={let g=ledger::lock(false)?;let i=g.index(id)?;
        if c.key != g.scope(i).key { return Err(CoreError::ForeignScope); }
        let work=r(&g,i)?.pending.as_ref().ok_or(CoreError::StaleAck)?;
        if work.id!=c.request_id {return Err(CoreError::StaleAck);}
        (work.job, caption_ts_fetching(state(&g, i)?))};
    let trial = if matches!(job, Job::PrefetchTsUnit | Job::PrefetchTsRefresh) {
        let g = ledger::lock(false)?;
        abr::probing(state(&g, g.index(id)?)?)
    } else { false };
    if matches!(job, Job::ContinuousVideoKey | Job::ContinuousAudioKey) {
        return complete_continuous_key(id, buffer, c, now, job);
    }
    if matches!(job, Job::ContinuousVideo | Job::ContinuousAudio) {
        return complete_continuous(id, buffer, c, now, job);
    }
    use crate::probe::Kind;
    let indexed = if job == Job::Master && c.final_url.starts_with("file://") {
        let g = ledger::lock(false)?;
        r(&g,g.index(id)?)?.local_index.is_some()
    } else { false };
    let kind = if indexed { Kind::IsoBmff } else if job == Job::Master { crate::probe::buffer(buffer, Some(id))? } else { Kind::Unknown };
    let raw_ts_master = kind == Kind::Ts;
    let raw_flv_master = kind == Kind::Flv;
    let raw_isobmff_master = kind == Kind::IsoBmff;
    let raw_mkv_master = kind == Kind::Mkv;
    let raw_audio_master = kind == Kind::ElementaryAudio;
    let raw_direct_master = raw_ts_master || raw_flv_master || raw_isobmff_master || raw_mkv_master || raw_audio_master;
    let dash_mpd_master = kind == Kind::Dash;
    let (shared_media, video_row_is_ts, audio_row_is_ts) = if raw_direct_master {
        (true, true, true)
    } else {
        let g = ledger::lock(false)?;
        let i = g.index(id)?;
        let m = state(&g, i)?;
        let same_playlist = m.selected.as_ref().is_some_and(|s| s.video == s.audio);
        let v_ts = m.playlists.iter().find(|(k, _)| *k == MediaKind::Video)
            .is_some_and(|(_, p)| p.initialization_url.is_empty());
        let a_ts = m.playlists.iter().find(|(k, _)| *k == MediaKind::Audio)
            .is_some_and(|(_, p)| p.initialization_url.is_empty());
        (same_playlist && !r(&g, i)?.dash_active(), v_ts, a_ts)
    };
    match job {
        Job::Master if raw_direct_master => {
            // Direct HTTP MPEG-TS, FLV, ISO-BMFF (MP4/fMP4), or elementary audio stream:
            // synthesize a single-segment row and demux immediately.
            {
                let mut g = ledger::lock(false)?;
                let i = g.index(id)?;
                let row = ScheduledPlaylist {
                    initialization_range: None,
                source_programme_time: None,
                programme_time_origin: ProgrammeTimeOrigin::DirectRelative,
                row: MediaPlaylist {
                    url: c.final_url.clone(),
                    digest: vec![],
                    media_url: c.final_url.clone(),
                    initialization_url: String::new(),
                    sequence: 0,
                    discontinuity: 0,

                programme_date_time: RationalTime { ticks: 0, scale: 1, epoch: 0 },
                    duration: RationalTime { ticks: 10, scale: 1, epoch: 0 },
                    range_start: None,
                    range_length: None,
                    end_list: raw_isobmff_master || raw_mkv_master || (raw_audio_master && c.content_length.is_some()),
                    key_uri: None,
                    key_iv: None,
                },
            };
                let m = state_mut(&mut g, i)?;
                m.selected = Some(SelectedPlaylists { video: c.final_url.clone(), audio: c.final_url.clone() });
                m.playlists.push((MediaKind::Video, row.clone()));
                if let Some(source) = m.recovery.as_mut() {
                    source.old_rows[0] = Some(row.clone());
                    source.old_rows[1] = Some(row);
                }
                m.reaccount();
            }
            if indexed || (raw_ts_master || raw_flv_master || raw_audio_master || raw_mkv_master || raw_isobmff_master)
                && c.content_length.is_none() && c.actual_bytes == window::FIRST
            {
                let dkind = if raw_flv_master { DirectKind::Flv }
                    else if raw_audio_master { DirectKind::Audio }
                    else if raw_mkv_master { DirectKind::Mkv }
                    else if raw_isobmff_master { DirectKind::IsoBmff }
                    else { DirectKind::Ts };
                return direct_window(id, buffer, c, now, Some(dkind));
            }
            if raw_flv_master {
                parse_flv_unit(id, buffer, c, 1, now)?;
            } else if raw_isobmff_master {
                parse_isobmff_unit(id, buffer, c, 1, now)?;
            } else if raw_mkv_master {
                parse_mkv_unit(id, buffer, c, 1, now)?;
            } else if raw_audio_master {
                parse_elementary_audio_unit(id, buffer, c, 1, now)?;
            } else {
                parse_ts_unit(id, buffer, c, 1, now)?;
            }
        }
        Job::DirectWindow => return direct_window(id, buffer, c, now, None),
        Job::DashRefresh => parse_dash_master(id, buffer, c, now)?,
        Job::Master if dash_mpd_master => {
            parse_dash_master(id, buffer, c, now)?;
        }
        Job::Master=>{parse_master(id,buffer,c,now)?;},
        Job::FollowVideo|Job::FollowAudio|Job::VideoChild|Job::AudioChild|Job::RefreshVideo|Job::RefreshAudio|Job::PrefetchTsRefresh=>{parse_playlist(id,buffer,c,now)?;},
        Job::PairedMap | Job::VideoInit | Job::CandidateVideoInit if shared_media => parse_paired_init(id, buffer, c, now)?,
        Job::VideoInit|Job::AudioInit|Job::CandidateVideoInit|Job::CandidateAudioInit=>{parse_init(id,buffer,c,now)?;},
        Job::VerifyVideoInit | Job::VerifyAudioInit => {
            // parse_init compares the bytes and decoder configuration with
            // the installed initialization. A URI alone is not an identity.
            let expected = if job == Job::VerifyVideoInit { MediaKind::Video } else { MediaKind::Audio };
            let init = parse_init(id, buffer, c, now)?;
            if init.kind != expected { return Err(CoreError::InvalidIdentity); }
        }
        Job::VideoKey|Job::AudioKey|Job::CandidateVideoKey|Job::CandidateAudioKey|Job::PrefetchTsKey=>{parse_key(id,buffer,c,now)?;},
        Job::VideoUnit|Job::PrefetchTsUnit if shared_media => {
            let rev = { let g = ledger::lock(false)?; let i = g.index(id)?; r(&g, i)?.source_revision };
            parse_ts_unit(id, buffer, c, if job == Job::VideoUnit { 1 } else { rev }, now)?;
        }
        Job::PrefetchTsTail | Job::PrefetchCachedTsTail if shared_media => {
            let rev = { let g = ledger::lock(false)?; let i = g.index(id)?; r(&g, i)?.source_revision };
            parse_ts_tail(id, buffer, c, rev, now, job == Job::PrefetchCachedTsTail)?;
        }
        Job::CandidateVideo if shared_media => {
            let rev = { let g = ledger::lock(false)?; let i = g.index(id)?; r(&g, i)?.source_revision };
            parse_ts_unit(id, buffer, c, rev, now)?;
        }
        Job::VideoUnit | Job::CandidateVideo if video_row_is_ts => {
            let rev = if job == Job::VideoUnit { 1 } else {
                let g = ledger::lock(false)?; let i = g.index(id)?; r(&g, i)?.source_revision
            };
            parse_split_ts_unit(id, buffer, c, MediaKind::Video, rev, now)?;
        }
        Job::AudioUnit | Job::CandidateAudio if audio_row_is_ts => {
            let rev = if job == Job::AudioUnit { 1 } else {
                let g = ledger::lock(false)?; let i = g.index(id)?; r(&g, i)?.source_revision
            };
            parse_split_ts_unit(id, buffer, c, MediaKind::Audio, rev, now)?;
        }
        _=>{let binding={let mut g=ledger::lock(false)?;let i=g.index(id)?;let _now=g.admission(i,now)?;unit_binding(&mut g,i,job,&c)?};parse_unit(id,buffer,c,binding,now)?;}
    }
    let mut g=ledger::lock(false)?;let i=g.index(id)?;let now=g.admission(i,now)?;
    if job == Job::VideoUnit {
        let source = rm(&mut g, i)?;
        if partial_body && source.first_ts_replay.is_some() && source.partial_ts_tail.is_none() {
            source.pending = None;
            source.next_job = Some(Job::VideoUnit);
            return advance_locked(&mut g, i, now);
        }
        source.first_ts_replay = None;
    }
    if job == Job::VideoChild && r(&g, i)?.startup_retry_variant {
        let source = rm(&mut g, i)?;
        source.startup_retry_variant = false;
        source.pending = None;
        source.next_job = Some(Job::VideoChild);
        state_mut(&mut g, i)?.reaccount();
        return advance_locked(&mut g, i, now);
    }
    let shared = muxed_hls(state(&g, i)?);
    let muxed_after_master = job == Job::Master && shared;
    let muxed_after_video_child = job == Job::VideoChild && shared;
    let video_has_init = state(&g, i)?.playlists.iter().find(|(k, _)| *k == MediaKind::Video)
        .is_some_and(|(_, p)| !p.initialization_url.is_empty());
    let audio_has_init = state(&g, i)?.playlists.iter().find(|(k, _)| *k == MediaKind::Audio)
        .is_some_and(|(_, p)| !p.initialization_url.is_empty());
    let video_needs_key = needs_key(state(&g, i)?, MediaKind::Video);
    let audio_needs_key = needs_key(state(&g, i)?, MediaKind::Audio);
    let continuous_video_needs_key = {
        let m = state(&g, i)?;
        m.recovery.as_ref().and_then(|s| s.continuous_rows[0].as_ref()).is_some_and(|r| row_needs_key(m, r))
    };
    let have_media_key = state(&g, i)?.pending_key.is_some();
    let source=rm(&mut g,i)?;source.pending=None;
    source.next_job=match job {
        Job::FollowVideo | Job::FollowAudio => {
            let follow = source.follow.as_mut().ok_or(CoreError::InvalidState)?;
            if let Some(rows) = follow.take_next(source.old_rows[1].as_ref()) {
                source.continuous_rows = rows;
                source.continuous_attempted = false;
                None
            } else if job == Job::FollowVideo && follow.rows[1].is_empty()
                && matches!(follow.reload(&source.polls, now), Some(Job::FollowAudio)) {
                // At most one immediate companion fetch per observation.
                Some(Job::FollowAudio)
            } else { None }
        },
        Job::Master if raw_direct_master => None,
        Job::Master if dash_mpd_master => Some(Job::VideoInit),
        Job::Master if muxed_after_master => Some(if video_has_init { Job::VideoInit } else if video_needs_key { Job::VideoKey } else { Job::VideoUnit }),
        Job::Master=>Some(Job::VideoChild),
        Job::VideoChild if muxed_after_video_child => Some(if video_has_init { Job::VideoInit } else if video_needs_key { Job::VideoKey } else { Job::VideoUnit }),
        Job::VideoChild=>Some(Job::AudioChild),
        Job::AudioChild=>Some(if video_has_init { Job::VideoInit }
            else if audio_has_init { Job::AudioInit }
            else if video_needs_key { Job::VideoKey }
            else { Job::VideoUnit }),
        Job::VideoInit=>Some(if audio_has_init { Job::AudioInit }
            else if video_needs_key { Job::VideoKey }
            else { Job::VideoUnit }),
        Job::AudioInit=>Some(if video_needs_key { Job::VideoKey } else { Job::VideoUnit }),
        Job::VideoKey=>Some(Job::VideoUnit),
        Job::VideoUnit if shared_media => None,
        Job::VideoUnit=>Some(if audio_needs_key { Job::AudioKey } else { Job::AudioUnit }),
        Job::AudioKey=>Some(Job::AudioUnit),
        Job::RefreshVideo if shared_media => None,
        Job::RefreshVideo=>Some(Job::RefreshAudio),
        Job::VerifyVideoInit => Some(Job::VerifyAudioInit),
        Job::VerifyAudioInit => Some(if continuous_video_needs_key {
            Job::ContinuousVideoKey
        } else { Job::ContinuousVideo }),
        Job::CandidateVideoInit=>Some(if audio_has_init { Job::CandidateAudioInit }
            else if video_needs_key { Job::CandidateVideoKey }
            else { Job::CandidateVideo }),
        Job::CandidateAudioInit=>Some(if video_needs_key { Job::CandidateVideoKey } else { Job::CandidateVideo }),
        Job::CandidateVideoKey=>Some(Job::CandidateVideo),
        Job::CandidateVideo if shared_media => None,
        Job::CandidateVideo=>Some(if audio_needs_key { Job::CandidateAudioKey } else { Job::CandidateAudio }),
        Job::CandidateAudioKey=>Some(Job::CandidateAudio),
        Job::PairedMap => Some(if video_needs_key { Job::PrefetchTsKey } else { Job::PrefetchTsUnit }),
        Job::PrefetchTsKey=>have_media_key.then_some(Job::PrefetchTsUnit),
        _=>None};
    if job==Job::PrefetchTsRefresh {
        if let Some(cand) = r(&g, i)?.candidate_rows[0].clone() {
            let needs_cand_key = needs_key(state(&g, i)?, MediaKind::Video);
            let source = rm(&mut g, i)?;
            let map_change = !cand.initialization_url.is_empty() && source.old_rows[0].as_ref()
                .is_none_or(|old| !old.same_initialization(&cand) || old.discontinuity != cand.discontinuity);
            if !trial { source.old_rows = [Some(cand.clone()), Some(cand)]; }
            source.candidate_rows = [None, None];
            source.next_job = Some(if map_change { Job::PairedMap } else if needs_cand_key { Job::PrefetchTsKey } else { Job::PrefetchTsUnit });
        } else if !trial {
            let source = rm(&mut g, i)?;
            source.polls[0].due = source.polls[0].retry(now);
        }
    }
    // The first transfer may be speculative; a tail can be served entirely from memory.
    if shared_media && job == Job::PrefetchTsUnit && !trial && !caption_prefetch {
        abr::sample(state_mut(&mut g, i)?, completed_bytes, received);
    }
    if job==Job::AudioUnit || (job==Job::VideoUnit && shared_media) || raw_direct_master {
        rm(&mut g,i)?.phase=MediaRecoveryPhase::Configuring;
    }
    if job==Job::RefreshVideo && shared_media {
        if let Some(cand) = r(&g, i)?.candidate_rows[0].clone() {
            let needs_cand_key = needs_key(state(&g, i)?, MediaKind::Video);
            let source = rm(&mut g, i)?;
            source.candidate_rows[1] = Some(cand);
            source.source_revision = source.source_revision.saturating_add(1).max(2);
            source.next_job = Some(if video_has_init { Job::CandidateVideoInit } else if needs_cand_key { Job::CandidateVideoKey } else { Job::CandidateVideo });
        } else {
            let source = rm(&mut g, i)?;
            source.phase = MediaRecoveryPhase::Held;
            source.next_refresh = source.polls[0].held_ts_retry(now);
        }
    }
    if job==Job::RefreshAudio {
        if r(&g,i)?.candidate_rows.iter().all(Option::is_some) {
            let source=rm(&mut g,i)?;
            source.source_revision=source.source_revision.saturating_add(1).max(2);
            source.next_job=Some(if video_has_init { Job::CandidateVideoInit }
                else if audio_has_init { Job::CandidateAudioInit }
                else if video_needs_key { Job::CandidateVideoKey }
                else { Job::CandidateVideo });
        } else {
            let source=rm(&mut g,i)?;source.phase=MediaRecoveryPhase::Held;
            source.next_refresh = (0..2).filter(|&n| source.candidate_rows[n].is_none())
                .map(|n| source.polls[n].retry(now)).max().unwrap_or(now);
        }
    }
    // A live playlist may declare its end only after playback was held.
    // Restart the existing clock without manufacturing a new source revision.
    if g.scope(i).media_session() && r(&g, i)?.phase == MediaRecoveryPhase::Held
        && r(&g, i)?.candidate_rows.iter().all(Option::is_none) && final_input(r(&g, i)?) {
        rm(&mut g, i)?.resume_final_tail = true;
        issue(&mut g, i, MediaEffectKind::Resume, now)?;
    }
    if job==Job::CandidateAudio || (job==Job::CandidateVideo && shared_media) {
        validate_candidate(&mut g, i, &mut continuation_diagnostic)?;
        issue(&mut g,i,MediaEffectKind::InstallContinuation,now)?;
    }
    state_mut(&mut g,i)?.reaccount();g.check_metadata(i,0,0)?;
    try_complete(state_mut(&mut g,i)?);
    advance_locked(&mut g,i,now)
}
fn valid_fact(m:&MediaState,f:&MediaPlatformFact)->Result<(),CoreError>{
    let mapping=m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?;
    if mapping.binding!=f.binding || f.sequence==0 {return Err(CoreError::StaleAck);}
    crate::time::native_time(f.clock)?;
    if m.inits.iter().any(|init| match init.kind {
        MediaKind::Video => f.video_failed,
        MediaKind::Audio => f.audio_failed,
    }) { return Err(CoreError::HostFailure); }
    for (pending,kind) in [(&f.video_pending,MediaKind::Video),(&f.audio_pending,MediaKind::Audio)] {
        if let Some(p)=pending {
            let t=m.tokens.iter().find(|t|t.id==p.token).ok_or(CoreError::StaleAck)?;
            let u=m.units.iter().find(|u|u.id==t.unit&&u.init.kind==kind).ok_or(CoreError::InvalidIdentity)?;
            let timing=startup::render_timing_for(m,t)?;
            if timing.pts!=p.pts||timing.duration!=p.duration||u.parsed.samples.get(t.ordinal as usize).is_none(){return Err(CoreError::InvalidTime);}
        }
    }
    Ok(())
}
// The final playlist marker alone says nothing about queued pages or a
// speculative tail. Never infer EOF from a temporarily empty live window.
fn final_input(s: &Recovery) -> bool {
    if s.direct_active() || s.pending.is_some() || s.next_job.is_some() || s.effect.is_some()
        || s.abr_boundary.is_some() || s.format_changed || s.partial_ts_tail.is_some()
        || s.continuous_rows.iter().any(Option::is_some) { return false; }
    if let Some(d) = &s.dash {
        return d.refresh == [false, false] && d.rows.iter().all(|q| q.is_empty());
    }
    if let Some(follow) = &s.follow { return follow.exhausted(); }
    let rows = if s.installed { &s.candidate_rows } else { &s.old_rows };
    !s.has_more && !s.ts_more_listed && s.ts_queue.is_empty()
        && rows[0].as_ref().is_some_and(|row| row.end_list)
        && (rows[0].as_ref().is_some_and(|row| row.initialization_url.is_empty())
            || rows[1].as_ref().is_some_and(|row| row.end_list))
}

// Only the renderer may drain delayed codec output. A track with a reserved
// input is still writable, even if its sibling has already reached EOF.
pub(crate) fn final_drain(scope: u64) -> Result<u64, CoreError> {
    let g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    if g.scope(i).revoked || !g.scope(i).media_session() { return Ok(0); }
    let m = state(&g, i)?;
    let s = r(&g, i)?;
    if !matches!(s.phase, MediaRecoveryPhase::Running | MediaRecoveryPhase::Resumed
        | MediaRecoveryPhase::PublishingHeld) || !final_input(s) { return Ok(0); }
    let mut mask = 3u64;
    for token in &m.tokens {
        if matches!(token.state, TokenState::Queued | TokenState::Reserved) {
            let unit = m.units.iter().find(|u| u.id == token.unit).ok_or(CoreError::InvalidState)?;
            mask &= !(1u64 << track(unit.init.kind));
            if mask == 0 { break; }
        }
    }
    Ok(mask)
}

fn played_to_end(m: &MediaState, f: &MediaPlatformFact) -> Result<bool, CoreError> {
    if !startup::applied(m) || !f.rate_is_one || f.configuring || f.video_pending.is_some()
        || f.audio_pending.is_some() || f.decode_in_flight != 0 || m.parsing != 0
        || m.staged_continuous_track.is_some() || !m.fetches.is_empty() { return Ok(false); }
    for kind in [MediaKind::Video, MediaKind::Audio] {
        if !m.inits.iter().any(|init| init.kind == kind) { continue; }
        let Some((_, end)) = startup::output_coverage(m, kind) else { return Ok(false); };
        if compare_time(f.clock, end)? < 0 { return Ok(false); }
    }
    Ok(m.tokens.iter().all(|t| t.state == TokenState::Returned && t.lease.is_none()
        && m.units.iter().find(|u| u.id == t.unit).is_some_and(|u| t.output_settled(u.init.kind))))
}

fn can_hold(m:&MediaState,f:&MediaPlatformFact)->Result<bool,CoreError>{
    if m.recovery.as_ref().is_some_and(|s| s.direct_active() || s.dash_active()) { return Ok(false); }
    let primary = if m.inits.iter().any(|init| init.kind == MediaKind::Video) { MediaKind::Video } else { MediaKind::Audio };
    if !startup::applied(m)||!f.rate_is_one||f.configuring||f.decode_in_flight!=0{return Ok(false);}
    if primary == MediaKind::Video && f.video_pending.is_some() { return Ok(false); }
    if primary == MediaKind::Audio && f.audio_pending.is_some() { return Ok(false); }
    if m.tokens.iter().any(|t|t.state==TokenState::Queued&&m.units.iter().any(|u|u.id==t.unit&&u.init.kind==primary)){return Ok(false);}
    let Some((from,end))=startup::output_coverage(m,primary)else{return Ok(false)};
    if compare_time(f.clock,from)? < 0{return Ok(false);}
    let lead=crate::time::subtract(end,f.clock)?;
    Ok(compare_time(lead,RationalTime{ticks:5,scale:4,epoch:0})? <= 0)
}
fn depleted_hold(m: &MediaState, f: &MediaPlatformFact) -> Result<bool, CoreError> {
    if !can_hold(m, f)? { return Ok(false); }
    let primary = if m.inits.iter().any(|init| init.kind == MediaKind::Video) { MediaKind::Video } else { MediaKind::Audio };
    let Some((_, end)) = startup::output_coverage(m, primary) else { return Ok(false); };
    let lead = crate::time::subtract(end, f.clock)?;
    if compare_time(lead, RationalTime { ticks: 0, scale: 1, epoch: 0 })? > 0 {
        return Ok(false);
    }
    let seg_ns = m.recovery.as_ref()
        .and_then(|s| s.old_rows[0].as_ref())
        .and_then(|row| schedule::nanos(row.duration))
        .unwrap_or(1_000_000_000);
    let max_late = RationalTime { ticks: -((seg_ns / 2) as i64), scale: 1_000_000_000, epoch: 0 };
    Ok(compare_time(lead, max_late)? >= 0)
}
fn issue(g:&mut ledger::Ledger,i:usize,kind:MediaEffectKind,now:u64)->Result<(),CoreError>{
    let binding=state(g,i)?.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?.binding.clone();
    let command_id=state_mut(g,i)?.next()?;
    let new_attempt = r(g,i)?.episode.is_none() || (g.scope(i).media_session()
        && kind == MediaEffectKind::Hold && r(g,i)?.phase == MediaRecoveryPhase::Running
        && r(g,i)?.effect.is_none() && r(g,i)?.held.is_none() && r(g,i)?.target.is_none());
    if new_attempt {
        let deadline = if g.scope(i).media_session() {
            now.checked_add(8_000_000_000).ok_or(CoreError::Overflow)?
        } else { g.scope(i).deadline };
        let source=rm(g,i)?;source.episode=Some(command_id);source.born=Some(now);source.deadline=deadline;
    }
    let source=rm(g,i)?;
    let command=MediaEffectCommand{binding,episode:source.episode.ok_or(CoreError::InvalidState)?,command_id,kind,
        source_revision:source.source_revision,deadline_ns:source.deadline,render_target:source.held,programme_target:source.target};
    source.phase=match kind{MediaEffectKind::Hold=>MediaRecoveryPhase::HoldIssued,MediaEffectKind::InstallContinuation=>MediaRecoveryPhase::InstallPending,MediaEffectKind::Resume=>MediaRecoveryPhase::ResumeIssued};
    if kind == MediaEffectKind::Hold {
        source.rebuffer_holds = source.rebuffer_holds.saturating_add(1);
        if let Some(work) = source.pending.as_mut().filter(|work| work.is_continuous_any()) {
            // This veto is local to publication. The original transport
            // remains responsible for its natural return and original deadline.
            work.superseded_by_hold = true;
        }
    }
    source.effect=Some(Effect{command,claimed:false});Ok(())
}
fn extent(u:&Unit)->Result<(RationalTime,RationalTime),CoreError>{
    let mut first: Option<RationalTime>=None;let mut end: Option<RationalTime>=None;
    for sample in &u.parsed.samples {
        let start=map_programme(u.programme,crate::time::subtract(RationalTime{ticks:sample.pts,scale:u.init.timescale,epoch:0},u.parsed.anchor)?)?;
        let next=map_programme(start,RationalTime{ticks:sample.duration,scale:u.init.timescale,epoch:0})?;
        first=Some(match first { Some(f) if compare_time(start,f)? < 0 => start, Some(f) => f, None => start });
        end=Some(match end { Some(e) if compare_time(next,e)? > 0 => next, Some(e) => e, None => next });
    }
    Ok((first.ok_or(CoreError::InvalidTime)?,end.ok_or(CoreError::InvalidTime)?))
}
fn validate_candidate(g: &mut ledger::Ledger, i: usize, diagnostic: &mut ContinuationLog) -> Result<(), CoreError> {
    let mut check = "held_context";
    let mut failed_track = None;
    let result=(||{
        let m=state(g,i)?;let source=r(g,i)?;let t=source.target.ok_or(CoreError::InvalidState)?;
        let prev_rev=source.source_revision.saturating_sub(1).max(1);
        let next_rev=source.source_revision;
        let mapping=m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?;
        let mut boundary=None;
        let splice = !muxed_hls(m) && source.old_rows.iter().zip(&source.candidate_rows)
            .any(|(a,b)| a.as_ref().zip(b.as_ref()).is_some_and(|(old,new)|
                old.discontinuity != new.discontinuity || !old.same_initialization(new)));
        check = "held_splice_compatibility";
        if splice && !split_change(source, &source.candidate_rows)? { return Err(CoreError::InvalidTime); }
        let max_jitter = RationalTime { ticks: if splice { 50 } else { 300 }, scale: 1000, epoch: 0 };
        for kind in [MediaKind::Video,MediaKind::Audio] {
            failed_track = Some(kind);
            check = "held_track_presence";
            let old=m.units.iter().rev().find(|u|u.init.kind==kind&&u.binding.playlist_revision==prev_rev).ok_or(CoreError::InvalidIdentity)?;
            let new=m.units.iter().rev().find(|u|u.init.kind==kind&&u.binding.playlist_revision==next_rev).ok_or(CoreError::InvalidIdentity)?;
            check = "held_track_decoder_configuration";
            if old.init.digest != new.init.digest || old.init.configuration_digest != new.init.configuration_digest {
                return Err(CoreError::InvalidTime);
            }
            check = "held_video_not_independent";
            if splice && kind == MediaKind::Video && !new.parsed.samples.first().is_some_and(|s| s.independent) {
                return Err(CoreError::InvalidTime);
            }
            check = "held_track_discontinuity_sequence";
            if old.binding.dsn != new.binding.dsn && !((splice || muxed_hls(m) || split_ts_hls(m))
                && old.binding.dsn.checked_add(1) == Some(new.binding.dsn)
                && schedule::is_next_sequence(old.binding.msn, new.binding.msn)) {
                return Err(CoreError::InvalidTime);
            }
            check = "held_track_extent";
            let (of,ot)=extent(old)?;let (nf,nt)=extent(new)?;
            let gap=if compare_time(nf,ot)? >= 0 { crate::time::subtract(nf,ot)? } else { crate::time::subtract(ot,nf)? };
            check = "held_track_boundary_skew";
            if compare_time(gap,max_jitter)? > 0 { return Err(CoreError::InvalidTime); }
            check = "held_track_target_coverage";
            if compare_time(t,of)? < 0 || compare_time(t,nt)? >= 0 || compare_time(nt,ot)? <= 0 {
                return Err(CoreError::InvalidTime);
            }
            check = "held_decoded_output_coverage";
            let (accepted_from,accepted_end)=startup::output_coverage(m,kind).ok_or(CoreError::InvalidState)?;
            let accepted_from=map_programme(mapping.origin_programme,accepted_from)?;
            let accepted_end=map_programme(mapping.origin_programme,accepted_end)?;
            let tail_gap = if compare_time(ot, accepted_end)? > 0 {
                crate::time::subtract(ot, accepted_end)?
            } else {
                RationalTime { ticks: 0, scale: 1000, epoch: 0 }
            };
            if compare_time(accepted_from,t)? > 0
                || compare_time(accepted_end,t)? < 0
                || compare_time(tail_gap,max_jitter)? > 0
            {
                return Err(CoreError::InvalidState);
            }
            if kind==MediaKind::Video{boundary=Some(crate::time::subtract(nf,mapping.origin_programme)?);}
        }
        Ok(boundary)
    })();
    match result {
        Ok(boundary) => { rm(g,i)?.boundary=boundary; Ok(()) }
        Err(error) => {
            if let (Ok(m), Ok(source)) = (state(g, i), r(g, i)) {
                diagnostic.held(check, failed_track, m, source);
            }
            reject(g,i,MediaRecoveryReject::NoCommonProgrammeCoverage)?;
            g.scope_mut(i).revoke(Some(error));
            Err(error)
        }
    }
}
// Read existing custody only. No sample loan, output fact or credit is created.
fn audio_reserve_available(
    g: &ledger::Ledger, i: usize, m: &MediaState, source: &Recovery,
    unit: &Unit, token: &Token, fact: &MediaPlatformFact,
) -> Result<bool, CoreError> {
    let reference = m.units.iter()
        .filter(|u| u.init.kind == MediaKind::Audio)
        .min_by_key(|u| u.binding.playlist_revision)
        .ok_or(CoreError::InvalidIdentity)?;
    let key = &g.scope(i).key;
    if unit.binding.source != key.source || unit.binding.generation != key.source_generation
        || unit.binding.track != reference.binding.track
        || unit.binding.playlist != reference.binding.playlist
        || (unit.binding.dsn != reference.binding.dsn
            && !(source.installed && source.boundary.is_some()
                && unit.binding.playlist_revision == source.source_revision
                && reference.binding.dsn.checked_add(1) == Some(unit.binding.dsn)
                && schedule::is_next_sequence(reference.binding.msn, unit.binding.msn)
                && split_change(source, &source.candidate_rows) == Ok(true)))
        || unit.binding.playlist_revision == 0
        || unit.binding.playlist_revision > source.source_revision
        || unit.init.digest != reference.init.digest
        || unit.init.configuration_digest != reference.init.configuration_digest
        || unit.binding.init_digest != unit.init.digest
        || unit.binding.config_digest != unit.init.configuration_digest {
        return Err(CoreError::InvalidIdentity);
    }
    let sample = unit.parsed.samples.get(token.ordinal as usize).ok_or(CoreError::StaleAck)?;
    let sample_end = sample.offset.checked_add(sample.length).ok_or(CoreError::Overflow)?;
    if sample_end > unit.binding.byte_count || sample.length != token.bytes {
        return Err(CoreError::Extent);
    }
    if unit.lease == 0 && token.state == TokenState::Returned {
        return Ok(false);
    }
    let crate::handles::Entry::Lease(unit_backing, unit_offset, unit_length) =
        g.handles.get(unit.lease)? else { return Err(CoreError::InvalidHandle); };
    if unit_backing.owner != g.scope(i).id || *unit_offset != 0
        || u64::try_from(*unit_length).map_err(|_| CoreError::Overflow)? != unit.binding.byte_count {
        return Err(CoreError::InvalidHandle);
    }
    match token.state {
        TokenState::Queued => {
            if token.lease.is_some() || token.native_context_bytes != 0 {
                return Err(CoreError::InvalidState);
            }
            Ok(true)
        }
        TokenState::Accepted => {
            let Some(pending) = &fact.audio_pending else { return Ok(false); };
            if pending.token != token.id { return Ok(false); }
            let timing = startup::render_timing_for(m, token)?;
            if pending.pts != timing.pts || pending.duration != timing.duration {
                return Err(CoreError::InvalidTime);
            }
            let lease = token.lease.ok_or(CoreError::InvalidHandle)?;
            let crate::handles::Entry::Lease(backing, offset, length) =
                g.handles.get(lease)? else { return Err(CoreError::InvalidHandle); };
            if token.native_context_bytes == 0
                || !std::sync::Arc::ptr_eq(backing, unit_backing)
                || u64::try_from(*offset).map_err(|_| CoreError::Overflow)? != sample.offset
                || u64::try_from(*length).map_err(|_| CoreError::Overflow)? != sample.length {
                return Err(CoreError::InvalidHandle);
            }
            Ok(true)
        }
        // A real reserve can precede the renderer's next enqueue turn. Wait
        // for its actual pending/output fact instead of inventing custody.
        TokenState::Reserved | TokenState::Returned => Ok(false),
    }
}

fn ts_resume_ready(held: RationalTime, boundary: RationalTime,
    video: (RationalTime, RationalTime), audio: (RationalTime, RationalTime)) -> Result<bool, CoreError> {
    // validate_candidate checked the old tail and the inter-segment gap.
    // An independent frame may have reset the coverage base at that tail.
    let limit = map_programme(boundary, RationalTime { ticks: 3, scale: 10, epoch: 0 })?;
    Ok(compare_time(video.0, boundary)? <= 0 && compare_time(audio.0, limit)? <= 0
        && compare_time(video.1, boundary)? > 0 && compare_time(video.1, held)? > 0
        && compare_time(audio.1, held)? > 0 && compare_time(audio.0, video.1)? < 0
        && compare_time(video.0, audio.1)? < 0)
}

// A reason is returned only for a failed readiness check; polling need not log it.
fn resume_blocker(g: &ledger::Ledger, i: usize, fact: &MediaPlatformFact)
    -> Result<Option<(&'static str, Option<MediaKind>)>, CoreError>
{
    let m = state(g, i)?;
    let source = r(g, i)?;
    let h = source.held.ok_or(CoreError::InvalidState)?;
    if muxed_hls(m) {
        if !source.installed || fact.configuring || !fact.rate_is_zero
            || compare_time(fact.clock, h)? != 0 { return Ok(Some(("resume_renderer_state", None))); }
        // A paused sample-buffer renderer may stop accepting after just a few
        // frames. Require real new output on both tracks, not a full segment.
        let boundary = source.boundary.ok_or(CoreError::InvalidState)?;
        let (v, a) = candidate_outputs(m);
        if v == 0 { return Ok(Some(("resume_no_candidate_output", Some(MediaKind::Video)))); }
        if a == 0 { return Ok(Some(("resume_no_candidate_output", Some(MediaKind::Audio)))); }
        let Some(video) = startup::output_coverage(m, MediaKind::Video)
            else { return Ok(Some(("resume_no_decoded_output", Some(MediaKind::Video)))); };
        let Some(audio) = startup::output_coverage(m, MediaKind::Audio)
            else { return Ok(Some(("resume_no_decoded_output", Some(MediaKind::Audio)))); };
        return Ok((!ts_resume_ready(h, boundary, video, audio)?).then_some(("resume_ts_pair_coverage", None)));
    }
    let five_sec = map_programme(h, RationalTime { ticks: 5, scale: 1, epoch: 0 })?;
    let end = if let Some(mapping) = m.startup.mapping.as_ref() {
        let mut cap = five_sec;
        for kind in [MediaKind::Video, MediaKind::Audio] {
            if let Some(unit) = m.units.iter().rev().find(|u| u.init.kind == kind && u.binding.playlist_revision == source.source_revision) {
                if let Ok((_, nt)) = extent(unit) {
                    if let Ok(render_nt) = crate::time::subtract(nt, mapping.origin_programme) {
                        if compare_time(render_nt, cap)? < 0 {
                            cap = render_nt;
                        }
                    }
                }
            }
        }
        if compare_time(cap, five_sec)? < 0 {
            // Short live segments (e.g. 2-4s): resume once decoded through the common coverage of V+A.
            let min_lead = map_programme(h, RationalTime { ticks: 1, scale: 2, epoch: 0 })?;
            if compare_time(cap, min_lead)? > 0 { cap } else { min_lead }
        } else {
            five_sec
        }
    } else {
        five_sec
    };
    if !source.installed { return Err(CoreError::InvalidState); }
    if fact.configuring || !fact.rate_is_zero || compare_time(fact.clock, h)? != 0 { return Ok(Some(("resume_renderer_state", None))); }

    // Keep the video gate on real decoded/backend output, not encoded supply.
    let small_gap = RationalTime { ticks: 3, scale: 10, epoch: 0 };
    let Some((video_from, video_through)) = startup::output_coverage(m, MediaKind::Video)
        else { return Ok(Some(("resume_no_decoded_output", Some(MediaKind::Video)))); };
    let video_starts_near_h = compare_time(video_from, h)? <= 0
        || crate::time::subtract(video_from, h)
            .is_ok_and(|gap| compare_time(gap, small_gap).unwrap_or(1) <= 0);
    if !video_starts_near_h || compare_time(video_through, end)? < 0 {
        return Ok(Some(("resume_decoded_output_coverage", Some(MediaKind::Video))));
    }
    let Some((audio_from, mut through)) = startup::output_coverage(m, MediaKind::Audio)
        else { return Ok(Some(("resume_no_decoded_output", Some(MediaKind::Audio)))); };
    let audio_starts_near_h = compare_time(audio_from, h)? <= 0
        || crate::time::subtract(audio_from, h)
            .is_ok_and(|gap| compare_time(gap, small_gap).unwrap_or(1) <= 0);
    if !audio_starts_near_h || compare_time(through, h)? <= 0 {
        return Ok(Some(("resume_decoded_output_coverage", Some(MediaKind::Audio))));
    }
    if compare_time(through, end)? >= 0 { return Ok(None); }

    // Audio tokens retain publication/decode order in this zero-B domain.
    // Extend the real accepted prefix using owned, ready-to-submit AAC only.
    // Native readiness continues to govern every actual enqueue in Swift.
    for token in &m.tokens {
        let unit = m.units.iter().find(|u| u.id == token.unit).ok_or(CoreError::StaleAck)?;
        if unit.init.kind != MediaKind::Audio { continue; }
        let timing = startup::render_timing_for(m, token)?;
        let sample_end = map_programme(timing.pts, timing.duration)?;
        if compare_time(sample_end, through)? <= 0 { continue; }
        if compare_time(timing.pts, through)? > 0 {
            let gap = crate::time::subtract(timing.pts, through)?;
            if compare_time(gap, RationalTime { ticks: 3, scale: 10, epoch: 0 })? > 0 { return Ok(Some(("resume_audio_reserve_gap", Some(MediaKind::Audio)))); }
        }
        if !audio_reserve_available(g, i, m, source, unit, token, fact)? { return Ok(Some(("resume_audio_reserve_unavailable", Some(MediaKind::Audio)))); }
        through = sample_end;
        if compare_time(through, end)? >= 0 { return Ok(None); }
    }
    Ok(Some(("resume_audio_reserve_short", Some(MediaKind::Audio))))
}
fn evict_prior_units(g: &mut ledger::Ledger, i: usize, keep_rev: u64) -> Vec<crate::handles::Entry> {
    let evict_pairs: Vec<(u64, u64)> = {
        let Ok(m) = state(g, i) else { return Vec::new(); };
        m.units.iter()
            .filter(|u| u.binding.playlist_revision < keep_rev)
            .filter(|u| {
                let required_bit = if u.init.kind == MediaKind::Video { 2 } else { 4 };
                m.tokens.iter().filter(|t| t.unit == u.id)
                    .all(|t| t.lease.is_none() && (t.output_bits & required_bit) != 0)
            })
            .map(|u| (u.id, u.lease))
            .collect()
    };
    if evict_pairs.is_empty() { return Vec::new(); }
    let mut entries = Vec::with_capacity(evict_pairs.len());
    for &(_, lease) in &evict_pairs {
        if lease != 0 {
            if let Ok(entry) = resource::take_lease_for_return(g, i, lease) {
                entries.push(entry);
            }
        }
    }
    if let Ok(m) = state_mut(g, i) {
        let mut drop_queued: u64 = 0;
        m.tokens.retain(|t| {
            let remove = evict_pairs.iter().any(|&(uid, _)| uid == t.unit);
            if remove && t.state == TokenState::Queued {
                drop_queued = drop_queued.saturating_add(t.bytes);
            }
            !remove
        });
        m.queued_bytes = m.queued_bytes.saturating_sub(drop_queued);
        m.units.retain(|u| !evict_pairs.iter().any(|&(uid, _)| uid == u.id));
        m.reaccount();
    }
    entries
}
fn evict_drained_ts_units(g: &mut ledger::Ledger, i: usize) -> Vec<crate::handles::Entry> {
    let evict_pairs: Vec<(u64, u64)> = {
        let Ok(m) = state(g, i) else { return Vec::new(); };
        if m.units.len() <= 2 { return Vec::new(); }
        let newest_video = m.units.iter().rev().find(|u| u.init.kind == MediaKind::Video).map(|u| u.id).unwrap_or(0);
        let newest_audio = m.units.iter().rev().find(|u| u.init.kind == MediaKind::Audio).map(|u| u.id).unwrap_or(0);
        // Single O(T) pass to classify each unit's token readiness before ever touching sample extents.
        // Bit 0: has any non-returned/leased token; Bit 1: has any returned-but-unsettled token.
        let mut flags: std::collections::HashMap<u64, u8> = std::collections::HashMap::with_capacity(m.units.len());
        let mut unit_kind: std::collections::HashMap<u64, MediaKind> = std::collections::HashMap::with_capacity(m.units.len());
        for u in &m.units {
            if u.id != newest_video && u.id != newest_audio {
                unit_kind.insert(u.id, u.init.kind);
            }
        }
        for t in &m.tokens {
            let Some(&kind) = unit_kind.get(&t.unit) else { continue; };
            let entry = flags.entry(t.unit).or_insert(0);
            if t.state != TokenState::Returned || t.lease.is_some() {
                *entry |= 1;
            } else if (*entry & 1) == 0 {
                let required_bit = if kind == MediaKind::Video { 2 } else { 4 };
                if (t.output_bits & required_bit) == 0 && !t.output_settled(kind) {
                    *entry |= 2;
                }
            }
        }
        let mut clock_prog: Option<Option<RationalTime>> = None;
        m.units.iter()
            .filter(|u| u.id != newest_video && u.id != newest_audio)
            .filter(|u| {
                let f = flags.get(&u.id).copied().unwrap_or(0);
                if (f & 1) != 0 { return false; }
                if (f & 2) == 0 { return true; }
                // Only compute sample extent in the rare case of returned-but-unsettled tokens.
                let cutoff = *clock_prog.get_or_insert_with(|| {
                    m.recovery.as_ref().and_then(|r| r.fact.as_ref()).and_then(|fact| {
                        let origin = m.startup.mapping.as_ref()?.origin_programme;
                        let now_prog = map_programme(origin, fact.clock).ok()?;
                        crate::time::subtract(now_prog, RationalTime { ticks: 5, scale: 1, epoch: 0 }).ok()
                    })
                });
                cutoff.is_some_and(|c| extent(u).is_ok_and(|(_, end)| compare_time(end, c).unwrap_or(1) < 0))
            })
            .map(|u| (u.id, u.lease))
            .collect()
    };
    if evict_pairs.is_empty() { return Vec::new(); }
    let mut entries = Vec::with_capacity(evict_pairs.len());
    for &(_, lease) in &evict_pairs {
        if lease != 0 {
            if let Ok(entry) = resource::take_lease_for_return(g, i, lease) {
                entries.push(entry);
            }
        }
    }
    let evicted_ids: std::collections::HashSet<_> =
        evict_pairs.iter().map(|&(id, _)| id).collect();
    if let Ok(m) = state_mut(g, i) {
        m.tokens.retain(|t| !evicted_ids.contains(&t.unit));
        m.units.retain(|u| !evicted_ids.contains(&u.id));
        m.reaccount();
    }
    entries
}
pub(crate) fn advance_media(id:u64,event:MediaControlEvent,now:u64)->Result<MediaAdvance,CoreError>{
    if let MediaControlEvent::Stop{error}=event {stop(id,error)?;let g=ledger::lock(true)?;let i=g.index(id)?;let mut out=blank(r(&g,i)?.phase);out.cancel_native=true;return Ok(out);}
    let mut _retired_entries: Vec<crate::handles::Entry> = Vec::new();
    let mut g=ledger::lock(false)?;let i=g.index(id)?;let now=g.admission(i,now)?;
    match event {
        MediaControlEvent::ConfigurationReturned{succeeded}=>{
            let p = r(&g,i)?.phase;
            if p != MediaRecoveryPhase::Configuring && p != MediaRecoveryPhase::Running { return Err(CoreError::InvalidState); }
            if !succeeded{g.scope_mut(i).revoke(Some(CoreError::HostFailure));return Err(CoreError::HostFailure);}
            if state(&g,i)?.startup.mapping.is_none(){return Err(CoreError::InvalidState);}
            let source = rm(&mut g,i)?;
            if source.abr_boundary.is_some() && source.format_changed { return Err(CoreError::InvalidState); }
            source.abr_boundary = None;
            source.phase = MediaRecoveryPhase::Running;
        }
        MediaControlEvent::Platform{fact}=>{
            valid_fact(state(&g,i)?,&fact)?;
            if r(&g,i)?.fact.as_ref().is_some_and(|f|fact.sequence<=f.sequence){let mut out=blank(r(&g,i)?.phase);out.rejected=Some(MediaRecoveryReject::StaleFact);return Ok(out);}
            let source = rm(&mut g, i)?;
            source.fact = Some(fact.clone());
            source.platform_observed_ns = Some(now);
            let phase=r(&g,i)?.phase;
            if phase == MediaRecoveryPhase::Running && startup::applied(state(&g, i)?) && fact.rate_is_one {
                let source = r(&g, i)?;
                let m = state(&g, i)?;
                let muxed = m.selected.as_ref().is_some_and(|s| s.video == s.audio)
                    && m.playlists.iter().any(|(k, _)| *k == MediaKind::Video);
                if source.direct_active() || source.dash_active() || source.follow.is_some() || muxed {
                    _retired_entries.extend(evict_drained_ts_units(&mut g, i));
                }
                let source = r(&g, i)?;
                let continuation_available = source.audio_ahead != 0 || source.continuation_ready() || source.has_final_hls_audio();
                if !continuation_available && !final_input(source) && source.abr_boundary.is_none()
                    && r(&g,i)?.pending.is_none() && r(&g,i)?.next_job.is_none()
                    && r(&g,i)?.effect.is_none() && depleted_hold(state(&g,i)?, &fact)? {
                    issue(&mut g, i, MediaEffectKind::Hold, now)?;
                } else {
                    queue_media(&mut g, i, now, Some(fact.clock))?;
                }
            }
            let phase=r(&g,i)?.phase;
            if (phase == MediaRecoveryPhase::Running || (phase == MediaRecoveryPhase::Resumed && r(&g,i)?.functional))
                && g.scope(i).media_session() && final_input(r(&g,i)?) {
                if played_to_end(state(&g,i)?, &fact)? {
                    // Both native hosts treat an error-free cancellation as normal retirement.
                    let mut out = blank(phase);
                    out.cancel_native = true;
                    return Ok(out);
                }
                return advance_locked(&mut g, i, now);
            }
            let continuation_ready = g.scope(i).media_session() && (r(&g,i)?.audio_ahead != 0 || r(&g,i)?.continuation_ready());
            if phase == MediaRecoveryPhase::Running && !continuation_ready && r(&g,i)?.abr_boundary.is_none()
                && r(&g,i)?.pending.is_none()
                && r(&g,i)?.next_job.is_none() && can_hold(state(&g,i)?,&fact)? {
                issue(&mut g,i,MediaEffectKind::Hold,now)?;
            }
            if phase==MediaRecoveryPhase::PublishingHeld&&resume_blocker(&g,i,&fact)?.is_none(){issue(&mut g,i,MediaEffectKind::Resume,now)?;}
            if phase==MediaRecoveryPhase::Resumed&&fact.rate_is_one {
                let boundary=r(&g,i)?.boundary.ok_or(CoreError::InvalidState)?;
                let (v,a)=candidate_outputs(state(&g,i)?);
                if v>0&&a>0&&compare_time(fact.clock,boundary)? > 0{rm(&mut g,i)?.functional=true;}
                // Once the clock crosses the splice, return to normal TS
                // lookahead instead of waiting for another underflow per segment.
                let follow_ts = g.scope(i).media_session() && muxed_hls(state(&g, i)?);
                let can_roll = r(&g,i)?.functional
                    && r(&g,i)?.has_more
                    && r(&g,i)?.pending.is_none()
                    && r(&g,i)?.effect.is_none()
                    && (follow_ts || can_hold(state(&g,i)?,&fact)?);
                if can_roll {
                    let keep_rev = r(&g,i)?.source_revision;
                    _retired_entries.extend(evict_prior_units(&mut g, i, keep_rev));
                    let source = rm(&mut g,i)?;
                    source.old_rows = std::mem::take(&mut source.candidate_rows);
                    source.held = None;
                    source.target = None;
                    source.boundary = None;
                    source.installed = false;
                    source.resume_applied = false;
                    source.functional = false;
                    source.video_outputs = 0;
                    source.audio_outputs = 0;
                    source.completed = false;
                    source.receipts = [None, None, None];
                    source.phase = MediaRecoveryPhase::Running;
                    if follow_ts {
                        queue_media(&mut g, i, now, Some(fact.clock))?;
                    } else {
                        issue(&mut g,i,MediaEffectKind::Hold,now)?;
                    }
                }
            }
        }
        _=>{}
    }
    try_complete(state_mut(&mut g,i)?);
    if r(&g,i)?.phase==MediaRecoveryPhase::Held&&r(&g,i)?.pending.is_none()
        && now>=r(&g,i)?.next_refresh {
        let source=rm(&mut g,i)?;source.phase=MediaRecoveryPhase::Preparing;source.next_job=Some(Job::RefreshVideo);
    }
    advance_locked(&mut g,i,now)
}
pub(crate) fn claim_effect(id:u64,command:MediaEffectCommand,fact:MediaPlatformFact,now:u64)->Result<MediaAdvance,CoreError>{
    let mut continuation_diagnostic = ContinuationLog::default();
    let mut g=ledger::lock(false)?;let i=g.index(id)?;let now=g.admission(i,now)?;valid_fact(state(&g,i)?,&fact)?;
    let effect=r(&g,i)?.effect.as_ref().ok_or(CoreError::StaleAck)?;
    if effect.command!=command||effect.claimed{return Err(CoreError::StaleAck);}
    if now>=command.deadline_ns{return Err(CoreError::Expired);}
    if r(&g,i)?.fact.as_ref().is_some_and(|f|fact.sequence<f.sequence){return Err(CoreError::StaleAck);}
    if command.kind==MediaEffectKind::Hold&&!can_hold(state(&g,i)?,&fact)? {
        let media_session = g.scope(i).media_session();
        if media_session && (!fact.rate_is_one || fact.configuring || r(&g,i)?.held.is_some()
            || r(&g,i)?.target.is_some() || r(&g,i)?.installed || r(&g,i)?.resume_applied
            || r(&g,i)?.receipts[0].is_some()) { return Err(CoreError::InvalidTime); }
        let source = rm(&mut g, i)?;
        source.effect = None;
        source.phase = MediaRecoveryPhase::Running;
        source.fact = Some(fact);
        source.platform_observed_ns = Some(now);
        source.first_reject.get_or_insert(MediaRecoveryReject::SupplyRestored);
        // Select the old real track deadlines in this same cut. Cancelling an
        // attempt cannot stamp now+30 or hide a track that was already stalled.
        let resumed_now = if media_session { g.admission(i, now)? } else { now };
        let mut out=advance_locked(&mut g,i,resumed_now)?;out.rejected=Some(MediaRecoveryReject::SupplyRestored);return Ok(out);
    }
    if command.kind!=MediaEffectKind::Hold&&(!fact.rate_is_zero||r(&g,i)?.held.is_none_or(|h|compare_time(fact.clock,h).unwrap_or(1)!=0)){return Err(CoreError::InvalidTime);}
    let blocked_resume = if command.kind == MediaEffectKind::Resume && !r(&g,i)?.resume_final_tail {
        resume_blocker(&g, i, &fact)?
    } else {
        None
    };
    if let Some((check, track)) = blocked_resume {
        // Only an unclaimed command reaches here. A legal transfer gap must
        // not turn into Host failure or keep reissuing this same command.
        continuation_diagnostic.held(check, track, state(&g, i)?, r(&g, i)?);
        let source = rm(&mut g, i)?;
        source.effect = None;
        source.phase = MediaRecoveryPhase::PublishingHeld;
        source.fact = Some(fact);
        source.platform_observed_ns = Some(now);
        let mut out = advance_locked(&mut g, i, now)?;
        out.rejected = Some(MediaRecoveryReject::NoCommonProgrammeCoverage);
        return Ok(out);
    }
    let source = rm(&mut g, i)?;
    source.fact = Some(fact);
    source.platform_observed_ns = Some(now);
    rm(&mut g,i)?.effect.as_mut().ok_or(CoreError::StaleAck)?.claimed=true;
    let mut out=blank(r(&g,i)?.phase);out.effect=Some(command);Ok(out)
}
pub(crate) fn ack_effect(id:u64,mut receipt:MediaEffectReceipt)->Result<MediaStartupAck,CoreError>{
    let mut g=ledger::lock(true)?;let i=g.index(id)?;let now = clock_now_ns();g.scope_mut(i).expire(now);
    if receipt.command.binding.key!=g.scope(i).key{return Err(CoreError::ForeignScope);}
    let times = crate::time::native_time(receipt.actual_clock)
        .and_then(|clock| crate::time::native_time(receipt.actual_target).map(|target| (clock,target)));
    let valid_time = times.is_ok();
    if let Ok((clock,target)) = times { receipt.actual_clock = clock; receipt.actual_target = target; }
    let slot=match receipt.command.kind{MediaEffectKind::Hold=>0,MediaEffectKind::InstallContinuation=>1,MediaEffectKind::Resume=>2};
    if let Some(prior)=&r(&g,i)?.receipts[slot] {
        if prior.command.command_id==receipt.command.command_id{return if prior==&receipt{Ok(MediaStartupAck::DuplicateIgnored)}else{Err(CoreError::AckConflict)};}
    }
    let pending=r(&g,i)?.effect.as_ref().ok_or(CoreError::StaleAck)?;
    if !pending.claimed||pending.command!=receipt.command{return Err(CoreError::StaleAck);}
    let success=receipt.succeeded&&valid_time&&match receipt.command.kind {
        MediaEffectKind::Hold=>receipt.rate_is_zero&&receipt.actuation_sequence>0,
        MediaEffectKind::InstallContinuation=>receipt.rate_is_zero,
        MediaEffectKind::Resume=>receipt.rate_is_one&&receipt.actuation_sequence>0&&Some(receipt.actual_target)==r(&g,i)?.held,
    };
    {let source=rm(&mut g,i)?;source.receipts[slot]=Some(receipt.clone());source.last_receipt_slot=Some(slot);source.last_ack=None;source.effect=None;}
    // Stop wins admission, but a claimed physical obligation must still return.
    // Keep the actual failed receipt without inventing a new cause after Stop.
    if g.scope(i).revoked{rm(&mut g,i)?.last_ack=Some(MediaStartupAck::LateCleanupOnly);return Ok(MediaStartupAck::LateCleanupOnly);}
    if !success {g.scope_mut(i).revoke(Some(CoreError::HostFailure));return Err(CoreError::HostFailure);}
    match receipt.command.kind {
        MediaEffectKind::Hold=>{
            let origin=state(&g,i)?.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?.origin_programme;
            let target=map_programme(origin,receipt.actual_clock)?;
            let source=rm(&mut g,i)?;
            if source.abr.pending.is_some() {
                let was_downshift = source.abr.is_downshift(&source.variants, source.variant_idx);
                source.abr.settled(now, false, was_downshift);
            }
            if let Some(follow) = source.follow.take() {
                // Do not delay a missing track behind the already buffered track.
                let due = (0..2).filter(|&n| follow.rows[n].is_empty())
                    .map(|n| source.polls[n].due).min().unwrap_or(now);
                source.next_refresh = source.next_refresh.max(due);
            } else if source.old_rows[0].as_ref().is_some_and(|p| p.initialization_url.is_empty()) {
                source.next_refresh = source.polls[0].held_ts_retry(now);
            }
            source.continuous_committed = false;
            source.continuous_rows = [None, None];
            source.audio_ahead = 0;
            source.retry_after_fact = None;
            source.held=Some(receipt.actual_clock);source.target=Some(target);source.phase=MediaRecoveryPhase::Held;
        }
        MediaEffectKind::InstallContinuation=>{let source=rm(&mut g,i)?;source.installed=true;source.phase=MediaRecoveryPhase::PublishingHeld;}
        MediaEffectKind::Resume => {
            let source = rm(&mut g, i)?;
            if source.installed {
                source.phase = MediaRecoveryPhase::Resumed;
                source.resume_applied = true;
            } else if source.resume_final_tail && final_input(source) {
                source.resume_final_tail = false;
                source.phase = MediaRecoveryPhase::Running;
                source.held = None;
                source.target = None;
            } else { return Err(CoreError::InvalidState); }
        }
    }
    rm(&mut g,i)?.last_ack=Some(MediaStartupAck::Applied);
    try_complete(state_mut(&mut g,i)?);
    Ok(MediaStartupAck::Applied)
}
pub(super) fn try_complete(m: &mut MediaState) {
    let Some(source) = &m.recovery else { return; };
    if m.cancel.load(Ordering::Acquire) || source.completed || source.has_more || !source.installed
        || !source.resume_applied || !source.functional || source.effect.is_some()
        || source.pending.is_some() || source.next_job.is_some() || m.parsing != 0
        || m.parsing_request.is_some() || !m.fetches.is_empty() { return; }
    // Existing successful output counters are only a cheap prefilter. The
    // final predicate joins both bits on each original member, never min(D,B).
    let rev = source.source_revision;
    for (kind, count) in [(MediaKind::Video, source.video_outputs), (MediaKind::Audio, source.audio_outputs)] {
        let Some(unit) = m.units.iter().rev().find(|u| u.init.kind == kind && u.binding.playlist_revision == rev) else { return; };
        if unit.parsed.samples.len() != count as usize { return; }
    }
    if member_receipt(m).all_members_output_complete {
        if let Some(source) = m.recovery.as_mut() { source.completed = true; }
    }
}
pub(super) fn record_candidate_output(m: &mut MediaState, kind: MediaOutputFactKind) -> Result<(), CoreError> {
    if let Some(source) = &mut m.recovery {
        match kind {
            MediaOutputFactKind::VideoBackendAccepted => source.video_outputs = source.video_outputs.checked_add(1).ok_or(CoreError::Overflow)?,
            MediaOutputFactKind::AudioBackendAccepted => source.audio_outputs = source.audio_outputs.checked_add(1).ok_or(CoreError::Overflow)?,
            _ => {}
        }
    }
    Ok(())
}
fn candidate_outputs(m: &MediaState) -> (u32,u32) {
    m.recovery.as_ref().map(|r|(r.video_outputs,r.audio_outputs)).unwrap_or((0,0))
}
pub(crate) fn recovery_snapshot(id:u64)->Result<MediaRecoverySnapshot,CoreError>{
    let g=ledger::lock(true)?;let i=g.index(id)?;let source=r(&g,i)?;let(v,a)=candidate_outputs(state(&g,i)?);
    Ok(MediaRecoverySnapshot{key:g.scope(i).key.clone(),phase:source.phase,source_revision:source.source_revision,
        episode:source.episode,born_ns:source.born,deadline_ns:source.deadline,held_clock:source.held,programme_target:source.target,
        pending_command:source.effect.as_ref().map(|e|e.command.clone()),claimed_effects:source.effect.as_ref().is_some_and(|e|e.claimed)as u32,
        installed:source.installed,resumed:source.resume_applied,functional_resume_observed:source.functional,
        candidate_video_outputs:v,candidate_audio_outputs:a,first_reject:source.first_reject,revoked:g.scope(i).revoked,
        last_effect_receipt:source.last_receipt_slot.and_then(|slot|source.receipts[slot].clone()),last_effect_ack:source.last_ack,
        last_source_error:source.last_source_error})
}

#[cfg(test)]
mod m3_deadline_tests {
    use super::*;
    use crate::tests::v1_scope::*;

    fn quality_observation_case() -> (Recovery, MediaRendererBinding, ScheduledPlaylist, PlaylistParseObservation) {
        let domain = id(920);
        let key = ScopeKey { source: id(921), source_generation: 1, request: id(922),
            host_generation: 1, clock_domain: domain };
        let binding = MediaRendererBinding { key: key.clone(), renderer_generation: 1,
            programme_axis: id(923), schedule_revision: 1 };
        let clock = time(113, 8);
        let command = MediaEffectCommand { binding: binding.clone(), episode: 7, command_id: 8,
            kind: MediaEffectKind::Hold, source_revision: 1, deadline_ns: 100,
            render_target: Some(clock), programme_target: Some(clock) };
        let mut source = Recovery::new(100, 0);
        source.phase = MediaRecoveryPhase::Preparing;
        source.episode = Some(7); source.born = Some(5); source.held = Some(clock);
        source.pending = Some(Work { job: Job::RefreshVideo, id: 9, resource_id: None, superseded_by_hold: false, retried: false });
        source.fact = Some(m2_platform(&binding, 1, clock));
        source.receipts[0] = Some(MediaEffectReceipt { command, succeeded: true,
            actuation_sequence: 2, actual_clock: clock, actual_target: clock,
            rate_is_zero: true, rate_is_one: false, native_monotonic_ns: 500 });
        source.last_receipt_slot = Some(0); source.last_ack = Some(MediaStartupAck::Applied);
        let old = ScheduledPlaylist {
            initialization_range: None,
                source_programme_time: None,
                programme_time_origin: ProgrammeTimeOrigin::HlsRelative,
                row: MediaPlaylist { url: "https://quality.invalid/video.m3u8".into(), digest: vec![],
            media_url: "https://quality.invalid/video/000.m4s".into(),
            initialization_url: "https://quality.invalid/video/init.mp4".into(), sequence: 0,

                discontinuity: 0, programme_date_time: time(0, 1), duration: time(16, 1),
            range_start: None, range_length: None, end_list: false, key_uri: None, key_iv: None },
            };
        let observation = PlaylistParseObservation { key, request_id: 9, request_kind: FetchKind::VideoPlaylist,
            core_now_ns: 10, core_domain: domain, revoked: false };
        (source, binding, old, observation)
    }

    #[test]
    fn clear_audio_map_transition_requires_a_new_declared_initialization() {
        let (mut source, _, mut old, _) = quality_observation_case();
        old.initialization_url = "https://quality.invalid/audio/init-a.mp4".into();
        let mut next = old.clone();
        next.sequence += 1;
        source.follow = Some(hls_follow::Follow::default());
        source.old_rows[1] = Some(old);
        source.continuous_rows[1] = Some(next.clone());
        assert!(!changes_clear_audio_map(&source));

        next.initialization_url = "https://quality.invalid/audio/init-b.mp4".into();
        source.continuous_rows[1] = Some(next.clone());
        assert!(changes_clear_audio_map(&source));

        next.key_uri = Some("https://quality.invalid/key".into());
        source.continuous_rows[1] = Some(next.clone());
        assert!(!changes_clear_audio_map(&source));

        next.key_uri = None;
        next.sequence += 1;
        source.continuous_rows[1] = Some(next);
        assert!(!changes_clear_audio_map(&source));
    }

    #[test]
    fn short_ts_batches_keep_time_reserve_within_the_live_epoch() {
        let (source, _, mut row, _) = quality_observation_case();
        let poll = &source.polls[0];
        row.initialization_url.clear();
        row.duration = time(1, 1);
        let mut rows = vec![row; 20];
        assert_eq!(poll.start(&rows), 12);
        for row in &mut rows[15..] { row.discontinuity = 1; }
        assert_eq!(poll.start(&rows), 15);
        for row in &mut rows { row.duration = time(6, 1); }
        assert_eq!(poll.start(&rows), 17);
        rows[19].end_list = true;
        assert_eq!(poll.start(&rows), 0);
    }

    #[test]
    fn held_ts_rechecks_publication_without_waiting_a_whole_segment() {
        let (mut source, _, mut row, _) = quality_observation_case();
        row.initialization_url.clear();
        row.duration = time(6, 1);
        let poll = &mut source.polls[0];
        poll.record(&row, 0);
        assert_eq!(poll.retry(0), 4_000_000_000);
        assert_eq!(poll.held_ts_retry(0), 750_000_000);
        assert_eq!(poll.held_ts_retry(5_000_000_000), 5_250_000_000);
        assert_eq!(poll.due, 4_000_000_000);
    }

    #[test]
    fn ts_splice_preserves_source_dates_and_rebases_following_rows() {
        let (mut source, _, mut old, _) = quality_observation_case();
        old.initialization_url.clear();
        old.programme_date_time = time(74, 1);
        old.duration = time(1, 1);
        let mut splice = old.clone();
        splice.sequence += 1;
        splice.discontinuity += 1;
        splice.programme_date_time = time(1_800_000_000, 1);
        splice.source_programme_time = Some(splice.programme_date_time);
        assert!(adjacent_ts(&old, &splice));
        let mut next = splice.clone();
        next.sequence += 1;
        next.programme_date_time.ticks += 1;
        assert!(!adjacent_ts(&old, &next));
        queue_ts(&mut source, &old, &[splice.clone(), next]).unwrap();
        assert_eq!(source.ts_queue[0].programme_date_time, time(75, 1));
        assert_eq!(source.ts_queue[0].source_programme_time, splice.source_programme_time);
        assert_eq!(source.ts_queue[1].programme_date_time, time(76, 1));
        splice.initialization_url = "init.mp4".into();
        assert!(!adjacent_ts(&old, &splice));

        // Multi-discontinuity SSAI splice and live-edge jump across discontinuity.
        let mut double_dsn = old.clone();
        double_dsn.sequence += 1;
        double_dsn.discontinuity += 2;
        assert!(adjacent_ts(&old, &double_dsn));

        let mut live_jump = old.clone();
        live_jump.sequence += 5;
        live_jump.discontinuity += 2;
        live_jump.end_list = false;
        assert!(live_ts_discontinuity(&old, &live_jump));
        live_jump.end_list = true;
        assert!(!live_ts_discontinuity(&old, &live_jump));
    }

    #[test]
    fn ts_paused_renderer_can_resume_with_a_short_accepted_prefix() {
        for held in [time(6901, 100), time(7680, 100)] {
            let boundary = map_programme(held, time(1, 4)).unwrap();
            let video = (boundary, map_programme(boundary, time(5, 25)).unwrap());
            let audio = (boundary, map_programme(boundary, time(47 * 1024, 48000)).unwrap());
            assert!(ts_resume_ready(held, boundary, video, audio).unwrap());
            assert!(!ts_resume_ready(held, boundary, (held, boundary), audio).unwrap());
            assert!(!ts_resume_ready(held, boundary, video, (held, held)).unwrap());
            assert!(!ts_resume_ready(held, boundary, video, (video.1, audio.1)).unwrap());
        }
    }

    #[test]
    fn quality_missing_witness_uses_current_preparing_parse_and_applied_hold() {
        for case in ["valid", "held", "episode", "binding", "request", "job", "track", "kind",
            "revoked", "expired", "before-born", "domain", "scope", "revision", "deadline",
            "failed", "rate", "sequence", "clock", "ack", "no-held", "no-receipt", "completed", "old"] {
            let (mut source, mut binding, mut old, mut observation) = quality_observation_case();
            let mut kind = MediaKind::Video;
            // A historical source rejection is neither required nor sufficient.
            if case != "valid" { source.first_reject = Some(MediaRecoveryReject::SourceNotPublished); }
            match case {
                "held" => source.phase = MediaRecoveryPhase::Held,
                "episode" => source.episode = Some(99),
                "binding" => binding.renderer_generation += 1,
                "request" => observation.request_id += 1,
                "job" => source.pending.as_mut().unwrap().job = Job::RefreshAudio,
                "track" => kind = MediaKind::Audio,
                "kind" => observation.request_kind = FetchKind::AudioPlaylist,
                "revoked" => observation.revoked = true,
                "expired" => observation.core_now_ns = 100,
                "before-born" => observation.core_now_ns = 4,
                "domain" => observation.core_domain = id(999),
                "scope" => observation.key.request = id(999),
                "revision" => source.source_revision += 1,
                "deadline" => source.deadline += 1,
                "failed" => source.receipts[0].as_mut().unwrap().succeeded = false,
                "rate" => source.receipts[0].as_mut().unwrap().rate_is_zero = false,
                "sequence" => source.receipts[0].as_mut().unwrap().actuation_sequence = 0,
                "clock" => source.held = Some(time(1, 1)),
                "ack" => source.last_ack = Some(MediaStartupAck::LateCleanupOnly),
                "no-held" => source.held = None,
                "no-receipt" => source.receipts[0] = None,
                "completed" => source.completed = true,
                "old" => old.sequence = 1,
                _ => {},
            }
            let record = quality_missing_record(&source, Some(&binding), kind, &old, 1, &observation);
            assert_eq!(record.is_some(), case == "valid", "{case}");
            if let Some(record) = record {
                let event: serde_json::Value = serde_json::from_str(record.strip_prefix("TVE_QUALITY_GATE ").unwrap()).unwrap();
                assert_eq!(event["schema"], 1);
                assert_eq!(event["event"], "video_missing");
                assert_eq!(event["phase"], "preparing");
                assert_eq!(event["track"], "video");
                assert_eq!(event["parse_request_id"], 9);
                assert_eq!(event["hold_command_id"], 8);
                assert_eq!(event["core_now_ns"], 10);
                assert_eq!(event["deadline_core_ns"], 100);
                assert_eq!(event["held_ticks"], 113);
                assert_eq!(event["held_scale"], 8);
                assert!(event.get("session").is_none());
            }
        }
    }

    #[test]
    fn startup_watchdog_does_not_shorten_inflight_lookahead() {
        idle();
        let f = Fixture::media_session(3590, limits());
        {
            let mut g = ledger::lock(true).unwrap();
            let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
            let now = clock_now_ns();
            let (_, _, row, _) = quality_observation_case();
            let media = state_mut(&mut g, i).unwrap();
            media.recovery = Some(Recovery::new(now + 30_000_000_000, now));
            media.playlists.push((MediaKind::Video, row.clone()));
            let startup = g.scope(i).admission_deadline().unwrap().unwrap();
            for phase in [MediaRecoveryPhase::Loading, MediaRecoveryPhase::Running] {
                rm(&mut g, i).unwrap().phase = phase;
                let at = startup - 100_000_000;
                let req = plan_locked(&mut g, i, FetchKind::Media, row.media_url.clone(), None, None, at).unwrap();
                if phase == MediaRecoveryPhase::Loading {
                    assert_eq!(req.deadline_ns, startup);
                } else {
                    assert_eq!(req.deadline_ns, at + r(&g, i).unwrap().request_budget(FetchKind::Media));
                    assert!(req.deadline_ns > startup);
                }
                assert_eq!(g.scope(i).admission_deadline().unwrap(), Some(startup));
                state_mut(&mut g, i).unwrap().fetches.clear();
            }
            let media = state_mut(&mut g, i).unwrap();
            media.playlists.clear();
            media.recovery = None;
            media.reaccount();
        }
        f.finish();
        idle();
    }

    #[test]
    fn split_timeline_requires_paired_successors_and_keeps_source_dates() {
        let (mut source, _, mut old, _) = quality_observation_case();
        old.programme_date_time = time(100, 1);
        old.source_programme_time = Some(old.programme_date_time);
        source.old_rows = [Some(old.clone()), Some(old.clone())];
        let mut next = old.clone();
        next.sequence += 1;
        next.discontinuity += 1;
        next.programme_date_time = time(9000, 1);
        next.source_programme_time = Some(next.programme_date_time);
        let mut follow = hls_follow::Follow::default();
        for n in 0..2 {
            follow.ingest(n, &old, std::slice::from_ref(&next)).unwrap();
        }
        let mut pair = follow.pair().unwrap();
        assert_eq!(split_change(&source, &pair), Ok(true));
        let mapped = pair[0].as_ref().unwrap();
        assert_eq!(compare_time(mapped.programme_date_time, time(116, 1)).unwrap(), 0);
        assert_eq!(mapped.source_programme_time, next.source_programme_time);
        pair[1].as_mut().unwrap().discontinuity -= 1;
        assert_eq!(split_change(&source, &pair), Ok(true));
        pair[1].as_mut().unwrap().discontinuity += 2;
        assert!(split_change(&source, &pair).is_err());
        pair[1] = Some(next.clone());
        pair[0].as_mut().unwrap().sequence += 1;
        assert!(split_change(&source, &pair).is_err());
        pair[0] = Some(next);
        pair[0].as_mut().unwrap().key_uri = Some("https://quality.invalid/key".into());
        assert!(split_change(&source, &pair).is_err());
    }

    #[test]
    fn held_fmp4_refresh_refuses_an_unpaired_init_or_discontinuity() {
        idle();
        let f = Fixture::media_session(3591, limits());
        let (mut source, _, old, _) = quality_observation_case();
        source.old_rows[0] = Some(old.clone());
        {
            let mut ledger = ledger::lock(true).unwrap();
            let index = ledger.scopes.iter()
                .position(|scope| scope.as_ref().is_some_and(|scope| scope.key == f.key)).unwrap();
            let media = state_mut(&mut ledger, index).unwrap();
            media.recovery = Some(source);
            for changed_init in [true, false] {
                let mut next = old.clone();
                next.sequence += 1;
                if changed_init {
                    next.initialization_url = "https://quality.invalid/video/new-init.mp4".into();
                } else {
                    next.discontinuity += 1;
                }
                let observation = PlaylistParseObservation {
                    key: f.key.clone(), request_id: 9, request_kind: FetchKind::VideoPlaylist,
                    core_now_ns: 10, core_domain: f.key.clock_domain, revoked: false,
                };
                let outcome = select_playlist(media, MediaKind::Video, vec![old.clone(), next], observation);
                assert!(matches!(outcome, Err(CoreError::InvalidTime)));
                assert!(media.recovery.as_ref().unwrap().candidate_rows[0].is_none());
            }
            media.recovery = None;
        }
        f.finish();
        idle();
    }

    #[test]
    fn quality_diagnostic_does_not_change_missing_or_present_selection() {
        idle();
        let mut f = Fixture::media_session(3590, limits());
        let (mut source, mut binding, old, mut observation) = quality_observation_case();
        binding.key = f.key.clone(); observation.key = f.key.clone();
        observation.core_domain = f.key.clock_domain;
        source.receipts[0].as_mut().unwrap().command.binding = binding.clone();
        source.fact.as_mut().unwrap().binding = binding.clone();
        let (loading, missing, present, absent_after_missing, candidate, phase, revision) = {
            let mut g = ledger::lock(true).unwrap();
            let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
            let m = state_mut(&mut g, i).unwrap();
            m.startup.mapping = Some(MediaRenderMapping { binding, origin_programme: time(0, 1) });
            m.recovery = Some(Recovery::new(100, 0));
            let loading = select_playlist(m, MediaKind::Video, vec![old.clone()], PlaylistParseObservation {
                key: observation.key.clone(), request_id: observation.request_id, request_kind: observation.request_kind,
                core_now_ns: observation.core_now_ns, core_domain: observation.core_domain, revoked: false });
            m.recovery = Some(source);
            m.recovery.as_mut().unwrap().old_rows[0] = Some(old.clone());
            let missing = select_playlist(m, MediaKind::Video, vec![old.clone()], PlaylistParseObservation {
                key: observation.key.clone(), request_id: observation.request_id, request_kind: observation.request_kind,
                core_now_ns: observation.core_now_ns, core_domain: observation.core_domain, revoked: false });
            let absent = m.recovery.as_ref().unwrap().candidate_rows[0].is_none();
            let mut successor = old.clone(); successor.sequence = 1;
            successor.media_url = "https://quality.invalid/video/001.m4s".into();
            let present = select_playlist(m, MediaKind::Video, vec![old.clone(), successor], observation);
            let recovery = m.recovery.take().unwrap();
            m.startup.mapping = None;
            (loading, missing, present, absent, recovery.candidate_rows[0].as_ref().map(|p| p.sequence), recovery.phase, recovery.source_revision)
        };
        let (loading_row, loading_diagnostic) = loading.unwrap();
        assert_eq!(loading_row.sequence, 0);
        assert!(loading_diagnostic.is_none());
        let (missing_row, missing_diagnostic) = missing.unwrap();
        assert_eq!(missing_row.sequence, 0);
        assert_eq!(missing_diagnostic.is_some(), cfg!(debug_assertions));
        if let Some(record) = missing_diagnostic {
            let event: serde_json::Value = serde_json::from_str(record.strip_prefix("TVE_QUALITY_GATE ").unwrap()).unwrap();
            assert_eq!(event["core_now_ns"], 10);
            assert_eq!(event["deadline_core_ns"], 100);
            assert_eq!(event["parse_request_id"], 9);
        }
        assert!(absent_after_missing);
        let (present_row, present_diagnostic) = present.unwrap();
        assert_eq!(present_row.sequence, 1);
        assert!(present_diagnostic.is_none());
        assert_eq!(candidate, Some(1));
        assert_eq!(phase, MediaRecoveryPhase::Preparing);
        assert_eq!(revision, 1);
        f.finish(); idle();
    }

    #[test]
    fn m3_attempt_expiry_and_completed_batch_keep_real_ownership() {
        idle();
        let assets = read_inputs();
        // H0 healthy withdrawal and new identity; or expiry before withdrawal.
        for expired in [false, true] {
            let (mut f, binding, delayed) = m2_running(Fixture::media_session(3500 + u64::from(expired), limits()), &assets);
            let health = {
                let g = ledger::lock(true).unwrap();
                let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                g.scope(i).admission_deadline().unwrap()
            };
            let hold = f.scope.advance_media(MediaControlEvent::Platform { fact: m2_platform(&binding, 1, time(141, 10)) }, clock_now_ns()).unwrap().effect.unwrap();
            let original = f.scope.media_recovery_snapshot().unwrap();
            let packet = delayed.last().unwrap();
            let timing = f.scope.media_render_timing(f.key.clone(), packet.token, clock_now_ns()).unwrap();
            let mut restored = m2_platform(&binding, 2, time(141, 10));
            restored.video_pending = Some(MediaPendingSample { token: packet.token, pts: timing.pts, duration: timing.duration });
            if expired {
                let mut g = ledger::lock(true).unwrap();
                let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                rm(&mut g, i).unwrap().deadline = clock_now_ns().checked_sub(1).unwrap();
            }
            let result = f.scope.claim_media_effect(hold.clone(), restored.clone(), clock_now_ns());
            if expired {
                assert!(matches!(result, Err(CoreError::Expired)));
                assert_eq!(f.scope.snapshot().first_error, Some(CoreError::Expired));
                assert_eq!(f.scope.media_recovery_snapshot().unwrap().first_reject, original.first_reject);
            } else {
                let withdrawn = result.unwrap();
                assert!(withdrawn.effect.is_none());
                assert_eq!(withdrawn.phase, MediaRecoveryPhase::Running);
                let history = f.scope.media_recovery_snapshot().unwrap();
                assert_eq!((history.episode, history.born_ns, history.deadline_ns), (original.episode, original.born_ns, original.deadline_ns));
                assert!(history.held_clock.is_none() && history.programme_target.is_none());
                {
                    let g = ledger::lock(true).unwrap();
                    let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                    assert_eq!(g.scope(i).admission_deadline().unwrap(), health);
                }
                assert!(matches!(f.scope.claim_media_effect(hold.clone(), restored, clock_now_ns()), Err(CoreError::StaleAck)));
                let next = f.scope.advance_media(MediaControlEvent::Platform { fact: m2_platform(&binding, 3, time(141, 10)) }, clock_now_ns()).unwrap().effect.unwrap();
                assert_ne!(next.episode, hold.episode);
                assert_ne!(next.command_id, hold.command_id);
                assert!(matches!(f.scope.claim_media_effect(hold, m2_platform(&binding, 4, time(141, 10)), clock_now_ns()), Err(CoreError::StaleAck)));
                let claimed = f.scope.claim_media_effect(next.clone(), m2_platform(&binding, 4, time(141, 10)), clock_now_ns()).unwrap();
                if let Some(command) = &claimed.effect { f.media_effects.push(command.clone()); }
                assert_eq!(claimed.effect, Some(next.clone()));
                assert_eq!(f.scope.ack_media_effect(MediaEffectReceipt { command: next.clone(), succeeded: true,
                    actuation_sequence: 2, actual_clock: time(113, 8), actual_target: time(141, 10),
                    rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() }), Ok(MediaStartupAck::Applied));
                f.media_effects.retain(|command| command.command_id != next.command_id);
                let held = f.scope.media_recovery_snapshot().unwrap();
                assert_eq!(held.deadline_ns, next.deadline_ns);
                assert_eq!((held.held_clock, held.programme_target), (Some(time(113, 8)), Some(time(113, 8))));
            }
            f.finish(); idle();
        }
        // D05: real issued Resume, and claimed debt whose receipt returns after
        // actual expiry (or after a prior normal Stop that retains its cause).
        for leg in 0..3 {
            let (mut f, binding, h) = m2_installed(Fixture::media_session(3510 + leg, limits()), &assets);
            let mut sequence = 4000;
            for (kind, count) in [(MediaKind::Video, 80), (MediaKind::Audio, 1)] {
                for _ in 0..count {
                    let packet = f.reserve(kind);
                    f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                    if kind == MediaKind::Video {
                        f.scope.record_media_output(output_fact(&f, &binding, &packet, MediaOutputFactKind::VideoDecoded, sequence), clock_now_ns()).unwrap(); sequence += 1;
                    }
                    let output = if kind == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted } else { MediaOutputFactKind::AudioBackendAccepted };
                    f.scope.record_media_output(output_fact(&f, &binding, &packet, output, sequence), clock_now_ns()).unwrap(); sequence += 1;
                    f.release_packet_lease(packet.token); f.packet_returned(packet.token);
                }
            }
            let mut held = m2_platform(&binding, 4, h); held.rate_is_zero = true; held.rate_is_one = false;
            let resume = f.scope.advance_media(MediaControlEvent::Platform { fact: held.clone() }, clock_now_ns()).unwrap().effect.unwrap();
            if leg != 0 {
                held.sequence = 5;
                let claimed = f.scope.claim_media_effect(resume.clone(), held.clone(), clock_now_ns()).unwrap();
                if let Some(command) = &claimed.effect { f.media_effects.push(command.clone()); }
                assert_eq!(claimed.effect, Some(resume.clone()));
            }
            if leg == 2 { f.stop(); }
            {
                let mut g = ledger::lock(true).unwrap();
                let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                rm(&mut g, i).unwrap().deadline = clock_now_ns().checked_sub(1).unwrap();
            }
            if leg == 0 {
                held.sequence = 5;
                assert!(matches!(f.scope.claim_media_effect(resume, held, clock_now_ns()), Err(CoreError::Expired)));
            } else {
                let receipt = MediaEffectReceipt { command: resume.clone(), succeeded: true, actuation_sequence: 4,
                    actual_clock: h, actual_target: h, rate_is_zero: false, rate_is_one: true, native_monotonic_ns: clock_now_ns() };
                assert_eq!(f.scope.ack_media_effect(receipt.clone()), Ok(MediaStartupAck::LateCleanupOnly));
                f.media_effects.retain(|command| command.command_id != resume.command_id);
                let snapshot = f.scope.media_recovery_snapshot().unwrap();
                assert_eq!(snapshot.last_effect_receipt, Some(receipt));
                assert_eq!(snapshot.claimed_effects, 0);
                assert!(!snapshot.resumed && !snapshot.functional_resume_observed);
            }
            assert_eq!(f.scope.snapshot().first_error, if leg == 2 { None } else { Some(CoreError::Expired) });
            f.finish(); idle();
        }
        // D06: normal completion closes only a successfully completed episode;
        // a late final member cannot cross the same admission gate.
        for (number, stop_owned, late) in [(3520, true, false), (3521, true, true), (3522, false, false)] {
            let fixture = if stop_owned { Fixture::media_session(number, limits()) } else { Fixture::new(number, limits()) };
            let (mut f, binding, h) = m2_installed(fixture, &assets);
            let mut sequence = 5000;
            for (kind, count) in [(MediaKind::Video, 400), (MediaKind::Audio, if late { 749 } else { 750 })] {
                for _ in 0..count {
                    let packet = f.reserve(kind);
                    f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                    if kind == MediaKind::Video {
                        f.scope.record_media_output(output_fact(&f, &binding, &packet, MediaOutputFactKind::VideoDecoded, sequence), clock_now_ns()).unwrap(); sequence += 1;
                    }
                    let output = if kind == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted } else { MediaOutputFactKind::AudioBackendAccepted };
                    f.scope.record_media_output(output_fact(&f, &binding, &packet, output, sequence), clock_now_ns()).unwrap(); sequence += 1;
                    f.release_packet_lease(packet.token); f.packet_returned(packet.token);
                }
            }
            let mut held = m2_platform(&binding, 4, h); held.rate_is_zero = true; held.rate_is_one = false;
            let resume = f.scope.advance_media(MediaControlEvent::Platform { fact: held.clone() }, clock_now_ns()).unwrap().effect.unwrap();
            held.sequence = 5;
            let claimed = f.scope.claim_media_effect(resume.clone(), held, clock_now_ns()).unwrap();
            if let Some(command) = &claimed.effect { f.media_effects.push(command.clone()); }
            assert_eq!(claimed.effect, Some(resume.clone()));
            assert_eq!(f.scope.ack_media_effect(MediaEffectReceipt { command: resume.clone(), succeeded: true,
                actuation_sequence: 4, actual_clock: h, actual_target: h, rate_is_zero: false, rate_is_one: true,
                native_monotonic_ns: clock_now_ns() }), Ok(MediaStartupAck::Applied));
            f.media_effects.retain(|command| command.command_id != resume.command_id);
            f.scope.advance_media(MediaControlEvent::Platform { fact: m2_platform(&binding, 6, time(17, 1)) }, clock_now_ns()).unwrap();
            assert_eq!(f.scope.media_member_snapshot().unwrap().recovery_logically_complete, !late);
            assert!(!f.scope.snapshot().logical_done);
            if !late {
                let root = {
                    let g = ledger::lock(true).unwrap();
                    let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                    g.scope(i).deadline
                };
                let wake = f.scope.advance_media(MediaControlEvent::Wake, clock_now_ns()).unwrap();
                if stop_owned { assert!(wake.observe_at_ns.is_some_and(|deadline| deadline <= clock_now_ns() + 300_000_000)); }
                else { assert!(wake.observe_at_ns.is_some_and(|deadline| deadline <= root)); }
            }
            let last = if late {
                let packet = f.reserve(MediaKind::Audio);
                f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                Some(output_fact(&f, &binding, &packet, MediaOutputFactKind::AudioBackendAccepted, sequence))
            } else { None };
            {
                let mut g = ledger::lock(true).unwrap();
                let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                rm(&mut g, i).unwrap().deadline = clock_now_ns().checked_sub(1).unwrap();
                if late { startup::set_audio_backend_deadline(state_mut(&mut g, i).unwrap(), clock_now_ns().checked_sub(1).unwrap()); }
                if !stop_owned { g.scope_mut(i).deadline = clock_now_ns().checked_sub(1).unwrap(); }
            }
            if let Some(fact) = last {
                assert!(matches!(f.scope.record_media_output(fact, clock_now_ns()), Err(CoreError::Expired)));
                let members = f.scope.media_member_snapshot().unwrap();
                assert!(members.stopped && !members.recovery_logically_complete && !members.all_members_output_complete);
                let audio = members.targets.iter().find(|row| row.kind == MediaKind::Audio).unwrap();
                assert_eq!((audio.expected_members, audio.satisfied_members, audio.first_missing_ordinal), (750, 749, Some(749)));
            } else if stop_owned {
                assert!(!f.scope.snapshot().revoked);
                assert!(f.scope.media_member_snapshot().unwrap().recovery_logically_complete);
                assert!(f.scope.advance_media(MediaControlEvent::Wake, clock_now_ns()).unwrap().observe_at_ns
                    .is_some_and(|deadline| deadline <= clock_now_ns() + 300_000_000));
            } else {
                assert!(matches!(f.scope.advance_media(MediaControlEvent::Wake, clock_now_ns()), Err(CoreError::Expired)));
                assert_eq!(f.scope.snapshot().first_error, Some(CoreError::Expired));
            }
            f.finish(); idle();
        }
    }
}

#[test]
fn hls_rounding_requires_contiguous_samples_and_bounded_skew() {
    let us = |ticks| RationalTime { ticks, scale: 1_000_000, epoch: 0 };
    assert!(hls_rounding_matches(us(-333), 287744, 287744, None));
    assert!(hls_rounding_matches(us(1000), 287744, 287744, None));
    assert!(!hls_rounding_matches(us(1001), 287744, 287744, None));
    assert!(!hls_rounding_matches(us(1), 287744, 288768, None));
    let aac = Some(RationalTime { ticks: 1024, scale: 48_000, epoch: 0 });
    assert!(hls_rounding_matches(us(10_000), 287744, 287744, aac));
    assert!(hls_rounding_matches(us(-21_333), 287744, 287744, aac));
    assert!(!hls_rounding_matches(us(21_334), 287744, 287744, aac));
    assert!(!hls_rounding_matches(us(10_000), 287744, 287745, aac));
    assert!(paired_boundary_matches(us(-17000), false));
    assert!(!paired_boundary_matches(us(51000), false));
    assert!(paired_boundary_matches(us(100000), true));
    assert!(!paired_boundary_matches(us(100001), true));
}

#[test]
fn split_hls_vod_pairs_overlapping_six_second_video_and_ac3_fragments() {
    let ms = |ticks| RationalTime { ticks, scale: 1000, epoch: 0 };
    let video = (ms(24_000), ms(30_000));
    let ac3 = (ms(23_936), ms(29_920));
    assert!(!paired_boundary_matches(ms(64), false));
    assert!(paired_coverage_overlaps(video, ac3).unwrap());
    assert!(!paired_coverage_overlaps(video, (ms(18_016), ms(24_000))).unwrap());
}

#[test]
fn split_live_fmp4_requires_bounded_skew_and_overlapping_coverage() {
    let us = |ticks| RationalTime { ticks, scale: 1_000_000, epoch: 0 };
    let video = (us(0), us(6_006_000));
    assert!(paired_live_fmp4_coverage_matches(video, (us(72_200), us(6_088_200))).unwrap());
    assert!(paired_live_fmp4_coverage_matches(video, (us(100_000), us(6_116_000))).unwrap());
    assert!(!paired_live_fmp4_coverage_matches(video, (us(100_001), us(6_116_001))).unwrap());
    assert!(!paired_live_fmp4_coverage_matches((us(0), us(72_200)), (us(72_200), us(100_000))).unwrap());
}

#[test]
fn split_live_fmp4_discontinuity_allows_matched_dsn_advance_with_bounded_skew() {
    let us = |ticks| RationalTime { ticks, scale: 1_000_000, epoch: 0 };
    assert_eq!(live_fmp4_dsn_aligned(0, 0, 0, 0), Some(false));
    assert_eq!(live_fmp4_dsn_aligned(0, 1, 0, 1), Some(true));
    assert_eq!(live_fmp4_dsn_aligned(0, 1, 0, 0), Some(true));
    assert_eq!(live_fmp4_dsn_aligned(1, 1, 0, 1), Some(true));
    assert_eq!(live_fmp4_dsn_aligned(0, 2, 0, 0), None);
    assert_eq!(live_fmp4_dsn_aligned(0, 1, 0, 3), None);
    let video = (us(12_000_000), us(18_000_000));
    assert!(paired_live_fmp4_discontinuity_matches(video, (us(12_210_000), us(18_210_000))).unwrap());
    assert!(!paired_live_fmp4_discontinuity_matches(video, (us(12_260_000), us(18_260_000))).unwrap());
    assert!(!paired_live_fmp4_discontinuity_matches((us(0), us(200_000)), (us(200_000), us(400_000))).unwrap());
    assert_eq!(canonical_aac_config(&[0x11, 0x90]), canonical_aac_config(&[0x11, 0x90, 0x56, 0xe5, 0x00]));
    assert_ne!(canonical_aac_config(&[0x11, 0x90]), canonical_aac_config(&[0x11, 0x90, 0x56, 0xe5, 0x80]));
}
