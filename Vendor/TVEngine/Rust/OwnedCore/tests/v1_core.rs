//! Pure V1 core vectors: completions/authorization are contract inputs, not HTTP,
//! a production profile, native decoder retirement, clock or audible output.
//! Standard cargo integration-test entry; no custom runner. Run serially.
#[path = "support/v1_expected.rs"]
mod v1_expected;
#[path = "support/v1_oracle.rs"]
mod v1_oracle;

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use tve_owned_core as core_api;
#[path = "support/v1_scope.rs"]
mod v1_scope;
use v1_scope::*;
use tve_owned_core::*;
use v1_expected::*;
use v1_oracle::*;

#[test]
fn v1_media_source_url_preflight_reuses_authoritative_parser() {
    assert_eq!(
        validate_media_source_url("http://user@127.0.0.1:65536/master.m3u8".into()),
        Err(CoreError::InvalidIdentity),
    );
    for url in [
        "http://user:@127.0.0.1/master.m3u8",
        "http://:password@127.0.0.1/master.m3u8",
        "http://user@@127.0.0.1/master.m3u8",
    ] {
        assert_eq!(validate_media_source_url(url.into()), Err(CoreError::Unsupported));
    }
    for url in [
        "http://@127.0.0.1/master.m3u8",
        "http://:@127.0.0.1/master.m3u8",
        "https://127.0.0.1/encoded%23marker.m3u8",
    ] {
        assert_eq!(validate_media_source_url(url.into()), Ok(()));
    }

    let prefix = "https://127.0.0.1/master.m3u8?padding=";
    let mut url = format!("{prefix}{}", "a".repeat(8192 - prefix.len()));
    assert_eq!(url.len(), 8192);
    assert_eq!(validate_media_source_url(url.clone()), Ok(()));
    url.push('a');
    assert_eq!(url.len(), 8193);
    assert_eq!(validate_media_source_url(url), Err(CoreError::Budget));
}

#[test]
fn v1_exact_programme_date_time_vectors() {
    for vector in PDT_VECTORS {
        let actual = parse_programme_date_time(vector.token.to_owned());
        match vector.expected {
            PdtExpectation::Exact { utc_seconds, fraction, fraction_scale, reduced_ticks, reduced_scale } => {
                let actual = actual.unwrap_or_else(|e| panic!("{}: {e:?}", vector.token));
                assert_eq!((actual.ticks, actual.scale, actual.epoch),
                    (reduced_ticks, reduced_scale, 0), "{}", vector.token);
                assert_eq!(i128::from(actual.ticks) * i128::from(fraction_scale),
                    (i128::from(utc_seconds) * i128::from(fraction_scale) + i128::from(fraction))
                        * i128::from(actual.scale));
            }
            PdtExpectation::InvalidTime => assert_eq!(actual.unwrap_err(), CoreError::InvalidTime, "{}", vector.token),
            PdtExpectation::Overflow => assert_eq!(actual.unwrap_err(), CoreError::Overflow, "{}", vector.token),
        }
    }
    println!("V1_PDT literalVectors={} error=0 mediaOutput=UNPROVEN", PDT_VECTORS.len());
}

fn canonical_samples(assets: &BTreeMap<&str, Vec<u8>>, expected: &[ExpectedUnit]) {
    for unit in 0..=1 {
        let mut f = Fixture::new(100 + u64::from(unit), limits());
        let pair = f.prepare(unit, assets);
        for (playlist, init) in &pair {
            let track = if init.kind == MediaKind::Video { "video" } else { "audio" };
            let oracle = expected.iter().find(|e| e.unit == unit && e.track == track).unwrap();
            let bytes = &assets[media_path(track, unit)];
            let summary = f.unit(playlist, init, bytes).unwrap();
            assert_eq!(summary.samples as usize, oracle.samples.len());
            assert!(summary.fragments > 0);
            assert_eq!((summary.presentation_anchor.ticks, summary.presentation_anchor.scale),
                (oracle.raw_start, oracle.scale));
            assert_eq!(compare_time(summary.index_anchor, time(oracle.raw_start, oracle.scale)), Ok(0));
            assert_eq!(hex(&init.configuration_digest), oracle.config_sha256);
            let mut previous_end = 0;
            for row in &oracle.samples {
                let actual = f.scope.media_sample(summary.id, row.ordinal as u32, clock_now_ns()).unwrap();
                assert_eq!((actual.ordinal as usize, actual.dts, actual.pts, actual.duration),
                    (row.ordinal, row.dts, row.pts, row.duration));
                assert!(actual.length > 0 && actual.offset >= previous_end);
                let end = actual.offset.checked_add(actual.length).unwrap();
                assert!(end <= bytes.len() as u64);
                if let Some(offset) = row.media_offset { assert_eq!(actual.offset, offset); }
                if let Some(length) = row.bytes { assert_eq!(actual.length, length); }
                if let Some(ref hash) = row.sha256 { assert_eq!(hex(&actual.digest), *hash); }
                // Fidelity to a checked extent is not an independent boundary oracle.
                assert_eq!(actual.digest, Sha256::digest(&bytes[actual.offset as usize..end as usize]).to_vec());
                if track == "audio" {
                    assert!(actual.independent);
                } else if unit == 0 {
                    assert_eq!(actual.independent, row.ordinal % 16 == 0);
                } else if row.ordinal == 0 {
                    // The unit001 qualification proves its first actual VCL is IDR.
                    // It does not supply an independent all-IDR ordinal inventory.
                    assert!(actual.independent);
                }
                previous_end = end;
            }
            assert_eq!(oracle.samples.last().unwrap().dts + oracle.samples.last().unwrap().duration,
                oracle.raw_end_exclusive);
            assert!(matches!(f.scope.media_sample(summary.id, summary.samples, clock_now_ns()),
                Err(CoreError::InvalidIdentity)));
        }
        for boundary in UNIT_001_BOUNDARIES.iter().filter(|_| unit == 1) {
            let oracle = expected.iter().find(|e| e.unit == 1 && e.track == boundary.track).unwrap();
            let row = &oracle.samples[boundary.ordinal as usize];
            assert_eq!((row.dts, row.duration, row.media_offset, row.bytes),
                (boundary.dts, boundary.duration, Some(boundary.media_offset), Some(boundary.bytes)));
            assert_eq!(row.sha256.as_deref(), Some(boundary.sha256));
        }
        assert_eq!(f.scope.media_snapshot().unwrap().queued, 1150);
        assert!(f.scope.media_snapshot().unwrap().first_error.is_none());
        println!("V1_ORACLE unit={unit} video=400 audio=750 rawOriginPreserved=1 output=UNPROVEN");
        f.finish();
        idle();
    }
}

fn credit_and_last_drop(assets: &BTreeMap<&str, Vec<u8>>) {
    let mut f = Fixture::new(200, limits());
    let pair = f.prepare(1, assets);
    for (playlist, init) in &pair {
        let track = if init.kind == MediaKind::Video { "video" } else { "audio" };
        f.unit(playlist, init, &assets[media_path(track, 1)]).unwrap();
    }
    assert!(f.scope.reserve_media_packet(MediaKind::Video, clock_now_ns()).unwrap().is_none());
    assert_eq!(f.scope.media_snapshot().unwrap().queued, 1150);
    f.scope.media_ingress_supply(f.key.clone(), 1, 1, 1, clock_now_ns()).unwrap();
    let before_reserve = f.scope.snapshot();
    let packet = f.reserve(MediaKind::Video);
    let after_reserve = f.scope.snapshot();
    assert_eq!((after_reserve.backings_created, after_reserve.allocated_bytes),
        (before_reserve.backings_created, before_reserve.allocated_bytes), "reservation reuses its sealed backing");
    assert_eq!((packet.binding.pts.ticks, packet.binding.pts.scale), (204_800, 12_800));
    assert_eq!(compare_time(packet.programme_pts, time(16, 1)), Ok(0));
    assert_eq!(packet.schedule_revision, 1);
    assert_eq!(packet.binding.unit.source, f.key.source);
    assert_eq!(packet.binding.unit.generation, f.key.source_generation);
    assert_eq!((packet.binding.resource_offset, packet.binding.payload_length,
        packet.binding.unit.byte_origin, packet.binding.unit.byte_count),
        (3384, 29_811, 0, 5_696_718));
    let mut view = TVERustView { abi_major: 1, struct_size: 32, lease: 0,
        data: std::ptr::null(), length: 0 };
    assert_eq!(unsafe { tve_rust_lease_view(1, packet.lease, &mut view) }, 0);
    assert_eq!((view.lease, view.length), (packet.lease, 29_811));
    assert!(!view.data.is_null());
    // Borrow only while the real packet lease is live, before any release.
    let borrowed = unsafe { std::slice::from_raw_parts(view.data, view.length as usize) };
    assert_eq!(borrowed, &assets["video/segment-a1-001.m4s"][3384..33195]);
    assert_eq!(hex(&Sha256::digest(borrowed)), UNIT_001_BOUNDARIES[0].sha256);
    assert!(f.scope.reserve_media_packet(MediaKind::Video, clock_now_ns()).unwrap().is_none());
    let reserved = f.scope.media_snapshot().unwrap();
    assert_eq!((reserved.queued, reserved.reserved, reserved.accepted), (1149, 1, 0));
    let charged_before_accept = reserved.queued_bytes;
    assert!(charged_before_accept <= 16 * MIB);
    assert_eq!(f.scope.media_packet_returned(f.key.clone(), packet.token), Err(CoreError::InvalidState));
    let mut foreign = f.key.clone(); foreign.host_generation += 1;
    assert_eq!(f.scope.accept_media_packet(foreign.clone(), packet.token, clock_now_ns()), Err(CoreError::ForeignScope));
    assert_eq!(f.scope.media_ingress_supply(f.key.clone(), 1, 1, 1, clock_now_ns()), Err(CoreError::InvalidState));
    assert_eq!(f.scope.media_ingress_supply(foreign, 2, 1, 1, clock_now_ns()), Err(CoreError::ForeignScope));
    f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
    f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
    assert_eq!(f.scope.accept_media_packet(f.key.clone(), u64::MAX, clock_now_ns()), Err(CoreError::StaleAck));
    assert_eq!((f.scope.media_snapshot().unwrap().reserved, f.scope.media_snapshot().unwrap().accepted), (0, 1));
    assert_eq!(f.scope.media_snapshot().unwrap().queued_bytes,
        charged_before_accept - packet.binding.payload_length);
    let audio = f.reserve(MediaKind::Audio);
    assert_eq!((audio.binding.pts.ticks, audio.binding.pts.scale,
        audio.binding.resource_offset, audio.binding.payload_length), (768_000, 48_000, 3184, 291));
    assert_eq!(compare_time(audio.programme_pts, time(16, 1)), Ok(0));
    assert!(f.scope.reserve_media_packet(MediaKind::Audio, clock_now_ns()).unwrap().is_none());
    f.scope.accept_media_packet(f.key.clone(), audio.token, clock_now_ns()).unwrap();
    f.release_packet_lease(audio.token);
    f.packet_returned(audio.token);
    let mut clone = 0;
    assert_eq!(unsafe { tve_rust_lease_clone(1, packet.lease, clock_now_ns(), &mut clone) }, 0);
    f.extra_leases.push(clone);
    f.release_packet_lease(packet.token);
    f.packet_returned(packet.token);
    assert_eq!(f.scope.media_packet_returned(f.key.clone(), packet.token), Err(CoreError::StaleAck));
    f.stop();
    assert!(matches!(f.scope.reserve_media_packet(MediaKind::Video, clock_now_ns()), Err(CoreError::Revoked)));
    assert!(f.scope.media_snapshot().unwrap().logical_done);
    assert!(!f.scope.media_snapshot().unwrap().physical_returned);
    let mut foreign_terminal = terminal(f.key.clone());
    foreign_terminal.key.host_generation += 1;
    assert_eq!(f.scope.media_native_terminal(foreign_terminal), Err(CoreError::ForeignScope));
    assert!(f.scope.media_snapshot().unwrap().native_terminal.is_none());
    f.native_terminal(terminal(f.key.clone()));
    assert_eq!(f.scope.media_native_terminal(terminal(f.key.clone())), Ok(()));
    let mut conflicting = terminal(f.key.clone()); conflicting.retirement_succeeded = false;
    assert_eq!(f.scope.media_native_terminal(conflicting), Err(CoreError::AckConflict));
    for buffer in f.buffers.drain(..) { assert_eq!(unsafe { tve_rust_buffer_release(1, buffer) }, 0); }
    assert!(!f.scope.media_snapshot().unwrap().physical_returned, "a cloned real backing is still owned");
    let held = f.scope.snapshot();
    assert_eq!((held.lease_handles, held.live_backings), (1, 1));
    assert!(held.allocated_bytes > 0);
    assert_eq!(unsafe { tve_rust_lease_release(1, f.extra_leases.pop().unwrap()) }, 0);
    assert!(f.scope.media_snapshot().unwrap().physical_returned);
    assert_eq!(f.scope.snapshot().backings_created, f.scope.snapshot().backings_destroyed);
    println!("V1_CREDIT uniqueTransfer=1 duplicateAccept=1 liveClonePreventsPhysicalReturn=1 lastDrop=1 nativeOutput=UNPROVEN");
    f.finish();
    idle();
}

fn activation_and_fetch_rejections() {
    for field in 0..3 {
        let mut f = Fixture::new(290 + field, limits());
        let mut auth = f.authorization();
        match field { 0 => auth.reader = Id128 { hi: 0, lo: 0 },
            1 => auth.profile = Id128 { hi: 0, lo: 0 }, _ => auth.reader_generation = 0 }
        assert_eq!(f.scope.activate_media(auth, clock_now_ns()), Err(CoreError::InvalidIdentity));
        assert!(matches!(f.scope.media_snapshot(), Err(CoreError::InvalidState)));
        f.finish(); idle();
    }
    for feature in 0..3 {
        let mut f = Fixture::new(300 + feature, limits());
        let mut auth = f.authorization();
        match feature { 0 => auth.pcm_analysis = true, 1 => auth.translation = true, _ => auth.history_store = true }
        let before = f.scope.snapshot();
        assert_eq!(f.scope.activate_media(auth, clock_now_ns()), Err(CoreError::Unsupported));
        assert!(matches!(f.scope.media_snapshot(), Err(CoreError::InvalidState)));
        assert_eq!(f.scope.snapshot().backings_created, before.backings_created);
        f.activate();
        assert!(matches!(f.scope.advance(ContractEvent::AttachHost, clock_now_ns()), Err(CoreError::InvalidState)));
        let request = f.fetch(FetchKind::Master, MASTER_URL);
        assert_eq!(request.maximum_redirects, 5);
        assert_eq!(request.maximum_bytes, 256 * 1024);
        assert_eq!(f.scope.authorize_media_redirect(request.id, "https://v1.invalid/next".into(), 1, clock_now_ns()), Ok(()));
        assert_eq!(f.scope.authorize_media_redirect(request.id, "https://foreign.invalid/next".into(), 1, clock_now_ns()), Ok(()));
        assert_eq!(f.scope.authorize_media_redirect(request.id, "https://v1.invalid:444/next".into(), 1, clock_now_ns()), Ok(()));
        for url in ["http://v1.invalid/next", "ftp://v1.invalid/next", "https://user@v1.invalid/next"] {
            assert_eq!(f.scope.authorize_media_redirect(request.id, url.into(), 1, clock_now_ns()), Err(CoreError::Unsupported));
        }
        assert_eq!(f.scope.authorize_media_redirect(request.id, MASTER_URL.into(), 6, clock_now_ns()), Err(CoreError::Unsupported));
        let buffer = f.buffer(MASTER, true);
        let completion = f.completion(&request, MASTER.len());
        f.stop();
        assert!(matches!(f.scope.parse_media_master(buffer, completion, clock_now_ns()), Err(CoreError::Revoked)));
        assert_eq!(f.scope.media_snapshot().unwrap().queued, 0);
        assert_eq!(f.scope.media_snapshot().unwrap().active_fetches, 1, "rejection/Stop is not task completion");
        assert!(!f.scope.media_snapshot().unwrap().physical_returned);
        f.finish();
        idle();
    }
    let mut f = Fixture::new(310, limits());
    let attach = f.scope.advance(ContractEvent::AttachHost, clock_now_ns()).unwrap().commands.remove(0);
    f.scope.advance(ContractEvent::Acknowledge { key: attach.key, command_id: attach.command_id,
        result: HostResult::Done }, clock_now_ns()).unwrap();
    assert_eq!(f.scope.activate_media(f.authorization(), clock_now_ns()), Err(CoreError::InvalidState));
    f.finish();
    idle();
    println!("V1_MODE smokeMediaExclusive=1 disabledFeatureAdmission=1 derivedRuntimeConstruction=UNPROVEN");
}

fn stop_with_packet_held(assets: &BTreeMap<&str, Vec<u8>>) {
    for accepted in [false, true] {
        let mut f = Fixture::new(if accepted { 321 } else { 320 }, limits());
        let pair = f.prepare(0, assets);
        f.unit(&pair[0].0, &pair[0].1, &assets["video/segment-a1-000.m4s"]).unwrap();
        f.scope.media_ingress_supply(f.key.clone(), 1, 1, 0, clock_now_ns()).unwrap();
        let packet = f.reserve(MediaKind::Video);
        if accepted { f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap(); }
        f.stop();
        let stopped = f.scope.media_snapshot().unwrap();
        assert_eq!((stopped.queued, stopped.reserved, stopped.accepted),
            if accepted { (0, 0, 1) } else { (0, 1, 0) });
        assert!(stopped.logical_done && !stopped.physical_returned);
        assert_eq!(f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()), Err(CoreError::Revoked));
        assert_eq!(f.scope.media_packet_returned(f.key.clone(), packet.token), Err(CoreError::InvalidState));
        f.native_terminal(terminal(f.key.clone()));
        for buffer in f.buffers.drain(..) { assert_eq!(unsafe { tve_rust_buffer_release(1, buffer) }, 0); }
        assert!(!f.scope.media_snapshot().unwrap().physical_returned);
        f.release_packet_lease(packet.token);
        // Returning the lease alone does not remove the outstanding credit token.
        assert!(!f.scope.media_snapshot().unwrap().physical_returned);
        f.packet_returned(packet.token);
        assert!(f.scope.media_snapshot().unwrap().physical_returned);
        assert_eq!(f.scope.media_packet_returned(f.key.clone(), packet.token), Err(CoreError::StaleAck));
        println!("V1_STOP acceptedBeforeStop={accepted} logicalBeforeRelease=1 physicalBeforeRelease=0 latePublish=0");
        f.finish(); idle();
    }
}

fn orphan_fetch_requires_its_original_terminal() {
    struct TerminalOwner {
        scope: Option<std::sync::Arc<ContractScope>>,
        key: ScopeKey,
        handle: u64,
        attempted: bool,
    }
    impl Drop for TerminalOwner {
        fn drop(&mut self) {
            drop(self.scope.take());
            if !self.attempted {
                self.attempted = true;
                if let Err(e) = media_orphan_terminal(self.handle, terminal(self.key.clone())) {
                    cleanup_error("orphan terminal", e);
                }
            }
        }
    }
    let mut f = Fixture::new(330, limits()); f.activate();
    let request = f.fetch(FetchKind::Master, MASTER_URL);
    assert_eq!(request.key, f.key);
    let mut owner = TerminalOwner { scope: Some(std::sync::Arc::clone(&f.scope)),
        key: f.key.clone(), handle: f.scope.resource_scope_handle(), attempted: false };
    assert!(f.buffers.is_empty() && f.packets.is_empty() && f.extra_leases.is_empty());
    // Transfer the only cleanup obligation to this named terminal owner. Deliberately
    // do not run normal Fixture::Stop/terminal: that would conceal the Drop defect.
    f.cleaned = true;
    drop(f);
    assert_eq!(media_orphan_terminal(owner.handle, terminal(owner.key.clone())), Err(CoreError::InvalidState));
    drop(owner.scope.take()); // Actual last ContractScope owner drops with Fetch pending.
    let orphan = library_snapshot();
    assert_eq!((orphan.live_scopes, orphan.orphan_scopes, orphan.live_backings, orphan.allocated_bytes), (0, 1, 0, 0));
    let now = clock_now_ns();
    assert!(matches!(ContractScope::new(owner.key.clone(), now + 30_000_000_000, now,
        limits(), 1, 1, 0x7f), Err(CoreError::InvalidIdentity)));
    let mut foreign = terminal(owner.key.clone()); foreign.key.host_generation += 1;
    assert_eq!(media_orphan_terminal(owner.handle, foreign), Err(CoreError::StaleAck));
    assert_eq!(library_snapshot().orphan_scopes, 1);
    // This is a pure terminal contract input, not proof of an actual HTTP task.
    owner.attempted = true;
    let result = media_orphan_terminal(owner.handle, terminal(owner.key.clone()));
    if let Err(e) = result { cleanup_error("original terminal", e); }
    assert_eq!(result, Ok(()));
    idle();
    assert_eq!(media_orphan_terminal(owner.handle, terminal(owner.key.clone())), Err(CoreError::StaleAck));
    let now = clock_now_ns();
    let next = ContractScope::new(owner.key.clone(), now + 30_000_000_000, now, limits(), 1, 1, 0x7f).unwrap();
    let next_handle = next.resource_scope_handle();
    assert_ne!(next_handle, owner.handle);
    assert_eq!(media_orphan_terminal(owner.handle, terminal(owner.key.clone())), Err(CoreError::StaleAck), "old instance cannot touch a new live owner");
    next.activate_media(MediaAuthorization { key: owner.key.clone(), reader: id(50),
        reader_generation: 1, profile: id(51), requires_video: true, requires_audio: true,
        pcm_analysis: false, translation: false, history_store: false }, clock_now_ns()).unwrap();
    next.plan_media_fetch(FetchKind::Master, MASTER_URL.into(), None, None, clock_now_ns()).unwrap();
    let mut next_owner = TerminalOwner { scope: Some(next), key: owner.key.clone(),
        handle: next_handle, attempted: false };
    drop(next_owner.scope.take());
    assert_eq!(library_snapshot().orphan_scopes, 1);
    assert_eq!(media_orphan_terminal(owner.handle, terminal(owner.key.clone())), Err(CoreError::StaleAck),
        "same full key does not make an old incarnation's terminal current");
    assert_eq!(library_snapshot().orphan_scopes, 1);
    let now = clock_now_ns();
    assert!(matches!(ContractScope::new(owner.key.clone(), now + 30_000_000_000, now,
        limits(), 1, 1, 0x7f), Err(CoreError::InvalidIdentity)));
    next_owner.attempted = true;
    let result = media_orphan_terminal(next_owner.handle, terminal(next_owner.key.clone()));
    if let Err(e) = result { cleanup_error("new incarnation terminal", e); }
    assert_eq!(result, Ok(()));
    assert_eq!(media_orphan_terminal(owner.handle, terminal(owner.key.clone())), Err(CoreError::StaleAck));
    drop(next_owner); drop(owner); idle();
    println!("V1_ORPHAN pendingFetchWithoutPayload=1 oldKeyProtected=1 liveAndOrphanABARejected=1 originalInstanceTerminalRequired=1 nativeIO=UNPROVEN");
}

fn parser_and_budget_rejections(assets: &BTreeMap<&str, Vec<u8>>) {
    let mut f = Fixture::new(400, limits());
    let pair = f.prepare(0, assets);
    let bytes = &assets["video/segment-a1-000.m4s"];
    assert!(matches!(f.unit(&pair[0].0, &pair[0].1, &bytes[..bytes.len() - 1]), Err(CoreError::Extent)));
    let s = f.scope.media_snapshot().unwrap();
    assert_eq!((s.queued, s.reserved, s.accepted, s.parsing), (0, 0, 0, 0));
    assert_eq!(s.first_error, Some(CoreError::Extent));
    f.finish(); idle();

    for case in 0..6 {
        let number = 401 + case;
        let unsealed = case == 0;
        let mut f = Fixture::new(number, limits()); f.activate();
        let request = f.fetch(FetchKind::Master, MASTER_URL);
        let buffer = f.buffer(MASTER, !unsealed);
        let mut completion = f.completion(&request, MASTER.len());
        let expected = match case {
            0 => CoreError::NotSealed,
            1 => { completion.failed = true; CoreError::HostFailure }
            2 => { completion.key.request = id(9999); CoreError::ForeignScope }
            3 => { completion.status = 206; CoreError::Extent }
            4 => { completion.content_length = Some(MASTER.len() as u64 + 1); CoreError::Extent }
            _ => { completion.task_returned = false; CoreError::HostFailure }
        };
        assert!(matches!(f.scope.parse_media_master(buffer, completion, clock_now_ns()), Err(e) if e == expected));
        let s = f.scope.media_snapshot().unwrap();
        assert_eq!((s.queued, s.active_fetches, s.parsing), (0, if case == 5 { 1 } else { 0 }, 0));
        if case == 5 {
            assert!(!s.physical_returned, "a completion without task terminal cannot retire Fetch");
        }
        assert_eq!(s.first_error, Some(expected));
        f.finish(); idle();
    }
    let mut bounds = limits(); bounds.metadata_bytes = 256 * 1024;
    let f = Fixture::new(410, bounds);
    let before = f.scope.snapshot();
    assert_eq!(f.scope.activate_media(f.authorization(), clock_now_ns()), Err(CoreError::Budget));
    assert!(matches!(f.scope.media_snapshot(), Err(CoreError::InvalidState)));
    assert_eq!(f.scope.snapshot().backings_created, before.backings_created);
    f.finish(); idle();

    let mut bounds = limits(); bounds.storage_bytes = 32; bounds.resource_bytes = 16;
    let mut f = Fixture::new(411, bounds); f.activate();
    let before = f.scope.snapshot(); let mut handle = 9;
    assert_eq!(unsafe { tve_rust_buffer_create(1, f.scope.resource_scope_handle(), 17,
        clock_now_ns(), &mut handle) }, CoreError::Budget as i32);
    assert_eq!(handle, 0);
    assert_eq!(f.scope.snapshot().backings_created, before.backings_created);
    assert_eq!(f.scope.media_snapshot().unwrap().queued, 0);
    f.finish(); idle();
    println!("V1_REJECT truncatedExtent=1 unsealed=1 foreign=1 hostFailure=1 metadataBudget=1 payloadBudget=1 noPublication=1");
}

fn reserved_rejection_conserves_pending_credit(assets: &BTreeMap<&str, Vec<u8>>) {
    let mut f = Fixture::new(340, limits());
    let pair = f.prepare(0, assets);
    f.unit(&pair[0].0, &pair[0].1, &assets["video/segment-a1-000.m4s"]).unwrap();
    let video_credit = f.scope.media_snapshot().unwrap().queued_bytes;
    f.scope.media_ingress_supply(f.key.clone(), 1, 1, 0, clock_now_ns()).unwrap();
    let packet = f.reserve(MediaKind::Video);
    assert_eq!(f.scope.media_snapshot().unwrap().queued_bytes, video_credit);
    // A second, actually selected audio unit is legal; do not fake a third track/MSN.
    let audio = f.unit(&pair[1].0, &pair[1].1, &assets["audio/segment-000.m4s"]).unwrap();
    let audio_bytes: u64 = (0..audio.samples).map(|n|
        f.scope.media_sample(audio.id, n, clock_now_ns()).unwrap().length).sum();
    let charged = f.scope.media_snapshot().unwrap().queued_bytes;
    assert_eq!(charged, video_credit + audio_bytes);
    assert!(charged <= 16 * MIB);
    f.release_packet_lease(packet.token);
    f.packet_returned(packet.token); // Active Reserved refusal, not an accepted return.
    let requeued = f.scope.media_snapshot().unwrap();
    assert_eq!((requeued.queued, requeued.reserved, requeued.accepted), (1150, 0, 0));
    assert_eq!(requeued.queued_bytes, charged, "refusal must not add already retained credit");
    let retried = f.reserve(MediaKind::Video);
    assert_eq!((retried.token, retried.binding.ordinal), (packet.token, packet.binding.ordinal));
    assert_ne!(retried.lease, packet.lease);
    assert_eq!(f.scope.media_snapshot().unwrap().queued_bytes, charged);
    f.scope.accept_media_packet(f.key.clone(), retried.token, clock_now_ns()).unwrap();
    assert_eq!(f.scope.media_snapshot().unwrap().queued_bytes, charged - retried.binding.payload_length);
    f.release_packet_lease(retried.token); f.packet_returned(retried.token);
    assert_eq!(f.scope.media_snapshot().unwrap().queued_bytes, charged - retried.binding.payload_length);
    f.finish(); idle();
    println!("V1_PENDING_CREDIT legalUnits=2 reservedRetainsCredit=1 refusalAddsCredit=0 acceptReleasesCredit=1 thirdUnit=NOT-FEASIBLE");
}

// Literal box vectors, not playable-media generation or an alternate parser.
// With three 6-byte NAL AUs and no CTO: sidx44 + moof96 + mdat26 = 166B;
// the independent expected AU offsets are 148,154,160.
fn literal_unit(track_id: u32, decode_time: u64, count: u32, cto: Option<i32>) -> Vec<u8> {
    fn boxed(kind: &[u8; 4], payload: Vec<u8>) -> Vec<u8> {
        let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind); out.extend(payload); out
    }
    let moof_bytes = 72 + count as usize * if cto.is_some() { 12 } else { 8 };
    let mut sidx = vec![0, 0, 0, 0];
    for n in [track_id, 12_800, 0, 0] { sidx.extend(n.to_be_bytes()); }
    sidx.extend([0, 0, 0, 1]);
    for n in [(moof_bytes + 26) as u32, 1536, 0x9000_0000] { sidx.extend(n.to_be_bytes()); }
    let mut tfhd = vec![0, 2, 0, 0]; tfhd.extend(track_id.to_be_bytes());
    let mut tfdt = vec![1, 0, 0, 0]; tfdt.extend(decode_time.to_be_bytes());
    let mut trun = if cto.is_some() { vec![1, 0, 11, 1] } else { vec![0, 0, 3, 1] };
    trun.extend(count.to_be_bytes());
    // Count/overflow negatives reject before AU reads; the payload remains 18B.
    trun.extend(((moof_bytes + 8) as i32).to_be_bytes());
    for _ in 0..count {
        trun.extend(512u32.to_be_bytes()); trun.extend(6u32.to_be_bytes());
        if let Some(cto) = cto { trun.extend(cto.to_be_bytes()); }
    }
    let mut traf = boxed(b"tfhd", tfhd); traf.extend(boxed(b"tfdt", tfdt));
    traf.extend(boxed(b"trun", trun));
    let moof = boxed(b"moof", boxed(b"traf", traf));
    assert_eq!(moof.len(), moof_bytes);
    let mut out = boxed(b"sidx", sidx); out.extend(moof);
    out.extend(boxed(b"mdat", [0, 0, 0, 2, 0x65, 0x80].repeat(3)));
    out
}

fn literal_layout_and_rejections(assets: &BTreeMap<&str, Vec<u8>>) {
    for (number, decode_time, count, cto, reject) in [
        (420, 0, 3, None, None),
        (421, 0, 3, Some(-1), Some(CoreError::InvalidTime)),
        (422, u64::MAX, 3, None, Some(CoreError::Overflow)),
        (423, 0, 8193, None, Some(CoreError::Budget)),
    ] {
        let mut f = Fixture::new(number, limits());
        let pair = f.prepare_duration(0, assets, "0.12");
        let bytes = literal_unit(pair[0].1.track_id, decode_time, count, cto);
        match reject {
            Some(expected) => {
                assert!(matches!(f.unit(&pair[0].0, &pair[0].1, &bytes), Err(e) if e == expected));
                assert_eq!(f.scope.media_snapshot().unwrap().queued, 0);
                assert_eq!(f.scope.media_snapshot().unwrap().first_error, Some(expected));
            }
            None => {
                assert_eq!(bytes.len(), 166);
                let parsed = f.unit(&pair[0].0, &pair[0].1, &bytes).unwrap();
                assert_eq!((parsed.samples, parsed.fragments), (3, 1));
                for (ordinal, offset, ticks) in [(0, 148, 0), (1, 154, 512), (2, 160, 1024)] {
                    let sample = f.scope.media_sample(parsed.id, ordinal, clock_now_ns()).unwrap();
                    assert_eq!((sample.fragment, sample.run, sample.offset, sample.length,
                        sample.dts, sample.pts, sample.duration, sample.independent),
                        (0, 1, offset, 6, ticks, ticks, 512, true));
                }
            }
        }
        f.finish(); idle();
    }
    let mut f = Fixture::new(425, limits());
    let pair = f.prepare_duration(0, assets, "0.24");
    let first = literal_unit(pair[0].1.track_id, 0, 3, None);
    let second = literal_unit(pair[0].1.track_id, 1536, 3, None);
    let mut two = first[..44].to_vec();
    two[..4].copy_from_slice(&56u32.to_be_bytes());
    two[30..32].copy_from_slice(&2u16.to_be_bytes());
    two.extend_from_slice(&first[32..44]);
    two.extend_from_slice(&first[44..]);
    two.extend_from_slice(&second[44..]);
    assert_eq!(two.len(), 300);
    let summary = f.unit(&pair[0].0, &pair[0].1, &two).unwrap();
    assert_eq!((summary.samples, summary.fragments), (6, 2));
    for (ordinal, fragment, run, offset, ticks) in [
        (0, 0, 1, 160, 0), (1, 0, 1, 166, 512), (2, 0, 1, 172, 1024),
        (3, 1, 2, 282, 1536), (4, 1, 2, 288, 2048), (5, 1, 2, 294, 2560),
    ] {
        let sample = f.scope.media_sample(summary.id, ordinal, clock_now_ns()).unwrap();
        assert_eq!((sample.fragment, sample.run, sample.offset, sample.length,
            sample.dts, sample.pts, sample.duration), (fragment, run, offset, 6, ticks, ticks, 512));
    }
    f.finish(); idle();
    let mut f = Fixture::new(426, limits());
    let pair = f.prepare_duration(0, assets, "0.24");
    let original = literal_unit(pair[0].1.track_id, 0, 3, None);
    let mut first_run = original[96..140].to_vec();
    first_run[16..20].copy_from_slice(&144i32.to_be_bytes());
    let mut next_run = first_run.clone();
    next_run.drain(16..20); // The second trun uses continuation, not a new base.
    next_run[..4].copy_from_slice(&40u32.to_be_bytes());
    next_run[8..12].copy_from_slice(&[0, 0, 3, 0]);
    let mut runs = original[..44].to_vec();
    runs[32..36].copy_from_slice(&180u32.to_be_bytes());
    runs[36..40].copy_from_slice(&3072u32.to_be_bytes());
    runs.extend(136u32.to_be_bytes()); runs.extend_from_slice(b"moof");
    runs.extend(128u32.to_be_bytes()); runs.extend_from_slice(b"traf");
    runs.extend_from_slice(&original[60..96]);
    runs.extend(first_run); runs.extend(next_run);
    runs.extend(44u32.to_be_bytes()); runs.extend_from_slice(b"mdat");
    runs.extend([0, 0, 0, 2, 0x65, 0x80].repeat(6));
    assert_eq!(runs.len(), 224);
    let summary = f.unit(&pair[0].0, &pair[0].1, &runs).unwrap();
    assert_eq!((summary.samples, summary.fragments), (6, 1));
    for (ordinal, run, offset, ticks) in [
        (0, 1, 188, 0), (1, 1, 194, 512), (2, 1, 200, 1024),
        (3, 2, 206, 1536), (4, 2, 212, 2048), (5, 2, 218, 2560),
    ] {
        let sample = f.scope.media_sample(summary.id, ordinal, clock_now_ns()).unwrap();
        assert_eq!((sample.fragment, sample.run, sample.offset, sample.length, sample.dts),
            (0, run, offset, 6, ticks));
    }
    f.finish(); idle();
    let mut f = Fixture::new(424, limits());
    let pair = f.prepare(0, assets);
    let mut bytes = assets["video/init-a1.mp4"].clone();
    let at = bytes.windows(4).position(|b| b == b"avcC").expect("original avcC box");
    bytes[at + 4] = 0; // configurationVersion must be 1, not a different accepted format.
    let request = f.fetch(FetchKind::Initialization, &pair[0].0.initialization_url);
    let buffer = f.buffer(&bytes, true);
    assert!(matches!(f.scope.parse_media_initialization(buffer,
        f.completion(&request, bytes.len()), clock_now_ns()), Err(CoreError::Unsupported)));
    assert_eq!(f.scope.media_snapshot().unwrap().queued, 0);
    f.finish(); idle();
    println!("V1_LAYOUT literalOffsets=1 signedCTORejected=1 overflow=1 sampleLimit=1 unsupportedConfig=1 nativeDecode=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_core_contract_vectors() {
    idle();
    // Pin/JSON failures happen before activation, not as a pretend parser Red.
    let assets = read_inputs();
    let expected = read_units();
    let info = abi_info();
    assert_eq!(info.capabilities, 0xff);
    println!("V1_CORE candidate={} caps={} proof=core-vectors http=UNPROVEN clock=UNPROVEN output=UNPROVEN",
        info.candidate_id, info.capabilities);
    canonical_samples(&assets, &expected);
    credit_and_last_drop(&assets);
    reserved_rejection_conserves_pending_credit(&assets);
    activation_and_fetch_rejections();
    stop_with_packet_held(&assets);
    orphan_fetch_requires_its_original_terminal();
    parser_and_budget_rejections(&assets);
    literal_layout_and_rejections(&assets);
    idle();
}

fn native_core_fixture(number: u64, assets: &BTreeMap<&str, Vec<u8>>) -> (Fixture, MediaRendererBinding) {
    let mut f = Fixture::new(number, limits());
    let pair = f.prepare(0, assets);
    for (playlist, init) in &pair {
        let track = if init.kind == MediaKind::Video { "video" } else { "audio" };
        f.unit(playlist, init, &assets[media_path(track, 0)]).unwrap();
    }
    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
    (f, binding)
}


#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_native_startup_claim_stop_and_receipt_contract() {
    idle();
    let assets = read_inputs();
    for leg in 0..4 {
        let (f, binding) = native_core_fixture(710 + leg, &assets);
        let mut f = f;
        assert!(f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap().is_none());
        let command = ready_startup(&mut f, &binding);
        assert_eq!(command.scope_handle, f.scope.resource_scope_handle());
        assert_eq!(command.render_target, time(0, 1));
        assert_eq!(command.programme_target, time(0, 1));
        assert_eq!(f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap(), Some(command.clone()));
        assert_eq!(f.scope.ack_media_startup(startup_receipt(&command)), Err(CoreError::StaleAck));
        let mut forged = command.clone(); forged.render_target.ticks += 1;
        assert_eq!(f.scope.claim_media_startup(forged, clock_now_ns()), Err(CoreError::StaleAck));
        if leg == 1 {
            f.scope.stop_media(None).unwrap();
            assert_eq!(f.scope.claim_media_startup(command, clock_now_ns()), Err(CoreError::Revoked));
        } else {
            assert_eq!(f.scope.claim_media_startup(command.clone(), clock_now_ns()), Ok(command.clone()));
            assert_eq!(f.scope.claim_media_startup(command.clone(), clock_now_ns()), Err(CoreError::StaleAck));
            assert!(f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap().is_none());
            let mut receipt = startup_receipt(&command);
            if leg == 2 { f.scope.stop_media(None).unwrap(); }
            if leg == 3 { receipt.returned_rate_is_one = false; }
            let mut wrong = receipt.clone(); wrong.actual_target.ticks += 1;
            assert_eq!(f.scope.ack_media_startup(wrong), Err(CoreError::AckConflict));
            let expected = match leg { 2 => Ok(MediaStartupAck::LateCleanupOnly),
                3 => Err(CoreError::HostFailure), _ => Ok(MediaStartupAck::Applied) };
            assert_eq!(f.scope.ack_media_startup(receipt.clone()), expected);
            assert_eq!(f.scope.ack_media_startup(receipt.clone()), Ok(MediaStartupAck::DuplicateIgnored));
            let mut conflict = receipt; conflict.actuation_sequence += 1;
            assert_eq!(f.scope.ack_media_startup(conflict), Err(CoreError::AckConflict));
            if leg == 3 {
                f.scope.stop_media(None).unwrap();
                assert_eq!(f.scope.media_snapshot().unwrap().first_error, Some(CoreError::HostFailure));
            }
        }
        f.finish(); idle();
    }
    println!("V1_NATIVE_STARTUP typedClaims=4 stopOrders=2 replay=1 hostRateFailure=1 actualClock=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_native_output_identity_coverage_and_first_decoded_contract() {
    idle();
    let assets = read_inputs();
    let (mut f, binding) = native_core_fixture(720, &assets);
    let packet = f.reserve(MediaKind::Video);
    let fact = output_fact(&f, &binding, &packet, MediaOutputFactKind::VideoBackendAccepted, 1);
    assert_eq!(f.scope.record_media_output(fact.clone(), clock_now_ns()), Err(CoreError::InvalidState));
    f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
    let mut bad = fact.clone(); bad.binding.key.host_generation += 1;
    assert_eq!(f.scope.record_media_output(bad, clock_now_ns()), Err(CoreError::ForeignScope));
    for field in 0..3 {
        let mut bad = fact.clone();
        match field { 0 => bad.binding.renderer_generation += 1,
            1 => bad.binding.schedule_revision += 1, _ => bad.binding.programme_axis.lo += 1 }
        assert_eq!(f.scope.record_media_output(bad, clock_now_ns()), Err(CoreError::StaleAck));
    }
    let mut bad = fact.clone(); bad.sequence = 0;
    assert_eq!(f.scope.record_media_output(bad, clock_now_ns()), Err(CoreError::InvalidIdentity));
    let mut bad = fact.clone(); bad.actual_pts.ticks += 1;
    assert_eq!(f.scope.record_media_output(bad, clock_now_ns()), Err(CoreError::InvalidTime));
    let mut bad = fact.clone(); bad.kind = MediaOutputFactKind::AudioBackendAccepted;
    assert_eq!(f.scope.record_media_output(bad, clock_now_ns()), Err(CoreError::InvalidIdentity));
    assert_eq!(f.scope.record_media_output(fact.clone(), clock_now_ns()), Ok(()));
    assert_eq!(f.scope.record_media_output(fact.clone(), clock_now_ns()), Ok(()));
    let mut conflict = fact.clone(); conflict.kind = MediaOutputFactKind::VideoDecoded;
    assert_eq!(f.scope.record_media_output(conflict, clock_now_ns()), Err(CoreError::AckConflict));
    let mut duplicate = fact.clone(); duplicate.sequence = 2;
    assert_eq!(f.scope.record_media_output(duplicate, clock_now_ns()), Ok(()));
    assert_eq!(f.scope.record_media_output(fact, clock_now_ns()), Err(CoreError::StaleAck));
    assert!(f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap().is_none());
    f.release_packet_lease(packet.token); f.packet_returned(packet.token);
    f.finish(); idle();

    for leg in 0..5 {
        let (mut f, binding) = native_core_fixture(721 + leg, &assets);
        let mut sequence = 1;
        for kind in [MediaKind::Video, MediaKind::Audio] {
            let ordinals: &[u32] = match (kind, leg) {
                (MediaKind::Video, 0) => &[0],             // No second video sample.
                (MediaKind::Video, 1) => &[0, 2],          // Gap resets continuous coverage.
                (MediaKind::Video, 2) => &[16, 17],        // Independent pair, disjoint A/V.
                (MediaKind::Audio, 3) => &[0],             // No second audio sample.
                _ => &[0, 1],
            };
            for ordinal in 0..=*ordinals.last().unwrap() {
                let packet = accept_returned(&mut f, kind);
                assert_eq!(packet.binding.ordinal, ordinal);
                if !ordinals.contains(&ordinal) { continue; }
                let output = if kind == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted }
                             else { MediaOutputFactKind::AudioBackendAccepted };
                f.scope.record_media_output(output_fact(&f, &binding, &packet, output, sequence), clock_now_ns()).unwrap();
                sequence += 1;
                let decoded_ordinal = if leg == 4 { 1 } else { ordinals[0] };
                if kind == MediaKind::Video && ordinal == decoded_ordinal {
                    f.scope.record_media_output(output_fact(&f, &binding, &packet,
                        MediaOutputFactKind::VideoDecoded, sequence), clock_now_ns()).unwrap();
                    sequence += 1;
                }
            }
        }
        assert!(f.scope.prepare_media_startup(binding, clock_now_ns()).unwrap().is_none(),
            "missing/gap/disjoint/first-video-decoded leg {leg} must not authorize startup");
        f.finish(); idle();
    }
    println!("V1_NATIVE_OUTPUT typedIdentity=1 duplicateDoesNotAddCoverage=1 insufficientLegs=5 firstVideoOwnDecodeRequired=1 nativeCallbacks=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_native_exact_common_origin_mapping_and_unrepresentable_audio() {
    idle();
    let assets = read_inputs();
    for (leg, unit, pdt, programme, origin) in [
        (0, 0, "1970-01-01T00:00:00Z", time(0, 1), time(0, 1)),
        (1, 1, "1970-01-01T00:00:16Z", time(16, 1), time(0, 1)),
        (2, 1, "2026-11-18T00:00:16.123456789Z", time(1794960016123456789, 1000000000),
            time(1794960000123456789, 1000000000)),
    ] {
        let mut f = Fixture::new(730 + leg, limits());
        let pair = f.prepare_dates_duration(unit, &assets, "16", [pdt, pdt], [programme, programme]);
        for (playlist, init) in &pair {
            let track = if init.kind == MediaKind::Video { "video" } else { "audio" };
            f.unit(playlist, init, &assets[media_path(track, unit)]).unwrap();
        }
        let binding = renderer_binding(&f);
        let mut invalid = binding.clone(); invalid.renderer_generation = 0;
        assert_eq!(f.scope.bind_media_renderer(invalid, clock_now_ns()), Err(CoreError::InvalidIdentity));
        let mapping = f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
        assert_eq!(mapping.origin_programme, origin);
        assert_eq!(f.scope.bind_media_renderer(binding.clone(), clock_now_ns()), Ok(mapping));
        let mut stale = binding.clone(); stale.schedule_revision += 1;
        assert_eq!(f.scope.bind_media_renderer(stale, clock_now_ns()), Err(CoreError::StaleAck));
        f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
        for (kind, count, step) in [(MediaKind::Video, 400, 7680i64), (MediaKind::Audio, 750, 4096i64)] {
            for ordinal in 0..count {
                let packet = f.reserve(kind);
                assert_eq!(packet.binding.ordinal, ordinal);
                let (raw_scale, raw_step) = if kind == MediaKind::Video { (12800, 512) } else { (48000, 1024) };
                assert_eq!((packet.binding.pts.ticks, packet.binding.pts.scale),
                    (i64::from(unit) * 16 * i64::from(raw_scale) + i64::from(ordinal) * raw_step, raw_scale));
                let actual = f.scope.media_render_timing(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                let expected = i64::from(unit) * 3072000 + i64::from(ordinal) * step;
                for value in [actual.pts, actual.dts] {
                    assert_eq!(value.epoch, 0);
                    assert!(value.scale > 0 && value.scale <= i32::MAX as u32);
                    assert_eq!(i128::from(value.ticks) * 192000, i128::from(expected) * i128::from(value.scale));
                }
                assert_eq!(i128::from(actual.duration.ticks) * 192000,
                    i128::from(step) * i128::from(actual.duration.scale));
                f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                f.release_packet_lease(packet.token); f.packet_returned(packet.token);
            }
            assert!(f.scope.reserve_media_packet(kind, clock_now_ns()).unwrap().is_none());
        }
        f.finish(); idle();
    }
    let mut f = Fixture::new(734, limits());
    let pair = f.prepare_dates_duration(0, &assets, "16",
        ["1970-01-01T00:00:00Z", "1970-01-01T00:00:00.000000001Z"],
        [time(0, 1), time(1, 1000000000)]);
    for (playlist, init) in &pair {
        let track = if init.kind == MediaKind::Video { "video" } else { "audio" };
        f.unit(playlist, init, &assets[media_path(track, 0)]).unwrap();
    }
    let binding = renderer_binding(&f);
    assert_eq!(f.scope.bind_media_renderer(binding, clock_now_ns()), Err(CoreError::InvalidTime));
    // Whole-unit qualification failed before a mapping was published; no platform action exists here.
    assert_eq!(f.scope.media_snapshot().unwrap().queued, 1150);
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
    let packet = f.reserve(MediaKind::Video);
    assert_eq!(f.scope.media_render_timing(f.key.clone(), packet.token, clock_now_ns()), Err(CoreError::InvalidState));
    f.release_packet_lease(packet.token); f.packet_returned(packet.token);
    f.finish(); idle();
    println!("V1_NATIVE_MAPPING fullSampleValues=3450 commonOrigin=3 unit001NotZeroed=1 audioOneNanosecondRejected=1 nativeCMTime=UNPROVEN");
}

fn flat_scope_key(key: &ScopeKey) -> TVERustScopeKey {
    TVERustScopeKey { source_hi: key.source.hi, source_lo: key.source.lo,
        source_generation: key.source_generation, request_hi: key.request.hi,
        request_lo: key.request.lo, host_generation: key.host_generation,
        clock_domain_hi: key.clock_domain.hi, clock_domain_lo: key.clock_domain.lo }
}

// Owns only this test's admitted scalar charge and primary token. No C memory,
// CMBlockBuffer or actual FreeBlock is fabricated by this contract-only fixture.
struct ContextCharge<'a> {
    fixture: &'a mut Fixture,
    token: u64,
    lease: u64,
    handle: u64,
    bytes: u32,
    attempted: bool,
}
impl<'a> ContextCharge<'a> {
    fn new(fixture: &'a mut Fixture, packet: &MediaPacket) -> Self {
        let handle = fixture.scope.resource_scope_handle();
        let key = flat_scope_key(&fixture.key);
        assert_eq!(unsafe { tve_rust_media_block_admit(1, handle, &key, 64,
            packet.token, packet.lease, 144, clock_now_ns()) }, 0);
        Self { fixture, token: packet.token, lease: packet.lease, handle, bytes: 144, attempted: false }
    }
    fn return_primary(&mut self) {
        let record = self.fixture.packets.iter_mut().find(|p| p.0 == self.token).unwrap();
        if let Some(lease) = record.1.take() {
            // kind2 is the actual public no-allocation/failure cleanup entry, not a fake callback.
            let status = tve_rust_host_lease_return(1, lease, 2);
            if status != 0 { cleanup_error("context primary", status); }
            assert_eq!(status, 0);
        }
    }
    fn finish(&mut self, return_status: i32) -> i32 {
        self.attempted = true; // No blind retry if the real finish itself fails.
        let key = flat_scope_key(&self.fixture.key);
        let status = unsafe { tve_rust_media_block_finish(1, self.handle, &key, 64,
            self.token, self.lease, self.bytes, return_status) };
        if status == 0 || status == CoreError::HostFailure as i32 {
            self.fixture.packets.retain(|p| p.0 != self.token);
        }
        status
    }
}
impl Drop for ContextCharge<'_> {
    fn drop(&mut self) {
        if self.attempted { return; }
        // Avoid assertions/panic while unwinding. The original Fixture remains
        // responsible for every unrelated packet, buffer, Stop and terminal.
        if let Some(record) = self.fixture.packets.iter_mut().find(|p| p.0 == self.token) {
            if let Some(lease) = record.1.take() {
                let status = tve_rust_host_lease_return(1, lease, 2);
                if status != 0 { cleanup_error("context unwind primary", status); }
            }
        }
        let status = self.finish(0);
        if status != 0 { cleanup_error("context unwind finish", status); }
    }
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_native_context_scalar_identity_charge_and_last_finish_contract() {
    idle();
    assert_eq!((std::mem::size_of::<TVERustScopeKey>(), std::mem::align_of::<TVERustScopeKey>()), (64, 8));
    let assets = read_inputs();
    for leg in 0..4 {
        let (mut f, _) = native_core_fixture(740 + leg, &assets);
        let packet = f.reserve(MediaKind::Video);
        f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
        let handle = f.scope.resource_scope_handle();
        let key = flat_scope_key(&f.key);
        let before = f.scope.media_snapshot().unwrap().dynamic_metadata_bytes;
        assert_eq!(unsafe { tve_rust_media_block_admit(2, handle, std::ptr::null(), 0,
            packet.token, packet.lease, 144, clock_now_ns()) }, CoreError::WrongAbi as i32);
        assert_eq!(unsafe { tve_rust_media_block_admit(1, handle, std::ptr::null(), 64,
            packet.token, packet.lease, 144, clock_now_ns()) }, CoreError::InvalidIdentity as i32);
        assert_eq!(unsafe { tve_rust_media_block_admit(1, handle, &key, 63,
            packet.token, packet.lease, 144, clock_now_ns()) }, CoreError::InvalidIdentity as i32);
        let storage = [0u64; 9];
        let unaligned = unsafe { storage.as_ptr().cast::<u8>().add(1).cast::<TVERustScopeKey>() };
        assert_eq!(unsafe { tve_rust_media_block_admit(1, handle, unaligned, 64,
            packet.token, packet.lease, 144, clock_now_ns()) }, CoreError::InvalidIdentity as i32);
        for bytes in [143, 257] {
            assert_eq!(unsafe { tve_rust_media_block_admit(1, handle, &key, 64,
                packet.token, packet.lease, bytes, clock_now_ns()) }, CoreError::Budget as i32);
        }
        assert_eq!(f.scope.media_snapshot().unwrap().dynamic_metadata_bytes, before);
        let mut charge = ContextCharge::new(&mut f, &packet);
        assert_eq!(charge.fixture.scope.media_snapshot().unwrap().dynamic_metadata_bytes, before + 144);
        assert_eq!(unsafe { tve_rust_media_block_admit(1, handle, &key, 64,
            packet.token, packet.lease, 144, clock_now_ns()) }, CoreError::InvalidState as i32);
        assert_eq!(unsafe { tve_rust_media_block_finish(1, handle, &key, 64,
            packet.token, packet.lease, 144, 0) }, CoreError::InvalidState as i32, "primary still live");
        charge.return_primary();
        assert_eq!(charge.fixture.scope.media_packet_returned(charge.fixture.key.clone(), packet.token),
            Err(CoreError::InvalidState), "context charge outlives the primary lease");
        let mut foreign = flat_scope_key(&charge.fixture.key); foreign.host_generation += 1;
        assert_eq!(unsafe { tve_rust_media_block_finish(1, handle, &foreign, 64,
            packet.token, packet.lease, 144, 0) }, CoreError::StaleAck as i32);
        assert_eq!(unsafe { tve_rust_media_block_finish(1, handle, &key, 64,
            packet.token, packet.lease, 145, 0) }, CoreError::InvalidState as i32);
        if leg == 1 { charge.fixture.scope.stop_media(None).unwrap(); }
        if leg == 3 { charge.fixture.scope.stop_media(Some(CoreError::Extent)).unwrap(); }
        if leg == 1 || leg == 3 {
            let debt = charge.fixture.scope.media_snapshot().unwrap();
            assert!(debt.logical_done && !debt.physical_returned);
            assert!(debt.dynamic_metadata_bytes >= 144);
        }
        let failure = leg >= 2;
        assert_eq!(charge.finish(if failure { CoreError::HostFailure as i32 } else { 0 }),
            if failure { CoreError::HostFailure as i32 } else { 0 });
        assert_eq!(unsafe { tve_rust_media_block_finish(1, handle, &key, 64,
            packet.token, packet.lease, 144, 0) }, CoreError::StaleAck as i32);
        if failure {
            assert_eq!(charge.fixture.scope.media_snapshot().unwrap().first_error,
                Some(if leg == 3 { CoreError::Extent } else { CoreError::HostFailure }));
        }
        drop(charge);
        f.finish(); idle();
        let (next, _) = native_core_fixture(740 + leg, &assets);
        assert_ne!(next.scope.resource_scope_handle(), handle);
        assert_eq!(next.key.source, Id128 { hi: key.source_hi, lo: key.source_lo });
        assert_eq!(unsafe { tve_rust_media_block_finish(1, handle, &key, 64,
            packet.token, packet.lease, 144, 0) }, CoreError::StaleAck as i32);
        assert_eq!(next.scope.media_snapshot().unwrap().queued, 1150);
        next.finish(); idle();
    }
    println!("V1_NATIVE_CONTEXT scalarLayout=64 charge=144 legs=4 firstCausePreserved=1 sameKeyNewInstanceProtected=1 actualCMBlock=UNPROVEN");
}


#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn m2_recovery_lifecycle_linearization() {
    idle();
    let assets = read_inputs();
    for order in 0..5 {
        let (mut f, binding, delayed) = m2_running(Fixture::new(950 + order, limits()), &assets);
        let issued = f.scope.advance_media(MediaControlEvent::Platform {
            fact: m2_platform(&binding, 1, time(141, 10)),
        }, clock_now_ns()).unwrap();
        let hold = issued.effect.expect("real source/output shortage must issue Hold");
        assert_eq!(hold.kind, MediaEffectKind::Hold);
        let born = f.scope.media_recovery_snapshot().unwrap();
        assert_eq!(born.phase, MediaRecoveryPhase::HoldIssued);
        assert!(born.held_clock.is_none() && born.programme_target.is_none());
        assert_eq!(born.claimed_effects, 0);
        if order == 0 {
            // Complete output of genuinely accepted old-tail tokens; never move
            // the clock backwards or inject a pending token/Ready permission.
            for (index, packet) in delayed.iter().enumerate() {
                f.scope.record_media_output(output_fact(&f, &binding, packet,
                    MediaOutputFactKind::VideoBackendAccepted, 2000 + index as u64), clock_now_ns()).unwrap();
                if packet.binding.ordinal == 399 {
                    f.release_packet_lease(packet.token);
                    f.packet_returned(packet.token);
                }
            }
            let restored = f.scope.claim_media_effect(hold.clone(),
                m2_platform(&binding, 2, time(141, 10)), clock_now_ns()).unwrap();
            assert!(restored.effect.is_none(), "Ok alone is not an effect claim");
            assert_eq!(restored.rejected, Some(MediaRecoveryReject::SupplyRestored));
            assert!(restored.observe_at_ns.is_some());
            let running = f.scope.media_recovery_snapshot().unwrap();
            assert_eq!(running.phase, MediaRecoveryPhase::Running);
            assert_eq!((running.episode, running.born_ns, running.deadline_ns),
                (born.episode, born.born_ns, born.deadline_ns));
            assert!(running.held_clock.is_none() && running.programme_target.is_none());
            assert!(running.pending_command.is_none());
            assert_eq!(running.claimed_effects, 0);
            let again = f.scope.advance_media(MediaControlEvent::Platform {
                fact: m2_platform(&binding, 3, time(15, 1)),
            }, clock_now_ns()).unwrap().effect.expect("later shortage reuses the armed episode");
            assert_ne!(again.command_id, hold.command_id);
            let pending = f.scope.media_recovery_snapshot().unwrap();
            assert_eq!((pending.episode, pending.born_ns, pending.deadline_ns),
                (born.episode, born.born_ns, born.deadline_ns));
            assert!(matches!(f.scope.claim_media_effect(hold,
                m2_platform(&binding, 4, time(15, 1)), clock_now_ns()), Err(CoreError::StaleAck)));
            assert_eq!(f.scope.media_recovery_snapshot().unwrap().pending_command, Some(again));
        } else if order == 1 {
            f.scope.advance_media(MediaControlEvent::Stop { error: None }, clock_now_ns()).unwrap();
            assert!(matches!(f.scope.claim_media_effect(hold,
                m2_platform(&binding, 2, time(141, 10)), clock_now_ns()), Err(CoreError::Revoked)));
            let stopped = f.scope.media_recovery_snapshot().unwrap();
            assert!(stopped.revoked && stopped.pending_command.is_none());
            assert_eq!(stopped.claimed_effects, 0);
            assert!(stopped.held_clock.is_none() && stopped.programme_target.is_none());
        } else if order == 4 {
            let claimed = f.scope.claim_media_effect(hold.clone(),
                m2_platform(&binding, 2, time(141, 10)), clock_now_ns()).unwrap();
            if let Some(effect) = &claimed.effect { f.media_effects.push(effect.clone()); }
            assert_eq!(claimed.effect, Some(hold.clone()));
            assert_eq!(f.scope.ack_media_effect(MediaEffectReceipt { command: hold.clone(), succeeded: false,
                actuation_sequence: 2, actual_clock: time(113, 8), actual_target: time(141, 10),
                rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() }), Err(CoreError::HostFailure));
            f.media_effects.retain(|effect| effect.command_id != hold.command_id);
            let failed = f.scope.media_recovery_snapshot().unwrap();
            assert!(failed.revoked && !failed.resumed && failed.held_clock.is_none());
            assert_eq!(failed.claimed_effects, 0);
            assert_eq!(failed.last_effect_receipt.as_ref().map(|r| r.succeeded), Some(false));
            assert_eq!(failed.last_effect_ack, None);
            assert_eq!(f.scope.snapshot().first_error, Some(CoreError::HostFailure));
        } else {
            let claimed = f.scope.claim_media_effect(hold.clone(),
                m2_platform(&binding, 2, time(141, 10)), clock_now_ns()).unwrap();
            if let Some(effect) = &claimed.effect { f.media_effects.push(effect.clone()); }
            assert_eq!(claimed.effect, Some(hold.clone())); // RAII already guards a successful claim.
            f.scope.advance_media(MediaControlEvent::Stop { error: None }, clock_now_ns()).unwrap();
            assert_eq!(f.scope.media_native_terminal(terminal(f.key.clone())), Err(CoreError::InvalidState),
                "terminal publication must reject outstanding claimed effects");
            let stopped = f.scope.media_recovery_snapshot().unwrap();
            assert_eq!(stopped.claimed_effects, 1);
            assert!(!f.scope.media_snapshot().unwrap().physical_returned,
                "zero native counters cannot erase an unreturned claimed effect");
            assert!(hold.render_target.is_none(), "H does not exist before the Hold ACK");
            let target = time(141, 10); // Typed platform actuation target, not an invented H.
            let receipt = MediaEffectReceipt { command: hold.clone(), succeeded: order == 2,
                actuation_sequence: 2, actual_clock: time(113, 8), actual_target: target,
                rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() };
            assert_eq!(f.scope.ack_media_effect(receipt), Ok(MediaStartupAck::LateCleanupOnly));
            f.media_effects.retain(|effect| effect.command_id != hold.command_id);
            let late = f.scope.media_recovery_snapshot().unwrap();
            assert_eq!(late.claimed_effects, 0);
            assert!(late.revoked && !late.resumed);
            assert!(late.held_clock.is_none() && late.programme_target.is_none());
            assert_eq!(late.last_effect_ack, Some(MediaStartupAck::LateCleanupOnly));
            assert_eq!(late.last_effect_receipt.as_ref().map(|r| r.succeeded), Some(order == 2));
            assert_eq!(f.scope.snapshot().first_error, None, "late failed receipt cannot rewrite normal Stop cause");
        }
        f.finish();
        idle();
    }
    println!("M2_CORE_LIFECYCLE restoredBeforeClaim=armedSameDeadline stopBeforeClaim=noEffect claimBeforeStop=lateDebtReturned platformRecovery=UNPROVEN");
}



#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn m2_recovery_authority_and_timeline() {
    idle();
    let assets = read_inputs();
    let (mut f, binding, delayed) = m2_running(Fixture::new(960, limits()), &assets);
    let hold = f.scope.advance_media(MediaControlEvent::Platform {
        fact: m2_platform(&binding, 1, time(141, 10)),
    }, clock_now_ns()).unwrap().effect.expect("source-authorized Hold");
    let before = f.scope.media_recovery_snapshot().unwrap();
    // A genuinely issued command from another live source is not authority for
    // this second scope; do not invent a nonempty reader/profile to pass it.
    let (foreign, _foreign_binding, _foreign_tail) = m2_running(Fixture::new(961, limits()), &assets);
    let other_before = foreign.scope.media_recovery_snapshot().unwrap();
    assert!(matches!(foreign.scope.claim_media_effect(hold.clone(),
        m2_platform(&binding, 2, time(141, 10)), clock_now_ns()), Err(CoreError::StaleAck)));
    let other_after = foreign.scope.media_recovery_snapshot().unwrap();
    assert_eq!(other_after.source_revision, other_before.source_revision);
    assert!(other_after.pending_command.is_none());
    assert_eq!(other_after.claimed_effects, 0);
    foreign.finish();

    let claimed = f.scope.claim_media_effect(hold.clone(),
        m2_platform(&binding, 2, time(141, 10)), clock_now_ns()).unwrap();
    if let Some(effect) = &claimed.effect { f.media_effects.push(effect.clone()); }
    assert_eq!(claimed.effect, Some(hold.clone()));
    assert!(hold.render_target.is_none());
    let target = time(141, 10);
    let returned_h = time(113, 8); // 14.125, distinct from the observed/requested14.1.
    let receipt = MediaEffectReceipt { command: hold.clone(), succeeded: true,
        actuation_sequence: 2, actual_clock: returned_h, actual_target: target,
        rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() };
    assert_eq!(f.scope.ack_media_effect(receipt.clone()), Ok(MediaStartupAck::Applied));
    f.media_effects.retain(|effect| effect.command_id != hold.command_id);
    assert_eq!(f.scope.ack_media_effect(receipt), Ok(MediaStartupAck::DuplicateIgnored));
    let held = f.scope.media_recovery_snapshot().unwrap();
    assert_eq!(held.held_clock, Some(returned_h));
    assert_eq!(held.programme_target, Some(returned_h), "zero programme origin plus returned H, not requested target");
    assert_eq!((held.episode, held.born_ns, held.deadline_ns),
        (before.episode, before.born_ns, before.deadline_ns));

    // The actual old accepted tail must reach16 before a candidate can bridge
    // it. Later output is allowed to extend coverage, never the already fixed T.
    for (index, packet) in delayed.iter().enumerate() {
        f.scope.record_media_output(output_fact(&f, &binding, packet,
            MediaOutputFactKind::VideoBackendAccepted, 2000 + index as u64), clock_now_ns()).unwrap();
        if packet.binding.ordinal == 399 {
            f.release_packet_lease(packet.token);
            f.packet_returned(packet.token);
        }
    }
    assert_eq!(f.scope.media_recovery_snapshot().unwrap().programme_target, Some(returned_h));

    let mut next = f.scope.advance_media(MediaControlEvent::Wake, clock_now_ns()).unwrap();
    let mut completed = 0;
    while let Some(request) = next.fetch.clone() {
        assert!(completed < 6, "only two refreshed children, optional two init, and001 pair");
        assert!(request.kind != FetchKind::Master, "continuation cannot silently change source");
        let bytes = m2_source_bytes(&request, &assets, true);
        next = m2_complete(&mut f, &request, &bytes);
        completed += 1;
    }
    assert!(completed >= 4);
    let install = next.effect.expect("complete real parse and old tail produce one InstallContinuation");
    assert_eq!(install.kind, MediaEffectKind::InstallContinuation);
    assert_eq!(install.programme_target, Some(returned_h));
    assert!(f.scope.reserve_media_packet(MediaKind::Video, clock_now_ns()).unwrap().is_none(),
        "input commit alone must not expose candidate tokens before Install ACK");
    let mut wrong = install.clone(); wrong.binding.programme_axis = id(9999);
    let mut fact = m2_platform(&binding, 3, returned_h);
    fact.rate_is_zero = true; fact.rate_is_one = false;
    assert!(matches!(f.scope.claim_media_effect(wrong, fact.clone(), clock_now_ns()), Err(CoreError::StaleAck)));
    let claimed = f.scope.claim_media_effect(install.clone(), fact, clock_now_ns()).unwrap();
    if let Some(effect) = &claimed.effect { f.media_effects.push(effect.clone()); }
    assert_eq!(claimed.effect, Some(install.clone()));
    assert_eq!(f.scope.ack_media_effect(MediaEffectReceipt { command: install.clone(), succeeded: true,
        actuation_sequence: 3, actual_clock: returned_h, actual_target: returned_h,
        rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() }), Ok(MediaStartupAck::Applied));
    f.media_effects.retain(|effect| effect.command_id != install.command_id);
    f.scope.media_ingress_supply(f.key.clone(), 2, 4, 4, clock_now_ns()).unwrap();
    let mut first_candidates = vec![];
    for kind in [MediaKind::Video, MediaKind::Audio] {
        let packet = f.reserve(kind);
        assert_eq!(packet.binding.unit.msn, 1);
        let projected = f.scope.media_render_timing(f.key.clone(), packet.token, clock_now_ns()).unwrap();
        assert_eq!(projected.binding, binding, "source revision must not replace render schedule/origin");
        assert_eq!(compare_time(projected.pts, time(16, 1)), Ok(0));
        first_candidates.push((kind, packet));
    }
    let published = f.scope.media_recovery_snapshot().unwrap();
    assert!(published.source_revision > before.source_revision);
    assert_eq!(published.programme_target, Some(returned_h));
    assert!(!published.resumed && !published.functional_resume_observed);
    // A prior Applied Install cannot become the ACK of a later failed Resume.
    // Feed real candidate tokens through the same output ledger to T+5 first.
    let mut sequence = 3000;
    for (kind, first) in first_candidates {
        let count = if kind == MediaKind::Video { 80 } else { 150 };
        for ordinal in 0..count {
            let packet = if ordinal == 0 { first.clone() } else { f.reserve(kind) };
            f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
            if kind == MediaKind::Video {
                f.scope.record_media_output(output_fact(&f, &binding, &packet,
                    MediaOutputFactKind::VideoDecoded, sequence), clock_now_ns()).unwrap();
                sequence += 1;
            }
            let output = if kind == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted }
                         else { MediaOutputFactKind::AudioBackendAccepted };
            f.scope.record_media_output(output_fact(&f, &binding, &packet, output, sequence), clock_now_ns()).unwrap();
            sequence += 1;
            f.release_packet_lease(packet.token);
            f.packet_returned(packet.token);
        }
    }
    let mut fact = m2_platform(&binding, 4, returned_h);
    fact.rate_is_zero = true; fact.rate_is_one = false;
    let resume = f.scope.advance_media(MediaControlEvent::Platform { fact }, clock_now_ns()).unwrap()
        .effect.expect("real candidate output coverage reaches original dual-track reserve");
    assert_eq!(resume.kind, MediaEffectKind::Resume);
    let mut latest = m2_platform(&binding, 5, returned_h);
    latest.rate_is_zero = true; latest.rate_is_one = false;
    let claimed = f.scope.claim_media_effect(resume.clone(), latest, clock_now_ns()).unwrap();
    if let Some(effect) = &claimed.effect { f.media_effects.push(effect.clone()); }
    assert_eq!(claimed.effect, Some(resume.clone()));
    assert_eq!(f.scope.ack_media_effect(MediaEffectReceipt { command: resume.clone(), succeeded: false,
        actuation_sequence: 4, actual_clock: returned_h, actual_target: returned_h,
        rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() }), Err(CoreError::HostFailure));
    f.media_effects.retain(|effect| effect.command_id != resume.command_id);
    let failed = f.scope.media_recovery_snapshot().unwrap();
    assert!(failed.revoked && !failed.resumed && !failed.functional_resume_observed);
    assert_eq!(failed.claimed_effects, 0);
    assert_eq!(failed.last_effect_ack, None);
    assert_eq!(failed.last_effect_receipt.as_ref().map(|r| r.command.kind), Some(MediaEffectKind::Resume));
    assert_eq!(failed.last_effect_receipt.as_ref().map(|r| r.succeeded), Some(false));
    assert_eq!(f.scope.snapshot().first_error, Some(CoreError::HostFailure));
    f.finish();
    idle();
    for variant in 0..2 {
        let (mut f, binding, delayed) = m2_running(Fixture::new(970 + variant, limits()), &assets);
        let hold = f.scope.advance_media(MediaControlEvent::Platform {
            fact: m2_platform(&binding, 1, time(141, 10)),
        }, clock_now_ns()).unwrap().effect.unwrap();
        let claimed = f.scope.claim_media_effect(hold.clone(),
            m2_platform(&binding, 2, time(141, 10)), clock_now_ns()).unwrap();
        if let Some(effect) = &claimed.effect { f.media_effects.push(effect.clone()); }
        assert_eq!(claimed.effect, Some(hold.clone()));
        assert_eq!(f.scope.ack_media_effect(MediaEffectReceipt { command: hold.clone(), succeeded: true,
            actuation_sequence: 2, actual_clock: returned_h, actual_target: time(141, 10),
            rate_is_zero: true, rate_is_one: false, native_monotonic_ns: clock_now_ns() }), Ok(MediaStartupAck::Applied));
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
        let mut failure = None;
        let mut completed = 0;
        while let Some(request) = step.fetch.clone() {
            assert!(completed < 6);
            let mut bytes = m2_source_bytes(&request, &assets, true);
            if request.kind == FetchKind::VideoPlaylist {
                let text = String::from_utf8(bytes).unwrap();
                bytes = if variant == 0 {
                    // Candidate video starts17 while old accepted video ends16;
                    // the audio timeline stays untouched. No rebase can fill it.
                    text.replace("1970-01-01T00:00:16Z", "1970-01-01T00:00:17Z").into_bytes()
                } else {
                    // Same old MSN with a different resource is not a revision
                    // that may silently rewrite an already accepted authority.
                    text.replace("video/segment-a1-000.m4s", "video/segment-a1-001.m4s").into_bytes()
                };
            }
            match m2_complete_result(&mut f, &request, &bytes) {
                Ok(next) => step = next,
                Err(error) => { failure = Some(error); break; }
            }
            completed += 1;
        }
        assert_eq!(failure, Some(if variant == 0 { CoreError::InvalidTime } else { CoreError::InvalidIdentity }));
        let rejected = f.scope.media_recovery_snapshot().unwrap();
        if variant == 0 { assert_eq!(rejected.first_reject, Some(MediaRecoveryReject::NoCommonProgrammeCoverage)); }
        assert!(rejected.revoked && !rejected.installed && !rejected.resumed && !rejected.functional_resume_observed);
        assert_eq!((rejected.claimed_effects, rejected.candidate_video_outputs, rejected.candidate_audio_outputs), (0, 0, 0));
        assert!(rejected.pending_command.is_none());
        f.finish();
        idle();
    }
    // Reuse the real source/parser and public ownership path. These platform
    // facts exercise the Core boundary; they are not AV queue/output evidence.
    // 0: valid pending restoration; 1: missing context; 2: dead sample lease.
    // Every assertion is guarded by Fixture/ContextCharge's existing RAII.
    for scenario in 0..3 {
        let (mut f, binding, h) = m2_installed(Fixture::new(980 + scenario, limits()), &assets);
        let held_fact = |sequence| {
            let mut fact = m2_platform(&binding, sequence, h);
            fact.rate_is_zero = true; fact.rate_is_one = false;
            fact.audio_ready = false; fact.free_audio_slots = 0;
            fact
        };
        let mut sequence = 4000;
        let mut decoded_video = vec![];
        let audio_prefix = if scenario == 2 { 146 } else { 1 };
        for (kind, count) in [(MediaKind::Video, 80), (MediaKind::Audio, audio_prefix)] {
            for ordinal in 0..count {
                let packet = f.reserve(kind);
                assert_eq!((packet.binding.unit.msn, packet.binding.ordinal), (1, ordinal));
                assert_eq!(packet.schedule_revision, 2);
                let timing = f.scope.media_render_timing(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                assert_eq!(timing.binding, binding, "source revision is not render schedule revision");
                f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                if kind == MediaKind::Video {
                    f.scope.record_media_output(output_fact(&f, &binding, &packet,
                        MediaOutputFactKind::VideoDecoded, sequence), clock_now_ns()).unwrap();
                    decoded_video.push(packet.clone());
                } else {
                    f.scope.record_media_output(output_fact(&f, &binding, &packet,
                        MediaOutputFactKind::AudioBackendAccepted, sequence), clock_now_ns()).unwrap();
                }
                sequence += 1;
                f.release_packet_lease(packet.token);
                f.packet_returned(packet.token);
            }
        }
        // Parsed source and five seconds of VideoDecoded still do not provide
        // VideoBackendAccepted coverage. Retained token bindings are values,
        // as in m2_running's existing delayed-output vector, not native custody.
        let decoded_only = f.scope.advance_media(MediaControlEvent::Platform {
            fact: held_fact(4),
        }, clock_now_ns()).unwrap();
        assert!(decoded_only.effect.is_none());
        assert_eq!(decoded_only.phase, MediaRecoveryPhase::PublishingHeld);
        assert_eq!(f.scope.media_recovery_snapshot().unwrap().candidate_video_outputs, 0);
        for packet in decoded_video {
            f.scope.record_media_output(output_fact(&f, &binding, &packet,
                MediaOutputFactKind::VideoBackendAccepted, sequence), clock_now_ns()).unwrap();
            sequence += 1;
        }
        // H=14.125, E=19.125. Video reaches19.2. The short AAC prefix
        // remains below E; scenario2 is exactly one AAC sample short.
        let resume = f.scope.advance_media(MediaControlEvent::Platform {
            fact: held_fact(5),
        }, clock_now_ns()).unwrap().effect.expect("live Queued AAC supplements the short accepted prefix");
        assert_eq!(resume.kind, MediaEffectKind::Resume);
        let issued = f.scope.media_recovery_snapshot().unwrap();
        assert_eq!((issued.held_clock, issued.programme_target, issued.source_revision), (Some(h), Some(h), 2));
        assert_eq!((issued.candidate_video_outputs, issued.candidate_audio_outputs), (80, audio_prefix));
        assert!(!issued.resumed && !issued.functional_resume_observed);
        // An already-admitted capacity turn can reserve before the later
        // renderer enqueue turn constructs Accepted/context/pending custody.
        let pending = f.reserve(MediaKind::Audio);
        assert_eq!(pending.binding.ordinal, audio_prefix);
        let timing = f.scope.media_render_timing(f.key.clone(), pending.token, clock_now_ns()).unwrap();
        if scenario == 2 {
            assert_eq!(compare_time(timing.pts, time(7168, 375)), Ok(0));
            assert_eq!(compare_time(timing.duration, time(8, 375)), Ok(0));
            assert_eq!(compare_time(timing.pts, time(153, 8)), Ok(-1));
            assert_eq!(compare_time(time(7176, 375), time(153, 8)), Ok(1));
        }
        let custody = f.scope.media_snapshot().unwrap();
        let lower = clock_now_ns();
        let withdrawn = f.scope.claim_media_effect(resume.clone(), held_fact(6), clock_now_ns()).unwrap();
        let upper = clock_now_ns();
        assert!(withdrawn.effect.is_none(), "a withdrawn command conveys no actuation authority");
        assert_eq!(withdrawn.phase, MediaRecoveryPhase::PublishingHeld);
        let wake = withdrawn.observe_at_ns.expect("normal withdrawal retains the original bounded wake");
        assert!(wake >= issued.deadline_ns.min(lower.checked_add(1_000_000_000).unwrap()));
        assert!(wake <= issued.deadline_ns.min(upper.checked_add(1_000_000_000).unwrap()));
        let waiting = f.scope.media_recovery_snapshot().unwrap();
        assert_eq!((waiting.episode, waiting.born_ns, waiting.deadline_ns),
            (issued.episode, issued.born_ns, issued.deadline_ns));
        assert_eq!((waiting.held_clock, waiting.programme_target, waiting.source_revision, waiting.installed),
            (issued.held_clock, issued.programme_target, issued.source_revision, issued.installed));
        assert_eq!(waiting.first_reject, issued.first_reject);
        assert_eq!(waiting.last_effect_receipt, issued.last_effect_receipt);
        assert_eq!(waiting.last_effect_ack, issued.last_effect_ack);
        assert!(waiting.pending_command.is_none() && waiting.claimed_effects == 0);
        assert!(!waiting.revoked && !waiting.resumed && !waiting.functional_resume_observed);
        assert_eq!(f.scope.snapshot().first_error, None);
        let after = f.scope.media_snapshot().unwrap();
        assert_eq!((after.queued, after.reserved, after.accepted, after.queued_bytes),
            (custody.queued, custody.reserved, custody.accepted, custody.queued_bytes));
        assert!(matches!(f.scope.claim_media_effect(resume.clone(), held_fact(6), clock_now_ns()),
            Err(CoreError::StaleAck)));
        let pending_fact = |sequence| {
            let mut fact = held_fact(sequence);
            fact.audio_pending = Some(MediaPendingSample { token: pending.token,
                pts: timing.pts, duration: timing.duration });
            fact
        };
        // A pending field alone does not qualify a still-Reserved token.
        assert!(f.scope.advance_media(MediaControlEvent::Platform { fact: pending_fact(7) },
            clock_now_ns()).unwrap().effect.is_none());
        f.scope.accept_media_packet(f.key.clone(), pending.token, clock_now_ns()).unwrap();
        if scenario == 1 {
            assert!(matches!(f.scope.advance_media(MediaControlEvent::Platform {
                fact: pending_fact(8),
            }, clock_now_ns()), Err(CoreError::InvalidHandle)), "Accepted without a real context is not pending custody");
            assert_eq!(f.scope.snapshot().first_error, None, "Core Err is not an invented Host Stop receipt");
            f.scope.stop_media(Some(CoreError::InvalidHandle)).unwrap(); // Existing Host error-consumer input.
            f.finish();
            idle();
            continue;
        }
        let mut charge = ContextCharge::new(&mut f, &pending);
        let again = charge.fixture.scope.advance_media(MediaControlEvent::Platform {
            fact: pending_fact(8),
        }, clock_now_ns()).unwrap().effect.expect("real Accepted sample/context restores continuous reserve");
        assert_eq!(again.kind, MediaEffectKind::Resume);
        assert_ne!(again.command_id, resume.command_id);
        assert_eq!((again.episode, again.deadline_ns, again.render_target, again.source_revision),
            (resume.episode, resume.deadline_ns, resume.render_target, resume.source_revision));
        assert!(matches!(charge.fixture.scope.claim_media_effect(resume, pending_fact(9), clock_now_ns()),
            Err(CoreError::StaleAck)));
        if scenario == 2 {
            charge.return_primary(); // The real context remains charged while its primary is gone.
            assert!(matches!(charge.fixture.scope.claim_media_effect(again, pending_fact(10), clock_now_ns()),
                Err(CoreError::InvalidHandle)));
            assert_eq!(charge.fixture.scope.media_recovery_snapshot().unwrap().claimed_effects, 0);
            assert_eq!(charge.fixture.scope.snapshot().first_error, None);
            charge.fixture.scope.stop_media(Some(CoreError::InvalidHandle)).unwrap();
            assert_eq!(charge.finish(0), 0);
            drop(charge);
            f.finish();
            idle();
            continue;
        }
        let mut ready = pending_fact(10);
        ready.audio_ready = true; ready.free_audio_slots = 1;
        let claimed = charge.fixture.scope.claim_media_effect(again.clone(), ready, clock_now_ns()).unwrap();
        if let Some(effect) = &claimed.effect { charge.fixture.media_effects.push(effect.clone()); }
        assert_eq!(claimed.effect, Some(again.clone()));
        // A duplicate claim cannot withdraw an already-claimed physical debt,
        // even when the caller supplies no pending sample on the second call.
        assert!(matches!(charge.fixture.scope.claim_media_effect(again.clone(), held_fact(11), clock_now_ns()),
            Err(CoreError::StaleAck)));
        let claimed_state = charge.fixture.scope.media_recovery_snapshot().unwrap();
        assert_eq!(claimed_state.claimed_effects, 1);
        assert!(!claimed_state.resumed && !claimed_state.functional_resume_observed);
        assert_eq!(charge.fixture.scope.ack_media_effect(MediaEffectReceipt { command: again.clone(), succeeded: true,
            actuation_sequence: 4, actual_clock: h, actual_target: h,
            rate_is_zero: false, rate_is_one: true, native_monotonic_ns: clock_now_ns() }),
            Ok(MediaStartupAck::Applied));
        charge.fixture.media_effects.retain(|effect| effect.command_id != again.command_id);
        let applied = charge.fixture.scope.media_recovery_snapshot().unwrap();
        assert!(applied.resumed && !applied.functional_resume_observed);
        assert_eq!((applied.candidate_video_outputs, applied.candidate_audio_outputs), (80, 1),
            "reserve/claim/ACK must not fabricate backend output facts");
        charge.return_primary();
        assert_eq!(charge.finish(0), 0);
        drop(charge);
        f.finish();
        idle();
    }
    println!("M2_CORE_AUTHORITY actualSourceParse=1 foreignCommandRejected=1 returnedHFixed=1 installBeforeTokens=1 nonzero001=preserved queuedReserve=1 reservedWithdrawal=1 realPending=1 nativeRecovery=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn m3_member_completion_public_contract() {
    // Independent literal 001 oracle: H264 400 x 512/12800 and AAC750 x1024/48000.
    // These are Core contract facts, not claims about a native callback or picture.
    let assets = read_inputs();
    idle();
    {
        let mut f = Fixture::media_session(1100, limits());
        let pair = f.prepare(0, &assets);
        f.unit(&pair[0].0, &pair[0].1, &assets["video/segment-a1-000.m4s"]).unwrap();
        let before = f.scope.media_member_snapshot().unwrap();
        assert!(!before.sealed && !before.all_members_output_complete && !before.recovery_logically_complete);
        f.stop();
        let stopped = f.scope.media_member_snapshot().unwrap();
        assert!(stopped.stopped && !stopped.sealed && !stopped.all_members_output_complete);
        f.finish();
    }
    idle();
    // Missing D399 / B399 / A749, cross-ordinal intersection, complete without
    // Resume, actual context debt, and partial Stop share the real installed path.
    for leg in 0..7 {
        let (mut f, binding, h) = m2_installed(Fixture::media_session(1110 + leg, limits()), &assets);
        let installed = f.scope.media_member_snapshot().unwrap();
        let recovery = f.scope.media_recovery_snapshot().unwrap();
        assert!(recovery.episode.is_some());
        assert_eq!(installed.key, f.key);
        assert_eq!(installed.binding.as_ref(), Some(&binding));
        assert_eq!(installed.episode, recovery.episode);
        assert!(installed.sealed && installed.prior_tail_verified);
        assert_eq!(installed.source_revision, 2);
        assert_eq!(installed.targets.len(), 2);
        assert!(!installed.all_members_output_complete && !installed.recovery_logically_complete,
            "complete 000 must not credit the 001 cohort");
        let mut sequence = 4000;
        let mut missing = None;
        let mut cross_backend_zero = None;
        let mut last_fact = None;
        let mut context_packet = None;
        for (kind, total) in [(MediaKind::Video, 400), (MediaKind::Audio, 750)] {
            let count = if leg == 6 { if kind == MediaKind::Video { 200 } else { 375 } } else { total };
            for ordinal in 0..count {
                let packet = f.reserve(kind);
                assert_eq!((packet.binding.unit.msn, packet.binding.ordinal), (1, ordinal));
                assert_eq!(packet.schedule_revision, 2);
                f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                let kinds: &[MediaOutputFactKind] = if kind == MediaKind::Video {
                    &[MediaOutputFactKind::VideoDecoded, MediaOutputFactKind::VideoBackendAccepted]
                } else { &[MediaOutputFactKind::AudioBackendAccepted] };
                for output in kinds {
                    let fact = output_fact(&f, &binding, &packet, *output, sequence);
                    sequence += 1;
                    let tail_missing = (leg == 0 && kind == MediaKind::Video && ordinal == 399 && *output == MediaOutputFactKind::VideoDecoded)
                        || (leg == 1 && kind == MediaKind::Video && ordinal == 399 && *output == MediaOutputFactKind::VideoBackendAccepted)
                        || (leg == 2 && kind == MediaKind::Audio && ordinal == 749);
                    let cross_missing = leg == 3 && kind == MediaKind::Video
                        && ((ordinal == 0 && *output == MediaOutputFactKind::VideoBackendAccepted)
                            || (ordinal == 1 && *output == MediaOutputFactKind::VideoDecoded));
                    if tail_missing { missing = Some(fact); continue; }
                    if cross_missing {
                        if ordinal == 0 { cross_backend_zero = Some(fact); }
                        continue;
                    }
                    f.scope.record_media_output(fact.clone(), clock_now_ns()).unwrap();
                    last_fact = Some(fact);
                }
                if leg == 5 && kind == MediaKind::Audio && ordinal == 749 {
                    context_packet = Some(packet);
                } else {
                    f.release_packet_lease(packet.token);
                    f.packet_returned(packet.token);
                }
            }
        }
        let before = f.scope.media_member_snapshot().unwrap();
        assert_eq!(before.key, f.key);
        assert_eq!(before.binding.as_ref(), Some(&binding));
        assert_eq!(before.episode, f.scope.media_recovery_snapshot().unwrap().episode);
        let video = before.targets.iter().find(|t| t.kind == MediaKind::Video).unwrap();
        let audio = before.targets.iter().find(|t| t.kind == MediaKind::Audio).unwrap();
        assert_eq!((video.expected_members, audio.expected_members), (400, 750));
        assert_eq!((video.msn, audio.msn, video.source_revision, audio.source_revision), (1, 1, 2, 2));
        assert_ne!(video.unit_id, audio.unit_id);
        assert_eq!(video.dsn, 0); assert_eq!(audio.dsn, 0);
        assert!(!before.recovery_logically_complete, "all output alone cannot commit Resume/functional recovery");
        match leg {
            0 => assert_eq!((video.decoded_members, video.backend_members, video.satisfied_members, video.first_missing_ordinal), (399, 400, 399, Some(399))),
            1 => assert_eq!((video.decoded_members, video.backend_members, video.satisfied_members, video.first_missing_ordinal), (400, 399, 399, Some(399))),
            2 => assert_eq!((audio.backend_members, audio.satisfied_members, audio.first_missing_ordinal), (749, 749, Some(749))),
            3 => assert_eq!((video.decoded_members, video.backend_members, video.satisfied_members, video.first_missing_ordinal), (399, 399, 398, Some(0))),
            6 => {
                assert_eq!((video.satisfied_members, video.first_missing_ordinal), (200, Some(200)));
                assert_eq!((audio.satisfied_members, audio.first_missing_ordinal), (375, Some(375)));
            }
            _ => assert!(before.all_members_output_complete),
        }
        if let Some(mut fact) = missing {
            assert!(!before.all_members_output_complete);
            fact.sequence = sequence; sequence += 1;
            f.scope.record_media_output(fact, clock_now_ns()).unwrap();
            assert!(f.scope.media_member_snapshot().unwrap().all_members_output_complete);
        }
        if let Some(mut fact) = cross_backend_zero {
            fact.sequence = sequence;
            assert_eq!(f.scope.record_media_output(fact, clock_now_ns()), Err(CoreError::InvalidTime));
            let after = f.scope.media_member_snapshot().unwrap();
            let row = after.targets.iter().find(|t| t.kind == MediaKind::Video).unwrap();
            assert_eq!((row.decoded_members, row.backend_members, row.satisfied_members, row.first_missing_ordinal), (399, 399, 398, Some(0)));
            assert_eq!(after.last_output_sequence, before.last_output_sequence);
            assert!(!after.all_members_output_complete && !after.recovery_logically_complete);
        }
        if leg == 4 {
            let fact = last_fact.clone().unwrap();
            let prior = f.scope.media_member_snapshot().unwrap();
            assert_eq!(f.scope.record_media_output(fact.clone(), clock_now_ns()), Ok(()));
            let mut conflict = fact.clone(); conflict.actual_duration = time(1, 1);
            assert_eq!(f.scope.record_media_output(conflict, clock_now_ns()), Err(CoreError::AckConflict));
            let mut stale = fact.clone(); stale.sequence -= 1;
            assert_eq!(f.scope.record_media_output(stale, clock_now_ns()), Err(CoreError::StaleAck));
            let mut foreign = fact.clone(); foreign.binding.key.source = id(99999); foreign.sequence = sequence;
            assert_eq!(f.scope.record_media_output(foreign, clock_now_ns()), Err(CoreError::ForeignScope));
            let mut duplicate_bit = fact; duplicate_bit.sequence = sequence;
            f.scope.record_media_output(duplicate_bit, clock_now_ns()).unwrap();
            let after = f.scope.media_member_snapshot().unwrap();
            assert_eq!(after.targets.iter().map(|t| t.satisfied_members).sum::<u32>(), 1150);
            assert_eq!(prior.targets.iter().map(|t| t.satisfied_members).sum::<u32>(), 1150);
            assert!(!after.recovery_logically_complete);
        }
        if leg == 4 || leg == 5 {
            // Real resource context remains charged through logical completion.
            let complete_and_stop = |fixture: &mut Fixture| {
                let mut held = m2_platform(&binding, 20, h);
                held.rate_is_zero = true; held.rate_is_one = false;
                let resume = fixture.scope.advance_media(MediaControlEvent::Platform { fact: held.clone() }, clock_now_ns())
                    .unwrap().effect.expect("real full candidate reserve issues Resume");
                held.sequence = 21;
                let claimed = fixture.scope.claim_media_effect(resume.clone(), held, clock_now_ns()).unwrap();
                if let Some(effect) = &claimed.effect { fixture.media_effects.push(effect.clone()); }
                assert_eq!(claimed.effect, Some(resume.clone()));
                assert!(!fixture.scope.media_member_snapshot().unwrap().recovery_logically_complete);
                assert_eq!(fixture.scope.ack_media_effect(MediaEffectReceipt { command: resume.clone(), succeeded: true,
                    actuation_sequence: 4, actual_clock: h, actual_target: h, rate_is_zero: false,
                    rate_is_one: true, native_monotonic_ns: clock_now_ns() }), Ok(MediaStartupAck::Applied));
                fixture.media_effects.retain(|e| e.command_id != resume.command_id);
                assert!(!fixture.scope.media_member_snapshot().unwrap().recovery_logically_complete);
                fixture.scope.advance_media(MediaControlEvent::Platform { fact: m2_platform(&binding, 22, time(17, 1)) }, clock_now_ns()).unwrap();
                let complete = fixture.scope.media_member_snapshot().unwrap();
                assert_eq!(complete.key, fixture.key);
                assert_eq!(complete.binding.as_ref(), Some(&binding));
                assert_eq!(complete.episode, fixture.scope.media_recovery_snapshot().unwrap().episode);
                assert!(complete.all_members_output_complete && complete.recovery_logically_complete && !complete.stopped);
                assert!(!fixture.scope.snapshot().logical_done && !fixture.scope.snapshot().physical_returned);
                fixture.stop();
                let frozen = fixture.scope.media_member_snapshot().unwrap();
                assert!(frozen.stopped && frozen.all_members_output_complete && frozen.recovery_logically_complete);
            };
            if let Some(packet) = context_packet.as_ref() {
                let mut charge = ContextCharge::new(&mut f, packet);
                complete_and_stop(charge.fixture);
                assert!(charge.fixture.scope.snapshot().logical_done);
                assert!(!charge.fixture.scope.snapshot().physical_returned);
                charge.return_primary(); assert_eq!(charge.finish(0), 0);
            } else { complete_and_stop(&mut f); }
        } else {
            let live = f.scope.media_member_snapshot().unwrap();
            f.stop();
            let frozen = f.scope.media_member_snapshot().unwrap();
            assert!(frozen.stopped);
            assert_eq!(frozen.all_members_output_complete, live.all_members_output_complete);
            assert_eq!(frozen.recovery_logically_complete, live.recovery_logically_complete);
            assert_eq!(frozen.targets.iter().map(|t| (t.unit_id, t.expected_members, t.decoded_members,
                t.backend_members, t.satisfied_members, t.first_missing_ordinal)).collect::<Vec<_>>(),
                live.targets.iter().map(|t| (t.unit_id, t.expected_members, t.decoded_members,
                t.backend_members, t.satisfied_members, t.first_missing_ordinal)).collect::<Vec<_>>());
        }
        let frozen = f.scope.media_member_snapshot().unwrap();
        assert_eq!(frozen.key, f.key);
        assert_eq!(frozen.binding.as_ref(), Some(&binding));
        assert_eq!(frozen.episode, f.scope.media_recovery_snapshot().unwrap().episode);
        if let Some(mut late) = last_fact {
            late.sequence = sequence + 1;
            assert_eq!(f.scope.record_media_output(late, clock_now_ns()), Err(CoreError::Revoked));
            let after = f.scope.media_member_snapshot().unwrap();
            assert_eq!(after.last_output_sequence, frozen.last_output_sequence);
            assert_eq!(after.all_members_output_complete, frozen.all_members_output_complete);
            assert_eq!(after.recovery_logically_complete, frozen.recovery_logically_complete);
        }
        f.finish(); idle();
    }
    println!("M3_CORE_MEMBERS cohort=001 video=400 audio=750 ordinalIntersection=1 lateOldBackend=InvalidTime frozenBeforePrune=1 logicalNotPhysical=1 nativeOutput=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn m3_rev2_member_returns_freeze_and_credit_only_accepted_tokens() {
    let assets = read_inputs();
    idle();
    let (mut f, binding, _) = m2_installed(Fixture::media_session(1160, limits()), &assets);
    let members = f.scope.media_member_snapshot().unwrap();
    assert!(members.sealed && !members.stopped);
    assert!(members.episode.is_some());
    assert_eq!(members.source_revision, 2);
    assert_eq!(members.key, f.key);
    assert_eq!(members.binding.as_ref(), Some(&binding));
    assert!(matches!(f.scope.media_member_returns_v1(), Err(CoreError::InvalidState)));
    assert!(!f.scope.snapshot().revoked);

    let counts = |fixture: &Fixture| {
        let after = fixture.scope.media_member_returns_v1().unwrap();
        assert_eq!(after.key, members.key);
        assert_eq!(after.binding, members.binding);
        assert_eq!(after.episode, members.episode);
        assert_eq!(after.source_revision, 2);
        assert!(after.sealed);
        assert_eq!(after.targets.len(), 2);
        [MediaKind::Video, MediaKind::Audio].map(|kind| {
            let original = members.targets.iter().find(|row| row.kind == kind).unwrap();
            let row = after.targets.iter().find(|row| row.kind == kind).unwrap();
            assert_eq!(row.unit_id, original.unit_id);
            assert_eq!(row.source_revision, 2);
            assert_eq!((row.msn, row.dsn), (1, 0));
            assert_eq!((&row.track, &row.playlist, &row.resource),
                (&original.track, &original.playlist, &original.resource));
            let expected = if kind == MediaKind::Video { 400 } else { 750 };
            assert_eq!(row.expected_members, expected);
            row.returned_members
        })
    };

    for (kind, count) in [(MediaKind::Video, 400), (MediaKind::Audio, 749)] {
        for ordinal in 0..count {
            let packet = f.reserve(kind);
            assert_eq!((packet.schedule_revision, packet.binding.unit.msn,
                packet.binding.ordinal), (2, 1, ordinal));
            f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
            f.release_packet_lease(packet.token);
            f.packet_returned(packet.token);
        }
    }
    let late = f.reserve(MediaKind::Audio);
    assert_eq!((late.schedule_revision, late.binding.unit.msn, late.binding.ordinal), (2, 1, 749));
    f.scope.accept_media_packet(f.key.clone(), late.token, clock_now_ns()).unwrap();
    f.stop();
    assert!(f.scope.snapshot().revoked);
    assert_eq!(counts(&f), [400, 749]);
    assert!(!f.scope.snapshot().physical_returned);
    assert!(!f.scope.media_snapshot().unwrap().physical_returned);
    assert_eq!(f.scope.media_packet_returned(f.key.clone(), late.token), Err(CoreError::InvalidState));
    assert_eq!(counts(&f), [400, 749]);

    f.release_packet_lease(late.token);
    let mut foreign = f.key.clone();
    foreign.host_generation += 1;
    assert_eq!(f.scope.media_packet_returned(foreign, late.token), Err(CoreError::ForeignScope));
    assert_eq!(counts(&f), [400, 749]);
    f.packet_returned(late.token);
    assert_eq!(counts(&f), [400, 750]);
    assert_eq!(f.scope.media_packet_returned(f.key.clone(), late.token), Err(CoreError::StaleAck));
    assert_eq!(counts(&f), [400, 750]);
    assert!(!f.scope.media_member_snapshot().unwrap().all_members_output_complete,
        "physical member return does not credit logical output");
    assert!(!f.scope.media_snapshot().unwrap().physical_returned,
        "member return does not supply the independent native terminal");
    f.cleanup();
    assert!(f.scope.snapshot().physical_returned && f.scope.media_snapshot().unwrap().physical_returned);
    assert_eq!(counts(&f), [400, 750]);
    f.finish();
    idle();

    let (mut f, _, _) = m2_installed(Fixture::media_session(1161, limits()), &assets);
    let unaccepted = f.reserve(MediaKind::Video);
    assert_eq!((unaccepted.schedule_revision, unaccepted.binding.unit.msn, unaccepted.binding.ordinal),
        (2, 1, 0));
    f.stop();
    let frozen = f.scope.media_member_returns_v1().unwrap();
    assert_eq!(frozen.key, f.key);
    assert_eq!(frozen.targets.len(), 2);
    assert!(frozen.targets.iter().all(|row| row.returned_members == 0));
    f.release_packet_lease(unaccepted.token);
    f.packet_returned(unaccepted.token);
    let returned = f.scope.media_member_returns_v1().unwrap();
    assert_eq!(returned.key, frozen.key);
    assert_eq!(returned.targets.len(), 2);
    assert!(returned.targets.iter().all(|row| row.returned_members == 0));
    f.finish();
    idle();
}

#[test]
fn m3_media_factory_compatibility_and_rollback() {
    idle();
    let f = Fixture::media_session(1140, limits());
    assert!(matches!(f.scope.advance(ContractEvent::Stop, clock_now_ns()), Err(CoreError::Unsupported)));
    assert!(!f.scope.snapshot().revoked);
    assert_eq!(f.scope.activate_media(f.authorization(), clock_now_ns()), Err(CoreError::InvalidState),
        "atomic factory is already activated; a second activation is not the construction path");
    let baseline = library_snapshot();
    for variant in 0..9 {
        let mut auth = f.authorization();
        auth.key.source = id(1141 + variant);
        auth.key.request = id(2141 + variant);
        let mut bounds = limits();
        let mut caps = 0x3ff;
        let mut major = 1;
        match variant {
            0 => caps = 0x1ff,
            1 => major = 2,
            2 => auth.pcm_analysis = true,
            3 => bounds.metadata_bytes = 1,
            4 => auth.key = f.key.clone(),
            5 => auth.reader_generation = 0,
            6 => auth.key.clock_domain = id(99999),
            7 => {}, // Invalid future caller observation is an argument rejection, not an expiry clock.
            _ => caps |= 0x800,
        }
        let observed = if variant == 7 { clock_now_ns() + 1_000_000_000 } else { clock_now_ns() };
        assert!(ContractScope::new_media_session(auth, observed, bounds, major, 1, caps).is_err());
        let after = library_snapshot();
        assert_eq!((after.live_scopes, after.orphan_scopes, after.resource_handles, after.lease_handles,
            after.live_backings, after.allocated_bytes),
            (baseline.live_scopes, baseline.orphan_scopes, baseline.resource_handles, baseline.lease_handles,
            baseline.live_backings, baseline.allocated_bytes));
        assert!(!f.scope.snapshot().revoked, "failed constructor must not revoke existing identity");
    }
    f.stop();
    let frozen = f.scope.media_member_snapshot().unwrap();
    assert!(frozen.stopped && !frozen.sealed && !frozen.all_members_output_complete);
    f.finish(); idle();
    let old = Fixture::new(1150, limits());
    let now = clock_now_ns();
    let mut key = old.key.clone(); key.request = id(2151);
    assert!(matches!(ContractScope::new(key, now + 31_000_000_000, now, limits(), 1, 1, 0x1ff), Err(CoreError::InvalidTime)));
    old.finish(); idle();
}
