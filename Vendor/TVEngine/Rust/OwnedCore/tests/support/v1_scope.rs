//! Shared QA scope construction/RAII for public integration and private lifecycle vectors.
//! This is a test fixture, never a product ledger, runner or native host.
use super::core_api::*;
use super::v1_expected::*;
pub use super::v1_oracle::read_inputs;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

pub const MIB: u64 = 1024 * 1024;
pub const MASTER_URL: &str = "https://v1.invalid/master.m3u8";
pub const MASTER: &[u8] = b"#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"audio.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=4000000,CODECS=\"avc1.64001f,mp4a.40.2\",AUDIO=\"a\"\nvideo.m3u8\n";
static CLEANUP_ERRORS: AtomicU32 = AtomicU32::new(0);

pub fn id(value: u64) -> Id128 { Id128 { hi: 0x5631, lo: value } }
pub fn time(ticks: i64, scale: u32) -> RationalTime { RationalTime { ticks, scale, epoch: 0 } }
pub fn hex(bytes: &[u8]) -> String { bytes.iter().map(|b| format!("{b:02x}")).collect() }
pub fn limits() -> ContractLimits {
    ContractLimits { storage_bytes: 24 * MIB, resource_bytes: 8 * MIB,
        metadata_bytes: 4 * MIB, max_commands: 4 }
}
pub fn idle() {
    let s = library_snapshot();
    assert!(!s.poisoned);
    assert_eq!((s.live_scopes, s.orphan_scopes, s.resource_handles,
        s.lease_handles, s.live_backings, s.allocated_bytes), (0, 0, 0, 0, 0, 0));
    assert_eq!(s.backings_created, s.backings_destroyed);
    assert!(s.metadata_reserved_bytes <= 4 * MIB);
    assert_eq!(CLEANUP_ERRORS.load(Ordering::SeqCst), 0);
}
pub fn cleanup_error(operation: &str, error: impl std::fmt::Debug) {
    CLEANUP_ERRORS.fetch_add(1, Ordering::SeqCst);
    eprintln!("V1_CLEANUP_ERROR operation={operation} error={error:?}");
}

// Caller-owned handles only. The production ledger remains the resource owner.
pub struct Fixture {
    pub scope: Arc<ContractScope>,
    pub key: ScopeKey,
    pub buffers: Vec<u64>,
    pub packets: Vec<(u64, Option<u64>)>,
    pub extra_leases: Vec<u64>,
    pub media_effects: Vec<MediaEffectCommand>,
    pub media: bool,
    pub terminal_sent: bool,
    pub cleaned: bool,
}
impl Fixture {
    pub fn new(number: u64, bounds: ContractLimits) -> Self {
        let now = clock_now_ns();
        let key = ScopeKey { source: id(number), source_generation: 1,
            request: id(number + 1000), host_generation: 1, clock_domain: clock_info().domain };
        let scope = ContractScope::new(key.clone(), now + 30_000_000_000, now,
            bounds, 1, 1, 0x7f).expect("V1 core-capable scope");
        Self { scope, key, buffers: vec![], packets: vec![], extra_leases: vec![],
            media_effects: vec![], media: false, terminal_sent: false, cleaned: false }
    }
    pub fn media_session(number: u64, bounds: ContractLimits) -> Self {
        let key = ScopeKey { source: id(number), source_generation: 1,
            request: id(number + 1000), host_generation: 1, clock_domain: clock_info().domain };
        let authorization = MediaAuthorization { key: key.clone(), reader: id(50), reader_generation: 1,
            profile: id(51), requires_video: true, requires_audio: true,
            pcm_analysis: false, translation: false, history_store: false };
        let scope = ContractScope::new_media_session(authorization, clock_now_ns(), bounds,
            1, 1, 0x3ff).expect("atomic stop-owned media session");
        Self { scope, key, buffers: vec![], packets: vec![], extra_leases: vec![],
            media_effects: vec![], media: true, terminal_sent: false, cleaned: false }
    }
    pub fn authorization(&self) -> MediaAuthorization {
        MediaAuthorization { key: self.key.clone(), reader: id(50), reader_generation: 1,
            profile: id(51), requires_video: true, requires_audio: true,
            pcm_analysis: false, translation: false, history_store: false }
    }
    pub fn activate(&mut self) {
        self.scope.activate_media(self.authorization(), clock_now_ns()).unwrap();
        self.media = true;
    }
    pub fn buffer(&mut self, bytes: &[u8], seal: bool) -> u64 {
        let mut handle = 0;
        assert_eq!(unsafe { tve_rust_buffer_create(1, self.scope.resource_scope_handle(),
            bytes.len() as u64, clock_now_ns(), &mut handle) }, 0);
        self.buffers.push(handle);
        assert_eq!(unsafe { tve_rust_buffer_append(1, handle, bytes.as_ptr(),
            bytes.len() as u64, clock_now_ns()) }, 0);
        if seal {
            assert_eq!(unsafe { tve_rust_buffer_seal(1, handle, bytes.len() as u64,
                clock_now_ns()) }, 0);
        }
        handle
    }
    pub fn fetch(&self, kind: FetchKind, url: &str) -> FetchRequest {
        self.scope.plan_media_fetch(kind, url.to_owned(), None, None, clock_now_ns()).unwrap()
    }
    pub fn completion(&self, request: &FetchRequest, bytes: usize) -> HttpCompletion {
        HttpCompletion { request_id: request.id, key: self.key.clone(),
            final_url: request.url.clone(), status: 200, content_length: Some(bytes as u64),
            content_range: None, actual_bytes: bytes as u64, task_returned: true, failed: false }
    }
    pub fn master(&mut self) -> SelectedPlaylists {
        let request = self.fetch(FetchKind::Master, MASTER_URL);
        let buffer = self.buffer(MASTER, true);
        let selected = self.scope.parse_media_master(buffer,
            self.completion(&request, MASTER.len()), clock_now_ns()).unwrap();
        assert_eq!(selected.video, "https://v1.invalid/video.m3u8");
        assert_eq!(selected.audio, "https://v1.invalid/audio.m3u8");
        selected
    }
    pub fn prepare(&mut self, unit: u32, assets: &BTreeMap<&str, Vec<u8>>)
        -> Vec<(MediaPlaylist, MediaInitialization)> {
        self.prepare_duration(unit, assets, "16")
    }
    pub fn prepare_duration(&mut self, unit: u32, assets: &BTreeMap<&str, Vec<u8>>, duration: &str)
        -> Vec<(MediaPlaylist, MediaInitialization)> {
        let pdt = if unit == 0 { "1970-01-01T00:00:00Z" } else { "1970-01-01T00:00:16Z" };
        let programme = time(i64::from(unit) * 16, 1);
        self.prepare_dates_duration(unit, assets, duration, [pdt, pdt], [programme, programme])
    }
    pub fn prepare_dates_duration(&mut self, unit: u32, assets: &BTreeMap<&str, Vec<u8>>,
        duration: &str, pdts: [&str; 2], programme: [RationalTime; 2])
        -> Vec<(MediaPlaylist, MediaInitialization)> {
        if !self.media { self.activate(); }
        let selected = self.master();
        let mut pair = vec![];
        for (index, (track, kind, url, init_path)) in [
            ("video", FetchKind::VideoPlaylist, selected.video, "video/init-a1.mp4"),
            ("audio", FetchKind::AudioPlaylist, selected.audio, "audio/init.mp4"),
        ].into_iter().enumerate() {
            let resource = media_path(track, unit);
            // A literal single-row test projection, not a newly qualified input.
            let pdt = pdts[index];
            let text = format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{unit}\n#EXT-X-MAP:URI=\"{init_path}\"\n#EXT-X-PROGRAM-DATE-TIME:{pdt}\n#EXTINF:{duration},\n{resource}\n#EXT-X-ENDLIST\n");
            let request = self.fetch(kind, &url);
            let buffer = self.buffer(text.as_bytes(), true);
            let playlist = self.scope.parse_media_playlist(buffer,
                self.completion(&request, text.len()), clock_now_ns()).unwrap();
            assert_eq!(playlist.sequence, i64::from(unit));
            assert_eq!(playlist.discontinuity, 0);
            assert_eq!(compare_time(playlist.programme_date_time, programme[index]), Ok(0));
            let expected_duration = match duration {
                "16" => time(16, 1), "0.12" => time(3, 25),
                "0.24" => time(6, 25), _ => panic!("unselected literal duration"),
            };
            assert_eq!(compare_time(playlist.duration, expected_duration), Ok(0));
            let bytes = &assets[init_path];
            let request = self.fetch(FetchKind::Initialization, &playlist.initialization_url);
            let buffer = self.buffer(bytes, true);
            let initialization = self.scope.parse_media_initialization(buffer,
                self.completion(&request, bytes.len()), clock_now_ns()).unwrap();
            assert_eq!(initialization.digest, Sha256::digest(bytes).to_vec());
            let expected = TRACKS.iter().find(|t| t.name == track).unwrap();
            assert_eq!(initialization.timescale, expected.scale);
            assert_eq!(hex(&initialization.configuration_digest), expected.config_sha256);
            if track == "video" {
                assert_eq!(initialization.kind, MediaKind::Video);
                assert_eq!((initialization.width, initialization.height), (1280, 720));
            } else {
                assert_eq!(initialization.kind, MediaKind::Audio);
                assert_eq!((initialization.sample_rate, initialization.channels), (48_000, 2));
            }
            pair.push((playlist, initialization));
        }
        pair
    }
    pub fn binding(&self, playlist: &MediaPlaylist, init: &MediaInitialization, length: usize) -> UnitBinding {
        let track = if init.kind == MediaKind::Video { 100 } else { 200 };
        UnitBinding { source: self.key.source, generation: self.key.source_generation,
            track: id(track), playlist: id(track + 1), playlist_revision: 1,
            msn: playlist.sequence, dsn: playlist.discontinuity,
            init_digest: init.digest.clone(), config_digest: init.configuration_digest.clone(),
            resource: id(track + 10 + playlist.sequence as u64), byte_origin: 0, byte_count: length as u64 }
    }
    pub fn unit(&mut self, playlist: &MediaPlaylist, init: &MediaInitialization, bytes: &[u8])
        -> Result<MediaUnitSummary, CoreError> {
        let request = self.fetch(FetchKind::Media, &playlist.media_url);
        let buffer = self.buffer(bytes, true);
        self.scope.parse_media_unit(buffer, self.completion(&request, bytes.len()),
            self.binding(playlist, init, bytes.len()), clock_now_ns())
    }
    pub fn reserve(&mut self, kind: MediaKind) -> MediaPacket {
        let packet = self.scope.reserve_media_packet(kind, clock_now_ns()).unwrap().unwrap();
        self.packets.push((packet.token, Some(packet.lease)));
        packet
    }
    pub fn release_packet_lease(&mut self, token: u64) {
        let record = self.packets.iter_mut().find(|p| p.0 == token).unwrap();
        let lease = record.1.take().unwrap();
        assert_eq!(unsafe { tve_rust_lease_release(1, lease) }, 0);
    }
    pub fn packet_returned(&mut self, token: u64) {
        self.scope.media_packet_returned(self.key.clone(), token).unwrap();
        self.packets.retain(|p| p.0 != token);
    }
    pub fn stop(&self) {
        if self.media {
            self.scope.stop_media(None).unwrap();
            return;
        }
        let result = self.scope.advance(ContractEvent::Stop, clock_now_ns()).unwrap();
        assert!(result.commands.is_empty(), "pure media core has no smoke/native host commands");
    }
    pub fn native_terminal(&mut self, terminal: NativeMediaTerminal) {
        self.scope.media_native_terminal(terminal).unwrap();
        self.terminal_sent = true;
    }
    pub fn cleanup(&mut self) {
        if self.cleaned { return; }
        self.cleaned = true;
        if self.media {
            if let Err(e) = self.scope.stop_media(None) { cleanup_error("media Stop", e); }
        } else {
            match self.scope.advance(ContractEvent::Stop, clock_now_ns()) {
                Ok(result) => for command in result.commands {
                    if let Err(e) = self.scope.advance(ContractEvent::Acknowledge {
                        key: command.key, command_id: command.command_id, result: HostResult::Done,
                    }, clock_now_ns()) { cleanup_error("detach ACK", e); }
                },
                Err(e) => cleanup_error("Stop", e),
            }
        }
        // Pure core-contract effects have no native task. Preserve each claimed
        // obligation across an assertion panic and return it after Stop rather
        // than pretending the all-zero native terminal can erase the debt.
        for command in self.media_effects.drain(..) {
            if let Ok(snapshot) = self.scope.media_recovery_snapshot() {
                if snapshot.claimed_effects == 0 || snapshot.pending_command.as_ref() != Some(&command) {
                    continue; // An explicit receipt already returned this exact obligation.
                }
            }
            let target = command.render_target.unwrap_or(time(0, 1));
            let receipt = MediaEffectReceipt { command, succeeded: false,
                actuation_sequence: u64::MAX, actual_clock: target, actual_target: target,
                rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() };
            if let Err(e) = self.scope.ack_media_effect(receipt) {
                cleanup_error("pure core late effect receipt", e);
            }
        }
        for (token, lease) in self.packets.drain(..) {
            if let Some(lease) = lease {
                let status = unsafe { tve_rust_lease_release(1, lease) };
                if status != 0 { cleanup_error("packet lease", status); }
            }
            if let Err(e) = self.scope.media_packet_returned(self.key.clone(), token) {
                cleanup_error("packet returned", e);
            }
        }
        for lease in self.extra_leases.drain(..) {
            let status = unsafe { tve_rust_lease_release(1, lease) };
            if status != 0 { cleanup_error("extra lease", status); }
        }
        for buffer in self.buffers.drain(..) {
            let status = unsafe { tve_rust_buffer_release(1, buffer) };
            if status != 0 { cleanup_error("buffer", status); }
        }
        if self.media && !self.terminal_sent {
            if let Err(e) = self.scope.media_native_terminal(terminal(self.key.clone())) {
                cleanup_error("pure contract terminal", e);
            }
        }
    }
    pub fn finish(mut self) {
        self.cleanup();
        if self.media {
            let s = self.scope.media_snapshot().unwrap();
            assert!(s.logical_done && s.physical_returned, "pure contract return debt: {s:?}");
            assert_eq!((s.queued, s.reserved, s.accepted, s.parsing, s.active_fetches,
                s.queued_bytes, s.dynamic_metadata_bytes), (0, 0, 0, 0, 0, 0, 0));
        }
        let s = self.scope.snapshot();
        assert!(s.physical_returned);
        assert_eq!(s.backings_created, s.backings_destroyed);
        assert_eq!(CLEANUP_ERRORS.load(Ordering::SeqCst), 0);
        println!("V1_CORE_RETURN sourceLo={} requestLo={} logical={} physical={} buffers={} leases={} backings={} bytes={} created={} dropped={} firstError={:?} nativeRetirement=contract-input",
            s.key.source.lo, s.key.request.lo, s.logical_done, s.physical_returned,
            s.resource_handles, s.lease_handles, s.live_backings, s.allocated_bytes,
            s.backings_created, s.backings_destroyed, s.first_error);
    }
}
impl Drop for Fixture { fn drop(&mut self) { self.cleanup(); } }

pub fn terminal(key: ScopeKey) -> NativeMediaTerminal {
    // Explicit core-contract input. This is not evidence of real native retirement.
    NativeMediaTerminal { key, io_tasks: 0, consumers: 0, configure_tasks: 0,
        decode_in_flight: 0, output_leases: 0, ingress_slots: 0,
        work_joined: true, host_detached: true, retirement_succeeded: true }
}
pub fn media_path(track: &str, unit: u32) -> &'static str {
    match (track, unit) {
        ("video", 0) => "video/segment-a1-000.m4s", ("video", 1) => "video/segment-a1-001.m4s",
        ("audio", 0) => "audio/segment-000.m4s", ("audio", 1) => "audio/segment-001.m4s",
        _ => panic!("unselected input"),
    }
}

// Shared actual public source/startup/recovery construction for integration
// and private real-clock cuts. No phase/clock mutation is hidden here.
pub fn renderer_binding(f: &Fixture) -> MediaRendererBinding {
    MediaRendererBinding { key: f.key.clone(), renderer_generation: 1,
        programme_axis: id(700), schedule_revision: 1 }
}

pub fn output_fact(f: &Fixture, binding: &MediaRendererBinding, packet: &MediaPacket,
               kind: MediaOutputFactKind, sequence: u64) -> MediaOutputFact {
    let timing = f.scope.media_render_timing(f.key.clone(), packet.token, clock_now_ns()).unwrap();
    MediaOutputFact { binding: binding.clone(), sequence, token: packet.token, kind,
        actual_pts: timing.pts, actual_duration: timing.duration }
}

pub fn accept_returned(f: &mut Fixture, kind: MediaKind) -> MediaPacket {
    let packet = f.reserve(kind);
    f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
    f.release_packet_lease(packet.token);
    f.packet_returned(packet.token);
    packet
}

pub fn ready_startup(f: &mut Fixture, binding: &MediaRendererBinding) -> MediaStartupCommand {
    let mut sequence = 1;
    for kind in [MediaKind::Video, MediaKind::Audio] {
        for ordinal in 0..2 {
            let packet = accept_returned(f, kind);
            assert_eq!(packet.binding.ordinal, ordinal);
            let output = if kind == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted }
                         else { MediaOutputFactKind::AudioBackendAccepted };
            f.scope.record_media_output(output_fact(f, binding, &packet, output, sequence), clock_now_ns()).unwrap();
            sequence += 1;
            if kind == MediaKind::Video && ordinal == 0 {
                // In particular, the encoded primary may return before decoded output.
                f.scope.record_media_output(output_fact(f, binding, &packet,
                    MediaOutputFactKind::VideoDecoded, sequence), clock_now_ns()).unwrap();
                sequence += 1;
            }
        }
    }
    f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap().unwrap()
}

pub fn startup_receipt(command: &MediaStartupCommand) -> MediaStartupReceipt {
    MediaStartupReceipt { binding: command.binding.clone(), command_id: command.command_id,
        actuation_sequence: 1, requested_rate_is_one: true, returned_rate_is_one: true,
        actual_target: command.render_target, native_monotonic_microseconds: u64::MAX }
}

pub fn m2_child(video: bool, successor: bool) -> Vec<u8> {
    let initialization = if video { "video/init-a1.mp4" } else { "audio/init.mp4" };
    let unit0 = media_path(if video { "video" } else { "audio" }, 0);
    let mut text = format!("#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:16\n#EXT-X-MEDIA-SEQUENCE:0\n#EXT-X-DISCONTINUITY-SEQUENCE:0\n#EXT-X-MAP:URI=\"{initialization}\"\n#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:00Z\n#EXTINF:16.000000,\n{unit0}\n");
    if successor {
        let unit1 = media_path(if video { "video" } else { "audio" }, 1);
        text.push_str(&format!("#EXT-X-PROGRAM-DATE-TIME:1970-01-01T00:00:16Z\n#EXTINF:16.000000,\n{unit1}\n"));
    }
    text.into_bytes()
}

pub fn m2_complete(f: &mut Fixture, request: &FetchRequest, bytes: &[u8]) -> MediaAdvance {
    m2_complete_result(f, request, bytes).expect("complete typed source request")
}

pub fn m2_complete_result(f: &mut Fixture, request: &FetchRequest, bytes: &[u8]) -> Result<MediaAdvance, CoreError> {
    let buffer = f.scope.open_media_body(MediaBodyResponse {
        request_id: request.id, key: request.key.clone(), final_url: request.url.clone(),
        status: 200, content_length: Some(bytes.len() as u64), content_range: None,
    }, clock_now_ns()).expect("actual source-issued body allocation");
    f.buffers.push(buffer);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buffer, bytes.as_ptr(), bytes.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(unsafe { tve_rust_buffer_seal(1, buffer, bytes.len() as u64, clock_now_ns()) }, 0);
    // Completion samples first, but an independent real wake acquires the
    // publication lock first. M2 must admit the older legal sample without
    // deriving fresh deadlines/ObserveAt from that old event timestamp.
    let observed = clock_now_ns();
    f.scope.advance_media(MediaControlEvent::Wake, clock_now_ns()).unwrap();
    let lower = clock_now_ns();
    let result = f.scope.complete_media_fetch(buffer, f.completion(request, bytes.len()), observed);
    let upper = clock_now_ns();
    if let Ok(next) = &result {
        let deadline = f.scope.media_recovery_snapshot().unwrap().deadline_ns;
        if let Some(fetch) = &next.fetch {
            assert!(fetch.deadline_ns >= deadline.min(lower.checked_add(10_000_000_000).unwrap()));
            assert!(fetch.deadline_ns <= deadline.min(upper.checked_add(10_000_000_000).unwrap()));
        }
        if let Some(wake) = next.observe_at_ns {
            assert!(wake >= deadline.min(lower.checked_add(1_000_000_000).unwrap()));
            assert!(wake <= deadline.min(upper.checked_add(1_000_000_000).unwrap()));
        }
    }
    result
}

pub fn m2_source_bytes(request: &FetchRequest, assets: &BTreeMap<&str, Vec<u8>>, successor: bool) -> Vec<u8> {
    match request.kind {
        FetchKind::Master => MASTER.to_vec(),
        FetchKind::VideoPlaylist => m2_child(true, successor),
        FetchKind::AudioPlaylist => m2_child(false, successor),
        FetchKind::Initialization | FetchKind::Media => {
            let role = INPUTS.iter().find(|pin| request.url.ends_with(pin.relative_path))
                .expect("only the six canonical roles may be fetched");
            assets[role.relative_path].clone()
        }
        FetchKind::Key => vec![0u8; 16],
    }
}

pub fn m2_platform(binding: &MediaRendererBinding, sequence: u64, clock: RationalTime) -> MediaPlatformFact {
    MediaPlatformFact { binding: binding.clone(), sequence, clock,
        rate_is_zero: false, rate_is_one: true, video_pending: None, audio_pending: None,
        decode_in_flight: 0, video_ready: true, audio_ready: true,
        video_failed: false, audio_failed: false, configuring: false,
        free_video_slots: 4, free_audio_slots: 4, native_monotonic_ns: clock_now_ns() }
}

pub fn m2_running(mut f: Fixture, assets: &BTreeMap<&str, Vec<u8>>) -> (Fixture, MediaRendererBinding, Vec<MediaPacket>) {
    let stop_owned = f.media;
    if !f.media { f.activate(); }
    let mut step = f.scope.begin_media_source(MASTER_URL.into(), clock_now_ns()).unwrap();
    let mut completed = 0;
    // Seven actual roles, bounded even if a bad implementation keeps issuing IO.
    while let Some(request) = step.fetch.clone() {
        assert!(completed < 7, "initial source must not fetch a successor or poll");
        let bytes = m2_source_bytes(&request, assets, false);
        step = m2_complete(&mut f, &request, &bytes);
        completed += 1;
    }
    assert_eq!(completed, 7);
    assert!(step.effect.is_none());
    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
    f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
    f.scope.media_ingress_supply(f.key.clone(), binding.schedule_revision, 4, 4, clock_now_ns()).unwrap();
    let startup = if stop_owned {
        let mut sequence = 1;
        for kind in [MediaKind::Video, MediaKind::Audio] {
            for ordinal in 0..2 {
                let packet = accept_returned(&mut f, kind);
                assert_eq!(packet.binding.ordinal, ordinal);
                if kind == MediaKind::Video {
                    f.scope.record_media_output(output_fact(&f, &binding, &packet,
                        MediaOutputFactKind::VideoDecoded, sequence), clock_now_ns()).unwrap();
                    sequence += 1;
                }
                let output = if kind == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted }
                             else { MediaOutputFactKind::AudioBackendAccepted };
                f.scope.record_media_output(output_fact(&f, &binding, &packet, output, sequence), clock_now_ns()).unwrap();
                sequence += 1;
            }
        }
        f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap().unwrap()
    } else { ready_startup(&mut f, &binding) };
    f.scope.claim_media_startup(startup.clone(), clock_now_ns()).unwrap();
    assert_eq!(f.scope.ack_media_startup(startup_receipt(&startup)), Ok(MediaStartupAck::Applied));
    let mut sequence = if stop_owned { 7 } else { 6 };
    let mut delayed_video = vec![];
    for (kind, count) in [(MediaKind::Video, 400), (MediaKind::Audio, 750)] {
        for ordinal in 2..count {
            let packet = f.reserve(kind);
            f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
            assert_eq!(packet.binding.ordinal, ordinal);
            if stop_owned && kind == MediaKind::Video {
                f.scope.record_media_output(output_fact(&f, &binding, &packet,
                    MediaOutputFactKind::VideoDecoded, sequence), clock_now_ns()).unwrap();
                sequence += 1;
            }
            if kind == MediaKind::Video && ordinal >= 375 {
                // Returned encoded storage may precede a real output fact.
                // Keep only the final token's lease, within the original4 slots.
                if ordinal != 399 {
                    f.release_packet_lease(packet.token);
                    f.packet_returned(packet.token);
                }
                delayed_video.push(packet);
                continue;
            }
            f.release_packet_lease(packet.token);
            f.packet_returned(packet.token);
            let output = if kind == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted }
                         else { MediaOutputFactKind::AudioBackendAccepted };
            f.scope.record_media_output(output_fact(&f, &binding, &packet, output, sequence), clock_now_ns()).unwrap();
            sequence += 1;
        }
    }
    let snapshot = f.scope.media_snapshot().unwrap();
    assert_eq!((snapshot.queued, snapshot.reserved, snapshot.accepted), (0, 0, 1));
    assert!(snapshot.first_error.is_none());
    assert_eq!(f.scope.media_recovery_snapshot().unwrap().phase, MediaRecoveryPhase::Running);
    (f, binding, delayed_video)
}

pub fn m2_installed(fixture: Fixture, assets: &BTreeMap<&str, Vec<u8>>)
    -> (Fixture, MediaRendererBinding, RationalTime) {
    let (mut f, binding, delayed) = m2_running(fixture, assets);
    let h = time(113, 8);
    let hold = f.scope.advance_media(MediaControlEvent::Platform {
        fact: m2_platform(&binding, 1, time(141, 10)),
    }, clock_now_ns()).unwrap().effect.expect("source shortage issues Hold");
    let claimed = f.scope.claim_media_effect(hold.clone(),
        m2_platform(&binding, 2, time(141, 10)), clock_now_ns()).unwrap();
    if let Some(effect) = &claimed.effect { f.media_effects.push(effect.clone()); }
    assert_eq!(claimed.effect, Some(hold.clone()));
    assert_eq!(f.scope.ack_media_effect(MediaEffectReceipt { command: hold.clone(), succeeded: true,
        actuation_sequence: 2, actual_clock: h, actual_target: time(141, 10),
        rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() }),
        Ok(MediaStartupAck::Applied));
    f.media_effects.retain(|effect| effect.command_id != hold.command_id);
    for (index, packet) in delayed.iter().enumerate() {
        f.scope.record_media_output(output_fact(&f, &binding, packet,
            MediaOutputFactKind::VideoBackendAccepted, 2000 + index as u64), clock_now_ns()).unwrap();
        if packet.binding.ordinal == 399 {
            f.release_packet_lease(packet.token);
            f.packet_returned(packet.token);
        }
    }
    let mut step = f.scope.advance_media(MediaControlEvent::Wake, clock_now_ns()).unwrap();
    let mut completed = 0;
    while let Some(request) = step.fetch.clone() {
        assert!(completed < 6);
        let bytes = m2_source_bytes(&request, assets, true);
        step = m2_complete(&mut f, &request, &bytes);
        completed += 1;
    }
    let install = step.effect.expect("parsed successor produces InstallContinuation");
    let mut fact = m2_platform(&binding, 3, h);
    fact.rate_is_zero = true; fact.rate_is_one = false;
    let claimed = f.scope.claim_media_effect(install.clone(), fact, clock_now_ns()).unwrap();
    if let Some(effect) = &claimed.effect { f.media_effects.push(effect.clone()); }
    assert_eq!(claimed.effect, Some(install.clone()));
    assert_eq!(f.scope.ack_media_effect(MediaEffectReceipt { command: install.clone(), succeeded: true,
        actuation_sequence: 3, actual_clock: h, actual_target: h,
        rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() }),
        Ok(MediaStartupAck::Applied));
    f.media_effects.retain(|effect| effect.command_id != install.command_id);
    f.scope.media_ingress_supply(f.key.clone(), 2, 4, 4, clock_now_ns()).unwrap();
    (f, binding, h)
}
