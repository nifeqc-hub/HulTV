use crate::ledger;
use crate::*;
use std::sync::Arc;
use std::sync::atomic::Ordering;

#[derive(uniffi::Object)]
pub struct ContractScope { id: u64, key: ScopeKey }
#[uniffi::export]
impl ContractScope {
    #[uniffi::constructor]
    pub fn new_media_session(authorization: MediaAuthorization, now_ns: u64, limits: ContractLimits,
                            control_major: u32, resource_major: u32, required_caps: u64) -> Result<Arc<Self>, CoreError> {
        boundary(|| {
            if control_major != 1 || resource_major != 1 { return Err(CoreError::WrongAbi); }
            if required_caps & !CAPS != 0 || required_caps & 0x200 == 0 { return Err(CoreError::MissingCapability); }
            if CANDIDATE.is_empty() { return Err(CoreError::InvalidIdentity); }
            let key = authorization.key.clone();
            let mut g = ledger::lock(false)?;
            let deadline = clock_now_ns().checked_add(30_000_000_000).ok_or(CoreError::Overflow)?;
            let id = g.new_scope(key.clone(), deadline, now_ns, limits)?;
            let i = g.index(id)?;
            g.scope_mut(i).lifetime = crate::state::ScopeLifetime::StopOwnedMedia;
            if let Err(error) = crate::media::activate_locked(&mut g, i, authorization, now_ns) {
                g.rollback_media_constructor(i)?;
                return Err(error);
            }
            Ok(Arc::new(Self { id, key }))
        })
    }
    #[uniffi::constructor]
    pub fn new(key: ScopeKey, deadline_ns: u64, now_ns: u64, limits: ContractLimits,
               control_major: u32, resource_major: u32, required_caps: u64) -> Result<Arc<Self>, CoreError> {
        boundary(|| {
            if control_major != 1 || resource_major != 1 { return Err(CoreError::WrongAbi); }
            if required_caps & !CAPS != 0 { return Err(CoreError::MissingCapability); }
            if CANDIDATE.is_empty() { return Err(CoreError::InvalidIdentity); }
            let id = ledger::lock(false)?.new_scope(key.clone(), deadline_ns, now_ns, limits)?;
            Ok(Arc::new(Self { id, key }))
        })
    }
    pub fn resource_scope_handle(&self) -> u64 {
        boundary(|| {
            let g = ledger::lock(false)?;
            Ok(g.scope(g.index(self.id)?).handle)
        }).unwrap_or(0)
    }
    pub fn advance(&self, event: ContractEvent, now_ns: u64) -> Result<AdvanceResult, CoreError> {
        boundary(|| crate::control::advance(self.id, event, now_ns))
    }
    pub fn snapshot(&self) -> ScopeSnapshot {
        let result = boundary(|| {
            crate::media::reconcile(self.id)?;
            let mut g = ledger::lock(true)?;
            g.reap();
            let index = g.index(self.id)?;
            g.reconcile_poison(index);
            g.scope_mut(index).expire(clock_now_ns());
            let mut snapshot = g.scope(index).snapshot();
            if POISONED.load(Ordering::Acquire) {
                snapshot.revoked = true;
                snapshot.logical_done = false;
                snapshot.physical_returned = false;
                snapshot.first_error = snapshot.first_error.or(Some(CoreError::Poisoned));
            }
            Ok(snapshot)
        });
        result.unwrap_or_else(|error| ScopeSnapshot {
            key: self.key.clone(), revoked: true, expired: false, host_detached: false,
            logical_done: false, physical_returned: false, pending_commands: 0,
            resource_handles: 0, lease_handles: 0, live_backings: 0, allocated_bytes: 0,
            peak_allocated_bytes: 0, backings_created: 0, backings_destroyed: 0,
            successful_host_returns: 0, freeblock_callbacks: 0, first_error: Some(error),
        })
    }
}
#[uniffi::export]
impl ContractScope {
    pub fn activate_media(&self, authorization: MediaAuthorization, now_ns: u64) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::activate(self.id, authorization, now_ns)))
    }
    pub fn plan_media_fetch(&self, kind: FetchKind, url: String, range_start: Option<u64>, range_length: Option<u64>, now_ns: u64) -> Result<FetchRequest, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::plan(self.id, kind, url, range_start, range_length, now_ns)))
    }
    pub fn authorize_media_redirect(&self, request_id: u64, url: String, redirects: u32, now_ns: u64) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::redirect(self.id, request_id, url, redirects, now_ns)))
    }
    pub fn parse_media_master(&self, buffer: u64, completion: HttpCompletion, now_ns: u64) -> Result<SelectedPlaylists, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::parse_master(self.id, buffer, completion, now_ns)))
    }
    pub fn parse_media_playlist(&self, buffer: u64, completion: HttpCompletion, now_ns: u64) -> Result<MediaPlaylist, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::parse_playlist(self.id, buffer, completion, now_ns)))
    }
    pub fn parse_media_initialization(&self, buffer: u64, completion: HttpCompletion, now_ns: u64) -> Result<MediaInitialization, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::parse_init(self.id, buffer, completion, now_ns)))
    }
    pub fn parse_media_unit(&self, buffer: u64, completion: HttpCompletion, binding: UnitBinding, now_ns: u64) -> Result<MediaUnitSummary, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::parse_unit(self.id, buffer, completion, binding, now_ns)))
    }
    pub fn media_sample(&self, unit_id: u64, ordinal: u32, now_ns: u64) -> Result<ParsedSample, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::sample(self.id, unit_id, ordinal, now_ns)))
    }
    /// Total physical slot capacity of this operation, not a second reservation.
    pub fn media_ingress_supply(&self, key: ScopeKey, revision: u64, video_slots: u32, audio_slots: u32, now_ns: u64) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::supply(self.id, key, revision, video_slots, audio_slots, now_ns)))
    }
    pub fn reserve_media_packet(&self, kind: MediaKind, now_ns: u64) -> Result<Option<MediaPacket>, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::reserve(self.id, kind, now_ns)))
    }
    /// Select the speech preroll before opening the source. This request never waits for ASR.
    pub fn request_media_live_preroll(&self, now_ns: u64) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::request_live_preroll(self.id, Some(4_000), now_ns)))
    }
    /// A delay holds the common playback clock. None opens a read-only calibration.
    pub fn request_media_audio_delay(&self, delay_ms: Option<u32>, now_ns: u64) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::request_live_preroll(self.id, delay_ms, now_ns)))
    }
    pub fn preview_media_audio(&self, binding: MediaRendererBinding, revision: u64, after: u64,
                              clock: RationalTime, now_ns: u64) -> Result<Vec<MediaAudioPreview>, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::preview_audio(self.id, binding, revision, after, clock, now_ns)))
    }
    pub fn accept_media_packet(&self, key: ScopeKey, token: u64, now_ns: u64) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::accept(self.id, key, token, now_ns)))
    }
    pub fn media_packet_returned(&self, key: ScopeKey, token: u64) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::returned(self.id, key, token)))
    }
    pub fn media_native_terminal(&self, terminal: NativeMediaTerminal) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::terminal(self.id, terminal)))
    }
    pub fn bind_media_renderer(&self, binding: MediaRendererBinding, now_ns: u64) -> Result<MediaRenderMapping, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::bind_renderer(self.id, binding, now_ns)))
    }
    pub fn media_render_timing(&self, key: ScopeKey, token: u64, now_ns: u64) -> Result<MediaRenderTiming, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::render_timing(self.id, key, token, now_ns)))
    }
    pub fn record_media_output(&self, fact: MediaOutputFact, now_ns: u64) -> Result<(), CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::record_output(self.id, fact, now_ns)))
    }
    pub fn prepare_media_startup(&self, binding: MediaRendererBinding, now_ns: u64) -> Result<Option<MediaStartupCommand>, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::prepare_startup(self.id, binding, now_ns)))
    }
    pub fn claim_media_startup(&self, command: MediaStartupCommand, now_ns: u64) -> Result<MediaStartupCommand, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::claim_startup(self.id, command, now_ns)))
    }
    pub fn ack_media_startup(&self, receipt: MediaStartupReceipt) -> Result<MediaStartupAck, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::ack_startup(self.id, receipt)))
    }
    pub fn begin_media_source(&self, master_url: String, now_ns: u64) -> Result<MediaAdvance, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::begin_source(self.id, master_url, now_ns)))
    }
    pub fn advance_media(&self, event: MediaControlEvent, now_ns: u64) -> Result<MediaAdvance, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::advance_media(self.id, event, now_ns)))
    }
    pub fn open_media_body(&self, response: MediaBodyResponse, now_ns: u64) -> Result<u64, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::open_body(self.id, response, now_ns)))
    }
    pub fn open_media_body_with_continuous_disposition(&self, response: MediaBodyResponse, now_ns: u64)
        -> Result<MediaBodyDisposition, CoreError>
    {
        boundary(|| crate::media::call(self.id, || crate::media::open_body_with_disposition(self.id, response, now_ns, true)))
    }
    pub fn finish_continuous_header_drain(&self, returned: ContinuousHeaderDrain, now_ns: u64)
        -> Result<(), CoreError>
    {
        boundary(|| crate::media::call(self.id, || crate::media::finish_header_drain(self.id, returned, now_ns)))
    }
    pub fn complete_media_fetch(&self, buffer: u64, completion: HttpCompletion, now_ns: u64) -> Result<MediaAdvance, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::complete_fetch(self.id, buffer, completion, now_ns)))
    }
    pub fn claim_media_effect(&self, command: MediaEffectCommand, fact: MediaPlatformFact, now_ns: u64) -> Result<MediaAdvance, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::claim_effect(self.id, command, fact, now_ns)))
    }
    pub fn ack_media_effect(&self, receipt: MediaEffectReceipt) -> Result<MediaStartupAck, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::ack_effect(self.id, receipt)))
    }
    pub fn media_recovery_snapshot(&self) -> Result<MediaRecoverySnapshot, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::recovery_snapshot(self.id)))
    }
    pub fn stop_media(&self, error: Option<CoreError>) -> Result<(), CoreError> {
        boundary(|| crate::media::stop(self.id, error))
    }
    pub fn media_snapshot(&self) -> Result<MediaSnapshot, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::snapshot(self.id)))
    }
    pub fn media_member_snapshot(&self) -> Result<MediaMemberSnapshot, CoreError> {
        boundary(|| crate::media::call(self.id, || crate::media::member_snapshot(self.id)))
    }
    pub fn media_member_returns_v1(&self) -> Result<MediaMemberReturnsV1, CoreError> {
        boundary(|| crate::media::member_returns_v1(self.id))
    }
}

impl Drop for ContractScope {
    fn drop(&mut self) {
        let _ = boundary(|| crate::media::stop(self.id, None));
        let _ = boundary(|| {
            let mut g = ledger::lock(true)?;
            let index = g.index(self.id)?;
            let handle = g.scope(index).handle;
            let _ = g.handles.remove(handle)?; // Scope entries contain no backing Arc.
            let s = g.scope_mut(index);
            s.owner_alive = false;
            s.revoked = true;
            if !s.pending.is_empty() || !s.host_detached { g.abandoned += 1; }
            g.reap(); // Orphan records stay until the last real backing/handle is returned.
            Ok(())
        });
    }
}
#[uniffi::export]
pub fn library_snapshot() -> LibrarySnapshot {
    boundary(|| {
        crate::media::reconcile_all()?;
        let mut value = ledger::lock(true)?.library_snapshot();
        value.poisoned = POISONED.load(Ordering::Acquire);
        Ok(value)
    }).unwrap_or_else(|_| LibrarySnapshot { poisoned: true, ..LibrarySnapshot::default() })
}
/// Validate the same master URL accepted by media fetch planning, without a scope.
#[uniffi::export]
pub fn validate_media_source_url(url: String) -> Result<(), CoreError> {
    boundary(|| crate::source::url(&url).map(|_| ()))
}

#[uniffi::export]
pub fn validate_sample(key: ScopeKey, sample: SampleBinding) -> Result<(), CoreError> {
    boundary(|| {
        key.validate()?;
        let u = &sample.unit;
        if key.source != u.source || key.source_generation != u.generation
            || u.track.is_zero() || u.playlist.is_zero() || u.resource.is_zero()
            || u.init_digest.len() != 32 || u.config_digest.len() != 32
            || u.msn < 0 || u.dsn < 0 { return Err(CoreError::InvalidIdentity); }
        u.byte_origin.checked_add(u.byte_count).ok_or(CoreError::Overflow)?;
        if u.byte_count == 0 || sample.payload_length == 0
            || sample.resource_offset > u.byte_count
            || sample.payload_length > u.byte_count - sample.resource_offset { return Err(CoreError::Extent); }
        normalize_time(sample.dts)?; normalize_time(sample.pts)?;
        let duration = normalize_time(sample.duration)?;
        if duration.ticks <= 0 || sample.dts.epoch != sample.pts.epoch
            || sample.dts.epoch != duration.epoch { return Err(CoreError::InvalidTime); }
        Ok(()) // No IDR, codec, source publication or parser qualification is inferred.
    })
}

/// Cleanup-only channel after the executor has dropped its ContractScope owner.
/// The executor retains the original ScopeKey until its actual terminal receipt.
#[uniffi::export]
pub fn media_orphan_terminal(scope_handle: u64, terminal: NativeMediaTerminal) -> Result<(), CoreError> {
    boundary(|| crate::media::orphan_terminal(scope_handle, terminal))
}
