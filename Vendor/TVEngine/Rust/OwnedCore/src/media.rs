//! V1 media substate of the existing scope ledger; no second pool or host runner.
use crate::*;
use crate::{backing::Backing, ledger, resource};
use std::cell::Cell;
use std::mem::size_of;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const PARSE_RESERVATION: u64 = 2 * 1024 * 1024;
const QUEUE_LIMIT: u64 = 48 * 1024 * 1024;
#[derive(Clone, Copy, PartialEq, Eq)]
enum TokenState { Queued, Reserved, Accepted, Returned }
const VIDEO_DISCARDED: u8 = 8;
struct Token { id: u64, unit: u64, ordinal: u32, state: TokenState, lease: Option<u64>, bytes: u64, native_context_bytes: u32, output_bits: u8 }
impl Token {
    fn output_settled(&self, kind: MediaKind) -> bool {
        if kind == MediaKind::Video {
            self.output_bits & 3 == 3 || self.output_bits & VIDEO_DISCARDED != 0
        } else {
            self.output_bits & 4 != 0
        }
    }
}

pub(crate) fn discard_decoded_video(handle: u64, id: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(handle)?;
    g.gate(i, clock_now_ns())?;
    let m = state_mut(&mut g, i)?;
    let token = m.tokens.iter_mut().find(|t| t.id == id).ok_or(CoreError::StaleAck)?;
    if !matches!(token.state, TokenState::Accepted | TokenState::Returned)
        || token.output_bits & 3 != 0
        || !m.units.iter().any(|u| u.id == token.unit && u.init.kind == MediaKind::Video) {
        return Err(CoreError::InvalidState);
    }
    // This is a terminal disposition, never a decoded or presented frame.
    token.output_bits |= VIDEO_DISCARDED;
    Ok(())
}

struct Unit {
    id: u64, binding: UnitBinding, init: MediaInitialization,
    parsed: crate::fmp4::ParsedUnit, lease: u64, programme: RationalTime,
    source_programme_time: Option<RationalTime>,
    programme_time_origin: ProgrammeTimeOrigin,
}
// A fixed value receipt, not another member ledger or a resource consumer.
#[derive(Clone)]
struct MemberReceipt {
    binding: Option<MediaRendererBinding>, episode: Option<u64>, source_revision: u64,
    sealed: bool, prior_tail_verified: bool,
    targets: [Option<MediaUnitMemberProgress>; 2],
    returned_members: [u32; 2],
    all_members_output_complete: bool, recovery_logically_complete: bool,
    last_output_sequence: Option<u64>,
}
pub(crate) struct MediaState {
    pub metadata: u64,
    pub parsing: u32,
    pub cancel: Arc<AtomicBool>,
    auth: MediaAuthorization,
    schedule_revision: Option<u64>,
    selected: Option<SelectedPlaylists>,
    playlists: Vec<(MediaKind, ScheduledPlaylist)>,
    pending_key: Option<(String, [u8;16])>,
    cached_key: Option<(String, [u8;16])>,
    inits: Vec<MediaInitialization>,
    fetches: Vec<Arc<FetchRequest>>,
    parsing_request: Option<Arc<FetchRequest>>,
    units: Vec<Unit>,
    pending_pair: Option<([MediaInitialization; 2], [RationalTime; 2])>,
    split_edits: [Option<([u8; 32], RationalTime)>; 2],
    paired_edits: Option<[RationalTime; 2]>,
    preview_target: Option<(u64, RationalTime, u64)>,
    recognition_window_ms: Option<u32>,
    staged_continuous_track: Option<Unit>,
    tokens: Vec<Token>,
    next_id: u64,
    queued_bytes: u64,
    native: Option<NativeMediaTerminal>,
    supply_revision: u64,
    video_slots: u32,
    audio_slots: u32,
    startup: startup::Startup,
    recovery: Option<recovery::Recovery>,
    body_requests: Vec<u64>,
    stopped_members: Option<MemberReceipt>,
}
impl MediaState {
    fn split_edit(&self, init: &MediaInitialization) -> RationalTime {
        self.split_edits[usize::from(init.kind == MediaKind::Audio)]
            .filter(|(digest, _)| digest[..] == init.digest[..])
            .map(|(_, time)| time)
            .unwrap_or(RationalTime { ticks: 0, scale: 1, epoch: 0 })
    }

    pub(super) fn has_cached_key(&self, uri: &str) -> bool {
        self.cached_key.as_ref().is_some_and(|(u, _)| u == uri)
            || self.pending_key.as_ref().is_some_and(|(u, _)| u == uri)
    }

    fn queue_limit(&self) -> u64 {
        if self.recognition_window_ms.is_none() && startup::has_translation_preroll(self) { ledger::STORAGE_LIMIT } else { QUEUE_LIMIT }
    }

    fn prefetch_limit(&self) -> u64 {
        if self.recognition_window_ms.is_none() && startup::has_translation_preroll(self) { 256 * 1024 * 1024 } else { QUEUE_LIMIT / 2 }
    }

    pub(crate) fn session_deadline(&self, initialization: u64) -> Result<Option<u64>, CoreError> {
        if !startup::applied(self) {
            let limit = self.recovery.as_ref().map_or(initialization, |r| initialization.min(r.startup_limit()));
            return Ok(Some(limit));
        }
        if let Some(source) = &self.recovery {
            if let Some(deadline) = source.active_episode_deadline() { return Ok(Some(deadline)); }
            if source.completed { return Ok(None); }
        }
        let mut earliest: Option<u64> = None;
        for kind in [MediaKind::Video, MediaKind::Audio] {
            let pending = self.tokens.iter().any(|t| !t.output_settled(kind)
                && self.units.iter().any(|u| u.id == t.unit && u.init.kind == kind));
            if pending {
                let deadline = startup::backend_deadline(self, kind).ok_or(CoreError::InvalidState)?;
                earliest = Some(earliest.map_or(deadline, |old| old.min(deadline)));
            }
        }
        Ok(earliest)
    }
    pub(crate) fn source_scheduled(&self) -> bool { self.recovery.is_some() }
    pub(crate) fn source_admission_floor(&self) -> Option<u64> { self.recovery.as_ref().map(|r| r.admission_floor_ns) }
    pub(crate) fn logical(&self) -> bool { self.recovery.as_ref().is_none_or(|r| r.effects_returned()) }
    pub fn idle(&self) -> bool {
        self.parsing == 0 && self.parsing_request.is_none() && self.fetches.is_empty() && self.units.is_empty() && self.staged_continuous_track.is_none() && self.tokens.is_empty() && self.recovery.as_ref().is_none_or(|r| r.effects_returned())
    }
    pub fn physical(&self) -> bool {
        self.idle() && self.metadata == 0 && self.native.as_ref().is_some_and(NativeMediaTerminal::physical_returned)
    }
    fn next(&mut self) -> Result<u64, CoreError> {
        let id = self.next_id;
        self.next_id = id.checked_add(1).ok_or(CoreError::Overflow)?;
        Ok(id)
    }
    pub fn revoke(&mut self) {
        if self.stopped_members.is_none() {
            let mut receipt = member_receipt(self);
            for (index, target) in receipt.targets.iter().enumerate() {
                if let Some(target) = target {
                    receipt.returned_members[index] = self.tokens.iter().filter(|token|
                        token.unit == target.unit_id && token.ordinal < target.expected_members
                        && token.state == TokenState::Returned
                    ).count() as u32;
                }
            }
            self.stopped_members = Some(receipt);
        }
        self.cancel.store(true, Ordering::Release);
        self.pending_key = None;
        self.cached_key = None;
        if let Some(r) = &mut self.recovery { r.stop(); }
        self.tokens.retain(|t| matches!(t.state, TokenState::Reserved | TokenState::Accepted) || t.native_context_bytes != 0);
        self.queued_bytes = self.tokens.iter().filter(|t| t.state == TokenState::Reserved).map(|t| t.bytes).sum();
    }
    pub fn reap_orphan_tokens(&mut self, handles: &crate::handles::Handles) {
        self.tokens.retain(|t| t.native_context_bytes != 0 || t.lease.is_some_and(|l| handles.is_live(l)));
        self.queued_bytes = self.tokens.iter().filter(|t| t.state == TokenState::Reserved).map(|t| t.bytes).sum();
        if self.tokens.is_empty() { self.tokens = vec![]; }
        self.reaccount();
    }
    fn reaccount(&mut self) {
        let retired = self.cancel.load(Ordering::Acquire) && self.parsing == 0
            && self.parsing_request.is_none() && self.units.capacity() == 0
            && self.tokens.capacity() == 0 && self.fetches.capacity() == 0
            && self.body_requests.capacity() == 0
            && self.playlists.capacity() == 0 && self.inits.capacity() == 0 && self.selected.is_none()
            && self.pending_key.is_none()
            && self.cached_key.is_none();
        self.metadata = if retired { 0 } else {
            self.usage().checked_add(u64::from(self.parsing) * PARSE_RESERVATION)
                .expect("bounded media metadata")
        };
    }
    fn request_bytes(f: &FetchRequest) -> usize { size_of::<FetchRequest>() + 16 + f.url.capacity() }
    fn usage(&self) -> u64 {
        (size_of::<Self>() + self.playlists.capacity() * size_of::<(MediaKind, ScheduledPlaylist)>()
            + self.inits.capacity() * size_of::<MediaInitialization>() + self.units.capacity() * size_of::<Unit>()
            + self.tokens.capacity() * size_of::<Token>() + self.fetches.capacity() * size_of::<Arc<FetchRequest>>()) as u64
            + self.tokens.iter().map(|t| u64::from(t.native_context_bytes)).sum::<u64>()
            + self.inits.iter().chain(self.pending_pair.iter().flat_map(|(pair, _)| pair)).map(|i| i.configuration.capacity() + i.digest.capacity() + i.configuration_digest.capacity()
                + i.color_info.as_ref().map(|c| c.mastering_display.as_ref().map(|v| v.capacity()).unwrap_or(0)
                    + c.content_light_level.as_ref().map(|v| v.capacity()).unwrap_or(0)
                    + c.dolby_vision_config.as_ref().map(|v| v.capacity()).unwrap_or(0)).unwrap_or(0)).sum::<usize>() as u64
            + self.units.iter().chain(self.staged_continuous_track.iter()).map(|u| u.parsed.samples.capacity() * size_of::<ParsedSample>()
                + u.parsed.samples.iter().map(|s| s.digest.capacity()).sum::<usize>()
                + u.init.configuration.capacity() + u.init.digest.capacity() + u.init.configuration_digest.capacity()
                + u.init.color_info.as_ref().map(|c| c.mastering_display.as_ref().map(|v| v.capacity()).unwrap_or(0)
                    + c.content_light_level.as_ref().map(|v| v.capacity()).unwrap_or(0)
                    + c.dolby_vision_config.as_ref().map(|v| v.capacity()).unwrap_or(0)).unwrap_or(0)
                + u.binding.init_digest.capacity() + u.binding.config_digest.capacity()).sum::<usize>() as u64
            + self.playlists.iter().map(|(_, p)| p.url.capacity() + p.media_url.capacity() + p.initialization_url.capacity() + p.digest.capacity()
                + p.key_uri.as_ref().map(|u| u.capacity()).unwrap_or(0)
                + p.key_iv.as_ref().map(|v| v.capacity()).unwrap_or(0)).sum::<usize>() as u64
            + self.pending_key.as_ref().map(|(u, _)| u.capacity()).unwrap_or(0) as u64
            + self.cached_key.as_ref().map(|(u, _)| u.capacity()).unwrap_or(0) as u64
            + self.body_requests.capacity() as u64 * size_of::<u64>() as u64
            + self.recovery.as_ref().map(recovery::Recovery::usage).unwrap_or(0)
            + self.fetches.iter().map(|f| Self::request_bytes(f)).sum::<usize>() as u64
            + self.parsing_request.as_ref().filter(|p| !self.fetches.iter().any(|f| Arc::ptr_eq(p, f)))
                .map(|f| Self::request_bytes(f)).unwrap_or(0) as u64
            + self.selected.as_ref().map(|s| s.video.capacity() + s.audio.capacity()).unwrap_or(0) as u64
    }
}
fn state(g: &ledger::Ledger, i: usize) -> Result<&MediaState, CoreError> { g.scope(i).media.as_ref().ok_or(CoreError::InvalidState) }
fn state_mut(g: &mut ledger::Ledger, i: usize) -> Result<&mut MediaState, CoreError> { g.scope_mut(i).media.as_mut().ok_or(CoreError::InvalidState) }

fn unit_members(m: &MediaState, u: &Unit) -> MediaUnitMemberProgress {
    let expected = u.parsed.samples.len() as u32; // publication bounds all samples to <=8192
    let mut row = MediaUnitMemberProgress {
        unit_id: u.id, kind: u.init.kind, source_revision: u.binding.playlist_revision,
        track: u.binding.track.clone(), playlist: u.binding.playlist.clone(), resource: u.binding.resource.clone(),
        msn: u.binding.msn, dsn: u.binding.dsn, expected_members: expected,
        decoded_members: 0, backend_members: 0, satisfied_members: 0, first_missing_ordinal: None,
    };
    let mask = if u.init.kind == MediaKind::Video { 3 } else { 4 };
    let backend = if u.init.kind == MediaKind::Video { 2 } else { 4 };
    let mut next = 0;
    for t in m.tokens.iter().filter(|t| t.unit == u.id) {
        if t.ordinal < next || t.ordinal >= expected { row.first_missing_ordinal.get_or_insert(next.min(expected.saturating_sub(1))); continue; }
        if t.ordinal != next { row.first_missing_ordinal.get_or_insert(next); }
        next = t.ordinal + 1;
        if u.init.kind == MediaKind::Video && t.output_bits & 1 != 0 { row.decoded_members += 1; }
        if t.output_bits & backend != 0 { row.backend_members += 1; }
        if t.output_bits & mask == mask { row.satisfied_members += 1; }
        else { row.first_missing_ordinal.get_or_insert(t.ordinal); }
    }
    if next < expected { row.first_missing_ordinal.get_or_insert(next); }
    row
}

fn member_receipt(m: &MediaState) -> MemberReceipt {
    let source = m.recovery.as_ref();
    let revision = source.map_or(0, |r| r.source_revision);
    let installed = source.is_some_and(|r| r.installed);
    let targets = [MediaKind::Video, MediaKind::Audio].map(|kind| {
        (revision >= 2).then(|| {
            m.units.iter().rev().find(|u| u.init.kind == kind && u.binding.playlist_revision == revision)
                .map(|unit| unit_members(m, unit))
        }).flatten()
    });
    let sealed = revision >= 2 && installed && targets.iter().all(Option::is_some);
    let complete = sealed && targets.iter().flatten().all(|row| row.expected_members > 0
        && row.satisfied_members == row.expected_members && row.first_missing_ordinal.is_none());
    MemberReceipt { binding: m.startup.mapping.as_ref().map(|m| m.binding.clone()),
        episode: source.and_then(|r| r.episode), source_revision: revision, sealed,
        prior_tail_verified: installed, targets, returned_members: [0; 2],
        all_members_output_complete: complete,
        recovery_logically_complete: source.is_some_and(|r| r.completed),
        last_output_sequence: startup::last_output_sequence(m) }
}

pub(crate) fn member_snapshot(id: u64) -> Result<MediaMemberSnapshot, CoreError> {
    // Cleanup-capable: expiry/Stop has already frozen the first receipt before pruning.
    let g = ledger::lock(true)?; let i = g.index(id)?; let m = state(&g, i)?;
    let current;
    let receipt = if let Some(stopped) = &m.stopped_members { stopped }
        else { current = member_receipt(m); &current };
    Ok(MediaMemberSnapshot { key: g.scope(i).key.clone(), binding: receipt.binding.clone(),
        episode: receipt.episode, source_revision: receipt.source_revision,
        sealed: receipt.sealed, stopped: m.stopped_members.is_some(), prior_tail_verified: receipt.prior_tail_verified,
        targets: receipt.targets.iter().flatten().cloned().collect(),
        all_members_output_complete: receipt.all_members_output_complete,
        recovery_logically_complete: receipt.recovery_logically_complete,
        last_output_sequence: receipt.last_output_sequence })
}

pub(crate) fn member_returns_v1(id: u64) -> Result<MediaMemberReturnsV1, CoreError> {
    let g = ledger::lock(true)?;
    let i = g.index(id)?;
    let receipt = state(&g, i)?.stopped_members.as_ref().ok_or(CoreError::InvalidState)?;
    let targets = receipt.targets.iter().zip(receipt.returned_members).filter_map(|(target, returned)| {
        target.as_ref().map(|target| MediaUnitMemberReturnV1 {
            unit_id: target.unit_id, kind: target.kind, source_revision: target.source_revision,
            track: target.track.clone(), playlist: target.playlist.clone(), resource: target.resource.clone(),
            msn: target.msn, dsn: target.dsn, expected_members: target.expected_members,
            returned_members: returned,
        })
    }).collect();
    Ok(MediaMemberReturnsV1 {
        key: g.scope(i).key.clone(), binding: receipt.binding.clone(), episode: receipt.episode,
        source_revision: receipt.source_revision, sealed: receipt.sealed, targets,
    })
}

pub(crate) fn activate(id: u64, auth: MediaAuthorization, now: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    activate_locked(&mut g, i, auth, now)
}
const CAPTION_UNIT_CAPACITY: usize = 8;
pub(crate) fn activate_locked(g: &mut ledger::Ledger, i: usize, auth: MediaAuthorization, now: u64) -> Result<(), CoreError> {
    g.gate(i, now)?;
    let s = g.scope(i);
    if s.key != auth.key || auth.reader.is_zero() || auth.profile.is_zero() || auth.reader_generation == 0 {
        return Err(CoreError::InvalidIdentity);
    }
    if !auth.requires_video || !auth.requires_audio || auth.pcm_analysis || auth.translation || auth.history_store {
        return Err(CoreError::Unsupported);
    }
    if s.smoke_used || s.media.is_some() || s.attach_issued { return Err(CoreError::InvalidState); }
    let fixed = (size_of::<MediaState>() + 2 * size_of::<(MediaKind, ScheduledPlaylist)>()
        + 2 * size_of::<MediaInitialization>() + 8 * size_of::<Arc<FetchRequest>>()
        + 8 * size_of::<u64>() + CAPTION_UNIT_CAPACITY * size_of::<Unit>() + 8192 * size_of::<Token>()) as u64;
    g.check_media_metadata(i, fixed)?;
    let mut m = MediaState { metadata: fixed, parsing: 0,
        cancel: Arc::new(AtomicBool::new(false)), auth, schedule_revision: None, selected: None, playlists: vec![], pending_key: None, cached_key: None, inits: vec![],
        fetches: vec![], parsing_request: None, units: vec![], pending_pair: None, paired_edits: None, split_edits: [None; 2], preview_target: None, recognition_window_ms: None, staged_continuous_track: None, tokens: vec![], next_id: 1, queued_bytes: 0, native: None, supply_revision: 0, video_slots: 0, audio_slots: 0, startup: startup::Startup::default(), recovery: None, body_requests: vec![], stopped_members: None };
    m.playlists.try_reserve_exact(2).map_err(|_| CoreError::Allocation)?;
    m.inits.try_reserve_exact(2).map_err(|_| CoreError::Allocation)?;
    m.body_requests.try_reserve_exact(8).map_err(|_| CoreError::Allocation)?;
    m.fetches.try_reserve_exact(8).map_err(|_| CoreError::Allocation)?;
    m.units.try_reserve_exact(CAPTION_UNIT_CAPACITY).map_err(|_| CoreError::Allocation)?;
    m.tokens.try_reserve_exact(8192).map_err(|_| CoreError::Allocation)?;
    if m.usage() > fixed { return Err(CoreError::Budget); }
    m.reaccount();
    g.scope_mut(i).media = Some(m);
    Ok(())
}

pub(crate) fn plan(id: u64, kind: FetchKind, value: String, start: Option<u64>, length: Option<u64>, now: u64) -> Result<FetchRequest, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    g.gate(i, now)?;
    if state(&g, i)?.recovery.is_some() { return Err(CoreError::InvalidState); }
    plan_locked(&mut g, i, kind, value, start, length, now)
}
// A speculative transfer is eligible only after the actual request has been planned.
pub(crate) fn ts_prefix_bytes(scope: u64, request: u64, total: u64) -> Result<u64, CoreError> {
    let g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    let m = state(&g, i)?;
    let f = m.fetches.iter().find(|f| f.id == request).ok_or(CoreError::StaleAck)?;
    if f.kind != FetchKind::Media || f.range_start.is_some() || total < 256 * 1024
        || total > f.maximum_bytes || m.recovery.is_none()
        || !m.selected.as_ref().is_some_and(|s| s.video == s.audio) { return Ok(0); }
    let Some((_, row)) = m.playlists.iter().find(|(kind, row)| *kind == MediaKind::Video
        && row.media_url == f.url && row.initialization_url.is_empty()) else { return Ok(0); };
    if let Some(bytes) = m.recovery.as_ref().and_then(|r| r.replay_prefix(request, total)) {
        return Ok(bytes);
    }
    let d = row.duration;
    if d.ticks <= 0 || d.scale == 0 { return Ok(0); }
    Ok(ts_start_bytes(total, d.ticks, d.scale))
}

// Long, low-rate live segments can contain several seconds in 256 blocks.
// Keep the 700 ms target and the existing demux / A-V overlap admission checks.
fn ts_start_bytes(total: u64, ticks: i64, scale: u32) -> u64 {
    const ALIGN: u64 = 752; // lcm(188, AES block)
    let target = (total as u128 * scale as u128 * 700) / (ticks as u128 * 1000);
    let floor = if ticks >= 3 * i64::from(scale) { 128 } else { 256 };
    let blocks = (target / ALIGN as u128).clamp(floor, 640) as u64;
    blocks.min(total / (2 * ALIGN)) * ALIGN
}

#[test]
fn first_ts_prefix_tracks_rate_and_preserves_alignment() {
    assert_eq!(ts_start_bytes(448960, 6000, 1000), 128 * 752);
    assert_eq!(ts_start_bytes(448960, 2000, 1000), 256 * 752);
    assert_eq!(ts_start_bytes(4_000_000, 6, 1), 620 * 752);
    for total in [262144, 358000, 448960, 950000, 8_000_000] {
        for ticks in [1, 2, 3, 6, 12] {
            let n = ts_start_bytes(total, ticks, 1);
            assert_eq!(n % 752, 0);
            assert!((128 * 752..=640 * 752).contains(&n) && n <= total / 2);
        }
    }
}

fn plan_locked(g: &mut ledger::Ledger, i: usize, kind: FetchKind, value: String, start: Option<u64>, length: Option<u64>, now: u64) -> Result<FetchRequest, CoreError> {
    // URL normalization is bounded work under this same admission lock. Reserve
    // its scratch before the first allocation; no host callback occurs here.
    g.check_media_metadata(i, PARSE_RESERVATION)?;
    let value = crate::source::url(&value)?.to_string();
    let s = g.scope(i);
    let m = state(g, i)?;
    if m.fetches.len() >= 8 || m.parsing != 0 { return Err(CoreError::LedgerFull); }
    if start.is_some() != length.is_some() || length == Some(0) || start.zip(length).is_some_and(|(a,b)| a.checked_add(b).is_none()) { return Err(CoreError::Extent); }
    let permitted = match kind {
        FetchKind::Master => m.selected.is_none() && m.fetches.is_empty() && m.playlists.is_empty(),
        FetchKind::VideoPlaylist => m.selected.as_ref().is_some_and(|s| {
                s.video == value
                    || m.recovery.as_ref().is_some_and(|r| crate::source::blocking_reload_url(&s.video, &r.polls[0].hints) == value)
            })
            || m.recovery.as_ref().and_then(|s| s.trial_url()) == Some(value.as_str()),
        FetchKind::AudioPlaylist => m.selected.as_ref().is_some_and(|s| {
                s.audio == value
                    || m.recovery.as_ref().is_some_and(|r| crate::source::blocking_reload_url(&s.audio, &r.polls[1].hints) == value)
            }),
        FetchKind::Initialization => m.playlists.iter().any(|(_, p)| p.matches_initialization(&value, start, length)),
        FetchKind::Key => m.playlists.iter().any(|(_, p)| p.key_uri.as_deref() == Some(value.as_str()))
            || m.recovery.as_ref().is_some_and(|source| source.permits_continuous_key(&value)),
        FetchKind::Media => m.playlists.iter().any(|(_, p)| p.media_url == value && p.range_start == start && p.range_length == length)
            || m.recovery.as_ref().is_some_and(|source| source.permits_continuous_request(&value, start, length))
            || m.recovery.as_ref().and_then(|source| source.partial_ts_tail.as_ref()).is_some_and(|tail| {
                tail.url == value
                    && Some(tail.offset) == start
                    && length.is_some_and(|len| len > 0 && tail.offset.checked_add(len).is_some_and(|end| end <= tail.total_bytes))
            }),
    };
    if !permitted || (!matches!(kind, FetchKind::Media | FetchKind::Initialization) && start.is_some()) { return Err(CoreError::InvalidState); }
    let maximum = match kind {
        FetchKind::Master => 1024 * 1024,
        FetchKind::VideoPlaylist if m.recovery.as_ref().is_some_and(|s| s.dash_active()) => 512 * 1024,
        FetchKind::VideoPlaylist | FetchKind::AudioPlaylist => 256 * 1024,
        FetchKind::Key => 1024,
        FetchKind::Initialization => 1024 * 1024,
        FetchKind::Media => {
            let available = s.limits.storage_bytes.saturating_sub(s.bytes)
                .min(ledger::STORAGE_LIMIT.saturating_sub(g.bytes));
            let limit = m.recovery.as_ref().and_then(|source|
                source.direct_window_bytes(available, m.queued_bytes))
                .unwrap_or_else(|| if startup::has_translation_preroll(m) {
                    s.limits.resource_bytes.min(available)
                } else { 24 * 1024 * 1024 });
            if limit == 0 { return Err(CoreError::Budget); }
            limit
        }
    };
    if length.is_some_and(|n| n > maximum) { return Err(CoreError::Budget); }
    let maximum = length.unwrap_or(maximum).min(s.limits.resource_bytes);
    let admission = if m.source_scheduled() { now } else { clock_now_ns() };
    let request_budget = if s.media_session() {
        m.recovery.as_ref().map_or(10_000_000_000, |r| r.request_budget(kind))
    } else { 10_000_000_000 };
    let fetch_deadline = admission.checked_add(request_budget).ok_or(CoreError::Overflow)?;
    // Configuration can start lookahead before the rate-one receipt arrives.
    // A FetchRequest is immutable on both hosts. Do not bake the transient
    // startup gate into a transfer which will outlive that gate. Admission
    // and the scheduled wake still enforce startup until the receipt wins.
    let lookahead = s.media_session() && !startup::applied(m)
        && m.recovery.as_ref().is_some_and(|source| source.phase == MediaRecoveryPhase::Running);
    let deadline = if lookahead {
        fetch_deadline
    } else {
        s.admission_deadline()?.map_or(fetch_deadline, |bound| bound.min(fetch_deadline))
    };
    g.check_media_metadata(i, 2 * (value.capacity() + size_of::<FetchRequest>()) as u64)?;
    let key = g.scope(i).key.clone();
    let m = state_mut(g, i)?;
    let request = FetchRequest { id: m.next()?, key, kind, url: value, range_start: start,
        range_length: length, maximum_bytes: maximum, deadline_ns: deadline, maximum_redirects: 5 };
    m.fetches.push(Arc::new(request.clone()));
    m.reaccount();
    Ok(request)
}
pub(crate) fn redirect(id: u64, request: u64, value: String, redirects: u32, now: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    g.gate(i, now)?;
    let f = state(&g, i)?.fetches.iter().find(|f| f.id == request).ok_or(CoreError::StaleAck)?;
    if redirects > f.maximum_redirects || clock_now_ns() >= f.deadline_ns || !crate::source::redirect_allowed(&f.url, &value)? { return Err(CoreError::Unsupported); }
    Ok(()) // Native must cancel/drain on rejection; this grants no task-terminal fact.
}
fn completion(f: &FetchRequest, c: &HttpCompletion, count: u64) -> Result<(), CoreError> {
    if !c.task_returned || c.failed { return Err(CoreError::HostFailure); }
    if count != c.actual_bytes { return Err(CoreError::Extent); }
    response_shape(f, &MediaBodyResponse { request_id: c.request_id, key: c.key.clone(),
        final_url: c.final_url.clone(), status: c.status, content_length: c.content_length,
        content_range: c.content_range.clone() }, count, clock_now_ns())
}
fn full_entity_content_range_ok(content_range: Option<&str>, content_length: Option<u64>) -> bool {
    let Some(range) = content_range else { return true; };
    // Some IPTV CDNs (e.g. Huawei HMS Download Service) include `Content-Range: bytes 0-(N-1)/N` on 200 OK.
    let Some((span, total)) = range.trim().strip_prefix("bytes ").and_then(|s| s.split_once('/')) else {
        return false;
    };
    let Some((start, end)) = span.split_once('-') else { return false; };
    let (Ok(start), Ok(end), Ok(total)) = (start.parse::<u64>(), end.parse::<u64>(), total.parse::<u64>()) else {
        return false;
    };
    start == 0 && end.checked_add(1) == Some(total) && content_length.is_none_or(|len| len == total)
}

fn response_shape(f: &FetchRequest, c: &MediaBodyResponse, count: u64, observed: u64) -> Result<(), CoreError> {
    if f.id != c.request_id || f.key != c.key { return Err(CoreError::ForeignScope); }
    if observed >= f.deadline_ns { return Err(CoreError::Expired); }
    if !crate::source::redirect_allowed(&f.url, &c.final_url)? { return Err(CoreError::Extent); }
    // A temporary origin/CDN failure has no media extent to validate.
    if matches!(c.status, 408 | 500 | 502 | 503 | 504) { return Err(CoreError::HostFailure); }
    let full_range_ok = full_entity_content_range_ok(c.content_range.as_deref(), c.content_length);
    let streaming_prefix = f.kind == FetchKind::Media
        && f.range_start.is_none()
        && c.status == 200
        && full_range_ok
        && c.content_length.is_some_and(|total| total > count && count >= 128 * 752 && count % 752 == 0);
    if count == 0 || count > f.maximum_bytes
        || (!streaming_prefix && c.content_length.is_some_and(|v| v != count)) { return Err(CoreError::Extent); }
    match (f.range_start, f.range_length) {
        (Some(start), Some(len)) => {
            let range = c.content_range.as_deref().ok_or(CoreError::Extent)?;
            let (span, total) = range.strip_prefix("bytes ").and_then(|s| s.split_once('/')).ok_or(CoreError::Extent)?;
            let (a,b) = span.split_once('-').ok_or(CoreError::Extent)?;
            let parse = |s: &str| -> Result<u64, CoreError> {
                if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) { return Err(CoreError::Extent); }
                s.parse().map_err(|_| CoreError::Overflow)
            };
            let end = start.checked_add(len).and_then(|v| v.checked_sub(1)).ok_or(CoreError::Overflow)?;
            if c.status != 206 || parse(a)? != start || parse(b)? != end || parse(total)? <= end || count != len { return Err(CoreError::Extent); }
        }
        (None, None) if c.status == 200 && full_range_ok => {}
        _ => return Err(CoreError::Extent),
    }
    Ok(())
}

// Reservation is owned by this stack until publication/rollback; parsing never
// reacquires the Ledger while holding Backing.bytes, preventing lock inversion.
struct ParseContext { id: u64, active: Cell<bool>, task_returned: bool, backing: Arc<Backing>, cancel: Arc<AtomicBool>, deadline: u64, request_id: u64, request: Option<Arc<FetchRequest>> }
impl ParseContext {
    fn request(&self) -> &FetchRequest { self.request.as_deref().expect("live parse request") }
}
impl Drop for ParseContext {
    fn drop(&mut self) {
        // State still owns/charges this request while the stack releases its Arc.
        drop(self.request.take());
        let unfinished = self.active.replace(false);
        let _ = boundary(|| {
            {
                let mut g = ledger::lock(true)?;
                let i = g.index(self.id)?;
                let m = state_mut(&mut g, i)?;
                if unfinished {
                    m.parsing = m.parsing.checked_sub(1).ok_or(CoreError::InvalidState)?;
                    if self.task_returned { m.fetches.retain(|f| f.id != self.request_id); }
                }
                m.parsing_request = None;
                m.reaccount();
            }
            if unfinished { stop(self.id, Some(CoreError::Panic)) } else { cleanup(self.id) }
        });
    }
}
fn begin(id: u64, buffer: u64, c: &HttpCompletion, now: u64) -> Result<ParseContext, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    g.gate(i, now)?;
    if state(&g, i)?.parsing != 0 || state(&g, i)?.parsing_request.is_some() { return Err(CoreError::InvalidState); }
    g.check_media_metadata(i, PARSE_RESERVATION)?;
    let request = state(&g, i)?.fetches.iter().find(|f| f.id == c.request_id).cloned().ok_or(CoreError::StaleAck)?;
    let backing = g.handles.buffer(buffer)?;
    if backing.owner != id { return Err(CoreError::ForeignScope); }
    let m = state_mut(&mut g, i)?;
    m.parsing += 1;
    m.parsing_request = Some(Arc::clone(&request));
    m.reaccount();
    Ok(ParseContext { id, active: Cell::new(true), task_returned: c.task_returned, backing, cancel: Arc::clone(&m.cancel), deadline: request.deadline_ns, request_id: request.id, request: Some(request) })
}
fn read<T>(ctx: &ParseContext, c: &HttpCompletion, f: impl FnOnce(&[u8], &dyn Fn() -> bool) -> Result<T, CoreError>) -> Result<T, CoreError> {
    let bytes = ctx.backing.bytes.lock().map_err(|_| CoreError::Poisoned)?;
    if !bytes.sealed { return Err(CoreError::NotSealed); }
    completion(ctx.request(), c, bytes.count as u64)?;
    let cancelled = || ctx.cancel.load(Ordering::Acquire) || clock_now_ns() >= ctx.deadline || crate::POISONED.load(Ordering::Acquire);
    if cancelled() { return Err(CoreError::Revoked); }
    let data = bytes.data.as_ref().ok_or(CoreError::InvalidHandle)?.bytes(bytes.count);
    let value = f(&data[..bytes.count], &cancelled)?;
    if cancelled() { return Err(CoreError::Revoked); }
    Ok(value)
}
fn finish<T, U>(id: u64, ctx: &ParseContext, parsed: Result<T, CoreError>, now: u64,
             publish: impl FnOnce(&mut ledger::Ledger, usize, T) -> Result<U, CoreError>) -> Result<U, CoreError> {
    let (result, source_handled) = {
        let mut g = ledger::lock(true)?;
        let i = g.index(id)?;
        let source_handled = state(&g, i)?.source_scheduled();
        let result = (|| {
            let m = state_mut(&mut g, i)?;
            m.parsing = m.parsing.checked_sub(1).ok_or(CoreError::InvalidState)?;
            if ctx.task_returned {
                m.fetches.retain(|f| f.id != ctx.request().id);
                m.body_requests.retain(|f| *f != ctx.request().id);
            }
            ctx.active.set(false);
            let reserved = m.metadata;
            match parsed {
                Ok(value) => {
                    g.gate(i, now)?;
                    let value = publish(&mut g, i, value)?;
                    if state(&g, i)?.metadata > reserved { return Err(CoreError::Budget); }
                    g.check_metadata(i, 0, 0)?;
                    Ok(value)
                }
                Err(error) => Err(error),
            }
        })();
        if let Err(error) = &result {
            // Commit an active source failure or preserve the Stop winner in
            // the same lock as the final publication gate. No check/stop race.
            if source_handled {
                if let Some(source) = state_mut(&mut g, i)?.recovery.as_mut() { source.last_source_error = Some(*error); }
                let safety_failure = matches!(error, CoreError::Poisoned | CoreError::Panic);
                if !g.scope(i).revoked || safety_failure { g.scope_mut(i).revoke(Some(*error)); }
            }
        }
        (result, source_handled)
    };
    match result {
        Ok(value) => Ok(value),
        Err(error) => {
            if source_handled { cleanup(id)?; }
            else { stop(id, Some(error))?; }
            Err(error)
        }
    }
}
pub(crate) fn parse_master(id: u64, buffer: u64, c: HttpCompletion, now: u64) -> Result<SelectedPlaylists, CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let parsed = if ctx.request().kind != FetchKind::Master { Err(CoreError::InvalidState) }
        else { read(&ctx, &c, |b, _| {
            let variants = crate::source::master_variants(b, &c.final_url)?;
            let direct_playlist = if variants.len() == 1
                && variants[0].selected.video == c.final_url
                && variants[0].selected.audio == c.final_url
            {
                let (rows, hints) = crate::source::playlist_rows_ll_hls(b, &c.final_url)?;
                Some((rows, hints))
            } else {
                None
            };
            Ok((variants, direct_playlist))
        }) };
    finish(id, &ctx, parsed, now, |g, i, (variants, direct_playlist)| {
        if variants.is_empty() { return Err(CoreError::Unsupported); }
        let start_idx = if let Some(source) = state(g, i)?.recovery.as_ref() {
            recovery::abr::initial(&variants, source.start_rate(&variants[0]))
        } else { 0 };
        let selected = variants[start_idx].selected.clone();
        let m = state_mut(g, i)?;
        m.selected = Some(selected.clone());
        if let Some(source) = m.recovery.as_mut() {
            source.variants = variants;
            source.variant_idx = start_idx;
        }
        if let Some((rows, hints)) = direct_playlist {
            if state(g, i)?.recovery.is_some() && !rows.is_empty() {
                let clock = clock_info();
                let observation = recovery::PlaylistParseObservation {
                    key: g.scope(i).key.clone(), request_id: ctx.request().id,
                    request_kind: FetchKind::VideoPlaylist, core_now_ns: clock.now_ns,
                    core_domain: clock.domain, revoked: g.scope(i).revoked,
                };
                let m = state_mut(g, i)?;
                if let Some(source) = m.recovery.as_mut() {
                    if let Some(last) = rows.last() {
                        source.note_playlist(MediaKind::Video, hints, last, clock.now_ns);
                    }
                }
                let (row, _) = recovery::select_playlist(m, MediaKind::Video, rows, observation)?;
                let m = state_mut(g, i)?;
                if let Some(slot) = m.playlists.iter_mut().find(|(k, _)| *k == MediaKind::Video) {
                    slot.1 = row;
                } else {
                    m.playlists.push((MediaKind::Video, row));
                }
            }
        }
        state_mut(g, i)?.reaccount();
        Ok(selected)
    })
}
pub(crate) fn parse_playlist(id: u64, buffer: u64, c: HttpCompletion, now: u64) -> Result<MediaPlaylist, CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let kind = match ctx.request().kind { FetchKind::VideoPlaylist => Some(MediaKind::Video), FetchKind::AudioPlaylist => Some(MediaKind::Audio), _ => None };
    let parsed = if kind.is_none() { Err(CoreError::InvalidState) }
        else { read(&ctx, &c, |b, _| {
            // Keep parser errors separate from transport, lease and cancellation failures.
            Ok(crate::source::playlist_rows_ll_hls(b, &c.final_url))
        }) };
    let (selected, diagnostic) = finish(id, &ctx, parsed, now, |g, i, parsed| {
        let kind = kind.ok_or(CoreError::InvalidState)?;
        if kind == MediaKind::Video && recovery::abr::probing(state(g, i)?) {
            let (rows, hints) = match parsed {
                Ok(value) => value,
                Err(CoreError::Unsupported | CoreError::InvalidTime | CoreError::Extent
                    | CoreError::InvalidIdentity) => (Vec::new(), Default::default()),
                Err(error) => return Err(error),
            };
            let m = state_mut(g, i)?;
            let selected = recovery::abr::playlist(m, &rows, hints, now)?;
            let slot = m.playlists.iter_mut().find(|(k, _)| *k == kind).ok_or(CoreError::InvalidState)?;
            slot.1 = selected.clone();
            m.reaccount();
            return Ok((selected, None));
        }
        let (value, hints) = match parsed {
            Ok(v) if !v.0.is_empty() => v,
            Ok(_) | Err(CoreError::Unsupported | CoreError::InvalidTime | CoreError::Extent | CoreError::InvalidIdentity)
                if kind == MediaKind::Video && recovery::try_startup_variant_failover(state_mut(g, i)?) =>
            {
                let placeholder = ScheduledPlaylist {
                    initialization_range: None,
                    source_programme_time: None,
                    programme_time_origin: ProgrammeTimeOrigin::HlsRelative,
                    row: MediaPlaylist {
                        url: c.final_url.clone(),
                        digest: vec![],
                        media_url: String::new(),
                        initialization_url: String::new(),
                        sequence: 0,
                        discontinuity: 0,
                        programme_date_time: RationalTime { ticks: 0, scale: 1, epoch: 0 },
                        duration: RationalTime { ticks: 1, scale: 1, epoch: 0 },
                        range_start: None,
                        range_length: None,
                        end_list: false,
                        key_uri: None,
                        key_iv: None,
                    },
                };
                return Ok((placeholder, None));
            }
            Ok(_) => return Err(CoreError::Unsupported),
            Err(e) => return Err(e),
        };
        let (selected, diagnostic) = if state(g, i)?.recovery.is_some() {
            // Read-only facts from this admitted parse, under the Stop lock.
            let clock = clock_info();
            let observation = recovery::PlaylistParseObservation {
                key: g.scope(i).key.clone(), request_id: ctx.request().id,
                request_kind: ctx.request().kind, core_now_ns: clock.now_ns,
                core_domain: clock.domain, revoked: g.scope(i).revoked,
            };
            let m = state_mut(g, i)?;
            let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
            source.note_playlist(kind, hints, value.last().ok_or(CoreError::Unsupported)?, clock.now_ns);
            recovery::select_playlist(m, kind, value, observation)?
        } else {
            (value.into_iter().next().ok_or(CoreError::Unsupported)?, None)
        };
        let m = state_mut(g, i)?;
        if let Some(row) = m.playlists.iter_mut().find(|(k,_)| *k == kind) {
            if m.recovery.is_none() { return Err(CoreError::InvalidState); }
            row.1 = selected.clone();
        } else { m.playlists.push((kind, selected.clone())); }
        m.reaccount(); Ok((selected, diagnostic))
    })?;
    // finish has released its Ledger guard. An Err (including a Stop winner)
    // never reaches this output; delayed delivery does not refresh CoreNow.
    if let Some(record) = diagnostic {
        use std::io::Write;
        let _ = std::io::stderr().lock().write_all(record.as_bytes());
    }
    Ok(selected.row)
}
// A shared EXT-X-MAP is fetched once. Install both descriptions only
// after both tracks and their defaults have passed validation.
fn parse_paired_init(id: u64, buffer: u64, c: HttpCompletion, now: u64) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let pair = if ctx.request().kind == FetchKind::Initialization {
        read(&ctx, &c, crate::fmp4::paired_init)
    } else { Err(CoreError::InvalidState) };
    finish(id, &ctx, pair, now, |g, i, (pair, edits)| {
        let m = state_mut(g, i)?;
        if !m.playlists.iter().any(|(k, row)| *k == MediaKind::Video && row.matches_initialization(
            &ctx.request().url, ctx.request().range_start, ctx.request().range_length)) {
            return Err(CoreError::InvalidIdentity);
        }
        if m.inits.is_empty() {
            m.inits.extend(pair);
            m.paired_edits = Some(edits);
        } else {
            m.pending_pair = Some((pair, edits));
        }
        m.reaccount();
        Ok(())
    })
}

pub(crate) fn parse_init(id: u64, buffer: u64, c: HttpCompletion, now: u64) -> Result<MediaInitialization, CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let prior = {
        let g = ledger::lock(false)?;
        let m = state(&g, g.index(id)?)?;
        m.inits.iter().find(|init| m.playlists.iter().any(|(kind, row)|
            *kind == init.kind && row.matches_initialization(&ctx.request().url,
                ctx.request().range_start, ctx.request().range_length))).map(|init| (init.clone(), m.split_edit(init)))
    };
    let parsed = if ctx.request().kind != FetchKind::Initialization { Err(CoreError::InvalidState) }
        else { read(&ctx, &c, |b, cancel| crate::cache::initialization(b, prior, cancel)) };
    finish(id, &ctx, parsed, now, |g, i, (value, edit)| {
        let m = state_mut(g, i)?;
        if !m.playlists.iter().any(|(k,p)| *k == value.kind && p.matches_initialization(
            &ctx.request().url, ctx.request().range_start, ctx.request().range_length)) {
            return Err(CoreError::InvalidIdentity);
        }
        let digest = value.digest.as_slice().try_into().map_err(|_| CoreError::InvalidIdentity)?;
        if let Some(idx) = m.inits.iter().position(|v| v.kind == value.kind) {
            let prior = &m.inits[idx];
            if m.recovery.is_none() || prior.digest != value.digest || prior.configuration_digest != value.configuration_digest {
                if recovery::allows_init_replacement(m, prior, &value) {
                    m.inits[idx] = value.clone();
                } else {
                    return Err(CoreError::InvalidIdentity);
                }
            }
        } else { m.inits.push(value.clone()); }
        m.split_edits[usize::from(value.kind == MediaKind::Audio)] = Some((digest, edit));
        m.reaccount(); Ok(value)
    })
}

pub(crate) fn parse_unit(id: u64, buffer: u64, c: HttpCompletion, binding: UnitBinding, now: u64) -> Result<MediaUnitSummary, CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let init_and_key = (|| {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?; g.gate(i, now)?;
        let s = g.scope(i);
        if binding.source != s.key.source || binding.generation != s.key.source_generation || binding.track.is_zero()
            || binding.playlist.is_zero() || binding.resource.is_zero() || binding.playlist_revision == 0 { return Err(CoreError::InvalidIdentity); }
        let m = state(&g, i)?;
        if m.recovery.is_some() { recovery::validate_binding(m, ctx.request().id, &binding)?; }
        let init = m.inits.iter().find(|init| init.digest == binding.init_digest && init.configuration_digest == binding.config_digest)
            .cloned().ok_or(CoreError::InvalidIdentity)?;
        let edit = m.split_edit(&init);
        let decrypt = take_row_key_iv(state_mut(&mut g,i)?, init.kind)?;
        Ok((init, decrypt, edit))
    })();
    let (init, decrypt, edit) = match init_and_key {
        Ok(v) => v,
        Err(e) => {
            finish::<(crate::fmp4::ParsedUnit, Option<Box<[u8]>>), crate::fmp4::ParsedUnit>(id, &ctx, Err(e), now, |_, _, (p, _)| Ok(p))?;
            return Err(e);
        }
    };
    let parsed = if ctx.request().kind != FetchKind::Media { Err(CoreError::InvalidState) }
        else { read(&ctx, &c, |b, cancel| {
            if b.len() as u64 != binding.byte_count || ctx.request().range_start.unwrap_or(0) != binding.byte_origin { return Err(CoreError::Extent); }
            let out = if let Some((key, iv)) = decrypt {
                let plain = crate::aes128::decrypt_cbc_pkcs7(b, &key, &iv)?;
                let unit = crate::fmp4::split_unit(&plain, binding.byte_origin, &init, edit, cancel)?;
                (unit, Some(plain.into_boxed_slice()))
            } else {
                let unit = crate::fmp4::split_unit(b, binding.byte_origin, &init, edit, cancel)?;
                (unit, None)
            };
            Ok(out)
        }) };
    // Publication remains transactional; the summary is
    // assembled only after the parsed unit and its real lease enter the ledger.
    let mut summary = None;
    finish(id, &ctx, parsed, now, |g, i, (parsed, decrypted_plain)| {
        let m = state(g, i)?;
        let row = m.playlists.iter().find(|(k,p)| *k == init.kind && p.media_url == ctx.request().url
            && p.sequence == binding.msn && p.discontinuity == binding.dsn).ok_or(CoreError::InvalidIdentity)?.1.clone();
        if (m.recovery.is_none() && m.schedule_revision.is_some_and(|r| r != binding.playlist_revision))
            || m.units.len() >= 4 || m.units.iter().any(|u| u.binding.resource == binding.resource
            || (u.binding.track == binding.track && u.binding.msn == binding.msn)
            || (u.init.kind == init.kind && u.binding.track != binding.track)) { return Err(CoreError::InvalidIdentity); }
        let total = parsed.samples.iter().try_fold(0u64, |a,s| a.checked_add(s.length).ok_or(CoreError::Overflow))?;
        if total > m.queue_limit().saturating_sub(m.queued_bytes) || parsed.samples.len() > 8192 - m.tokens.len() { return Err(CoreError::Budget); }
        let needed = (parsed.samples.capacity() * size_of::<ParsedSample>()
            + parsed.samples.iter().map(|s| s.digest.capacity()).sum::<usize>()
            + init.configuration.capacity() + init.digest.capacity() + init.configuration_digest.capacity()
            + init.color_info.as_ref().map(|c| c.mastering_display.as_ref().map(|v| v.capacity()).unwrap_or(0)
                + c.content_light_level.as_ref().map(|v| v.capacity()).unwrap_or(0)
                + c.dolby_vision_config.as_ref().map(|v| v.capacity()).unwrap_or(0)).unwrap_or(0)
            + binding.init_digest.capacity() + binding.config_digest.capacity()) as u64;
        if needed > PARSE_RESERVATION { return Err(CoreError::Budget); }
        g.check_media_metadata(i, 0)?; // parsed ownership is covered by the live scratch reservation
        {
            let m = state_mut(g, i)?;
            m.next_id.checked_add(parsed.samples.len() as u64 + 1).ok_or(CoreError::Overflow)?;
            if m.tokens.len() + parsed.samples.len() > m.tokens.capacity() || m.units.len() == m.units.capacity() {
                return Err(CoreError::Budget);
            }
        }
        let programme = crate::time::map_programme(row.programme_date_time, edit)?;
        let lease = if let Some(plain) = decrypted_plain {
            publish_payload(g, i, id, plain)?
        } else {
            resource::insert_lease(g, i, Arc::clone(&ctx.backing), 0, binding.byte_count as usize)?
        };
        let m = state_mut(g, i)?;
        let unit_id = m.next()?;
        for s in &parsed.samples {
            let token_id = m.next()?;
            m.tokens.push(Token { id: token_id, unit: unit_id, ordinal: s.ordinal, state: TokenState::Queued, lease: None, bytes: s.length, native_context_bytes: 0, output_bits: 0 });
        }
        summary = Some(MediaUnitSummary { id: unit_id, samples: parsed.samples.len() as u32, fragments: parsed.fragments,
            presentation_anchor: parsed.anchor, index_anchor: parsed.index });
        m.schedule_revision.get_or_insert(binding.playlist_revision);
        m.queued_bytes += total;
        // Move parsed data into owned state; return an empty carrier to finish.
        let carrier = crate::fmp4::ParsedUnit { samples: vec![], fragments: 0, anchor: parsed.anchor, index: parsed.index };
        m.units.push(Unit { id: unit_id, binding, init, parsed, lease, programme,
            source_programme_time: row.source_programme_time,
            programme_time_origin: row.programme_time_origin });
        m.reaccount();
        Ok(carrier)
    })?;
    summary.ok_or(CoreError::InvalidState)
}

pub(crate) fn parse_key(id: u64, buffer: u64, c: HttpCompletion, now: u64) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let key_url = ctx.request().url.clone();
    let key_bytes = if ctx.request().kind != FetchKind::Key {
        Err(CoreError::InvalidState)
    } else {
        read(&ctx, &c, |b, _| {
            Ok(<[u8;16]>::try_from(b).ok())
        })
    };
    finish(id, &ctx, key_bytes, now, |g, i, key| {
        let m = state_mut(g, i)?;
        let Some(key) = key else {
            if recovery::caption_ts_fetching(m) { return recovery::finish_caption_ts(m, false); }
            return if recovery::abr::probing(m) { recovery::abr::settle(m, now, false) }
                else { Err(CoreError::Unsupported) };
        };
        m.cached_key = Some((key_url.clone(), key));
        m.pending_key = Some((key_url, key));
        m.reaccount();
        Ok(())
    })
}

pub(crate) fn parse_dash_master(id: u64, buffer: u64, c: HttpCompletion, now: u64) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let after = if ctx.request().kind == FetchKind::VideoPlaylist {
        let g = ledger::lock(false)?;
        let source = state(&g,g.index(id)?)?.recovery.as_ref().ok_or(CoreError::InvalidState)?;
        source.old_rows.each_ref().map(|r| r.as_ref().map(|p| p.sequence))
    } else { [None,None] };
    let parsed = read(&ctx, &c, |b, _| crate::dash::parse_page(b, &c.final_url, after));
    finish(id, &ctx, parsed, now, |g, i, dash| {
        recovery::install_dash(state_mut(g,i)?, c.final_url.clone(), dash, now)
    })
}

pub(crate) fn parse_flv_unit(id: u64, buffer: u64, c: HttpCompletion, revision: u64, now: u64) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let demuxed = if !matches!(ctx.request().kind, FetchKind::Media | FetchKind::Master) {
        Err(CoreError::InvalidState)
    } else {
        read(&ctx, &c, crate::flv::demux_flv)
    };
    finish(id, &ctx, demuxed, now, |g, i, demuxed| {
        let _ = publish_muxed_demuxed(g, i, id, demuxed, revision, None)?;
        Ok(())
    })
}

pub(crate) fn parse_isobmff_unit(id: u64, buffer: u64, c: HttpCompletion, revision: u64, now: u64) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let demuxed = if !matches!(ctx.request().kind, FetchKind::Media | FetchKind::Master) {
        Err(CoreError::InvalidState)
    } else {
        read(&ctx, &c, crate::fmp4::demux_isobmff)
    };
    finish(id, &ctx, demuxed, now, |g, i, demuxed| {
        let _ = publish_muxed_demuxed(g, i, id, demuxed, revision, None)?;
        Ok(())
    })
}

pub(crate) fn parse_mkv_unit(id: u64, buffer: u64, c: HttpCompletion, revision: u64, now: u64) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let demuxed = if !matches!(ctx.request().kind, FetchKind::Media | FetchKind::Master) {
        Err(CoreError::InvalidState)
    } else {
        read(&ctx, &c, crate::mkv::demux_mkv)
    };
    finish(id, &ctx, demuxed, now, |g, i, demuxed| {
        let _ = publish_muxed_demuxed(g, i, id, demuxed, revision, None)?;
        Ok(())
    })
}

pub(crate) fn parse_elementary_audio_unit(id: u64, buffer: u64, c: HttpCompletion, revision: u64, now: u64) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let demuxed = if !matches!(ctx.request().kind, FetchKind::Media | FetchKind::Master) {
        Err(CoreError::InvalidState)
    } else {
        read(&ctx, &c, |b, _| {
            let audio = crate::ts::demux_packed_audio(b)?;
            Ok(crate::ts::DemuxedTs { video: None, audio: Some(audio) })
        })
    };
    finish(id, &ctx, demuxed, now, |g, i, demuxed| {
        let _ = publish_muxed_demuxed(g, i, id, demuxed, revision, None)?;
        Ok(())
    })
}

pub(crate) fn take_key_iv_for_row(m: &mut MediaState, row: &ScheduledPlaylist) -> Result<Option<([u8; 16], [u8; 16])>, CoreError> {
    let Some(uri) = row.key_uri.as_deref() else {
        return Ok(None);
    };
    let key = if let Some((key_url, key)) = m.pending_key.take() {
        if key_url != uri { return Err(CoreError::InvalidIdentity); }
        key
    } else if let Some((cached_url, key)) = &m.cached_key {
        if cached_url != uri { return Err(CoreError::InvalidState); }
        *key
    } else {
        return Err(CoreError::InvalidState);
    };
    let iv = match row.key_iv.as_ref() {
        Some(v) if v.len() == 16 => {
            let mut arr = [0u8; 16];
            arr.copy_from_slice(v);
            arr
        }
        Some(_) => return Err(CoreError::Unsupported),
        None => crate::aes128::iv_from_sequence(row.sequence),
    };
    Ok(Some((key, iv)))
}

fn take_row_key_iv(m: &mut MediaState, kind: MediaKind) -> Result<Option<([u8; 16], [u8; 16])>, CoreError> {
    let Some((_, row)) = m.playlists.iter().find(|(k, _)| *k == kind) else {
        return Ok(None);
    };
    let row = row.clone();
    take_key_iv_for_row(m, &row)
}

pub(crate) fn demux_single_ts_track(
    bytes: &[u8],
    kind: MediaKind,
    fallback_video: Option<&MediaInitialization>,
    cancelled: &dyn Fn() -> bool,
) -> Result<crate::ts::DemuxedTrack, CoreError>
{
    if crate::ts::is_mpeg_ts(bytes) {
        let demuxed = crate::ts::demux_ts_with_fallback(bytes, fallback_video, cancelled)?;
        match kind {
            MediaKind::Video => demuxed.video.ok_or(CoreError::Unsupported),
            MediaKind::Audio => demuxed.audio.ok_or(CoreError::Unsupported),
        }
    } else if kind == MediaKind::Audio {
        crate::ts::demux_packed_audio(bytes)
    } else {
        Err(CoreError::Unsupported)
    }
}

pub(crate) fn parse_split_ts_unit(
    id: u64, buffer: u64, c: HttpCompletion, kind: MediaKind, revision: u64, now: u64,
) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let (decrypt, fallback_video) = {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?;
        let m = state_mut(&mut g, i)?;
        let fb = if kind == MediaKind::Video {
            m.inits.iter().find(|init| init.kind == MediaKind::Video).cloned()
        } else { None };
        (take_row_key_iv(m, kind)?, fb)
    };
    let demuxed = if ctx.request().kind != FetchKind::Media {
        Err(CoreError::InvalidState)
    } else {
        read(&ctx, &c, |b, cancel| {
            if let Some((key, iv)) = decrypt {
                let plain = crate::aes128::decrypt_cbc_pkcs7(b, &key, &iv)?;
                demux_single_ts_track(&plain, kind, fallback_video.as_ref(), cancel)
            } else {
                demux_single_ts_track(b, kind, fallback_video.as_ref(), cancel)
            }
        })
    };
    finish(id, &ctx, demuxed, now, |g, i, track| {
        publish_single_ts_track(g, i, id, track, kind, revision)
    })
}

// A partial segment cannot rely on the tail to satisfy the startup gate:
// tail scheduling starts only after the renderer clock is running.
fn prefix_ready(tracks: &crate::ts::DemuxedTs) -> Result<bool, CoreError> {
    let (Some(v), Some(a)) = (&tracks.video, &tracks.audio) else { return Ok(false); };
    if v.samples.len() < 2 || a.samples.len() < 2 || !v.samples[0].independent {
        return Ok(false);
    }
    let offsets = mux_offsets(v.anchor, a.anchor)?;
    let span = |track: &crate::ts::DemuxedTrack, offset| {
        let time = |ticks| {
            let raw = RationalTime { ticks, scale: track.init.timescale, epoch: 0 };
            crate::time::map_programme(offset, crate::time::subtract(raw, track.anchor)?)
        };
        let mut end = track.samples[0].pts;
        for sample in &track.samples {
            end = end.max(sample.pts.checked_add(sample.duration).ok_or(CoreError::Overflow)?);
        }
        Ok::<_, CoreError>((time(track.samples[0].pts)?, time(end)?))
    };
    let (vf, vt) = span(v, offsets[0])?;
    let (af, at) = span(a, offsets[1])?;
    Ok(crate::time::compare_time(vf, at)? < 0 && crate::time::compare_time(af, vt)? < 0)
}

/// Demuxes a shared fMP4 or MPEG-TS segment (H.264/HEVC + AAC/LATM/MP3/AC-3/E-AC-3) into video & audio Units
/// backed by Ledger-accounted Backings, publishing both initializations and sample tokens.
/// Supports streaming prefix delivery (when `actual_bytes < content_length` and 752-byte aligned)
/// so playback can start immediately while the remainder of the segment continues in `parse_ts_tail`.
pub(crate) fn parse_ts_unit(id: u64, buffer: u64, c: HttpCompletion, revision: u64, now: u64) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let (caption_prefetch, replay_target, paired) = {
        let g = ledger::lock(false)?;
        let m = state(&g, g.index(id)?)?;
        let target = c.content_length.and_then(|total| m.recovery.as_ref()?.replay_prefix(c.request_id, total));
        let paired = if let Some((pair, _)) = &m.pending_pair { Some(pair.clone()) }
        else if m.selected.as_ref().is_some_and(|s| s.video == s.audio)
            && m.playlists.iter().any(|(kind, row)| *kind == MediaKind::Video && !row.initialization_url.is_empty()) {
            let track = |kind| m.inits.iter().find(|t| t.kind == kind).cloned().ok_or(CoreError::InvalidState);
            Some([track(MediaKind::Video)?, track(MediaKind::Audio)?])
        } else { None };
        (recovery::caption_ts_fetching(m), target, paired)
    };
    let streaming_total = c.content_length.filter(|&total| {
        paired.is_none() && !caption_prefetch && ctx.request().kind == FetchKind::Media
            && ctx.request().range_start.is_none()
            && total > c.actual_bytes
            && c.actual_bytes >= 128 * 752
            && c.actual_bytes % 752 == 0
    });
    let (decrypt, saved_key, fallback_video) = {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?;
        let m = state_mut(&mut g, i)?;
        let saved = streaming_total.and_then(|_| m.pending_key.clone());
        let fb = if paired.is_none() {
            m.inits.iter().find(|init| init.kind == MediaKind::Video).cloned()
        } else { None };
        (take_row_key_iv(m, MediaKind::Video)?, saved, fb)
    };
    if let Some(total_bytes) = streaming_total {
        let final_url = c.final_url.clone();
        let offset = c.actual_bytes;
        let parsed = read(&ctx, &c, |b, cancel| {
            if replay_target.is_some_and(|expected| expected != offset) { return Err(CoreError::Extent); }
            let (plain, next_iv) = if let Some((key, iv)) = decrypt {
                let last_block: [u8; 16] = b[b.len() - 16..].try_into().map_err(|_| CoreError::Extent)?;
                let p = crate::aes128::decrypt_cbc_raw(b, &key, &iv)?;
                (std::borrow::Cow::Owned(p), Some(last_block))
            } else {
                (std::borrow::Cow::Borrowed(b), None)
            };
            match crate::ts::demux_ts_prefix(&plain, cancel) {
                Ok((tracks, tail)) if prefix_ready(&tracks)? => Ok(Some((tracks, tail, next_iv))),
                Ok(_) | Err(CoreError::Unsupported | CoreError::Extent | CoreError::InvalidTime) => Ok(None),
                Err(error) => Err(error),
            }
        });
        return finish(id, &ctx, parsed, now, |g, i, prefix| {
            let Some((demuxed, ts_state, next_iv)) = prefix else {
                let m = state_mut(g, i)?;
                recovery::retry_first_ts(m, offset, total_bytes)?;
                // Reparse from byte zero with the original key and row IV.
                m.pending_key = saved_key;
                m.reaccount();
                return Ok(());
            };
            let video_anchor = demuxed.video.as_ref().ok_or(CoreError::Unsupported)?.anchor;
            let audio_anchor = demuxed.audio.as_ref().ok_or(CoreError::Unsupported)?.anchor;
            let base_programme = publish_muxed_demuxed(g, i, id, demuxed, revision, None)?;
            if let Some(source) = state_mut(g, i)?.recovery.as_mut() {
                source.partial_ts_tail = Some(recovery::PartialTsTail {
                    url: final_url,
                    offset,
                    total_bytes,
                    continuation: decrypt.zip(next_iv).map(|((key,_),iv)| (key,iv)),
                    ts_state,
                    base_programme,
                    video_anchor,
                    audio_anchor,
                });
            }
            Ok(())
        });
    }
    let demuxed = if !matches!(ctx.request().kind, FetchKind::Media | FetchKind::Master) {
        Err(CoreError::InvalidState)
    } else {
        read(&ctx, &c, |b, cancel| {
            let demux = |bytes: &[u8]| match &paired {
                Some(pair) => crate::fmp4::paired_unit(bytes, ctx.request().range_start.unwrap_or(0), pair, cancel),
                None => crate::ts::demux_ts_with_fallback(bytes, fallback_video.as_ref(), cancel),
            };
            Ok(if let Some((key, iv)) = decrypt {
                crate::aes128::decrypt_cbc_pkcs7(b, &key, &iv).and_then(|plain| demux(&plain))
            } else { demux(b) })
        })
    };
    finish(id, &ctx, demuxed, now, |g, i, result| {
        if caption_prefetch {
            let tracks = match result {
                Ok(tracks) if prefix_ready(&tracks).unwrap_or(false) && caption_ts_fits(g, i, &tracks)? => tracks,
                Ok(_) | Err(CoreError::Unsupported | CoreError::Extent | CoreError::InvalidTime) =>
                    return recovery::finish_caption_ts(state_mut(g, i)?, false),
                Err(error) => return Err(error),
            };
            publish_muxed_demuxed(g, i, id, tracks, revision, None)?;
            return recovery::finish_caption_ts(state_mut(g, i)?, true);
        }
        let m = state_mut(g, i)?;
        let trial = recovery::abr::probing(m);
        if trial {
            match &result {
                Ok(tracks) if recovery::abr::usable(m, tracks) => {}
                Ok(_) | Err(CoreError::Unsupported | CoreError::Extent | CoreError::InvalidTime) =>
                    return recovery::abr::settle(m, now, false),
                Err(error) => return Err(*error),
            }
        }
        let tracks = result?;
        let old_last = m.units.last().map(|u| u.id);
        let changing = m.pending_pair.is_some();
        if changing && !tracks.video.as_ref().and_then(|t| t.samples.first()).is_some_and(|s| s.independent) {
            return Err(CoreError::InvalidTime);
        }
        if let Some((_, edits)) = m.pending_pair.take() { m.paired_edits = Some(edits); }
        publish_muxed_demuxed(g, i, id, tracks, revision, None)?;
        if changing && !trial {
            let source = state_mut(g, i)?.recovery.as_mut().ok_or(CoreError::InvalidState)?;
            if source.format_changed { source.abr_boundary = old_last; }
        }
        if trial {
            let m = state_mut(g, i)?;
            let source = m.recovery.as_mut().ok_or(CoreError::InvalidState)?;
            if source.format_changed { source.abr_boundary = old_last; }
            recovery::abr::settle(m, now, true)?;
        }
        Ok(())
    })
}

fn caption_ts_fits(g: &ledger::Ledger, i: usize, demuxed: &crate::ts::DemuxedTs) -> Result<bool, CoreError> {
    let m = state(g, i)?;
    let scope = g.scope(i);
    let (Some(video), Some(audio)) = (&demuxed.video, &demuxed.audio) else { return Ok(false); };
    if m.units.len() + 2 > m.units.capacity().min(4) {
        return Ok(false);
    }
    let mut payload = 0;
    let mut bytes = 0;
    let mut samples = 0;
    let mut metadata = m.usage();
    for track in [video, audio] {
        if !m.inits.iter().any(|init| init.kind == track.init.kind
            && init.digest == track.init.digest && init.configuration_digest == track.init.configuration_digest
            && init.timescale == track.init.timescale)
            || track.payload.is_empty() || track.payload.len() as u64 > scope.limits.resource_bytes {
            return Ok(false);
        }
        payload += track.payload.len() as u64;
        samples += track.samples.len();
        metadata += (track.samples.capacity() * size_of::<ParsedSample>()
            + track.samples.iter().map(|sample| sample.digest.capacity()).sum::<usize>()
            + track.init.configuration.len() + 2 * (track.init.digest.len() + track.init.configuration_digest.len())
            + track.init.color_info.as_ref().map_or(0, |color|
                color.mastering_display.as_ref().map_or(0, Vec::len)
                + color.content_light_level.as_ref().map_or(0, Vec::len)
                + color.dolby_vision_config.as_ref().map_or(0, Vec::len))) as u64;
        for sample in &track.samples { bytes += sample.length; }
    }
    Ok(samples <= m.tokens.capacity().min(8192) - m.tokens.len()
        && bytes <= m.queue_limit().saturating_sub(m.queued_bytes)
        && payload <= scope.limits.storage_bytes.saturating_sub(scope.bytes)
        && payload <= ledger::STORAGE_LIMIT.saturating_sub(g.bytes)
        && metadata <= m.metadata
        && scope.leases + 2 <= ledger::LEASE_CAPACITY
        && g.check_metadata(i, 2, 2).is_ok())
}

/// Completes a streaming tail chunk (or the final tail) of the initial MPEG-TS segment using
/// the exact AES-128-CBC IV and TS PES continuation state saved by `parse_ts_unit`.
pub(crate) fn parse_ts_tail(id: u64, buffer: u64, c: HttpCompletion, revision: u64, now: u64,
                            cached_preroll: bool) -> Result<(), CoreError> {
    let ctx = begin(id, buffer, &c, now)?;
    let tail = {
        let mut g = ledger::lock(false)?;
        let i = g.index(id)?;
        let source = state_mut(&mut g, i)?.recovery.as_mut().ok_or(CoreError::InvalidState)?;
        if cached_preroll { source.partial_ts_tail.clone() } else { source.partial_ts_tail.take() }
            .ok_or(CoreError::InvalidState)?
    };
    let next_offset = tail.offset.checked_add(c.actual_bytes).ok_or(CoreError::Overflow)?;
    let is_final = next_offset >= tail.total_bytes;
    let url = tail.url;
    let total_bytes = tail.total_bytes;
    let continuation = tail.continuation;
    let tail_state = tail.ts_state;
    let base_programme = tail.base_programme;
    let video_anchor = tail.video_anchor;
    let audio_anchor = tail.audio_anchor;
    let demuxed = if ctx.request().kind != FetchKind::Media {
        Err(CoreError::InvalidState)
    } else {
        read(&ctx, &c, move |b, cancel| {
            if is_final {
                let tracks = if let Some((key, iv)) = continuation {
                    let plain = crate::aes128::decrypt_cbc_pkcs7(b, &key, &iv)?;
                    crate::ts::demux_ts_tail(&plain, tail_state, cancel)?
                } else {
                    crate::ts::demux_ts_tail(b, tail_state, cancel)?
                };
                Ok((tracks, None))
            } else {
                let (plain, next_cont) = if let Some((key, iv)) = continuation {
                    let last_block: [u8; 16] = b[b.len() - 16..].try_into().map_err(|_| CoreError::Extent)?;
                    let p = crate::aes128::decrypt_cbc_raw(b, &key, &iv)?;
                    (p, Some((key, last_block)))
                } else {
                    return crate::ts::continue_window(b, tail_state, false, cancel)
                        .map(|(tracks, state)| (tracks, Some((state, None))));
                };
                let (tracks, next_state) = crate::ts::continue_window(&plain, tail_state, false, cancel)?;
                Ok((tracks, Some((next_state, next_cont))))
            }
        })
    };
    let demuxed = if cached_preroll { Ok(demuxed) } else { demuxed.map(Ok) };
    finish(id, &ctx, demuxed, now, |g, i, result| {
        let (demuxed, next_tail) = match result {
            Ok(tracks) => tracks,
            Err(CoreError::Unsupported | CoreError::Extent | CoreError::InvalidTime) if cached_preroll => return Ok(()),
            Err(error) => return Err(error),
        };
        if cached_preroll {
            if next_tail.is_some() || !caption_ts_fits(g, i, &demuxed)? { return Ok(()); }
            state_mut(g, i)?.recovery.as_mut().ok_or(CoreError::InvalidState)?.partial_ts_tail = None;
        }
        let _ = publish_muxed_demuxed(
            g, i, id, demuxed, revision,
            Some((base_programme, video_anchor, audio_anchor)),
        )?;
        if let Some((next_state, next_cont)) = next_tail {
            if let Some(source) = state_mut(g, i)?.recovery.as_mut() {
                source.partial_ts_tail = Some(recovery::PartialTsTail {
                    url,
                    offset: next_offset,
                    total_bytes,
                    continuation: next_cont,
                    ts_state: next_state,
                    base_programme,
                    video_anchor,
                    audio_anchor,
                });
            }
        }
        Ok(())
    })
}

// Parsers compact payloads before entering the ledger. Transfer ownership without
// a second payload allocation. A failed insertion must never drop a charged
// backing under this lock: Backing::drop returns its budget through the ledger.
fn publish_payload(g: &mut ledger::Ledger, i: usize, id: u64, data: Box<[u8]>) -> Result<u64, CoreError> {
    let cap = data.len() as u64;
    if cap == 0 || cap > g.scope(i).limits.resource_bytes
        || g.bytes + cap > ledger::STORAGE_LIMIT || g.scope(i).bytes + cap > g.scope(i).limits.storage_bytes {
        return Err(CoreError::Budget);
    }
    let disk = g.scope(i).limits.storage_bytes > ledger::MEMORY_STORAGE_LIMIT;
    let backing = Arc::new(Backing::sealed(id, data, disk)?);
    let lease = resource::insert_lease(g, i, Arc::clone(&backing), 0, cap as usize)?;
    g.bytes += cap;
    g.peak = g.peak.max(g.bytes);
    g.created += 1;
    let scope = g.scope_mut(i);
    scope.bytes += cap;
    scope.peak = scope.peak.max(scope.bytes);
    scope.created += 1;
    scope.backings += 1;
    backing.charged.store(true, Ordering::Release);
    Ok(lease)
}

// TS and FLV have one presentation clock. Keep a small real inter-track delay,
// but never turn a timestamp reset into an unbounded startup wait.
// Read-only diagnostic. Keep platform presentation facts separate from the
// source packet fields and the engine's mapped render timestamp.
pub(crate) fn frame_source(handle: u64, token: u64) -> Result<[i64; 9], CoreError> {
    let g = ledger::lock(false)?;
    let i = g.scope_from_handle(handle)?;
    if g.scope(i).revoked { return Err(CoreError::Revoked); }
    let m = state(&g, i)?;
    let token = m.tokens.iter().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
    let unit = m.units.iter().find(|u| u.id == token.unit && u.init.kind == MediaKind::Video)
        .ok_or(CoreError::StaleAck)?;
    let sample = unit.parsed.samples.get(token.ordinal as usize).ok_or(CoreError::StaleAck)?;
    let time = unit.source_programme_time;
    Ok([unit.binding.msn, unit.binding.dsn, sample.pts, sample.dts, i64::from(unit.init.timescale),
        unit.programme_time_origin as i64, time.map_or(0, |v| v.ticks),
        time.map_or(0, |v| i64::from(v.scale)), time.map_or(0, |v| v.epoch)])
}

fn mux_offsets(video: RationalTime, audio: RationalTime) -> Result<[RationalTime; 2], CoreError> {
    let zero = RationalTime { ticks: 0, scale: 1, epoch: 0 };
    let mut delta = crate::time::subtract(audio, video)?;
    // Unwrap cross-track 33-bit 90kHz MPEG-TS PTS wrap (2^33 / 90000s) when one track wrapped first.
    if video.scale == 90_000 && audio.scale == 90_000 && video.epoch == 0 && audio.epoch == 0 {
        const TS_33_MOD: i64 = 1i64 << 33;
        const TS_33_HALF: i64 = 1i64 << 32;
        let raw_diff = audio.ticks.saturating_sub(video.ticks);
        if raw_diff < -TS_33_HALF {
            delta = RationalTime { ticks: raw_diff + TS_33_MOD, scale: 90_000, epoch: 0 };
        } else if raw_diff > TS_33_HALF {
            delta = RationalTime { ticks: raw_diff - TS_33_MOD, scale: 90_000, epoch: 0 };
        }
    }
    if u128::from(delta.ticks.unsigned_abs()) * 4 > u128::from(delta.scale) {
        return Ok([zero, zero]);
    }
    Ok(if delta.ticks < 0 {
        [RationalTime { ticks: -delta.ticks, ..delta }, zero]
    } else { [zero, delta] })
}

pub(crate) fn trim_to_first_idr(demuxed: &mut crate::ts::DemuxedTs) {
    let Some(video) = demuxed.video.as_mut() else { return; };
    if video.samples.first().is_some_and(|s| s.independent) { return; }
    let Some(idr_idx) = video.samples.iter().position(|s| s.independent) else { return; };
    video.samples.drain(..idr_idx);
    for (idx, sample) in video.samples.iter_mut().enumerate() {
        sample.ordinal = idx as u32;
    }
    if let Some(min_pts) = video.samples.iter().map(|s| s.pts).min() {
        video.anchor.ticks = min_pts;
        if let Some(audio) = demuxed.audio.as_mut() {
            if video.init.timescale > 0 && audio.init.timescale > 0 {
                let cutoff = (i128::from(min_pts) * i128::from(audio.init.timescale)
                    / i128::from(video.init.timescale)) as i64;
                if let Some(first_a) = audio.samples.iter().position(|s| s.pts.saturating_add(s.duration) > cutoff) {
                    if first_a > 0 {
                        audio.samples.drain(..first_a);
                        for (idx, sample) in audio.samples.iter_mut().enumerate() {
                            sample.ordinal = idx as u32;
                        }
                        if let Some(min_a) = audio.samples.iter().map(|s| s.pts).min() {
                            audio.anchor.ticks = min_a;
                        }
                    }
                }
            }
        }
    }
}

fn publish_muxed_demuxed(
    g: &mut ledger::Ledger,
    i: usize,
    id: u64,
    mut demuxed: crate::ts::DemuxedTs,
    revision: u64,
    tail_origin: Option<(RationalTime, RationalTime, RationalTime)>,
) -> Result<RationalTime, CoreError> {
        let row = state(g, i)?.playlists.iter().find(|(k, _)| *k == MediaKind::Video)
            .ok_or(CoreError::InvalidIdentity)?.1.clone();
        let is_boundary = {
            let m = state(g, i)?;
            tail_origin.is_none() && (m.recovery.as_ref().is_some_and(|r| r.skipped_ts)
                || m.units.iter().rev().find(|u| u.init.kind == MediaKind::Video)
                    .is_some_and(|u| u.binding.dsn != row.discontinuity))
        };
        if is_boundary {
            trim_to_first_idr(&mut demuxed);
            let m = state(g, i)?;
            if !recovery::abr::discontinuity_usable(m, &demuxed) {
                let format_compatible = demuxed.video.as_ref().is_none_or(|v| {
                    m.inits.iter().any(|old| old.kind == MediaKind::Video && old.codec == v.init.codec)
                }) && demuxed.audio.as_ref().is_none_or(|a| {
                    m.inits.iter().any(|old| old.kind == MediaKind::Audio && old.codec == a.init.codec
                        && old.sample_rate == a.init.sample_rate && old.channels == a.init.channels)
                });
                let can_skip = !row.end_list
                    && !m.units.is_empty()
                    && format_compatible
                    && m.recovery.as_ref().is_some_and(|r| !r.skipped_ts);
                if can_skip {
                    if let Some(source) = state_mut(g, i)?.recovery.as_mut() {
                        source.skipped_ts = true;
                    }
                    return Ok(row.programme_date_time);
                }
                return Err(CoreError::InvalidTime);
            }
        }
        let offsets = match (tail_origin, &demuxed.video, &demuxed.audio) {
            (Some((_, v, a)), _, _) => mux_offsets(v, a)?,
            (None, Some(vt), Some(at)) => {
                let v = vt.anchor;
                let a = at.anchor;
                match state(g, i)?.paired_edits {
                    Some([ve, ae]) => {
                        let delta = crate::time::subtract(map_programme(a, ae)?, map_programme(v, ve)?)?;
                        let zero = RationalTime { ticks: 0, scale: 1, epoch: 0 };
                        if delta.ticks < 0 { [crate::time::subtract(zero, delta)?, zero] } else { [zero, delta] }
                    }
                    None => mux_offsets(v, a)?,
                }
            }
            (None, Some(_), None) | (None, None, Some(_)) => [RationalTime { ticks: 0, scale: 1, epoch: 0 }; 2],
            (None, None, None) => return Err(CoreError::Unsupported),
        };
        let offset = |kind| offsets[if kind == MediaKind::Video { 0 } else { 1 }];
        let source_key = g.scope(i).key.clone();
        // Compare each prior end against the corresponding new track start.
        // Using the later end for both tracks would compound the delay on every segment.
        let effective_programme = {
            let m = state(g, i)?;
            let mut floor: Option<RationalTime> = None;
            let mut bump = |candidate: RationalTime| {
                if floor.is_none_or(|f| crate::time::compare_time(candidate, f).unwrap_or(0) > 0) {
                    floor = Some(candidate);
                }
            };
            for u in &m.units {
                if let Some(max_end) = u.parsed.samples.iter().filter_map(|s| s.pts.checked_add(s.duration)).max() {
                    let raw = RationalTime { ticks: max_end, scale: u.init.timescale, epoch: 0 };
                    if let Ok(delta) = crate::time::subtract(raw, u.parsed.anchor) {
                        if let Ok(end_prog) = crate::time::map_programme(u.programme, delta) {
                            bump(crate::time::subtract(end_prog, offset(u.init.kind))?);
                        }
                    }
                }
            }
            if let Some(mapping) = m.startup.mapping.as_ref() {
                // After a slow live segment is abandoned, the render clock
                // may already be past the end of the previously published pair.
                // Both TS tracks move together. Source timestamps are untouched.
                if tail_origin.is_none() {
                    if let Some(recovery_floor) = recovery::skipped_ts_floor(m, mapping, clock_now_ns())? {
                        bump(recovery_floor);
                    }
                }
                for kind in [MediaKind::Video, MediaKind::Audio] {
                    if let Some((_, cov_end)) = startup::output_coverage(m, kind) {
                        if let Ok(end_prog) = crate::time::map_programme(mapping.origin_programme, cov_end) {
                            bump(crate::time::subtract(end_prog, offset(kind))?);
                        }
                    }
                }
            }
            match floor {
                Some(f) if crate::time::compare_time(row.programme_date_time, f).unwrap_or(0) < 0 => f,
                _ => row.programme_date_time,
            }
        };

        // Validate the entire delivery before acquiring any lease or issuing
        // token IDs. A full audio queue must not leave half a pair published.
        let m = state(g, i)?;
        let scope = g.scope(i);
        let mut track_count = 0;
        let mut token_count = 0;
        let mut storage = 0u64;
        let mut queued = 0u64;
        let mut plans = Vec::with_capacity(2);
        for track in [demuxed.video, demuxed.audio].into_iter().flatten() {
            let cap = track.payload.len() as u64;
            if cap == 0 || cap > scope.limits.resource_bytes { return Err(CoreError::Budget); }
            storage = storage.checked_add(cap).ok_or(CoreError::Overflow)?;
            let total = track.samples.iter().try_fold(0u64, |a, s| a.checked_add(s.length).ok_or(CoreError::Overflow))?;
            queued = queued.checked_add(total).ok_or(CoreError::Overflow)?;
            track_count += 1usize;
            token_count += track.samples.len();
            let base_time = if let Some((base_prog, v_anchor, a_anchor)) = tail_origin {
                let ref_anchor = if track.init.kind == MediaKind::Video { v_anchor } else { a_anchor };
                map_programme(base_prog, crate::time::subtract(track.anchor, ref_anchor)?)?
            } else {
                effective_programme
            };
            let programme = map_programme(base_time, offset(track.init.kind))?;
            plans.push((track, cap, total, programme));
        }
        if queued > m.queue_limit().saturating_sub(m.queued_bytes)
            || token_count > m.tokens.capacity().min(8192).saturating_sub(m.tokens.len())
            || storage > scope.limits.storage_bytes.saturating_sub(scope.bytes)
            || storage > ledger::STORAGE_LIMIT.saturating_sub(g.bytes)
            || scope.leases + track_count as u32 > ledger::LEASE_CAPACITY
        { return Err(CoreError::Budget); }
        m.next_id.checked_add((track_count + token_count) as u64).ok_or(CoreError::Overflow)?;
        g.check_metadata(i, track_count as u32, track_count as u32)?;
        let before_pair = m.units.last().map(|u| u.id);
        // Short HLS segments may legitimately need more than the initial six slots.
        state_mut(g, i)?.units.try_reserve_exact(track_count).map_err(|_| CoreError::Allocation)?;
        for (track, cap, total, track_programme) in plans {
            let lease = publish_payload(g, i, id, track.payload)?;
            let m = state_mut(g, i)?;
            let unit_id = m.next()?;
            let existing_idx = m.inits.iter().position(|existing| existing.kind == track.init.kind);
            let effective_init = match existing_idx {
                Some(idx) if m.inits[idx].configuration_digest == track.init.configuration_digest
                    && m.inits[idx].digest == track.init.digest => m.inits[idx].clone(),
                Some(idx) => {
                    // Mid-stream format/resolution change (e.g. FAST ad splice): update init and notify renderer.
                    m.inits[idx] = track.init.clone();
                    if let Some(source) = m.recovery.as_mut() {
                        source.format_changed = true;
                        if source.phase == MediaRecoveryPhase::Running {
                            source.abr_boundary = before_pair;
                        }
                    }
                    track.init.clone()
                }
                None => {
                    m.inits.push(track.init.clone());
                    track.init.clone()
                }
            };
            for s in &track.samples {
                let token_id = m.next()?;
                m.tokens.push(Token {
                    id: token_id, unit: unit_id, ordinal: s.ordinal,
                    state: TokenState::Queued, lease: None, bytes: s.length,
                    native_context_bytes: 0, output_bits: 0,
                });
            }
            let track_id_128 = Id128 { hi: 0x5453545241434b00, lo: u64::from(effective_init.track_id) };
            let binding = UnitBinding {
                source: source_key.source.clone(),
                generation: source_key.source_generation,
                track: track_id_128,
                playlist: Id128 { hi: 0x5453504c00000001, lo: 1 },
                playlist_revision: revision,
                msn: row.sequence,
                dsn: row.discontinuity,
                resource: Id128 { hi: 0x5453554e49540000, lo: unit_id },
                byte_origin: 0,
                byte_count: cap,
                init_digest: effective_init.digest.clone(),
                config_digest: effective_init.configuration_digest.clone(),
            };
            let parsed_unit = crate::fmp4::ParsedUnit {
                samples: track.samples,
                fragments: 1,
                anchor: track.anchor,
                index: track.anchor,
            };
            m.schedule_revision.get_or_insert(revision);
            m.queued_bytes += total;
            m.units.push(Unit {
                id: unit_id, binding, init: effective_init, parsed: parsed_unit,
                lease, programme: track_programme,
                source_programme_time: row.source_programme_time,
                programme_time_origin: row.programme_time_origin,
            });
            m.reaccount();
        }
        if tail_origin.is_none() && effective_programme != row.programme_date_time {
            let m = state_mut(g, i)?;
            if let Some(slot) = m.playlists.iter_mut().find(|(k, _)| *k == MediaKind::Video) {
                slot.1.programme_date_time = effective_programme;
            }
            if let Some(source) = m.recovery.as_mut() {
                for slot in source.old_rows.iter_mut().chain(source.candidate_rows.iter_mut()).flatten() {
                    if slot.sequence == row.sequence {
                        slot.programme_date_time = effective_programme;
                    }
                }
            }
        }
        if let Some(source) = state_mut(g, i)?.recovery.as_mut() {
            source.skipped_ts = false;
        }
        Ok(effective_programme)
}

fn publish_single_ts_track(
    g: &mut ledger::Ledger,
    i: usize,
    id: u64,
    track: crate::ts::DemuxedTrack,
    kind: MediaKind,
    revision: u64,
) -> Result<(), CoreError> {
    if track.init.kind != kind || track.samples.is_empty() {
        return Err(CoreError::Unsupported);
    }
    let row = state(g, i)?.playlists.iter().find(|(k, _)| *k == kind)
        .ok_or(CoreError::InvalidIdentity)?.1.clone();
    let source_key = g.scope(i).key.clone();
    let cap = track.payload.len() as u64;
    let total: u64 = track.samples.iter()
        .try_fold(0u64, |a, s| a.checked_add(s.length).ok_or(CoreError::Overflow))?;
    let track_programme = {
        let m = state(g, i)?;
        if total > m.queue_limit().saturating_sub(m.queued_bytes)
            || track.samples.len() > 8192 - m.tokens.len()
            || m.tokens.len() + track.samples.len() > m.tokens.capacity()
            || m.units.len() >= m.units.capacity()
        {
            return Err(CoreError::Budget);
        }
        m.next_id.checked_add(track.samples.len() as u64 + 1).ok_or(CoreError::Overflow)?;
        if let Some(prev) = m.units.iter().rev().find(|u| u.init.kind == kind) {
            let prev_end_pts = prev.parsed.samples.iter()
                .filter_map(|s| s.pts.checked_add(s.duration)).max();
            let prev_tail = prev_end_pts.and_then(|end| {
                let raw = RationalTime { ticks: end, scale: prev.init.timescale, epoch: 0 };
                let delta = crate::time::subtract(raw, prev.parsed.anchor).ok()?;
                crate::time::map_programme(prev.programme, delta).ok()
            });
            if let Some(tail) = prev_tail {
                if prev.binding.dsn != row.discontinuity {
                    tail
                } else if prev.init.timescale == crate::ts::TS_TIMESCALE
                    && track.init.timescale == crate::ts::TS_TIMESCALE
                    && prev_end_pts.is_some_and(|end| {
                        crate::ts::unwrap_ts_33_diff(track.anchor.ticks, end).unsigned_abs() <= 27_000
                    })
                {
                    tail
                } else {
                    row.programme_date_time
                }
            } else {
                row.programme_date_time
            }
        } else if kind == MediaKind::Audio {
            // Align split audio TS to the initial video TS on the shared 90 kHz clock when available.
            if let Some(video) = m.units.iter().find(|u| u.init.kind == MediaKind::Video) {
                if video.init.timescale == crate::ts::TS_TIMESCALE
                    && track.init.timescale == crate::ts::TS_TIMESCALE
                {
                    let delta_ticks = crate::ts::unwrap_ts_33_diff(track.anchor.ticks, video.parsed.anchor.ticks);
                    if delta_ticks.unsigned_abs() <= 2 * u64::from(crate::ts::TS_TIMESCALE) {
                        let delta = RationalTime { ticks: delta_ticks, scale: crate::ts::TS_TIMESCALE, epoch: 0 };
                        crate::time::map_programme(video.programme, delta).unwrap_or(row.programme_date_time)
                    } else {
                        row.programme_date_time
                    }
                } else {
                    row.programme_date_time
                }
            } else {
                row.programme_date_time
            }
        } else {
            row.programme_date_time
        }
    };
    let lease = publish_payload(g, i, id, track.payload)?;
    let before_unit = state(g, i)?.units.last().map(|u| u.id);
    let m = state_mut(g, i)?;
    let unit_id = m.next()?;
    let existing_idx = m.inits.iter().position(|existing| existing.kind == track.init.kind);
    let effective_init = match existing_idx {
        Some(idx) if m.inits[idx].configuration_digest == track.init.configuration_digest
            && m.inits[idx].digest == track.init.digest => m.inits[idx].clone(),
        Some(idx) => {
            m.inits[idx] = track.init.clone();
            if let Some(source) = m.recovery.as_mut() {
                source.format_changed = true;
                if source.phase == MediaRecoveryPhase::Running {
                    source.abr_boundary = before_unit;
                }
            }
            track.init.clone()
        }
        None => {
            m.inits.push(track.init.clone());
            track.init.clone()
        }
    };
    for s in &track.samples {
        let token_id = m.next()?;
        m.tokens.push(Token {
            id: token_id, unit: unit_id, ordinal: s.ordinal,
            state: TokenState::Queued, lease: None, bytes: s.length,
            native_context_bytes: 0, output_bits: 0,
        });
    }
    let n = if kind == MediaKind::Video { 1u64 } else { 2u64 };
    let binding = UnitBinding {
        source: source_key.source,
        generation: source_key.source_generation,
        track: Id128 { hi: 1, lo: n },
        playlist: Id128 { hi: 2, lo: n },
        playlist_revision: revision,
        msn: row.sequence,
        dsn: row.discontinuity,
        resource: Id128 { hi: revision, lo: unit_id },
        byte_origin: 0,
        byte_count: cap,
        init_digest: effective_init.digest.clone(),
        config_digest: effective_init.configuration_digest.clone(),
    };
    let parsed_unit = crate::fmp4::ParsedUnit {
        samples: track.samples,
        fragments: 1,
        anchor: track.anchor,
        index: track.anchor,
    };
    m.schedule_revision.get_or_insert(revision);
    m.queued_bytes += total;
    m.units.push(Unit {
        id: unit_id, binding, init: effective_init, parsed: parsed_unit,
        lease, programme: track_programme,
        source_programme_time: row.source_programme_time,
        programme_time_origin: row.programme_time_origin,
    });
    m.reaccount();
    Ok(())
}

pub(crate) fn sample(id: u64, unit: u64, ordinal: u32, now: u64) -> Result<ParsedSample, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; g.gate(i, now)?;
    state(&g, i)?.units.iter().find(|u| u.id == unit).and_then(|u| u.parsed.samples.get(ordinal as usize)).cloned().ok_or(CoreError::InvalidIdentity)
}
pub(crate) fn supply(id: u64, key: ScopeKey, revision: u64, video: u32, audio: u32, now: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; g.gate(i, now)?;
    if key != g.scope(i).key { return Err(CoreError::ForeignScope); }
    let cap = g.scope(i).limits.max_commands;
    let m = state_mut(&mut g, i)?;
    if revision <= m.supply_revision || video > cap || audio > cap { return Err(CoreError::InvalidState); }
    m.supply_revision = revision;
    m.video_slots = video;
    m.audio_slots = audio;
    Ok(())
}
pub(crate) fn reserve(id: u64, kind: MediaKind, now: u64) -> Result<Option<MediaPacket>, CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; g.gate(i, now)?;
    let m = state(&g, i)?;
    let slots = if kind == MediaKind::Video { m.video_slots } else { m.audio_slots };
    let held = m.tokens.iter().filter(|t| matches!(t.state, TokenState::Reserved | TokenState::Accepted) && m.units.iter().any(|u| u.id == t.unit && u.init.kind == kind)).count();
    if held >= slots as usize { return Ok(None); }
    let Some(t) = m.tokens.iter().find(|t| t.state == TokenState::Queued && m.units.iter().any(|u| u.id == t.unit && u.init.kind == kind && m.recovery.as_ref().is_none_or(|r| u.binding.playlist_revision < r.source_revision || r.source_revision == 1 || r.installed || (r.phase == MediaRecoveryPhase::Running && u.binding.playlist_revision == r.source_revision)))) else { return Ok(None); };
    if m.recovery.as_ref().and_then(|source| source.abr_boundary).is_some_and(|last| t.unit > last) {
        return Ok(None);
    }
    let token = t.id;
    let u = m.units.iter().find(|u| u.id == t.unit).ok_or(CoreError::InvalidState)?;
    let s = &u.parsed.samples[t.ordinal as usize];
    let (backing, _, _) = g.handles.lease(u.lease)?;
    let binding = SampleBinding { unit: u.binding.clone(), ordinal: s.ordinal,
        dts: RationalTime { ticks: s.dts, scale: u.init.timescale, epoch: 0 },
        pts: RationalTime { ticks: s.pts, scale: u.init.timescale, epoch: 0 },
        duration: RationalTime { ticks: s.duration, scale: u.init.timescale, epoch: 0 }, resource_offset: s.offset, payload_length: s.length };
    let minus_anchor = RationalTime { ticks: -u.parsed.anchor.ticks, ..u.parsed.anchor };
    let programme = map_programme(map_programme(binding.pts, minus_anchor)?, u.programme)?;
    let independent = s.independent;
    let offset = s.offset as usize;
    let length = s.length as usize;
    let lease = resource::insert_lease(&mut g, i, backing, offset, length)?;
    let m = state_mut(&mut g, i)?;
    let t = m.tokens.iter_mut().find(|t| t.id == token).ok_or(CoreError::InvalidState)?;
    t.state = TokenState::Reserved; t.lease = Some(lease);
    Ok(Some(MediaPacket { token, schedule_revision: binding.unit.playlist_revision, binding, programme_pts: programme, independent, lease }))
}
/// Read due compressed audio without taking a decoder slot or changing token state.
// A reader may request extra lookahead, independently of startup delay.
// Only an active preview_audio call creates demand; normal fetch caps still apply.
pub(crate) fn recognition_window(scope: u64, millis: u32) -> Result<(), CoreError> {
    if !(1_000..=10_000).contains(&millis) { return Err(CoreError::InvalidState); }
    let mut g = ledger::lock(false)?;
    let i = g.scope_from_handle(scope)?;
    if g.scope(i).revoked || !g.scope(i).media_session() { return Err(CoreError::InvalidState); }
    let m = state_mut(&mut g, i)?;
    if m.recovery.is_some() || m.startup.mapping.is_some() { return Err(CoreError::InvalidState); }
    m.recognition_window_ms = Some(millis);
    Ok(())
}

pub(crate) fn preview_audio(
    id: u64, binding: MediaRendererBinding, revision: u64, after: u64,
    clock: RationalTime, now: u64,
) -> Result<Vec<MediaAudioPreview>, CoreError> {
    const MAX_PACKETS: usize = 32;
    const MAX_BYTES: usize = 128 * 1024;
    let clock = crate::time::native_time(clock)?;
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?;
    g.gate(i, now)?;
    let m = state(&g, i)?;
    let Some(mapping) = &m.startup.mapping else { return Ok(vec![]); };
    if mapping.binding != binding { return Err(CoreError::StaleAck); }
    let source = m.recovery.as_ref().ok_or(CoreError::InvalidState)?;
    if revision != source.source_revision { return Err(CoreError::StaleAck); }
    if source.phase != MediaRecoveryPhase::Running { return Ok(vec![]); }

    let mut clock = clock;
    // An initial tfdt can be hours away from the not-yet-running native
    // clock. Bootstrap from the first audio sample, without a video receipt.
    if !startup::applied(m) {
        if let Some(first) = m.units.iter().find(|u| u.init.kind == MediaKind::Audio && u.binding.playlist_revision == revision) {
            let start = crate::time::subtract(first.programme, mapping.origin_programme)?;
            if compare_time(clock, start)? < 0 { clock = start; }
        }
    }
    let horizon = map_programme(clock, startup::preview_window(m))?;
    let target = map_programme(mapping.origin_programme, horizon)?;
    state_mut(&mut g, i)?.preview_target = Some((revision, target, now.saturating_add(2_000_000_000)));
    let m = state(&g, i)?;
    let mapping = m.startup.mapping.as_ref().ok_or(CoreError::InvalidState)?;

    let mut result = Vec::new();
    let mut budget = MAX_BYTES;
    // Pass through the selected audio track without reinterpreting its codec.
    // The host matches the format digest before decoding the borrowed copy.
    for unit in m.units.iter().chain(m.staged_continuous_track.iter()).filter(|u| u.init.kind == MediaKind::Audio
        && u.binding.playlist_revision == revision && u.lease != 0)
    {
        let staged = m.staged_continuous_track.as_ref().is_some_and(|u| u.id == unit.id);
        let published = m.tokens.iter().filter(|t| t.unit == unit.id).map(|t| (t.id, t.ordinal));
        let early = unit.parsed.samples.iter().take(if staged { usize::MAX } else { 0 })
            .map(|sample| (unit.id + 1 + u64::from(sample.ordinal), sample.ordinal));
        for (token, ordinal) in published.chain(early).filter(|(id, _)| *id > after) {
            let sample = &unit.parsed.samples[ordinal as usize];
            let (pts, _, duration) = startup::project_sample(unit, sample, mapping)?;
            let end = map_programme(pts, duration)?;
            if compare_time(end, clock)? <= 0 { continue; }
            if compare_time(pts, horizon)? >= 0 || result.len() == MAX_PACKETS {
                return Ok(result);
            }
            let offset = usize::try_from(sample.offset).map_err(|_| CoreError::Extent)?;
            let length = usize::try_from(sample.length).map_err(|_| CoreError::Extent)?;
            if length == 0 || length > MAX_BYTES { return Err(CoreError::Extent); }
            if length > budget { return Ok(result); }
            let (backing, base, extent) = g.handles.lease(unit.lease)?;
            if offset > extent || length > extent - offset { return Err(CoreError::Extent); }
            let bytes = backing.bytes.lock().map_err(|_| CoreError::Poisoned)?;
            let data = bytes.data.as_ref().ok_or(CoreError::InvalidHandle)?.bytes(bytes.count);
            let start = base.checked_add(offset).ok_or(CoreError::Extent)?;
            let stop = start.checked_add(length).ok_or(CoreError::Extent)?;
            let payload = data.get(start..stop).ok_or(CoreError::Extent)?.to_vec();
            result.push(MediaAudioPreview { token, pts, duration,
                configuration_digest: unit.init.configuration_digest.clone(), payload });
            budget -= length;
        }
    }
    Ok(result)
}

pub(crate) fn accept(id: u64, key: ScopeKey, token: u64, now: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let i = g.index(id)?; g.gate(i, now)?;
    if key != g.scope(i).key { return Err(CoreError::ForeignScope); }
    let t = state(&g, i)?.tokens.iter().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
    if t.state == TokenState::Accepted { return Ok(()); }
    if t.state != TokenState::Reserved { return Err(CoreError::InvalidState); }
    if t.lease.is_none_or(|l| !g.handles.is_live(l)) { return Err(CoreError::InvalidHandle); }
    let t = state_mut(&mut g, i)?.tokens.iter_mut().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
    t.state = TokenState::Accepted;
    let bytes = t.bytes;
    state_mut(&mut g, i)?.queued_bytes -= bytes;
    Ok(())
}
fn return_token(
    g: &mut ledger::Ledger, i: usize, key: &ScopeKey, token: u64, successful_native_return: bool,
) -> Result<(), CoreError> {
    if key != &g.scope(i).key { return Err(CoreError::ForeignScope); }
    let m = state(g, i)?;
    let t = m.tokens.iter().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
    if t.lease.is_none() || t.lease.is_some_and(|l| g.handles.is_live(l)) || t.native_context_bytes != 0 {
        return Err(CoreError::InvalidState);
    }
    let revoked = g.scope(i).revoked;
    let retry = !revoked && t.state == TokenState::Reserved;
    let retain_fact = !revoked && t.state == TokenState::Accepted && m.startup.mapping.is_some();
    let late_member = (revoked && successful_native_return && t.state == TokenState::Accepted)
        .then_some((t.unit, t.ordinal));
    let m = state_mut(g, i)?;
    // Only the token being removed below may credit a frozen target.
    if let (Some((unit, ordinal)), Some(receipt)) = (late_member, m.stopped_members.as_mut()) {
        for (index, target) in receipt.targets.iter().enumerate() {
            if let Some(target) = target {
                let returned = &mut receipt.returned_members[index];
                if target.unit_id == unit && ordinal < target.expected_members && *returned < target.expected_members {
                    *returned += 1;
                    break;
                }
            }
        }
    }
    if retry {
        let t = m.tokens.iter_mut().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
        t.state = TokenState::Queued; t.lease = None;
    } else if retain_fact {
        let t = m.tokens.iter_mut().find(|t| t.id == token).ok_or(CoreError::StaleAck)?;
        t.state = TokenState::Returned; t.lease = None;
    } else {
        let bytes = m.tokens.iter().find(|t| t.id == token && t.state == TokenState::Reserved).map(|t| t.bytes).unwrap_or(0);
        m.queued_bytes -= bytes;
        m.tokens.retain(|t| t.id != token);
    }
    m.reaccount();
    Ok(())
}
pub(crate) fn returned(id: u64, key: ScopeKey, token: u64) -> Result<(), CoreError> {
    let retired = {
        let mut g = ledger::lock(true)?;
        let i = g.index(id)?;
        g.reconcile_poison(i);
        g.scope_mut(i).expire(clock_now_ns());
        return_token(&mut g, i, &key, token, true)?;
        recovery::retire_initial_pair(&mut g, i)
    };
    drop(retired);
    cleanup(id)
}
pub(crate) fn stop(id: u64, error: Option<CoreError>) -> Result<(), CoreError> {
    {
        let mut g = ledger::lock(true)?;
        let i = g.index(id)?;
        let s = g.scope_mut(i);
        s.revoke(error);
    }
    cleanup(id)
}
fn cleanup(id: u64) -> Result<(), CoreError> {
    let leases = {
        let mut g = ledger::lock(true)?;
        let i = g.index(id)?;
        if !g.scope(i).revoked { return Ok(()); }
        let Some(m) = g.scope_mut(i).media.as_mut() else { return Ok(()); };
        m.revoke();
        if m.parsing != 0 { return Ok(()); }
        let mut leases = m.units.iter().filter_map(|u| (u.lease != 0).then_some(u.lease)).collect::<Vec<_>>();
        if let Some(staged) = m.staged_continuous_track.take() { leases.push(staged.lease); }
        m.units = vec![]; m.inits = vec![]; m.pending_pair = None; m.playlists = vec![]; m.selected = None; m.pending_key = None; m.cached_key = None;
        if m.tokens.is_empty() { m.tokens = vec![]; }
        if m.fetches.is_empty() {
            m.fetches = vec![];
            if m.parsing_request.is_none() { m.body_requests = vec![]; }
        }
        // Fetch entries remain until actual terminal completion, even after Stop.
        m.reaccount();
        leases
    };
    for lease in leases { resource::release(lease, true, None)?; }
    Ok(())
}
pub(crate) fn terminal(id: u64, value: NativeMediaTerminal) -> Result<(), CoreError> {
    {
        let mut g = ledger::lock(true)?;
        let i = g.index(id)?;
        if value.key != g.scope(i).key { return Err(CoreError::ForeignScope); }
        if !g.scope(i).revoked { return Err(CoreError::InvalidState); }
        let m = state_mut(&mut g, i)?;
        if let Some(prior) = &m.native {
            return if prior == &value { Ok(()) } else { Err(CoreError::AckConflict) };
        }
        if !m.recovery.as_ref().is_none_or(|r| r.effects_returned()) { return Err(CoreError::InvalidState); }
        if value.work_joined && value.io_tasks == 0 {
            m.fetches = vec![]; m.body_requests = vec![];
            if let Some(r) = &mut m.recovery { r.returned(); }
        }
        let detached = value.host_detached;
        m.native = Some(value);
        g.scope_mut(i).host_detached = detached;
    }
    cleanup(id)

}
pub(crate) fn snapshot(id: u64) -> Result<MediaSnapshot, CoreError> {
    let mut g = ledger::lock(true)?;
    let i = g.index(id)?;
    g.scope_mut(i).expire(clock_now_ns());
    let s = g.scope(i);
    let m = state(&g, i)?;
    Ok(MediaSnapshot { key: s.key.clone(), revoked: s.revoked,
        queued: m.tokens.iter().filter(|t| t.state == TokenState::Queued).count() as u32,
        reserved: m.tokens.iter().filter(|t| t.state == TokenState::Reserved).count() as u32,
        accepted: m.tokens.iter().filter(|t| t.state == TokenState::Accepted).count() as u32,
        queued_bytes: m.queued_bytes, dynamic_metadata_bytes: m.metadata, parsing: m.parsing,
        active_fetches: m.fetches.len() as u32, logical_done: s.revoked && s.pending.iter().all(|p| p.ack.is_some()) && m.logical(),
        physical_returned: s.revoked && m.physical() && s.snapshot().physical_returned,
        native_terminal: m.native.clone(), first_error: s.cause })
}


pub(crate) fn reconcile(id: u64) -> Result<(), CoreError> {
    {
        let mut g = ledger::lock(true)?;
        let i = match g.index(id) { Ok(i) => i, Err(CoreError::InvalidHandle) => return Ok(()), Err(e) => return Err(e) };
        g.reconcile_poison(i);
        g.scope_mut(i).expire(clock_now_ns());
    }
    cleanup(id)
}
pub(crate) fn call<T>(id: u64, f: impl FnOnce() -> Result<T, CoreError>) -> Result<T, CoreError> {
    reconcile(id)?;
    let result = f();
    let cleanup = reconcile(id);
    match result { Err(e) => Err(e), Ok(v) => { cleanup?; Ok(v) } }
}
pub(crate) fn reconcile_all() -> Result<(), CoreError> {
    let ids = {
        let g = ledger::lock(true)?;
        let mut ids = [None; ledger::SCOPE_CAPACITY];
        for (at, s) in g.scopes.iter().flatten().enumerate() { ids[at] = Some(s.id); }
        ids
    };
    for id in ids.into_iter().flatten() { reconcile(id)?; }
    ledger::lock(true)?.reap();
    Ok(())
}

/// Cleanup only. The host executor must retain the original key independently
/// of ContractScope ownership until its real IO/renderer terminal is available.
pub(crate) fn orphan_terminal(scope_handle: u64, terminal: NativeMediaTerminal) -> Result<(), CoreError> {
    boundary(|| {
        let id = {
            let g = ledger::lock(true)?;
            let s = g.scopes.iter().flatten().find(|s| s.key == terminal.key && s.handle == scope_handle).ok_or(CoreError::StaleAck)?;
            if s.owner_alive || s.media.is_none() { return Err(CoreError::InvalidState); }
            s.id
        };
        call(id, || self::terminal(id, terminal))?;
        ledger::lock(true)?.reap();
        Ok(())
    })
}

// A cohesive submodule of this same MediaState and Ledger, not a second controller.
#[path = "media_startup.rs"]
mod startup;
pub(crate) use startup::{request_live_preroll, bind_renderer, render_timing, record_output, prepare_startup, claim_startup, ack_startup, block_admit, block_finish};
pub(crate) use startup::translation_preroll;

#[path = "media_recovery.rs"]
mod recovery;
pub(crate) use recovery::{set_retry_start_rate, slow_video_recovery_rate, playback_history, abr_probe, final_drain, ts_retry, startup_ts_url, split_startup_plan,
    cached_ts_tail_deadline, note_cached_ts_tail, media_duration_ms, media_seek_ms, prepare_local, local_seekable};
pub(crate) use recovery::{begin_source, advance_media, open_body, open_body_with_disposition, finish_header_drain, complete_fetch, claim_effect, ack_effect, recovery_snapshot};

// Test-only composition of the production parse/publication boundary.
#[cfg(test)]
#[path = "../tests/support/m2_publication.rs"]
pub(crate) mod m2_publication_tests;

// Read-only snapshot. Project the same video sample onto both clocks while the
// ledger is locked. Do not retain packets, leases, or a second transport session.
pub(crate) fn subtitle_source(handle: u64) -> Result<String, CoreError> {
    let (tracks, revision, dsn, pts, scale, render) = {
        let g = ledger::lock(false)?;
        let i = g.scope_from_handle(handle)?;
        if g.scope(i).revoked { return Err(CoreError::Revoked); }
        let m = state(&g, i)?;
        let r = m.recovery.as_ref().ok_or(CoreError::InvalidState)?;
        let tracks = r.variants.get(r.variant_idx).and_then(|v| v.subtitle_group.clone())
            .ok_or(CoreError::Unsupported)?;
        let u = m.units.iter().find(|u| u.init.kind == MediaKind::Video
            && u.binding.playlist_revision == r.source_revision).ok_or(CoreError::StaleAck)?;
        let t = m.tokens.iter().find(|t| t.unit == u.id).ok_or(CoreError::StaleAck)?;
        let sample = u.parsed.samples.get(t.ordinal as usize).ok_or(CoreError::StaleAck)?;
        let render = startup::render_timing_for(m, t)?.pts;
        (tracks, r.source_revision, u.binding.dsn, sample.pts, u.init.timescale, render)
    };
    if scale == 0 || render.scale == 0 { return Err(CoreError::InvalidTime); }
    let anchor = (i128::from(pts)*90_000/i128::from(scale)).rem_euclid(1<<33);
    let micros = i128::from(render.ticks)*1_000_000/i128::from(render.scale);
    Ok(format!(r#"{{"tracks":{tracks},"revision":{revision},"epoch":{dsn},"anchor_us":{micros},"anchor_ticks":{anchor}}}"#))
}

pub(crate) fn audio_tracks(handle: u64) -> Result<String, CoreError> {
    let (tracks, selected) = {
        let g = ledger::lock(false)?;
        let i = g.scope_from_handle(handle)?;
        if g.scope(i).revoked { return Err(CoreError::Revoked); }
        let m = state(&g, i)?;
        let r = m.recovery.as_ref().ok_or(CoreError::InvalidState)?;
        let tracks = r.variants.get(r.variant_idx).and_then(|v| v.audio_group.clone())
            .ok_or(CoreError::Unsupported)?;
        let selected = m.selected.as_ref().map(|s| s.audio.clone()).unwrap_or_default();
        (tracks, selected)
    };
    let selected_json = serde_json::to_string(&selected).map_err(|_| CoreError::Unsupported)?;
    Ok(format!(r#"{{"tracks":{tracks},"selected":{selected_json}}}"#))
}

pub(crate) fn select_audio_track(handle: u64, index: usize) -> Result<(), CoreError> {
    let mut g = ledger::lock(true)?;
    let i = g.scope_from_handle(handle)?;
    if g.scope(i).revoked { return Err(CoreError::Revoked); }
    let m = state_mut(&mut g, i)?;
    let tracks_json = m.recovery.as_ref()
        .and_then(|r| r.variants.get(r.variant_idx))
        .and_then(|v| v.audio_group.clone())
        .ok_or(CoreError::Unsupported)?;
    let parsed: serde_json::Value = serde_json::from_str(&tracks_json).map_err(|_| CoreError::Unsupported)?;
    let entry = parsed.as_array().and_then(|arr| arr.get(index)).ok_or(CoreError::Extent)?;
    let url = entry.get("url").and_then(|u| u.as_str()).ok_or(CoreError::Unsupported)?;
    let target = if url.is_empty() {
        m.selected.as_ref().map(|s| s.video.clone()).ok_or(CoreError::InvalidState)?
    } else {
        url.to_string()
    };
    if let Some(selected) = m.selected.as_mut() {
        selected.audio = target.clone();
    } else {
        return Err(CoreError::InvalidState);
    }
    if let Some(r) = m.recovery.as_mut() {
        if let Some(v) = r.variants.get_mut(r.variant_idx) {
            v.selected.audio = target;
        }
        r.reset_audio_follow();
    }
    m.reaccount();
    Ok(())
}
