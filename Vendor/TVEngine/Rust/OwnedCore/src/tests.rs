use super::*;
use std::sync::atomic::Ordering;

fn scope(number: u64) -> std::sync::Arc<ContractScope> {
    let now = clock_now_ns();
    ContractScope::new(ScopeKey {
        source: Id128 { hi: 1, lo: 1 }, source_generation: 1,
        request: Id128 { hi: 2, lo: number }, host_generation: 1,
        clock_domain: clock_info().domain,
    }, now + 30_000_000_000, now, ContractLimits {
        storage_bytes: 32, resource_bytes: 16, metadata_bytes: 4 * 1024 * 1024,
        max_commands: 4,
    }, 1, 1, 0x3f).expect("valid unit-test scope")
}
fn ack(scope: &ContractScope, command: &HostCommand, result: HostResult) -> AdvanceResult {
    scope.advance(ContractEvent::Acknowledge {
        key: command.key.clone(), command_id: command.command_id, result,
    }, clock_now_ns()).expect("cleanup ACK")
}

#[test]
fn catches_unwind_without_a_foreign_panic_entrypoint() {
    assert_eq!(boundary::<()>(|| panic!("boundary vector")), Err(CoreError::Panic));
    assert!(POISONED.load(Ordering::Acquire));
    POISONED.store(false, Ordering::Release);
}

#[test]
fn poison_revokes_a_previously_issued_host_command_and_keeps_cleanup() {
    let scope = scope(101);
    let attach = scope.advance(ContractEvent::AttachHost, clock_now_ns()).unwrap().commands.remove(0);
    POISONED.store(true, Ordering::Release);
    let snapshot = scope.snapshot();
    assert!(snapshot.revoked); // Both actual host adapters reject this pending effect.
    assert_eq!(snapshot.first_error, Some(CoreError::Poisoned));
    assert!(matches!(scope.advance(ContractEvent::AttachHost, clock_now_ns()), Err(CoreError::Poisoned)));
    let late = ack(&scope, &attach, HostResult::Failed { code: 19 });
    assert_eq!(late.disposition, AdvanceDisposition::LateCleanupOnly);
    assert_eq!(late.commands.len(), 1);
    ack(&scope, &late.commands[0], HostResult::Done);
    POISONED.store(false, Ordering::Release);
    assert!(scope.snapshot().physical_returned);
    assert_eq!(scope.snapshot().first_error, Some(CoreError::Poisoned));
}

#[test]
fn later_poison_does_not_replace_host_failure() {
    let scope = scope(102);
    let attach = scope.advance(ContractEvent::AttachHost, clock_now_ns()).unwrap().commands.remove(0);
    let failed = ack(&scope, &attach, HostResult::Failed { code: 17 });
    assert_eq!(failed.commands.len(), 1);
    assert!(scope.snapshot().revoked);
    assert_eq!(scope.snapshot().first_error, Some(CoreError::HostFailure));
    POISONED.store(true, Ordering::Release);
    assert_eq!(scope.snapshot().first_error, Some(CoreError::HostFailure));
    ack(&scope, &failed.commands[0], HostResult::Done);
    POISONED.store(false, Ordering::Release);
    assert!(scope.snapshot().physical_returned);
}

// The same real public construction/RAII is used by the integration vectors.
// Only the private poison/deadline cut requires this existing cfg(test) module.
use crate as core_api;
#[path = "../tests/support/v1_expected.rs"]
mod v1_expected;
#[path = "../tests/support/v1_oracle.rs"]
mod v1_oracle;
#[path = "../tests/support/v1_scope.rs"]
pub(crate) mod v1_scope;

struct V1PoisonReset;
impl Drop for V1PoisonReset {
    fn drop(&mut self) { POISONED.store(false, Ordering::Release); }
}

#[test]
fn v1_native_terminal_predicate_rejects_each_incomplete_fact_without_scope() {
    let key = ScopeKey { source: v1_scope::id(550), source_generation: 1,
        request: v1_scope::id(1550), host_generation: 1, clock_domain: clock_info().domain };
    let complete = v1_scope::terminal(key);
    assert!(complete.physical_returned());
    for field in 0..9 {
        let mut fact = complete.clone();
        match field {
            0 => fact.io_tasks = 1, 1 => fact.consumers = 1,
            2 => fact.configure_tasks = 1, 3 => fact.decode_in_flight = 1,
            4 => fact.output_leases = 1, 5 => fact.ingress_slots = 1,
            6 => fact.work_joined = false, 7 => fact.host_detached = false,
            _ => fact.retirement_succeeded = false,
        }
        // The actual production predicate, with no created scope/task/backing.
        assert!(!fact.physical_returned(), "incomplete native fact {field}");
    }
    v1_scope::idle();
    println!("V1_TERMINAL_PREDICATE incompleteFacts=9 rejected=9 publishedToScope=0 actualNativeRetirement=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_media_snapshot_is_first_poison_observer_and_preserves_cause() {
    let assets = v1_oracle::read_inputs();
    for prior_failure in [false, true] {
        v1_scope::idle();
        let reset = V1PoisonReset;
        let mut f = v1_scope::Fixture::new(if prior_failure { 502 } else { 501 }, v1_scope::limits());
        let pair = f.prepare(0, &assets);
        let bytes = &assets["video/segment-a1-000.m4s"];
        f.unit(&pair[0].0, &pair[0].1, bytes).unwrap();
        if prior_failure {
            let request = f.fetch(FetchKind::Media, &pair[0].0.media_url);
            let buffer = f.buffer(bytes, true);
            let mut completion = f.completion(&request, bytes.len());
            completion.failed = true;
            assert!(matches!(f.scope.parse_media_unit(buffer, completion,
                f.binding(&pair[0].0, &pair[0].1, bytes.len()), clock_now_ns()), Err(CoreError::HostFailure)));
        }
        POISONED.store(true, Ordering::Release);
        // No V0 snapshot/gate is allowed to reconcile poison before this call.
        let observed = f.scope.media_snapshot().expect("typed media poison snapshot");
        assert!(observed.revoked);
        assert_eq!(observed.first_error, Some(if prior_failure { CoreError::HostFailure } else { CoreError::Poisoned }));
        assert_eq!((observed.queued, observed.reserved, observed.accepted, observed.parsing), (0, 0, 0, 0));
        drop(reset);
        assert_eq!(f.scope.media_snapshot().unwrap().first_error, observed.first_error);
        f.finish();
        v1_scope::idle();
    }
    println!("V1_POISON firstObserver=mediaSnapshot firstCausePreserved=1 queuedCleanup=1 nativeOutput=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_late_packet_return_is_first_revocation_observer() {
    let assets = v1_oracle::read_inputs();
    for (accepted, poisoned) in [(false, false), (true, false), (false, true), (true, true)] {
        v1_scope::idle();
        let reset = V1PoisonReset;
        let mut f = v1_scope::Fixture::new(520 + u64::from(accepted) + 2 * u64::from(poisoned), v1_scope::limits());
        let pair = f.prepare(0, &assets);
        for (playlist, init) in &pair {
            let track = if init.kind == MediaKind::Video { "video" } else { "audio" };
            f.unit(playlist, init, &assets[v1_scope::media_path(track, 0)]).unwrap();
        }
        f.scope.media_ingress_supply(f.key.clone(), 1, 1, 0, clock_now_ns()).unwrap();
        let packet = f.reserve(MediaKind::Video);
        if accepted { f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap(); }
        f.release_packet_lease(packet.token);
        if poisoned {
            POISONED.store(true, Ordering::Release);
        } else {
            let mut g = ledger::lock(true).unwrap();
            let state = g.scopes.iter_mut().flatten().find(|s| s.key == f.key).unwrap();
            assert!(!state.revoked);
            // Set only the existing deadline to a past real monotonic instant.
            // Do not set revoked, cancel, cause or cleanup state for the product.
            state.deadline = clock_now_ns().checked_sub(1).unwrap();
        }
        f.packet_returned(packet.token); // First product event after expiry/poison.
        {
            // Inspect without invoking another reconcile/snapshot/expiry path.
            let g = ledger::lock(true).unwrap();
            let state = g.scopes.iter().flatten().find(|s| s.key == f.key).unwrap();
            assert!(state.revoked);
            assert_eq!(state.cause, Some(if poisoned { CoreError::Poisoned } else { CoreError::Expired }));
            assert!(state.media.as_ref().unwrap().idle(), "return must not requeue or strand a deleted unit");
        }
        let observed = f.scope.media_snapshot().unwrap();
        assert_eq!((observed.queued, observed.reserved, observed.accepted, observed.parsing), (0, 0, 0, 0));
        assert!(!observed.physical_returned, "original buffer handles remain live");
        drop(reset);
        assert!(f.scope.media_snapshot().unwrap().logical_done);
        f.finish(); v1_scope::idle();
    }
    println!("V1_LATE_RETURN firstObserver=returned expiryCuts=2 poisonCuts=2 queuedCleanup=1 nativeOutput=UNPROVEN");
}

#[test]
fn v1_metadata_scratch_counts_existing_handles_and_global_reservation() {
    use std::mem::size_of;
    const SCRATCH: u64 = 2 * 1024 * 1024;
    let mut probe = v1_scope::Fixture::new(530, v1_scope::limits());
    probe.activate();
    let request = probe.fetch(FetchKind::Master, v1_scope::MASTER_URL);
    probe.buffer(v1_scope::MASTER, true);
    let tight_scope_limit;
    {
        let g = ledger::lock(true).unwrap();
        let index = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == probe.key)).unwrap();
        let state = g.scope(index);
        let control = size_of::<state::ScopeState>()
            + 65 * size_of::<state::Pending>() + 64 * size_of::<state::Finished>();
        let media = state.media.as_ref().unwrap().metadata;
        let scope_handle = size_of::<handles::Slot>() as u64;
        // This cap permits control/media/scope-handle/scratch, but deliberately
        // has no room for the already held backing and its separate buffer handle.
        tight_scope_limit = control as u64 + media + scope_handle + SCRATCH;
        assert!(tight_scope_limit < 4 * 1024 * 1024);
        let current_total = control as u64 + media
            + u64::from(state.backings) * (size_of::<backing::Backing>() + 16) as u64
            + u64::from(state.buffers + state.leases + 1) * scope_handle;
        assert!(current_total + SCRATCH > tight_scope_limit);
        let global_media: u64 = g.scopes.iter().flatten()
            .filter_map(|s| s.media.as_ref()).map(|m| m.metadata).sum();
        let global_used = ledger::Ledger::metadata_reservation() + global_media;
        assert!(global_used + SCRATCH <= 4 * 1024 * 1024, "scope test must not incidentally hit global cap");
        let over_global = 4 * 1024 * 1024 - global_used + 1;
        assert!(current_total + over_global <= state.limits.metadata_bytes,
            "global rejection must not incidentally hit scope cap");
        let allocation = (g.bytes, g.created, g.destroyed);
        assert_eq!(g.check_media_metadata(index, over_global), Err(CoreError::Budget));
        assert_eq!((g.bytes, g.created, g.destroyed), allocation);
    }
    assert_eq!(request.key, probe.key);
    probe.finish(); v1_scope::idle();

    let mut bounds = v1_scope::limits(); bounds.metadata_bytes = tight_scope_limit;
    let mut f = v1_scope::Fixture::new(531, bounds); f.activate();
    let request = f.fetch(FetchKind::Master, v1_scope::MASTER_URL);
    let buffer = f.buffer(v1_scope::MASTER, true);
    let before = f.scope.snapshot();
    assert!(matches!(f.scope.parse_media_master(buffer,
        f.completion(&request, v1_scope::MASTER.len()), clock_now_ns()), Err(CoreError::Budget)));
    let after = f.scope.snapshot();
    assert_eq!((after.resource_handles, after.lease_handles, after.live_backings,
        after.allocated_bytes, after.backings_created, after.backings_destroyed),
        (before.resource_handles, before.lease_handles, before.live_backings,
        before.allocated_bytes, before.backings_created, before.backings_destroyed));
    let media = f.scope.media_snapshot().unwrap();
    assert_eq!((media.queued, media.reserved, media.accepted, media.parsing), (0, 0, 0, 0));
    f.finish(); v1_scope::idle();
    println!("V1_METADATA scopeAndExistingHandles=1 globalBound=1 rejectedScratchNoPublication=1 allocatorFaultInjection=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_live_parse_reservation_survives_returned_until_finish_or_cancel() {
    use std::time::{Duration, Instant};
    const SCRATCH: u64 = 2 * 1024 * 1024;
    let assets = v1_oracle::read_inputs();
    for cut in 0..3 {
        let cancel = cut == 1;
        let poison_read = cut == 2;
        v1_scope::idle();
        let mut f = v1_scope::Fixture::new(541 + cut, v1_scope::limits());
        let pair = f.prepare(0, &assets);
        f.unit(&pair[0].0, &pair[0].1, &assets["video/segment-a1-000.m4s"]).unwrap();
        f.scope.media_ingress_supply(f.key.clone(), 1, 1, 0, clock_now_ns()).unwrap();
        let video = f.reserve(MediaKind::Video);
        f.scope.accept_media_packet(f.key.clone(), video.token, clock_now_ns()).unwrap();
        f.release_packet_lease(video.token);
        let audio = &assets["audio/segment-000.m4s"];
        let request = f.fetch(FetchKind::Media, &pair[1].0.media_url);
        let buffer = f.buffer(audio, true);
        let completion = f.completion(&request, audio.len());
        let binding = f.binding(&pair[1].0, &pair[1].1, audio.len());
        let backing = ledger::lock(true).unwrap().handles.buffer(buffer).unwrap();
        std::thread::scope(|threads| {
            // Existing production bytes mutex gives a real read boundary after
            // begin charged scratch. No product hook, fake parser or sleep race.
            let held = backing.bytes.lock().unwrap();
            let scope = std::sync::Arc::clone(&f.scope);
            let work = threads.spawn(move || scope.parse_media_unit(buffer, completion, binding, clock_now_ns()));
            let cutoff = Instant::now() + Duration::from_secs(5);
            let (reserved, global_before) = loop {
                let g = ledger::lock(true).unwrap();
                let state = g.scopes.iter().flatten().find(|s| s.key == f.key).unwrap();
                let media = state.media.as_ref().unwrap();
                if media.parsing == 1 {
                    assert!(media.metadata >= SCRATCH);
                    let global = ledger::Ledger::metadata_reservation()
                        + g.scopes.iter().flatten().filter_map(|s| s.media.as_ref()).map(|m| m.metadata).sum::<u64>();
                    break (media.metadata, global);
                }
                drop(g);
                assert!(Instant::now() < cutoff, "actual parser never reached its charged read boundary");
                std::thread::yield_now();
            };
            f.packet_returned(video.token); // Real accepted-video return during audio parse.
            {
                let g = ledger::lock(true).unwrap();
                let index = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
                let media = g.scope(index).media.as_ref().unwrap();
                assert_eq!(media.parsing, 1);
                assert_eq!(media.metadata, reserved, "returned must preserve the entire live scratch reservation");
                let global_after = ledger::Ledger::metadata_reservation()
                    + g.scopes.iter().flatten().filter_map(|s| s.media.as_ref()).map(|m| m.metadata).sum::<u64>();
                assert_eq!(global_after, global_before);
                let forbidden = 4 * 1024 * 1024 - global_before + 1;
                assert_eq!(g.check_media_metadata(index, forbidden), Err(CoreError::Budget));
            }
            if cancel { f.stop(); }
            if poison_read {
                // A caught test-only unwind poisons the actual read mutex; this
                // exercises typed exceptional cleanup, not a public panic entry.
                let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                    let _held = held;
                    panic!("V1_EXPECTED_READ_MUTEX_POISON: deliberate cfg(test) cut");
                }));
                assert!(caught.is_err());
            } else {
                drop(held);
            }
            let outcome = work.join().expect("parser thread terminal");
            if cancel { assert!(matches!(outcome, Err(CoreError::Revoked))); }
            else if poison_read { assert!(matches!(outcome, Err(CoreError::Poisoned))); }
            else { assert_eq!(outcome.unwrap().samples, 750); }
        });
        drop(backing); // This test-owned real Arc must not outlive physical-return checks.
        assert_eq!(f.scope.media_snapshot().unwrap().parsing, 0);
        f.finish(); v1_scope::idle();
    }
    println!("V1_SCRATCH actualReadCut=1 concurrentAcceptedReturn=1 reservationPreserved=1 finishCancelReadError=3 nativeOutput=UNPROVEN");
}

#[test]
fn v1_native_time_integer_boundaries_without_rounding() {
    use crate::time::{from_ratio, native_time, subtract};
    for ticks in [i64::MIN, i64::MAX] {
        let exact = RationalTime { ticks, scale: 1, epoch: 0 };
        assert_eq!(native_time(exact), Ok(exact));
    }
    assert_eq!(native_time(RationalTime { ticks: 1, scale: 0, epoch: 0 }), Err(CoreError::InvalidTime));
    assert_eq!(native_time(RationalTime { ticks: 1, scale: 1, epoch: 1 }), Err(CoreError::InvalidTime));
    assert_eq!(native_time(RationalTime { ticks: 1, scale: 3000000000, epoch: 0 }), Err(CoreError::InvalidTime));
    assert_eq!(native_time(RationalTime { ticks: 64000003, scale: 3000000000, epoch: 0 }), Err(CoreError::InvalidTime));
    assert_eq!(native_time(RationalTime { ticks: i64::from(u32::MAX), scale: u32::MAX, epoch: 0 }),
        Ok(RationalTime { ticks: 1, scale: 1, epoch: 0 }));
    assert_eq!(subtract(RationalTime { ticks: i64::MAX, scale: 1, epoch: 0 },
        RationalTime { ticks: i64::MIN, scale: 1, epoch: 0 }), Err(CoreError::Overflow));
    assert_eq!(from_ratio(i128::MIN, 1, 0), Err(CoreError::Overflow));
    assert_eq!(from_ratio(i128::MAX, 1, 0), Err(CoreError::Overflow));
    assert_eq!(from_ratio(i128::MIN, 1u128 << 64, 0),
        Ok(RationalTime { ticks: i64::MIN, scale: 1, epoch: 0 }));
    assert_eq!(from_ratio(1, u128::MAX, 0), Err(CoreError::Overflow));
    println!("V1_NATIVE_TIME exactIntegerBounds=1 reducibleLargeScale=1 unrepresentableRejected=1 nativeCMTime=UNPROVEN");
}

#[test]
#[ignore = "requires independently pinned private QA fixtures"]
fn v1_native_claimed_receipt_after_expiry_or_poison_only_records_history() {
    let assets = v1_oracle::read_inputs();
    for poison in [false, true] {
        v1_scope::idle();
        let reset = V1PoisonReset;
        let mut f = v1_scope::Fixture::new(if poison { 752 } else { 751 }, v1_scope::limits());
        let pair = f.prepare(0, &assets);
        for (playlist, init) in &pair {
            let track = if init.kind == MediaKind::Video { "video" } else { "audio" };
            f.unit(playlist, init, &assets[v1_scope::media_path(track, 0)]).unwrap();
        }
        let binding = MediaRendererBinding { key: f.key.clone(), renderer_generation: 1,
            programme_axis: v1_scope::id(750), schedule_revision: 1 };
        f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
        f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
        let mut sequence = 1;
        for kind in [MediaKind::Video, MediaKind::Audio] {
            for ordinal in 0..2 {
                let packet = f.reserve(kind);
                f.scope.accept_media_packet(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                let timing = f.scope.media_render_timing(f.key.clone(), packet.token, clock_now_ns()).unwrap();
                let output = if kind == MediaKind::Video { MediaOutputFactKind::VideoBackendAccepted }
                             else { MediaOutputFactKind::AudioBackendAccepted };
                f.scope.record_media_output(MediaOutputFact { binding: binding.clone(), sequence,
                    token: packet.token, kind: output, actual_pts: timing.pts,
                    actual_duration: timing.duration }, clock_now_ns()).unwrap();
                sequence += 1;
                if kind == MediaKind::Video && ordinal == 0 {
                    f.scope.record_media_output(MediaOutputFact { binding: binding.clone(), sequence,
                        token: packet.token, kind: MediaOutputFactKind::VideoDecoded,
                        actual_pts: timing.pts, actual_duration: timing.duration }, clock_now_ns()).unwrap();
                    sequence += 1;
                }
                f.release_packet_lease(packet.token); f.packet_returned(packet.token);
            }
        }
        let command = f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap().unwrap();
        f.scope.claim_media_startup(command.clone(), clock_now_ns()).unwrap();
        if poison {
            POISONED.store(true, Ordering::Release);
        } else {
            let mut g = ledger::lock(true).unwrap();
            let i = g.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.key == f.key)).unwrap();
            // Same real Instant domain as production. No default/fake clock argument.
            g.scope_mut(i).deadline = clock_now_ns().checked_sub(1).unwrap();
        }
        let receipt = MediaStartupReceipt { binding, command_id: command.command_id,
            actuation_sequence: 1, requested_rate_is_one: true, returned_rate_is_one: true,
            actual_target: command.render_target, native_monotonic_microseconds: 1 };
        // ACK is the first observing entry after the cut; a preceding snapshot
        // would otherwise conceal a missing reconcile in the actual consumer.
        assert_eq!(f.scope.ack_media_startup(receipt.clone()), Ok(MediaStartupAck::LateCleanupOnly));
        assert_eq!(f.scope.ack_media_startup(receipt), Ok(MediaStartupAck::DuplicateIgnored));
        POISONED.store(false, Ordering::Release);
        let observed = f.scope.media_snapshot().unwrap();
        assert!(observed.revoked && observed.logical_done);
        assert_eq!(observed.first_error, Some(if poison { CoreError::Poisoned } else { CoreError::Expired }));
        assert_eq!(f.scope.claim_media_startup(command, clock_now_ns()),
            Err(if poison { CoreError::Revoked } else { CoreError::Expired }));
        f.finish(); drop(reset); v1_scope::idle();
    }
    println!("V1_NATIVE_LATE_ACK firstObserver=ack expiry=1 poison=1 lateCleanupOnly=1 actualClock=UNPROVEN");
}

#[test]
fn m2_source_deadline_rejects_late_headers_and_parse() {
    v1_scope::idle();
    for case in 0..4 {
        let body_before_expiry = case % 2 == 1;
        let stopped_before_expiry = case >= 2;
        let mut f = v1_scope::Fixture::new(981 + case, v1_scope::limits());
        f.activate();
        let request = f.scope.begin_media_source(v1_scope::MASTER_URL.into(), clock_now_ns()).unwrap()
            .fetch.expect("real initial source request");
        let response = MediaBodyResponse { request_id: request.id, key: request.key.clone(),
            final_url: request.url.clone(), status: 200, content_length: Some(v1_scope::MASTER.len() as u64),
            content_range: None };
        let buffer = if body_before_expiry {
            let handle = f.scope.open_media_body(response.clone(), clock_now_ns()).unwrap();
            f.buffers.push(handle);
            assert_eq!(unsafe { tve_rust_buffer_append(1, handle, v1_scope::MASTER.as_ptr(),
                v1_scope::MASTER.len() as u64, clock_now_ns()) }, 0);
            assert_eq!(unsafe { tve_rust_buffer_seal(1, handle, v1_scope::MASTER.len() as u64, clock_now_ns()) }, 0);
            Some(handle)
        } else { None };
        let created = f.scope.snapshot().backings_created;
        if stopped_before_expiry { f.scope.stop_media(None).unwrap(); }
        {
            let mut g = ledger::lock(true).unwrap();
            let state = g.scopes.iter_mut().flatten().find(|s| s.key == f.key).unwrap();
            // Existing cfg(test) deadline cut in the real Instant domain. Do not
            // set revoke/cancel/cause or inject a fake future caller clock.
            state.deadline = clock_now_ns().checked_sub(1).unwrap();
        }
        if let Some(buffer) = buffer {
            assert!(matches!(f.scope.complete_media_fetch(buffer,
                f.completion(&request, v1_scope::MASTER.len()), clock_now_ns()), Err(CoreError::Expired)));
        } else {
            assert!(matches!(f.scope.open_media_body(response, clock_now_ns()), Err(CoreError::Expired)));
        }
        // The real consumer above is the first expiry observer, not a snapshot.
        let observed = f.scope.snapshot();
        assert!(observed.revoked && observed.expired);
        assert_eq!(observed.first_error, if stopped_before_expiry { None } else { Some(CoreError::Expired) },
            "late admission rejection cannot become a new failure after normal Stop");
        assert_eq!(observed.backings_created, created, "late header must not allocate a body");
        let recovery = f.scope.media_recovery_snapshot().unwrap();
        assert!(recovery.revoked && recovery.pending_command.is_none());
        assert_eq!(recovery.claimed_effects, 0);
        assert!(!recovery.installed && !recovery.resumed);
        assert_eq!(f.scope.media_snapshot().unwrap().queued, 0);
        f.finish();
        v1_scope::idle();
    }
    crate::media::m2_publication_tests::verify_stop_after_successful_parse();
    println!("M2_CORE_EXPIRY headerAfterRootExpiry=noAllocation parseAfterRootExpiry=noPublication activeFirstCause=Expired priorNormalStopCause=preserved nativeIO=UNPROVEN");
}

#[test]
fn m3_stop_owned_startup_expiry_and_frozen_first_cause() {
    // Actual Ledger clock cut in the existing private module. No future now,
    // fake terminal worker, sleeping, or changed public visibility.
    for cut in 0..3 {
        v1_scope::idle();
        let reset = V1PoisonReset;
        let mut f = v1_scope::Fixture::media_session(1160 + cut, v1_scope::limits());
        let request = if cut == 1 {
            f.scope.begin_media_source(v1_scope::MASTER_URL.into(), clock_now_ns()).unwrap().fetch
        } else { None };
        let before = f.scope.media_member_snapshot().unwrap();
        assert!(!before.sealed && !before.all_members_output_complete && !before.recovery_logically_complete);
        let created = f.scope.snapshot().backings_created;
        if cut == 0 { f.scope.stop_media(None).unwrap(); }
        if cut == 2 {
            POISONED.store(true, Ordering::Release);
        } else {
            let mut g = ledger::lock(true).unwrap();
            let scope = g.scopes.iter_mut().flatten().find(|s| s.key == f.key).unwrap();
            scope.deadline = clock_now_ns().checked_sub(1).unwrap();
        }
        if let Some(request) = request {
            assert!(matches!(f.scope.open_media_body(MediaBodyResponse {
                request_id: request.id, key: request.key.clone(), final_url: request.url,
                status: 200, content_length: Some(v1_scope::MASTER.len() as u64), content_range: None,
            }, clock_now_ns()), Err(CoreError::Expired)));
            assert_eq!(f.scope.snapshot().backings_created, created);
        }
        let frozen = f.scope.media_member_snapshot().unwrap();
        assert!(frozen.stopped && !frozen.sealed);
        assert!(!frozen.all_members_output_complete && !frozen.recovery_logically_complete);
        assert_eq!(frozen.targets.len(), before.targets.len());
        let state = f.scope.snapshot();
        assert!(state.revoked);
        let expected = match cut { 0 => None, 1 => Some(CoreError::Expired), _ => Some(CoreError::Poisoned) };
        assert_eq!(state.first_error, expected, "new-mode normal Stop must keep its first cause before any source/startup");
        drop(reset);
        f.finish(); v1_scope::idle();
    }
}

#[test]
fn fixed_stream_has_aligned_video_and_audio() {
    use crate::{fmp4, source};
    let master = source::master(
        include_bytes!("../../../TestStreams/fixed/master.m3u8"),
        "http://127.0.0.1:18080/master.m3u8",
    ).unwrap();
    let tracks: [(&str, &[u8], &[u8], &[u8], usize, u32); 2] = [
        (
            &master.video,
            include_bytes!("../../../TestStreams/fixed/video.m3u8"),
            include_bytes!("../../../TestStreams/fixed/video/init-a1.mp4"),
            include_bytes!("../../../TestStreams/fixed/video/segment-a1-000.m4s"),
            400,
            12_800,
        ),
        (
            &master.audio,
            include_bytes!("../../../TestStreams/fixed/audio.m3u8"),
            include_bytes!("../../../TestStreams/fixed/audio/init.mp4"),
            include_bytes!("../../../TestStreams/fixed/audio/segment-000.m4s"),
            750,
            48_000,
        ),
    ];
    for (url, playlist, initialization, fragment, samples, timescale) in tracks {
        let playlist = source::playlist(playlist, url).unwrap();
        let init = fmp4::initialization(initialization, &|| false).unwrap();
        let unit = fmp4::unit(fragment, 0, &init, &|| false).unwrap();
        assert_eq!(playlist.sequence, 0);
        assert_eq!(init.timescale, timescale);
        assert_eq!(unit.anchor.ticks, 0);
        assert_eq!(unit.samples.len(), samples);
    }
}

#[test]
fn cross_host_redirect_policy_allows_cdn_and_blocks_non_http() {
    assert_eq!(source::redirect_allowed("https://origin.example/live.m3u8", "https://cdn-edge.example.net/live.m3u8"), Ok(true));
    assert_eq!(source::redirect_allowed("http://origin.example/live.m3u8", "https://cdn-edge.example.net/live.m3u8"), Ok(true));
    assert_eq!(source::redirect_allowed("http://origin.example/live.m3u8", "http://cdn-edge.example.net/live.m3u8"), Ok(true));
    assert_eq!(source::redirect_allowed("https://origin.example/live.m3u8", "http://cdn-edge.example.net/live.m3u8"), Ok(true));
    assert_eq!(source::redirect_allowed("https://origin.example/live.m3u8", "ftp://cdn-edge.example.net/live.m3u8"), Err(CoreError::Unsupported));
}

#[test]
fn b_frame_cto_unit_parses_with_earliest_pts_anchor() {
    fn boxed(kind: &[u8; 4], payload: Vec<u8>) -> Vec<u8> {
        let mut out = ((payload.len() + 8) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(&payload);
        out
    }
    // 3 video samples (timescale 90000, duration 3000):
    //   0: IDR, dts=0,    cto=6000 -> pts=6000
    //   1: B,   dts=3000, cto=0    -> pts=3000 (earliest PTS!)
    //   2: B,   dts=6000, cto=3000 -> pts=9000
    let init = MediaInitialization {
        kind: MediaKind::Video,
        codec: MediaCodec::H264,
        track_id: 1,
        timescale: 90_000,
        default_duration: 3000,
        default_size: 6,
        default_flags: 0,
        width: 1280,
        height: 720,
        nal_length_bytes: 4,
        sample_rate: 0,
        channels: 0,
        configuration: vec![],
        configuration_digest: vec![],
        digest: vec![],
        color_info: None,
    };
    let mut sidx = vec![0, 0, 0, 0];
    sidx.extend(1u32.to_be_bytes());       // reference_ID
    sidx.extend(90_000u32.to_be_bytes());  // timescale
    sidx.extend(3000u32.to_be_bytes());    // earliest_presentation_time == min(pts)
    sidx.extend(0u32.to_be_bytes());       // first_offset
    sidx.extend(0u16.to_be_bytes());       // reserved
    sidx.extend(1u16.to_be_bytes());       // reference_count
    sidx.extend([0u8; 12]);                // 1 reference entry

    let mut tfhd = vec![0, 2, 0, 0];       // default-base-is-moof (0x020000)
    tfhd.extend(1u32.to_be_bytes());       // track_id
    let mut tfdt = vec![0, 0, 0, 0];
    tfdt.extend(0u32.to_be_bytes());       // base_media_decode_time = 0

    // trun v1, flags = data_offset (0x1) | sample_duration (0x100) | sample_size (0x200) | sample_cto (0x800) = 0x0b01
    let mut trun = vec![1, 0, 0x0b, 0x01];
    trun.extend(3u32.to_be_bytes());       // sample_count = 3
    let moof_size: i32 = 8 + 8 + (8 + tfhd.len() as i32) + (8 + tfdt.len() as i32) + (8 + 8 + 4 + 3 * 12);
    let data_offset = moof_size + 8;       // right after mdat header
    trun.extend(data_offset.to_be_bytes());
    for cto in [6000i32, 0i32, 3000i32] {
        trun.extend(3000u32.to_be_bytes()); // duration
        trun.extend(6u32.to_be_bytes());    // size
        trun.extend(cto.to_be_bytes());     // signed cto
    }

    let mut traf = boxed(b"tfhd", tfhd);
    traf.extend(boxed(b"tfdt", tfdt));
    traf.extend(boxed(b"trun", trun));
    let moof = boxed(b"moof", boxed(b"traf", traf));
    assert_eq!(moof.len() as i32, moof_size);

    // 3 NALUs: IDR (0x65), non-IDR slice (0x41), non-IDR slice (0x41)
    let mut mdat_payload = Vec::new();
    mdat_payload.extend_from_slice(&[0, 0, 0, 2, 0x65, 0x80]);
    mdat_payload.extend_from_slice(&[0, 0, 0, 2, 0x41, 0x80]);
    mdat_payload.extend_from_slice(&[0, 0, 0, 2, 0x41, 0x80]);

    let mut segment = boxed(b"sidx", sidx);
    segment.extend(moof);
    segment.extend(boxed(b"mdat", mdat_payload));

    let parsed = fmp4::unit(&segment, 0, &init, &|| false).expect("B-frame segment should parse");
    assert_eq!(parsed.samples.len(), 3);
    assert_eq!(parsed.anchor.ticks, 3000);
    assert_eq!((parsed.samples[0].dts, parsed.samples[0].pts, parsed.samples[0].independent), (0, 6000, true));
    assert_eq!((parsed.samples[1].dts, parsed.samples[1].pts, parsed.samples[1].independent), (3000, 3000, false));
    assert_eq!((parsed.samples[2].dts, parsed.samples[2].pts, parsed.samples[2].independent), (6000, 9000, false));

    // Also verify real-world packagers where sidx.earliest_presentation_time equals tfdt (0)
    // while earliest sample PTS is shifted later by positive CTOs (e.g. +6006 ticks / ~66.73ms at 29.97fps).
    let mut sidx_tfdt = vec![0, 0, 0, 0];
    sidx_tfdt.extend(1u32.to_be_bytes());
    sidx_tfdt.extend(90_000u32.to_be_bytes());
    sidx_tfdt.extend(0u32.to_be_bytes()); // sidx == tfdt (earlier than earliest PTS 3000)
    sidx_tfdt.extend(0u32.to_be_bytes());
    sidx_tfdt.extend(0u16.to_be_bytes());
    sidx_tfdt.extend(1u16.to_be_bytes());
    sidx_tfdt.extend([0u8; 12]);
    let mut segment_tfdt = boxed(b"sidx", sidx_tfdt);
    segment_tfdt.extend_from_slice(&segment[44..]);
    let parsed_tfdt = fmp4::unit(&segment_tfdt, 0, &init, &|| false)
        .expect("B-frame segment with sidx==tfdt should parse");
    assert_eq!(parsed_tfdt.index.ticks, 0);
    assert_eq!(parsed_tfdt.anchor.ticks, 3000);
}

#[test]
fn hevc_fmp4_and_mpeg_ts_demuxer_parse_video_and_adts_aac() {
    // 1. Build a minimal 188-byte MPEG-TS stream containing PAT, PMT (H.264 + ADTS AAC),
    //    one video PES (SPS+PPS+IDR in Annex-B), and one audio PES (2 ADTS AAC frames).
    fn ts_packet(pid: u16, pusi: bool, payload: &[u8]) -> [u8; 188] {
        let mut pkt = [0xffu8; 188];
        pkt[0] = 0x47;
        pkt[1] = (if pusi { 0x40 } else { 0 }) | ((pid >> 8) as u8 & 0x1f);
        pkt[2] = (pid & 0xff) as u8;
        let max_pay = 184;
        if payload.len() < max_pay {
            // Adaptation field stuffing so payload fills the tail cleanly.
            let stuff = max_pay - payload.len();
            pkt[3] = 0x30;
            pkt[4] = (stuff - 1) as u8;
            if stuff > 1 { pkt[5] = 0x00; }
            pkt[188 - payload.len()..].copy_from_slice(payload);
        } else {
            pkt[3] = 0x10;
            pkt[4..4 + max_pay].copy_from_slice(&payload[..max_pay]);
        }
        pkt
    }

    fn encode_pts(pts: u64) -> [u8; 5] {
        [
            0x21 | (((pts >> 30) as u8 & 0x07) << 1),
            ((pts >> 22) & 0xff) as u8,
            0x01 | (((pts >> 15) as u8 & 0x7f) << 1),
            ((pts >> 7) & 0xff) as u8,
            0x01 | (((pts as u8) & 0x7f) << 1),
        ]
    }

    fn pes(stream_id: u8, pts: u64, body: &[u8]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, stream_id, 0, 0, 0x80, 0x80, 5];
        out.extend_from_slice(&encode_pts(pts));
        out.extend_from_slice(body);
        out
    }

    // PAT: program 1 -> PMT PID 0x100
    let pat = [0u8, 0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00, 0, 0, 0, 0];
    // PMT: H.264 (0x1B) PID 0x101, ADTS AAC (0x0F) PID 0x102
    let pmt = [
        0u8, 0x02, 0xb0, 0x17, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00,
        0x1b, 0xe1, 0x01, 0xf0, 0x00,
        0x0f, 0xe1, 0x02, 0xf0, 0x00,
        0, 0, 0, 0,
    ];
    // H.264 Annex-B: SPS (0x67) + PPS (0x68) + IDR (0x65)
    let h264_au = annex_b_fixture(&[AVC_SPS, AVC_PPS, &[0x65, 0x88, 0x80]]);
    // ADTS AAC-LC 48kHz (idx=3) stereo (ch=2), 11 bytes total (7 header + 4 payload)
    let adts_frame = [0xffu8, 0xf1, 0x4c, 0x80, 0x01, 0x7f, 0xfc, 0x21, 0x10, 0x04, 0x60];

    let mut ts_bytes = Vec::new();
    ts_bytes.extend_from_slice(&ts_packet(0x000, true, &pat));
    ts_bytes.extend_from_slice(&ts_packet(0x100, true, &pmt));
    ts_bytes.extend_from_slice(&ts_packet(0x101, true, &pes(0xe0, 90_000, &h264_au)));
    ts_bytes.extend_from_slice(&ts_packet(0x101, true, &pes(0xe0, 93_000, &[0, 0, 0, 1, 0x41, 0x9a])));
    let mut two_adts = Vec::new();
    two_adts.extend_from_slice(&adts_frame);
    two_adts.extend_from_slice(&adts_frame);
    ts_bytes.extend_from_slice(&ts_packet(0x102, true, &pes(0xc0, 90_000, &two_adts)));

    assert!(ts::is_mpeg_ts(&ts_bytes));
    let demuxed = ts::demux_ts(&ts_bytes, &|| false).expect("H.264+AAC MPEG-TS should demux");
    let v = demuxed.video.expect("video track");
    let a = demuxed.audio.expect("audio track");
    assert_eq!(v.init.codec, MediaCodec::H264);
    assert_eq!(v.samples.len(), 2);
    assert!(v.samples[0].independent);
    assert!(!v.samples[1].independent);
    assert_eq!((v.samples[0].pts, v.samples[1].pts), (90_000, 93_000));
    assert_eq!(a.init.codec, MediaCodec::Aac);
    assert_eq!((a.init.sample_rate, a.init.channels), (48_000, 2));
    assert_eq!(a.samples.len(), 2);

    // 2. Verify HEVC (0x24) MPEG-TS demuxing produces valid hvcC and IRAP detection.
    let pmt_hevc = [
        0u8, 0x02, 0xb0, 0x12, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00,
        0x24, 0xe1, 0x01, 0xf0, 0x00,
        0, 0, 0, 0,
    ];
    // HEVC Annex-B: VPS (nal_type=32 -> 0x40), SPS (33 -> 0x42), PPS (34 -> 0x44), IDR_W_RADL (19 -> 0x26)
    let hevc_au = annex_b_fixture(&[HEVC_VPS, HEVC_SPS, HEVC_PPS, &[0x26, 0x01, 0xaf]]);
    let mut ts_hevc = Vec::new();
    ts_hevc.extend_from_slice(&ts_packet(0x000, true, &pat));
    ts_hevc.extend_from_slice(&ts_packet(0x100, true, &pmt_hevc));
    ts_hevc.extend_from_slice(&ts_packet(0x101, true, &pes(0xe0, 180_000, &hevc_au)));
    let demuxed_hevc = ts::demux_ts(&ts_hevc, &|| false).expect("HEVC MPEG-TS should demux");
    let hv = demuxed_hevc.video.expect("HEVC video track");
    assert_eq!(hv.init.codec, MediaCodec::Hevc);
    assert_eq!(hv.samples.len(), 1);
    assert!(hv.samples[0].independent);
    assert_eq!(hv.init.configuration[0], 1);
    assert_eq!(hv.init.configuration[22], 3);

    // 3. Verify direct multi-segment HLS-TS Media Playlist (no Master, no PDT, no EXT-X-MAP).
    let direct_m3u8 = b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:100\n#EXTINF:4.0,\nseg100.ts\n#EXTINF:4.0,\nseg101.ts\n#EXTINF:4.0,\nseg102.ts\n";
    let sel = source::master(direct_m3u8, "https://iptv.example/live/channel1.m3u8").unwrap();
    assert_eq!(sel.video, "https://iptv.example/live/channel1.m3u8");
    assert_eq!(sel.audio, "https://iptv.example/live/channel1.m3u8");
    let rows = source::playlist_rows(direct_m3u8, "https://iptv.example/live/channel1.m3u8").unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].sequence, 100);
    assert_eq!(rows[0].initialization_url, "");
    assert_eq!(rows[0].media_url, "https://iptv.example/live/seg100.ts");
    assert_eq!(rows[1].sequence, 101);
    assert_eq!(rows[1].programme_date_time.ticks, 4);
    assert_eq!(rows[2].programme_date_time.ticks, 8);

    // 4. Verify MP3 (0x03) and AC-3 (0x81) audio streams inside MPEG-TS.
    let pmt_mp3 = [
        0u8, 0x02, 0xb0, 0x12, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x02, 0xf0, 0x00,
        0x03, 0xe1, 0x02, 0xf0, 0x00,
        0, 0, 0, 0,
    ];
    // MPEG-1 Layer 3 (MP3), 128 kbps, 48 kHz, stereo -> frame_len = 144*128000/48000 = 384 bytes
    let mut mp3_frame = vec![0u8; 384];
    mp3_frame[0] = 0xff; mp3_frame[1] = 0xfb; mp3_frame[2] = 0x94; mp3_frame[3] = 0x00;
    let mp3_pes = pes(0xc0, 90_000, &mp3_frame);
    let mut ts_mp3 = Vec::new();
    ts_mp3.extend_from_slice(&ts_packet(0x000, true, &pat));
    ts_mp3.extend_from_slice(&ts_packet(0x100, true, &pmt_mp3));
    for (idx, chunk) in mp3_pes.chunks(184).enumerate() {
        let mut packet = ts_packet(0x102, idx == 0, chunk);
        packet[3] |= (idx & 15) as u8;
        ts_mp3.extend_from_slice(&packet);
    }
    let demuxed_mp3 = ts::demux_ts(&ts_mp3, &|| false).expect("MP3 MPEG-TS should demux");
    let ma = demuxed_mp3.audio.expect("MP3 audio track");
    assert_eq!(ma.init.codec, MediaCodec::Mp3);
    assert_eq!((ma.init.sample_rate, ma.init.channels), (48_000, 2));
    assert_eq!(ma.samples.len(), 1);
    assert_eq!(ma.samples[0].length, 384);

    let pmt_ac3 = [
        0u8, 0x02, 0xb0, 0x12, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x02, 0xf0, 0x00,
        0x81, 0xe1, 0x02, 0xf0, 0x00,
        0, 0, 0, 0,
    ];
    // AC-3 syncword 0x0B77, fscod=0 (48kHz), frmsizecod=0 (64 words = 128 bytes), acmod=2 (stereo)
    let mut ac3_frame = vec![0u8; 128];
    ac3_frame[0] = 0x0b; ac3_frame[1] = 0x77; ac3_frame[4] = 0x00; ac3_frame[6] = 0x40;
    let mut ts_ac3 = Vec::new();
    ts_ac3.extend_from_slice(&ts_packet(0x000, true, &pat));
    ts_ac3.extend_from_slice(&ts_packet(0x100, true, &pmt_ac3));
    ts_ac3.extend_from_slice(&ts_packet(0x102, true, &pes(0xbd, 90_000, &ac3_frame)));
    let demuxed_ac3 = ts::demux_ts(&ts_ac3, &|| false).expect("AC-3 MPEG-TS should demux");
    let aa = demuxed_ac3.audio.expect("AC-3 audio track");
    assert_eq!(aa.init.codec, MediaCodec::Ac3);
    assert_eq!((aa.init.sample_rate, aa.init.channels), (48_000, 2));
    assert_eq!(aa.samples.len(), 1);
    assert_eq!(aa.samples[0].length, 128);
}

#[test]
fn tier1_aes128_hls_key_eac3_and_latm_aac_work() {
    // 1. Pure-Rust AES-128-CBC round-trip + sequence IV + bad padding rejection.
    let key = *b"0123456789abcdef";
    let iv = aes128::iv_from_sequence(42);
    assert_eq!(iv[15], 42);
    let plaintext = b"Hello TVEngine AES-128-CBC live segment payload!";
    let ciphertext = aes128::encrypt_cbc_pkcs7(plaintext, &key, &iv);
    assert_eq!(ciphertext.len() % 16, 0);
    assert_ne!(&ciphertext[..16], &plaintext[..16]);
    let decrypted = aes128::decrypt_cbc_pkcs7(&ciphertext, &key, &iv).expect("AES-128-CBC decrypt");
    assert_eq!(decrypted, plaintext);
    let mut bad = ciphertext.clone();
    *bad.last_mut().unwrap() ^= 0xff;
    assert_eq!(aes128::decrypt_cbc_pkcs7(&bad, &key, &iv), Err(CoreError::Extent));

    // 2. HLS #EXT-X-KEY:METHOD=AES-128 parsing (explicit IV + default sequence IV + METHOD=NONE).
    let enc_m3u8 = concat!(
        "#EXTM3U\n",
        "#EXT-X-VERSION:3\n",
        "#EXT-X-MEDIA-SEQUENCE:10\n",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"keys/k1.key\",IV=0x0000000000000000000000000000000a\n",
        "#EXTINF:4.0,\n",
        "seg10.ts\n",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keys.example/k2.key\"\n",
        "#EXTINF:4.0,\n",
        "seg11.ts\n",
        "#EXT-X-KEY:METHOD=NONE\n",
        "#EXTINF:4.0,\n",
        "seg12.ts\n",
    );
    let rows = source::playlist_rows(enc_m3u8.as_bytes(), "https://cdn.example/live/index.m3u8")
        .expect("encrypted playlist rows");
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].key_uri.as_deref(), Some("https://cdn.example/live/keys/k1.key"));
    assert_eq!(rows[0].key_iv.as_deref(), Some(&[0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 10][..]));
    assert_eq!(rows[1].key_uri.as_deref(), Some("https://keys.example/k2.key"));
    assert_eq!(rows[1].key_iv, None);
    assert_eq!(rows[2].key_uri, None);

    // Helper for TS packet + PES construction.
    fn ts_pkt(pid: u16, pusi: bool, payload: &[u8]) -> [u8; 188] {
        let mut p = [0xffu8; 188];
        p[0] = 0x47;
        p[1] = (if pusi { 0x40 } else { 0 }) | (((pid >> 8) as u8) & 0x1f);
        p[2] = (pid & 0xff) as u8;
        p[3] = 0x10;
        let n = payload.len().min(184);
        p[4..4 + n].copy_from_slice(&payload[..n]);
        p
    }
    fn pes_pkt(stream_id: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x00, 0x00, 0x01, stream_id, 0x00, 0x00, 0x80, 0x80, 0x05];
        out.push(0x21 | ((((pts >> 30) & 0x07) as u8) << 1));
        out.push(((pts >> 22) & 0xff) as u8);
        out.push(0x01 | ((((pts >> 15) & 0x7f) as u8) << 1));
        out.push(((pts >> 7) & 0xff) as u8);
        out.push(0x01 | (((pts & 0x7f) as u8) << 1));
        out.extend_from_slice(payload);
        out
    }
    let pat = [0u8, 0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00, 0, 0, 0, 0];

    // 3. E-AC-3 (0x87): syncword 0x0B77, frmsiz=63 (64 words = 128 bytes), fscod=0 (48kHz),
    // numblkscod=3 (6 blocks=1536 samples), acmod=7 (5ch) + lfeon=1 (5.1 = 6ch), bsid=16.
    let pmt_eac3 = [
        0u8, 0x02, 0xb0, 0x12, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x02, 0xf0, 0x00,
        0x87, 0xe1, 0x02, 0xf0, 0x00,
        0, 0, 0, 0,
    ];
    let mut eac3_frame = vec![0u8; 128];
    eac3_frame[0] = 0x0b; eac3_frame[1] = 0x77;
    eac3_frame[2] = 0x00; eac3_frame[3] = 63; // frmsiz=63 -> 64 words = 128 bytes
    eac3_frame[4] = (0 << 6) | (3 << 4) | (7 << 1) | 1; // 48kHz, 6 blocks, 5.1 (6ch)
    eac3_frame[5] = 16 << 3; // bsid=16
    let mut ts_eac3 = Vec::new();
    ts_eac3.extend_from_slice(&ts_pkt(0x000, true, &pat));
    ts_eac3.extend_from_slice(&ts_pkt(0x100, true, &pmt_eac3));
    ts_eac3.extend_from_slice(&ts_pkt(0x102, true, &pes_pkt(0xbd, 90_000, &eac3_frame)));
    let demuxed_eac3 = ts::demux_ts(&ts_eac3, &|| false).expect("E-AC-3 MPEG-TS should demux");
    let ea = demuxed_eac3.audio.expect("E-AC-3 audio track");
    assert_eq!(ea.init.codec, MediaCodec::Eac3);
    assert_eq!((ea.init.sample_rate, ea.init.channels), (48_000, 6));
    assert_eq!(ea.samples.len(), 1);
    assert_eq!(ea.samples[0].length, 128);

    // 4. LATM/LOAS AAC (0x11): AudioSyncStream (0x2B7) + AudioMuxElement (AAC-LC, 48kHz, stereo, 4-byte raw AU).
    let pmt_latm = [
        0u8, 0x02, 0xb0, 0x12, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x02, 0xf0, 0x00,
        0x11, 0xe1, 0x02, 0xf0, 0x00,
        0, 0, 0, 0,
    ];
    // Bit-pack AudioMuxElement:
    // useSameStreamMux(1)=0, audioMuxVersion(1)=0, allSame(1)=1, numSubFrames(6)=0, numProg(4)=0, numLayer(3)=0 -> 16 bits = 0x20, 0x00
    // aot(5)=2 (00010), sr_idx(4)=3 (0011), ch(4)=2 (0010), gas(3)=000 -> 16 bits = 0x11, 0x90
    // frameLengthType(3)=000, latmBufferFullness(8)=0xff, otherData(1)=0, crc(1)=0 -> 13 bits
    // payloadLengthInfo(8)=4 (0x04), payload(32)=[0xde, 0xad, 0xbe, 0xef] -> 40 bits
    // Total = 16 + 16 + 13 + 40 = 85 bits -> 11 bytes (pad 3 trailing zero bits).
    let mut bits: Vec<u8> = Vec::new();
    let mut push_bits = |val: u32, n: usize| {
        for i in (0..n).rev() {
            bits.push(((val >> i) & 1) as u8);
        }
    };
    push_bits(0, 1); // useSameStreamMux
    push_bits(0, 1); // audioMuxVersion
    push_bits(1, 1); // allStreamsSameTimeFraming
    push_bits(0, 6); // numSubFrames
    push_bits(0, 4); // numProgram
    push_bits(0, 3); // numLayer
    push_bits(2, 5); // aot = AAC-LC
    push_bits(3, 4); // sr_idx = 3 (48kHz)
    push_bits(2, 4); // ch = 2
    push_bits(0, 3); // GASpecificConfig
    push_bits(0, 3); // frameLengthType = 0
    push_bits(0xff, 8); // latmBufferFullness
    push_bits(0, 1); // otherDataPresent
    push_bits(0, 1); // crcCheckPresent
    push_bits(4, 8); // payload length = 4 bytes
    for b in [0xdeu8, 0xad, 0xbe, 0xef] { push_bits(b as u32, 8); }
    while bits.len() % 8 != 0 { bits.push(0); }
    let mut mux_bytes = Vec::new();
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for &bit in chunk { byte = (byte << 1) | bit; }
        mux_bytes.push(byte);
    }
    let mut loas = vec![0x56, 0xe0 | (((mux_bytes.len() >> 8) as u8) & 0x1f), (mux_bytes.len() & 0xff) as u8];
    loas.extend_from_slice(&mux_bytes);
    let mut ts_latm = Vec::new();
    ts_latm.extend_from_slice(&ts_pkt(0x000, true, &pat));
    ts_latm.extend_from_slice(&ts_pkt(0x100, true, &pmt_latm));
    ts_latm.extend_from_slice(&ts_pkt(0x102, true, &pes_pkt(0xc0, 90_000, &loas)));
    let demuxed_latm = ts::demux_ts(&ts_latm, &|| false).expect("LATM AAC MPEG-TS should demux");
    let la = demuxed_latm.audio.expect("LATM AAC audio track");
    assert_eq!(la.init.codec, MediaCodec::Aac);
    assert_eq!((la.init.sample_rate, la.init.channels), (48_000, 2));
    assert_eq!(la.init.configuration, vec![0x11, 0x90]);
    assert_eq!(la.samples.len(), 1);
    assert_eq!(&*la.payload, &[0xde, 0xad, 0xbe, 0xef]);
}

#[test]
fn tier2_http_flv_and_mpeg_dash_mpd_work() {
    fn flv_tag(tag_type: u8, ts: u32, body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(11 + body.len() + 4);
        out.push(tag_type);
        let len = body.len();
        out.push(((len >> 16) & 0xff) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
        out.push(((ts >> 16) & 0xff) as u8);
        out.push(((ts >> 8) & 0xff) as u8);
        out.push((ts & 0xff) as u8);
        out.push(((ts >> 24) & 0xff) as u8);
        out.extend_from_slice(&[0, 0, 0]); // StreamID
        out.extend_from_slice(body);
        let prev_size = (11 + body.len()) as u32;
        out.extend_from_slice(&prev_size.to_be_bytes());
        out
    }

    // 1. HTTP-FLV with H.264 (AVC + B-frame CTO) and AAC.
    let mut flv = vec![b'F', b'L', b'V', 0x01, 0x05, 0, 0, 0, 9, 0, 0, 0, 0];
    let avcc = [
        &[1, 0x64, 0, 0x1f, 0xff, 0xe1, 0, AVC_SPS.len() as u8][..], AVC_SPS,
        &[1, 0, AVC_PPS.len() as u8], AVC_PPS,
    ].concat();
    let mut avc_seq = vec![0x17, 0x00, 0, 0, 0];
    avc_seq.extend_from_slice(&avcc);
    flv.extend_from_slice(&flv_tag(9, 0, &avc_seq));

    // Keyframe at dts=100, cto=40 -> pts=140
    let mut avc_key = vec![0x17, 0x01, 0x00, 0x00, 40, 0, 0, 0, 3, 0x65, 0x88, 0x80];
    flv.extend_from_slice(&flv_tag(9, 100, &avc_key));
    avc_key[0] = 0x27; avc_key[4] = 0; // P-frame at dts=140, pts=140
    flv.extend_from_slice(&flv_tag(9, 140, &avc_key));

    // AAC sequence header (48kHz stereo: 0x11, 0x90) + 2 raw AAC frames
    flv.extend_from_slice(&flv_tag(8, 0, &[0xaf, 0x00, 0x11, 0x90]));
    flv.extend_from_slice(&flv_tag(8, 100, &[0xaf, 0x01, 0x21, 0x10, 0x04, 0x60]));
    flv.extend_from_slice(&flv_tag(8, 121, &[0xaf, 0x01, 0x21, 0x10, 0x04, 0x61]));

    assert!(flv::is_flv(&flv));
    let demuxed = flv::demux_flv(&flv, &|| false).expect("FLV AVC+AAC should demux");
    let v = demuxed.video.expect("FLV video");
    let a = demuxed.audio.expect("FLV audio");
    assert_eq!(v.init.codec, MediaCodec::H264);
    assert_eq!(v.samples.len(), 2);
    assert_eq!((v.samples[0].dts, v.samples[0].pts, v.samples[0].independent), (100, 140, true));
    assert_eq!(a.init.codec, MediaCodec::Aac);
    assert_eq!((a.init.sample_rate, a.init.channels), (48_000, 2));
    assert_eq!(a.samples.len(), 2);

    // 2. Enhanced RTMP FLV with HEVC ('hvc1') and MP3 audio.
    let mut flv_hevc = vec![b'F', b'L', b'V', 0x01, 0x05, 0, 0, 0, 9, 0, 0, 0, 0];
    let mut hvcc = vec![1u8];
    hvcc.extend_from_slice(&[0u8; 20]);
    hvcc.push(0xff); // 4-byte NAL length
    hvcc.push(3);
    for unit in [HEVC_VPS, HEVC_SPS, HEVC_PPS] {
        hvcc.extend_from_slice(&[0x80 | (unit[0] >> 1), 0, 1, 0, unit.len() as u8]);
        hvcc.extend_from_slice(unit);
    }
    let mut ex_seq = vec![0x90, b'h', b'v', b'c', b'1']; // isExHeader=1, keyframe=1, pktType=0
    ex_seq.extend_from_slice(&hvcc);
    flv_hevc.extend_from_slice(&flv_tag(9, 0, &ex_seq));
    let ex_frame = vec![0x93, b'h', b'v', b'c', b'1', 0, 0, 0, 3, 0x26, 0x01, 0xaf]; // CodedFramesX
    flv_hevc.extend_from_slice(&flv_tag(9, 1000, &ex_frame));
    let mut mp3_body = vec![0x2f]; // soundFormat=2 (MP3)
    mp3_body.extend_from_slice(&[0xff, 0xfb, 0x94, 0x00, 0xaa, 0xbb]);
    flv_hevc.extend_from_slice(&flv_tag(8, 1000, &mp3_body));
    let demuxed_hevc = flv::demux_flv(&flv_hevc, &|| false).expect("FLV Enhanced HEVC+MP3 should demux");
    assert_eq!(demuxed_hevc.video.expect("HEVC video").init.codec, MediaCodec::Hevc);
    assert_eq!(demuxed_hevc.audio.expect("MP3 audio").init.codec, MediaCodec::Mp3);

    // 3. MPEG-DASH MPD with <SegmentTemplate> + <SegmentTimeline> and <BaseURL>.
    let mpd = concat!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n",
        "<MPD type=\"dynamic\" xmlns=\"urn:mpeg:dash:schema:mpd:2011\">\n",
        "  <BaseURL>https://dash.example/live/</BaseURL>\n",
        "  <Period id=\"1\">\n",
        "    <AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">\n",
        "      <SegmentTemplate timescale=\"90000\" initialization=\"$RepresentationID$/init.mp4\" media=\"$RepresentationID$/seg-$Time$.m4s\" startNumber=\"10\">\n",
        "        <SegmentTimeline>\n",
        "          <S t=\"90000\" d=\"180000\" r=\"1\"/>\n",
        "        </SegmentTimeline>\n",
        "      </SegmentTemplate>\n",
        "      <Representation id=\"v720\" codecs=\"hvc1.1.6.L93.B0\"/>\n",
        "    </AdaptationSet>\n",
        "    <AdaptationSet contentType=\"audio\" mimeType=\"audio/mp4\">\n",
        "      <Representation id=\"a128\" codecs=\"ec-3\">\n",
        "        <SegmentTemplate timescale=\"48000\" initialization=\"audio/init.mp4\" media=\"audio/seg-$Number%03d$.m4s\" startNumber=\"1\" duration=\"96000\"/>\n",
        "      </Representation>\n",
        "    </AdaptationSet>\n",
        "  </Period>\n",
        "</MPD>\n",
    );
    assert!(dash::is_mpd(mpd.as_bytes()));
    // A duration-only live template needs an availability origin. Use a
    // bounded presentation for deterministic $Number$ expectations.
    assert!(dash::parse_mpd(mpd.as_bytes(), "https://dash.example/manifest.mpd").is_err());
    let mpd = mpd.replace(r#"type="dynamic""#, r#"type="static" mediaPresentationDuration="PT4S""#);
    let parsed_dash = dash::parse_mpd(mpd.as_bytes(), "https://dash.example/manifest.mpd").expect("DASH MPD parse");
    assert_eq!(parsed_dash.video.len(), 2);
    assert_eq!(parsed_dash.video[0].initialization_url, "https://dash.example/live/v720/init.mp4");
    assert_eq!(parsed_dash.video[0].media_url, "https://dash.example/live/v720/seg-90000.m4s");
    assert_eq!(parsed_dash.video[1].media_url, "https://dash.example/live/v720/seg-270000.m4s");
    assert_eq!(parsed_dash.audio.len(), 2);
    assert_eq!(parsed_dash.audio[0].initialization_url, "https://dash.example/live/audio/init.mp4");
    assert_eq!(parsed_dash.audio[0].media_url, "https://dash.example/live/audio/seg-001.m4s");
    assert_eq!(parsed_dash.audio[1].media_url, "https://dash.example/live/audio/seg-002.m4s");
}

#[test]
fn hdr10_and_hlg_color_metadata_extraction_works() {
    // 1. Synthetic HEVC Main10 (10-bit) SPS with BT.2020 + HLG (transfer=18) VUI.
    let mut bits: Vec<u8> = Vec::new();
    fn push_bits(bits: &mut Vec<u8>, val: u32, n: usize) {
        for i in (0..n).rev() {
            bits.push(((val >> i) & 1) as u8);
        }
    }
    fn push_ue(bits: &mut Vec<u8>, val: u32) {
        let code = val + 1;
        let len = 32 - code.leading_zeros() as usize;
        for _ in 0..(len - 1) { bits.push(0); }
        for i in (0..len).rev() { bits.push(((code >> i) & 1) as u8); }
    }
    push_bits(&mut bits, 0, 4); // vps_id
    push_bits(&mut bits, 0, 3); // max_sub_layers_minus1
    push_bits(&mut bits, 1, 1); // temporal_nesting
    // profile_tier_level (12 bytes): profile_idc = 2 (Main10), level_idc = 150 (Level 5.0)
    push_bits(&mut bits, 2, 8);
    for _ in 0..10 { push_bits(&mut bits, 0, 8); }
    push_bits(&mut bits, 150, 8);
    push_ue(&mut bits, 0); // sps_id
    push_ue(&mut bits, 1); // chroma_format_idc = 1 (4:2:0)
    push_ue(&mut bits, 3840); // width
    push_ue(&mut bits, 2160); // height
    push_bits(&mut bits, 0, 1); // conformance_window_flag
    push_ue(&mut bits, 2); // bit_depth_luma_minus8 = 2 (10-bit)
    push_ue(&mut bits, 2); // bit_depth_chroma_minus8 = 2 (10-bit)
    push_ue(&mut bits, 4); // log2_max_poc_minus4
    push_bits(&mut bits, 0, 1); // sub_layer_ordering_info
    push_ue(&mut bits, 2); push_ue(&mut bits, 0); push_ue(&mut bits, 0); // ordering
    push_ue(&mut bits, 0); push_ue(&mut bits, 3); push_ue(&mut bits, 0); push_ue(&mut bits, 3); push_ue(&mut bits, 0); push_ue(&mut bits, 0);
    push_bits(&mut bits, 0, 1); // scaling_list
    push_bits(&mut bits, 1, 1); push_bits(&mut bits, 1, 1); // amp, sao
    push_bits(&mut bits, 0, 1); // pcm
    push_ue(&mut bits, 0); // num_short_term_rps
    push_bits(&mut bits, 0, 1); // long_term_rps
    push_bits(&mut bits, 1, 1); push_bits(&mut bits, 1, 1); // temporal_mvp, strong_intra
    push_bits(&mut bits, 1, 1); // vui_present
    push_bits(&mut bits, 0, 1); // aspect_ratio
    push_bits(&mut bits, 0, 1); // overscan
    push_bits(&mut bits, 1, 1); // video_signal_type_present
    push_bits(&mut bits, 5, 3); // video_format
    push_bits(&mut bits, 0, 1); // video_full_range_flag = limited
    push_bits(&mut bits, 1, 1); // colour_description_present
    push_bits(&mut bits, 9, 8); // primaries = BT.2020
    push_bits(&mut bits, 18, 8); // transfer = HLG (ARIB STD-B67)
    push_bits(&mut bits, 9, 8); // matrix = BT.2020 NCL
    while bits.len() % 8 != 0 { bits.push(0); }
    let mut sps_nal = vec![0x42, 0x01]; // HEVC SPS NAL header (type 33)
    for chunk in bits.chunks(8) {
        let mut byte = 0u8;
        for &b in chunk { byte = (byte << 1) | b; }
        sps_nal.push(byte);
    }
    let info = ts::parse_hevc_sps_info(&sps_nal).expect("HEVC Main10 HLG SPS should parse");
    assert_eq!(info.ptl_bytes[0] & 0x1f, 2); // Main10
    assert_eq!(info.ptl_bytes[11], 150); // Level 5.0
    assert_eq!(info.bit_depth_luma_minus8, 2); // 10-bit
    assert_eq!(info.vui_color, Some((9, 18, 9, false)));
    assert_eq!(fmp4::dynamic_range_from_transfer(18), VideoDynamicRange::Hlg);
    assert_eq!(fmp4::dynamic_range_from_transfer(16), VideoDynamicRange::Hdr10);
    assert_eq!(fmp4::dynamic_range_from_transfer(1), VideoDynamicRange::Sdr);

    // 2. HLS Master with Dolby Vision (dvh1.08.06) + AAC selects cleanly.
    let dv_master = concat!(
        "#EXTM3U\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=15000000,CODECS=\"dvh1.08.06,mp4a.40.2\"\n",
        "dv/video.m3u8\n",
    );
    let sel = source::master(dv_master.as_bytes(), "https://dv.example/master.m3u8")
        .expect("Dolby Vision master should select");
    assert_eq!(sel.video, "https://dv.example/dv/video.m3u8");
}

// Parameter sets from a 320x180 black frame encoded with x264 and x265.
const AVC_SPS: &[u8] = &[0x67, 0x64, 0x00, 0x1f, 0xac, 0xd9, 0x41, 0x41, 0x9f, 0x9f, 0x01, 0x10, 0x00, 0x00, 0x03, 0x00, 0x10, 0x00, 0x00, 0x03, 0x03, 0x20, 0xf1, 0x83, 0x19, 0x60];
const AVC_PPS: &[u8] = &[0x68, 0xeb, 0xe3, 0xcb, 0x22, 0xc0];
const HEVC_VPS: &[u8] = &[0x40, 0x01, 0x0c, 0x01, 0xff, 0xff, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x3c, 0x95, 0x98, 0x09];
const HEVC_SPS: &[u8] = &[0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x03, 0x00, 0x00, 0x03, 0x00, 0x3c, 0xa0, 0x0a, 0x08, 0x0b, 0x9f, 0x79, 0x65, 0x66, 0x92, 0x4c, 0xaf, 0x01, 0x68, 0x08, 0x00, 0x00, 0x03, 0x00, 0x08, 0x00, 0x00, 0x03, 0x00, 0xc8, 0x40];
const HEVC_PPS: &[u8] = &[0x44, 0x01, 0xc1, 0x72, 0xb4, 0x62, 0x40];


fn annex_b_fixture(units: &[&[u8]]) -> Vec<u8> {
    let mut out = Vec::new();
    for unit in units {
        out.extend_from_slice(&[0, 0, 0, 1]);
        out.extend_from_slice(unit);
    }
    out
}

#[test]
fn split_track_mpeg_ts_hls_aes128_startup_and_continuous_playback() {
    use v1_scope::{Fixture, idle, limits, renderer_binding};

    fn complete_fetch(f: &mut Fixture, request: &FetchRequest, bytes: &[u8]) -> MediaAdvance {
        let buffer = f.scope.open_media_body(MediaBodyResponse {
            request_id: request.id, key: request.key.clone(), final_url: request.url.clone(),
            status: 200, content_length: Some(bytes.len() as u64), content_range: None,
        }, clock_now_ns()).expect("open_media_body");
        f.buffers.push(buffer);
        assert_eq!(unsafe { tve_rust_buffer_append(1, buffer, bytes.as_ptr(), bytes.len() as u64, clock_now_ns()) }, 0);
        assert_eq!(tve_rust_buffer_seal(1, buffer, bytes.len() as u64, clock_now_ns()), 0);
        f.scope.complete_media_fetch(buffer, f.completion(request, bytes.len()), clock_now_ns())
            .expect("complete_media_fetch")
    }

    fn ts_pkt(pid: u16, pusi: bool, cc: u8, payload: &[u8]) -> [u8; 188] {
        let mut p = [0xffu8; 188];
        p[0] = 0x47;
        p[1] = (if pusi { 0x40 } else { 0 }) | (((pid >> 8) as u8) & 0x1f);
        p[2] = (pid & 0xff) as u8;
        p[3] = 0x10 | (cc & 0x0f);
        let n = payload.len().min(184);
        p[4..4 + n].copy_from_slice(&payload[..n]);
        p
    }
    fn pes_pkt(stream_id: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x00, 0x00, 0x01, stream_id, 0x00, 0x00, 0x80, 0x80, 0x05];
        out.push(0x21 | ((((pts >> 30) & 0x07) as u8) << 1));
        out.push(((pts >> 22) & 0xff) as u8);
        out.push(0x01 | ((((pts >> 15) & 0x7f) as u8) << 1));
        out.push(((pts >> 7) & 0xff) as u8);
        out.push(0x01 | (((pts & 0x7f) as u8) << 1));
        out.extend_from_slice(payload);
        out
    }
    fn make_video_ts(start_pts: u64) -> Vec<u8> {
        let pat = [0u8, 0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00, 0, 0, 0, 0];
        let pmt = [
            0u8, 0x02, 0xb0, 0x12, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00,
            0x1b, 0xe1, 0x01, 0xf0, 0x00,
            0, 0, 0, 0,
        ];
        let idr = annex_b_fixture(&[AVC_SPS, AVC_PPS, &[0x65, 0x88, 0x80, 0x20]]);
        let pframe = annex_b_fixture(&[&[0x41, 0x9a, 0x02, 0x03]]);
        let mut out = Vec::new();
        out.extend_from_slice(&ts_pkt(0x000, true, 0, &pat));
        out.extend_from_slice(&ts_pkt(0x100, true, 0, &pmt));
        let mut cc = 0u8;
        for frame_idx in 0..3u64 {
            let body = if frame_idx == 0 { &idr } else { &pframe };
            let pes = pes_pkt(0xe0, start_pts + frame_idx * 3_000, body);
            for (ci, chunk) in pes.chunks(184).enumerate() {
                out.extend_from_slice(&ts_pkt(0x101, ci == 0, cc, chunk));
                cc = (cc + 1) & 0x0f;
            }
        }
        out
    }
    fn make_adts_frame() -> Vec<u8> {
        // AAC-LC (profile=1 in ADTS), 48kHz (sr_idx=3), stereo (ch=2), 11 bytes total (7 header + 4 payload)
        vec![0xff, 0xf1, 0x4c, 0x80, 0x01, 0x7f, 0xfc, 0x21, 0x10, 0x04, 0x60]
    }
    fn make_audio_ts(start_pts: u64) -> Vec<u8> {
        let pat = [0u8, 0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00, 0, 0, 0, 0];
        let pmt = [
            0u8, 0x02, 0xb0, 0x12, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x02, 0xf0, 0x00,
            0x0f, 0xe1, 0x02, 0xf0, 0x00,
            0, 0, 0, 0,
        ];
        let frame = make_adts_frame();
        let mut out = Vec::new();
        out.extend_from_slice(&ts_pkt(0x000, true, 0, &pat));
        out.extend_from_slice(&ts_pkt(0x100, true, 0, &pmt));
        let mut cc = 0u8;
        for frame_idx in 0..4u64 {
            let pes = pes_pkt(0xc0, start_pts + frame_idx * 1_920, &frame);
            for (ci, chunk) in pes.chunks(184).enumerate() {
                out.extend_from_slice(&ts_pkt(0x102, ci == 0, cc, chunk));
                cc = (cc + 1) & 0x0f;
            }
        }
        out
    }

    idle();
    let mut f = Fixture::media_session(3910, limits());
    let key = *b"0123456789abcdef";
    let key2 = *b"fedcba9876543210";
    let master = concat!(
        "#EXTM3U\n",
        "#EXT-X-VERSION:5\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Main\",DEFAULT=YES,AUTOSELECT=YES,URI=\"audio.m3u8\"\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1280x720,CODECS=\"avc1.64001f,mp4a.40.2\",AUDIO=\"aud\"\n",
        "video.m3u8\n",
    );
    // Video window: seq 1308..=1312 (start picks 1310). Audio window rolled 1 segment ahead (1309..=1313);
    // align_audio_start must still pick seq 1310 to pair with video 1310.
    // Key rotates from k.key (seq 1310) to k2.key (seq 1311) to test BOTH session key caching AND rotation.
    let video_pl = concat!(
        "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:1308\n#EXT-X-DISCONTINUITY-SEQUENCE:10\n",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keys.test/k.key\"\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:00.000Z\n#EXTINF:5.000,\nv1308.ts\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:05.000Z\n#EXTINF:5.000,\nv1309.ts\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:10.000Z\n#EXTINF:5.000,\nv1310.ts\n",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keys.test/k2.key\"\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:15.000Z\n#EXTINF:5.000,\nv1311.ts\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:20.000Z\n#EXTINF:5.000,\nv1312.ts\n",
    );
    let audio_pl = concat!(
        "#EXTM3U\n#EXT-X-VERSION:5\n#EXT-X-TARGETDURATION:5\n#EXT-X-MEDIA-SEQUENCE:1309\n#EXT-X-DISCONTINUITY-SEQUENCE:10\n",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keys.test/k.key\"\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:05.000Z\n#EXTINF:4.992,\na1309.ts\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:09.992Z\n#EXTINF:5.013,\na1310.ts\n",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keys.test/k2.key\"\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:15.005Z\n#EXTINF:4.992,\na1311.ts\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:19.997Z\n#EXTINF:5.013,\na1312.ts\n",
        "#EXT-X-PROGRAM-DATE-TIME:2026-12-28T14:46:25.010Z\n#EXTINF:4.992,\na1313.ts\n",
    );

    // Segment 1310 (live edge keep=3 -> index 2): video 90kHz PTS = 90_000..99_000 (3 frames @ 3000),
    // audio 90kHz PTS = 91_080..98_760 (+12ms offset).
    // Segment 1311: video 90kHz PTS = 99_000..108_000, audio 90kHz PTS = 98_760..106_440 (exact continuation!).
    let enc = |plain: Vec<u8>, k: &[u8; 16], seq: i64| aes128::encrypt_cbc_pkcs7(&plain, k, &aes128::iv_from_sequence(seq));
    let v1310 = enc(make_video_ts(90_000), &key, 1310);
    let a1310 = enc(make_audio_ts(91_080), &key, 1310);
    let v1311 = enc(make_video_ts(99_000), &key2, 1311);
    let a1311 = enc(make_audio_ts(98_760), &key2, 1311);
    let v1312 = enc(make_video_ts(108_000), &key2, 1312);
    let a1312 = enc(make_audio_ts(106_440), &key2, 1312);

    let payload_for = |req: &FetchRequest| -> Vec<u8> {
        match req.url.as_str() {
            "https://live.test/master.m3u8" => master.as_bytes().to_vec(),
            "https://live.test/video.m3u8" => video_pl.as_bytes().to_vec(),
            "https://live.test/audio.m3u8" => audio_pl.as_bytes().to_vec(),
            "https://keys.test/k.key" => key.to_vec(),
            "https://keys.test/k2.key" => key2.to_vec(),
            "https://live.test/v1310.ts" => v1310.clone(),
            "https://live.test/a1310.ts" => a1310.clone(),
            "https://live.test/v1311.ts" => v1311.clone(),
            "https://live.test/a1311.ts" => a1311.clone(),
            "https://live.test/v1312.ts" => v1312.clone(),
            "https://live.test/a1312.ts" => a1312.clone(),
            other => panic!("unexpected fetch url: {other}"),
        }
    };

    let mut step = f.scope.begin_media_source("https://live.test/master.m3u8".into(), clock_now_ns()).unwrap();
    let mut fetched = Vec::new();
    while let Some(req) = step.fetch.clone() {
        fetched.push((req.kind, req.url.clone()));
        let body = payload_for(&req);
        step = complete_fetch(&mut f, &req, &body);
    }
    assert_eq!(step.phase, MediaRecoveryPhase::Configuring);
    assert_eq!(step.initializations.len(), 2);
    assert!(step.initializations.iter().any(|i| i.kind == MediaKind::Video && i.codec == MediaCodec::H264));
    assert!(step.initializations.iter().any(|i| i.kind == MediaKind::Audio && i.codec == MediaCodec::Aac));
    // Must skip Initialization fetches, reuse cached k.key for a1310 (only 1 Key fetch!), and pick aligned seq 1310.
    assert!(!fetched.iter().any(|(k, _)| *k == FetchKind::Initialization));
    assert_eq!(fetched.iter().filter(|(k, _)| *k == FetchKind::Key).count(), 1);
    assert!(fetched.iter().any(|(k, u)| *k == FetchKind::Media && u.ends_with("/v1310.ts")));
    assert!(fetched.iter().any(|(k, u)| *k == FetchKind::Media && u.ends_with("/a1310.ts")));

    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
    let mut step = f.scope.advance_media(
        MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns(),
    ).unwrap();
    assert_eq!(step.phase, MediaRecoveryPhase::Running);

    // Continuous encrypted lookahead detects rotated k2.key for v1311, then reuses cached k2.key for a1311!
    let mut cont = Vec::new();
    while let Some(req) = step.fetch.clone() {
        cont.push((req.kind, req.url.clone()));
        let body = payload_for(&req);
        step = complete_fetch(&mut f, &req, &body);
        assert_eq!(step.rejected, None);
    }
    assert_eq!(cont.len(), 3);
    assert_eq!(cont[0].0, FetchKind::Key);
    assert!(cont[0].1.ends_with("/k2.key"));
    assert!(cont[1].1.ends_with("/v1311.ts"));
    assert!(cont[2].1.ends_with("/a1311.ts"));

    // Verify both tracks have 2 units worth of packets aligned on 90kHz clock.
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
    let v0 = f.scope.reserve_media_packet(MediaKind::Video, clock_now_ns()).unwrap().unwrap();
    let a0 = f.scope.reserve_media_packet(MediaKind::Audio, clock_now_ns()).unwrap().unwrap();
    let vt0 = f.scope.media_render_timing(f.key.clone(), v0.token, clock_now_ns()).unwrap();
    let at0 = f.scope.media_render_timing(f.key.clone(), a0.token, clock_now_ns()).unwrap();
    let av_diff = crate::time::subtract(at0.pts, vt0.pts).unwrap();
    assert_eq!(crate::time::compare_time(av_diff, RationalTime { ticks: 1_080, scale: 90_000, epoch: 0 }).unwrap(), 0);
    assert_eq!(tve_rust_lease_release(1, v0.lease), 0);
    assert_eq!(tve_rust_lease_release(1, a0.lease), 0);
    f.scope.media_packet_returned(f.key.clone(), v0.token).unwrap();
    f.scope.media_packet_returned(f.key.clone(), a0.token).unwrap();
    // Verify the second segment (1311) committed cleanly on both tracks (3+3=6 video, 4+4=8 audio queued).
    assert_eq!(f.scope.media_snapshot().unwrap().queued, 14);
    f.finish();
    idle();
}

#[test]
fn split_track_mpeg_ts_clear_and_packed_audio_id3_work() {
    use v1_scope::{Fixture, idle, limits, renderer_binding};

    fn complete_fetch(f: &mut Fixture, request: &FetchRequest, bytes: &[u8]) -> MediaAdvance {
        let buffer = f.scope.open_media_body(MediaBodyResponse {
            request_id: request.id, key: request.key.clone(), final_url: request.url.clone(),
            status: 200, content_length: Some(bytes.len() as u64), content_range: None,
        }, clock_now_ns()).expect("open_media_body");
        f.buffers.push(buffer);
        assert_eq!(unsafe { tve_rust_buffer_append(1, buffer, bytes.as_ptr(), bytes.len() as u64, clock_now_ns()) }, 0);
        assert_eq!(tve_rust_buffer_seal(1, buffer, bytes.len() as u64, clock_now_ns()), 0);
        f.scope.complete_media_fetch(buffer, f.completion(request, bytes.len()), clock_now_ns())
            .expect("complete_media_fetch")
    }

    fn ts_pkt(pid: u16, pusi: bool, cc: u8, payload: &[u8]) -> [u8; 188] {
        let mut p = [0xffu8; 188];
        p[0] = 0x47;
        p[1] = (if pusi { 0x40 } else { 0 }) | (((pid >> 8) as u8) & 0x1f);
        p[2] = (pid & 0xff) as u8;
        p[3] = 0x10 | (cc & 0x0f);
        let n = payload.len().min(184);
        p[4..4 + n].copy_from_slice(&payload[..n]);
        p
    }
    fn pes_pkt(stream_id: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x00, 0x00, 0x01, stream_id, 0x00, 0x00, 0x80, 0x80, 0x05];
        out.push(0x21 | ((((pts >> 30) & 0x07) as u8) << 1));
        out.push(((pts >> 22) & 0xff) as u8);
        out.push(0x01 | ((((pts >> 15) & 0x7f) as u8) << 1));
        out.push(((pts >> 7) & 0xff) as u8);
        out.push(0x01 | (((pts & 0x7f) as u8) << 1));
        out.extend_from_slice(payload);
        out
    }
    // Build a video-only TS + a packed ADTS AAC segment with RFC 8216 ID3v2 timestamp header.
    let pat = [0u8, 0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00, 0, 0, 0, 0];
    let pmt = [
        0u8, 0x02, 0xb0, 0x12, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00,
        0x1b, 0xe1, 0x01, 0xf0, 0x00,
        0, 0, 0, 0,
    ];
    let idr = annex_b_fixture(&[AVC_SPS, AVC_PPS, &[0x65, 0x88, 0x80, 0x20]]);
    let pframe = annex_b_fixture(&[&[0x41, 0x9a, 0x02, 0x03]]);
    let mut v_ts = Vec::new();
    v_ts.extend_from_slice(&ts_pkt(0x000, true, 0, &pat));
    v_ts.extend_from_slice(&ts_pkt(0x100, true, 0, &pmt));
    let mut cc = 0u8;
    for (idx, body) in [&idr, &pframe].into_iter().enumerate() {
        let pes = pes_pkt(0xe0, 180_000 + idx as u64 * 3_000, body);
        for (ci, chunk) in pes.chunks(184).enumerate() {
            v_ts.extend_from_slice(&ts_pkt(0x101, ci == 0, cc, chunk));
            cc = (cc + 1) & 0x0f;
        }
    }

    // ID3v2.4 header with PRIV frame "com.apple.streaming.transportStreamTimestamp\0" + 8-byte BE PTS 180_900 (+10ms)
    let owner = b"com.apple.streaming.transportStreamTimestamp\0";
    let mut priv_body = owner.to_vec();
    priv_body.extend_from_slice(&180_900u64.to_be_bytes());
    let mut id3 = Vec::new();
    let frame_total = 10 + priv_body.len();
    id3.extend_from_slice(b"ID3");
    id3.extend_from_slice(&[4, 0, 0]);
    id3.extend_from_slice(&[
        ((frame_total >> 21) & 0x7f) as u8,
        ((frame_total >> 14) & 0x7f) as u8,
        ((frame_total >> 7) & 0x7f) as u8,
        (frame_total & 0x7f) as u8,
    ]);
    id3.extend_from_slice(b"PRIV");
    let plen = priv_body.len();
    id3.extend_from_slice(&[
        ((plen >> 21) & 0x7f) as u8,
        ((plen >> 14) & 0x7f) as u8,
        ((plen >> 7) & 0x7f) as u8,
        (plen & 0x7f) as u8,
    ]);
    id3.extend_from_slice(&[0, 0]);
    id3.extend_from_slice(&priv_body);
    let adts = [0xffu8, 0xf1, 0x4c, 0x80, 0x01, 0x7f, 0xfc, 0x21, 0x10, 0x04, 0x60];
    id3.extend_from_slice(&adts);
    id3.extend_from_slice(&adts);

    let master = concat!(
        "#EXTM3U\n",
        "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Main\",DEFAULT=YES,URI=\"audio.m3u8\"\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=3000000,CODECS=\"avc1.64001f,mp4a.40.2\",AUDIO=\"aud\"\n",
        "video.m3u8\n",
    );
    let v_pl = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:4.0,\nv1.ts\n#EXT-X-ENDLIST\n";
    let a_pl = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:4.0,\na1.aac\n#EXT-X-ENDLIST\n";

    idle();
    let mut f = Fixture::media_session(3911, limits());
    let mut step = f.scope.begin_media_source("https://packed.test/master.m3u8".into(), clock_now_ns()).unwrap();
    while let Some(req) = step.fetch.clone() {
        let body = match req.url.as_str() {
            "https://packed.test/master.m3u8" => master.as_bytes().to_vec(),
            "https://packed.test/video.m3u8" => v_pl.as_bytes().to_vec(),
            "https://packed.test/audio.m3u8" => a_pl.as_bytes().to_vec(),
            "https://packed.test/v1.ts" => v_ts.clone(),
            "https://packed.test/a1.aac" => id3.clone(),
            other => panic!("unexpected url: {other}"),
        };
        step = complete_fetch(&mut f, &req, &body);
    }
    assert_eq!(step.phase, MediaRecoveryPhase::Configuring);
    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding, clock_now_ns()).unwrap();
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
    let v0 = f.scope.reserve_media_packet(MediaKind::Video, clock_now_ns()).unwrap().unwrap();
    let a0 = f.scope.reserve_media_packet(MediaKind::Audio, clock_now_ns()).unwrap().unwrap();
    let vt0 = f.scope.media_render_timing(f.key.clone(), v0.token, clock_now_ns()).unwrap();
    let at0 = f.scope.media_render_timing(f.key.clone(), a0.token, clock_now_ns()).unwrap();
    assert_eq!(
        crate::time::compare_time(crate::time::subtract(at0.pts, vt0.pts).unwrap(), RationalTime { ticks: 900, scale: 90_000, epoch: 0 }).unwrap(),
        0
    );
    assert_eq!(tve_rust_lease_release(1, v0.lease), 0);
    assert_eq!(tve_rust_lease_release(1, a0.lease), 0);
    f.scope.media_packet_returned(f.key.clone(), v0.token).unwrap();
    f.scope.media_packet_returned(f.key.clone(), a0.token).unwrap();
    f.finish();
    idle();
}

#[test]
fn dash_muxed_multi_period_and_segment_base_parse_cleanly() {
    // 1. Muxed single AdaptationSet DASH
    let muxed_mpd = concat!(
        "<MPD type=\"static\" mediaPresentationDuration=\"PT8S\">\n",
        "  <Period id=\"1\">\n",
        "    <AdaptationSet mimeType=\"video/mp4\" codecs=\"avc1.64001f,mp4a.40.2\">\n",
        "      <SegmentTemplate timescale=\"1000\" initialization=\"init.mp4\" media=\"seg-$Number$.m4s\" startNumber=\"1\" duration=\"4000\"/>\n",
        "      <Representation id=\"mux\" bandwidth=\"3000000\"/>\n",
        "    </AdaptationSet>\n",
        "  </Period>\n",
        "</MPD>\n",
    );
    let parsed = dash::parse_mpd(muxed_mpd.as_bytes(), "https://dash.test/mux.mpd").unwrap();
    assert!(parsed.is_muxed);
    assert_eq!(parsed.video.len(), 2);
    assert!(parsed.audio.is_empty());

    // 2. Static <SegmentBase> single-file Byte-Range DASH
    let sb_mpd = concat!(
        "<MPD type=\"static\" mediaPresentationDuration=\"PT30S\">\n",
        "  <Period id=\"1\">\n",
        "    <AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">\n",
        "      <Representation id=\"v1\" codecs=\"avc1.64001f\" bandwidth=\"2000000\">\n",
        "        <BaseURL>movie_v.mp4</BaseURL>\n",
        "        <SegmentBase indexRange=\"800-1199\"><Initialization range=\"0-799\"/></SegmentBase>\n",
        "      </Representation>\n",
        "    </AdaptationSet>\n",
        "    <AdaptationSet contentType=\"audio\" mimeType=\"audio/mp4\">\n",
        "      <Representation id=\"a1\" codecs=\"mp4a.40.2\" bandwidth=\"128000\">\n",
        "        <BaseURL>movie_a.mp4</BaseURL>\n",
        "        <SegmentBase indexRange=\"600-899\"><Initialization range=\"0-599\"/></SegmentBase>\n",
        "      </Representation>\n",
        "    </AdaptationSet>\n",
        "  </Period>\n",
        "</MPD>\n",
    );
    let sb = dash::parse_mpd(sb_mpd.as_bytes(), "https://dash.test/vod/manifest.mpd").unwrap();
    assert!(!sb.is_muxed);
    assert_eq!(sb.video[0].initialization_range, Some((0, 800)));
    assert_eq!(sb.audio[0].initialization_range, Some((0, 600)));

    // 3. Multi-Period VOD: skips empty/unsupported Period 1 and selects playable Period 2
    let multi_mpd = concat!(
        "<MPD type=\"static\" mediaPresentationDuration=\"PT8S\">\n",
        "  <Period id=\"ad\" duration=\"PT4S\">\n",
        "    <AdaptationSet contentType=\"text\" mimeType=\"text/vtt\"/>\n",
        "  </Period>\n",
        "  <Period id=\"main\" start=\"PT4S\" duration=\"PT4S\">\n",
        "    <AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">\n",
        "      <SegmentTemplate timescale=\"1000\" initialization=\"v/init.mp4\" media=\"v/$Number$.m4s\" startNumber=\"1\" duration=\"4000\"/>\n",
        "      <Representation id=\"v\" codecs=\"avc1.64001f\" bandwidth=\"2000000\"/>\n",
        "    </AdaptationSet>\n",
        "    <AdaptationSet contentType=\"audio\" mimeType=\"audio/mp4\">\n",
        "      <SegmentTemplate timescale=\"1000\" initialization=\"a/init.mp4\" media=\"a/$Number$.m4s\" startNumber=\"1\" duration=\"4000\"/>\n",
        "      <Representation id=\"a\" codecs=\"mp4a.40.2\" bandwidth=\"128000\"/>\n",
        "    </AdaptationSet>\n",
        "  </Period>\n",
        "</MPD>\n",
    );
    let mp = dash::parse_mpd(multi_mpd.as_bytes(), "https://dash.test/multi.mpd").unwrap();
    assert_eq!(mp.video.len(), 1);
    assert_eq!(mp.audio.len(), 1);
}

#[test]
fn single_track_elementary_audio_starts_and_binds_cleanly() {
    use v1_scope::{Fixture, idle, limits, renderer_binding};

    idle();
    let mut f = Fixture::media_session(3915, limits());
    let adts = [0xffu8, 0xf1, 0x4c, 0x80, 0x01, 0x7f, 0xfc, 0x21, 0x10, 0x04, 0x60];
    let mut raw_aac = Vec::new();
    for _ in 0..4 { raw_aac.extend_from_slice(&adts); }

    let step = f.scope.begin_media_source("https://radio.test/stream.aac".into(), clock_now_ns()).unwrap();
    let req = step.fetch.unwrap();
    let buffer = f.scope.open_media_body(MediaBodyResponse {
        request_id: req.id, key: req.key.clone(), final_url: req.url.clone(),
        status: 200, content_length: Some(raw_aac.len() as u64), content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buffer);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buffer, raw_aac.as_ptr(), raw_aac.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(tve_rust_buffer_seal(1, buffer, raw_aac.len() as u64, clock_now_ns()), 0);
    let next = f.scope.complete_media_fetch(buffer, f.completion(&req, raw_aac.len()), clock_now_ns()).unwrap();
    assert_eq!(next.phase, MediaRecoveryPhase::Configuring);
    assert_eq!(next.initializations.len(), 1);
    assert_eq!(next.initializations[0].kind, MediaKind::Audio);
    assert_eq!(next.initializations[0].codec, MediaCodec::Aac);

    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
    f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
    for seq in 1..=2u64 {
        let pkt = f.scope.reserve_media_packet(MediaKind::Audio, clock_now_ns()).unwrap().unwrap();
        let timing = f.scope.media_render_timing(f.key.clone(), pkt.token, clock_now_ns()).unwrap();
        f.scope.accept_media_packet(f.key.clone(), pkt.token, clock_now_ns()).unwrap();
        f.scope.record_media_output(MediaOutputFact {
            binding: binding.clone(), sequence: seq, token: pkt.token,
            kind: MediaOutputFactKind::AudioBackendAccepted,
            actual_pts: timing.pts, actual_duration: timing.duration,
        }, clock_now_ns()).unwrap();
        assert_eq!(tve_rust_lease_release(1, pkt.lease), 0);
        f.scope.media_packet_returned(f.key.clone(), pkt.token).unwrap();
    }
    let startup = f.scope.prepare_media_startup(binding, clock_now_ns()).unwrap();
    assert!(startup.is_some(), "audio-only radio stream should reach startup command");
    f.finish();
    idle();
}

#[test]
fn ll_hls_skip_dash_drm_and_ts_opus_fallback_work() {
    // 1. LL-HLS #EXT-X-SKIP:SKIPPED-SEGMENTS=10 advances msn and next_msn accurately.
    let delta = concat!(
        "#EXTM3U\n#EXT-X-VERSION:9\n#EXT-X-TARGETDURATION:4\n",
        "#EXT-X-MEDIA-SEQUENCE:100\n",
        "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,CAN-SKIP-UNTIL=24.0\n",
        "#EXT-X-SKIP:SKIPPED-SEGMENTS=10\n",
        "#EXTINF:4.0,\nseg110.ts\n",
        "#EXTINF:4.0,\nseg111.ts\n",
    );
    let rows = source::playlist_rows(delta.as_bytes(), "https://ll.test/live/v.m3u8").unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].sequence, 110);
    assert_eq!(rows[1].sequence, 111);
    let hints = source::hls_hints(delta.as_bytes()).unwrap();
    assert_eq!(hints.next_msn, Some(112));

    // 2. DASH DRM <ContentProtection> skips encrypted AdaptationSet and rejects DRM-only MPD immediately.
    let drm_only = concat!(
        "<MPD type=\"static\" mediaPresentationDuration=\"PT8S\"><Period id=\"1\">",
        "<AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">",
        "<ContentProtection schemeIdUri=\"urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed\"/>",
        "<SegmentTemplate timescale=\"1000\" initialization=\"init.mp4\" media=\"$Number$.m4s\" startNumber=\"1\" duration=\"4000\"/>",
        "<Representation id=\"v\" codecs=\"avc1.64001f\" bandwidth=\"2000000\"/>",
        "</AdaptationSet></Period></MPD>",
    );
    assert_eq!(dash::parse_mpd(drm_only.as_bytes(), "https://drm.test/m.mpd").err(), Some(CoreError::Unsupported));

    // 3. MPEG-TS Opus (DVB 0x06 + registration descriptor "Opus" + 0x7FE AU header) + fallback_init for video without SPS/PPS.
    fn ts_pkt(pid: u16, pusi: bool, cc: u8, payload: &[u8]) -> [u8; 188] {
        let mut p = [0xffu8; 188];
        p[0] = 0x47;
        p[1] = (if pusi { 0x40 } else { 0 }) | (((pid >> 8) as u8) & 0x1f);
        p[2] = (pid & 0xff) as u8;
        p[3] = 0x10 | (cc & 0x0f);
        let n = payload.len().min(184);
        p[4..4 + n].copy_from_slice(&payload[..n]);
        p
    }
    fn pes_pkt(stream_id: u8, pts: u64, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x00, 0x00, 0x01, stream_id, 0x00, 0x00, 0x80, 0x80, 0x05];
        out.push(0x21 | ((((pts >> 30) & 0x07) as u8) << 1));
        out.push(((pts >> 22) & 0xff) as u8);
        out.push(0x01 | ((((pts >> 15) & 0x7f) as u8) << 1));
        out.push(((pts >> 7) & 0xff) as u8);
        out.push(0x01 | (((pts & 0x7f) as u8) << 1));
        out.extend_from_slice(payload);
        out
    }
    let pat = [0u8, 0x00, 0xb0, 0x0d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0x00, 0x01, 0xe1, 0x00, 0, 0, 0, 0];
    // PMT with H.264 video PID 0x101 + Private Data 0x06 PID 0x102 with registration descriptor "Opus" (tag=5, len=4, "Opus")
    let pmt = [
        0u8, 0x02, 0xb0, 0x1d, 0x00, 0x01, 0xc1, 0x00, 0x00, 0xe1, 0x01, 0xf0, 0x00,
        0x1b, 0xe1, 0x01, 0xf0, 0x00,
        0x06, 0xe1, 0x02, 0xf0, 0x06, 0x05, 0x04, b'O', b'p', b'u', b's',
        0, 0, 0, 0,
    ];
    // Opus AU: 0x7FE header (0x7f, 0xe0), len=4, payload=[0xfc (CELT 20ms stereo), 0x01, 0x02, 0x03]
    let opus_au = [0x7fu8, 0xe0, 0x04, 0xfc, 0x01, 0x02, 0x03];
    let idr = annex_b_fixture(&[AVC_SPS, AVC_PPS, &[0x65, 0x88, 0x80, 0x20]]);
    let pframe_no_sps = annex_b_fixture(&[&[0x41, 0x9a, 0x02, 0x03]]);

    let mut seg1 = Vec::new();
    seg1.extend_from_slice(&ts_pkt(0x000, true, 0, &pat));
    seg1.extend_from_slice(&ts_pkt(0x100, true, 0, &pmt));
    seg1.extend_from_slice(&ts_pkt(0x101, true, 0, &pes_pkt(0xe0, 90_000, &idr)));
    seg1.extend_from_slice(&ts_pkt(0x102, true, 0, &pes_pkt(0xbd, 90_000, &opus_au)));
    let d1 = ts::demux_ts(&seg1, &|| false).expect("TS with H264 + DVB Opus should demux");
    let v_init = d1.video.expect("video").init;
    let a1 = d1.audio.expect("Opus audio");
    assert_eq!(a1.init.codec, MediaCodec::Opus);
    assert_eq!((a1.init.sample_rate, a1.init.channels), (48_000, 2));
    assert_eq!(a1.samples.len(), 1);
    assert_eq!(a1.samples[0].duration, 1_800); // 20ms @ 90kHz

    // Second segment omits SPS/PPS: demux_ts fails without fallback, succeeds with fallback_video!
    let mut seg2 = Vec::new();
    seg2.extend_from_slice(&ts_pkt(0x000, true, 0, &pat));
    seg2.extend_from_slice(&ts_pkt(0x100, true, 0, &pmt));
    seg2.extend_from_slice(&ts_pkt(0x101, true, 0, &pes_pkt(0xe0, 93_000, &pframe_no_sps)));
    seg2.extend_from_slice(&ts_pkt(0x102, true, 0, &pes_pkt(0xbd, 91_800, &opus_au)));
    let d2 = ts::demux_ts_with_fallback(&seg2, Some(&v_init), &|| false).expect("fallback_init should decode seg2");
    assert_eq!(d2.video.expect("seg2 video").init.configuration_digest, v_init.configuration_digest);
}

#[test]
fn startup_variant_failover_recovers_from_broken_primary_playlist() {
    use v1_scope::{Fixture, idle, limits};

    idle();
    let mut f = Fixture::media_session(3916, limits());
    let master = concat!(
        "#EXTM3U\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1920x1080,CODECS=\"hvc1.1.6.L120.90,mp4a.40.2\"\n",
        "broken_hevc.m3u8\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=2500000,RESOLUTION=1280x720,CODECS=\"avc1.64001f,mp4a.40.2\"\n",
        "good_avc.m3u8\n",
    );
    let good_pl = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:1\n#EXTINF:4.0,\nseg1.ts\n#EXT-X-ENDLIST\n";
    let complete = |f: &mut Fixture, req: &FetchRequest, bytes: &[u8]| -> MediaAdvance {
        let buffer = f.scope.open_media_body(MediaBodyResponse {
            request_id: req.id, key: req.key.clone(), final_url: req.url.clone(),
            status: 200, content_length: Some(bytes.len() as u64), content_range: None,
        }, clock_now_ns()).unwrap();
        f.buffers.push(buffer);
        assert_eq!(unsafe { tve_rust_buffer_append(1, buffer, bytes.as_ptr(), bytes.len() as u64, clock_now_ns()) }, 0);
        assert_eq!(tve_rust_buffer_seal(1, buffer, bytes.len() as u64, clock_now_ns()), 0);
        f.scope.complete_media_fetch(buffer, f.completion(req, bytes.len()), clock_now_ns()).unwrap()
    };

    let step = f.scope.begin_media_source("https://failover.test/master.m3u8".into(), clock_now_ns()).unwrap();
    let req1 = step.fetch.unwrap();
    let step = complete(&mut f, &req1, master.as_bytes());
    let req2 = step.fetch.unwrap();
    assert!(req2.url.ends_with("/broken_hevc.m3u8"));
    // Broken primary variant returns unsupported SAMPLE-AES/empty content -> must fail over to good_avc.m3u8!
    let step = complete(&mut f, &req2, b"#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://drm\"\n#EXTINF:4.0,\nx.ts\n");
    let req3 = step.fetch.unwrap();
    assert_eq!(req3.kind, FetchKind::VideoPlaylist);
    assert!(req3.url.ends_with("/good_avc.m3u8"));
    let step = complete(&mut f, &req3, good_pl.as_bytes());
    let req4 = step.fetch.unwrap();
    assert_eq!(req4.kind, FetchKind::Media);
    assert!(req4.url.ends_with("/seg1.ts"));
    f.finish();
    idle();
}

#[test]
fn mkv_webm_demux_and_playback_work() {
    use v1_scope::{Fixture, idle, limits, renderer_binding};

    fn ebml_vint_size(n: usize) -> Vec<u8> {
        if n < 0x7f { vec![0x80 | (n as u8)] }
        else if n < 0x3fff { vec![0x40 | ((n >> 8) as u8), (n & 0xff) as u8] }
        else { vec![0x20 | ((n >> 16) as u8), ((n >> 8) & 0xff) as u8, (n & 0xff) as u8] }
    }
    fn elem(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend_from_slice(&ebml_vint_size(body.len()));
        out.extend_from_slice(body);
        out
    }
    fn simple_block(track: u8, rel_ts: i16, flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0x80 | track, (rel_ts >> 8) as u8, (rel_ts & 0xff) as u8, flags];
        b.extend_from_slice(payload);
        elem(&[0xa3], &b)
    }

    // EBML Header (DocType = "webm")
    let ebml_hdr = elem(&[0x1a, 0x45, 0xdf, 0xa3], &elem(&[0x42, 0x82], b"webm"));

    // Segment -> Info (TimestampScale = 1_000_000 ns = 1ms)
    let info = elem(&[0x15, 0x49, 0xa9, 0x66], &elem(&[0x2a, 0xd7, 0xb1], &[0x0f, 0x42, 0x40]));

    // Track 1: VP9 Video 1280x720
    let mut v_track = Vec::new();
    v_track.extend_from_slice(&elem(&[0xd7], &[1])); // TrackNumber = 1
    v_track.extend_from_slice(&elem(&[0x83], &[1])); // TrackType = Video
    v_track.extend_from_slice(&elem(&[0x86], b"V_VP9"));
    let mut v_dim = Vec::new();
    v_dim.extend_from_slice(&elem(&[0xb0], &1280u16.to_be_bytes()));
    v_dim.extend_from_slice(&elem(&[0xba], &720u16.to_be_bytes()));
    v_track.extend_from_slice(&elem(&[0xe0], &v_dim));

    // Track 2: Opus Audio 48kHz stereo
    let mut a_track = Vec::new();
    a_track.extend_from_slice(&elem(&[0xd7], &[2])); // TrackNumber = 2
    a_track.extend_from_slice(&elem(&[0x83], &[2])); // TrackType = Audio
    a_track.extend_from_slice(&elem(&[0x86], b"A_OPUS"));
    let opus_head = [
        b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd',
        1, 2, 0x38, 0x01, 0x80, 0xbb, 0x00, 0x00, 0, 0, 0,
    ];
    a_track.extend_from_slice(&elem(&[0x63, 0xa2], &opus_head));
    let mut a_cfg = Vec::new();
    a_cfg.extend_from_slice(&elem(&[0xb5], &48000.0f32.to_be_bytes()));
    a_cfg.extend_from_slice(&elem(&[0x9f], &[2]));
    a_track.extend_from_slice(&elem(&[0xe1], &a_cfg));

    let mut tracks_body = Vec::new();
    tracks_body.extend_from_slice(&elem(&[0xae], &v_track));
    tracks_body.extend_from_slice(&elem(&[0xae], &a_track));
    let tracks = elem(&[0x16, 0x54, 0xae, 0x6b], &tracks_body);

    // Cluster @ t=0ms with 2 VP9 frames (0ms key, 33ms delta) and 2 Opus frames (0ms, 20ms)
    let mut cluster_body = Vec::new();
    cluster_body.extend_from_slice(&elem(&[0xe7], &[0])); // Cluster Timestamp = 0
    cluster_body.extend_from_slice(&simple_block(1, 0, 0x80, &[0x82, 0x49, 0x83, 0x42, 0x00]));
    cluster_body.extend_from_slice(&simple_block(2, 0, 0x80, &[0xfc, 0x01, 0x02, 0x03]));
    cluster_body.extend_from_slice(&simple_block(2, 20, 0x80, &[0xfc, 0x04, 0x05, 0x06]));
    cluster_body.extend_from_slice(&simple_block(1, 33, 0x00, &[0x82, 0x00, 0x11, 0x22]));
    let cluster = elem(&[0x1f, 0x43, 0xb6, 0x75], &cluster_body);

    let mut seg_body = Vec::new();
    seg_body.extend_from_slice(&info);
    seg_body.extend_from_slice(&tracks);
    seg_body.extend_from_slice(&cluster);
    let mut webm = ebml_hdr;
    webm.extend_from_slice(&elem(&[0x18, 0x53, 0x80, 0x67], &seg_body));

    assert!(mkv::is_mkv(&webm));
    let demuxed = mkv::demux_mkv(&webm, &|| false).expect("WebM VP9+Opus should demux");
    let v = demuxed.video.expect("video track");
    let a = demuxed.audio.expect("audio track");
    assert_eq!(v.init.codec, MediaCodec::Vp9);
    assert_eq!((v.init.width, v.init.height), (1280, 720));
    assert_eq!(v.samples.len(), 2);
    assert!(v.samples[0].independent && !v.samples[1].independent);
    assert_eq!(a.init.codec, MediaCodec::Opus);
    assert_eq!((a.init.sample_rate, a.init.channels), (48_000, 2));
    assert_eq!(a.samples.len(), 2);

    // End-to-end direct WebM playback session through ContractScope
    idle();
    let mut f = Fixture::media_session(3917, limits());
    let step = f.scope.begin_media_source("https://vod.test/clip.webm".into(), clock_now_ns()).unwrap();
    let req = step.fetch.unwrap();
    let buffer = f.scope.open_media_body(MediaBodyResponse {
        request_id: req.id, key: req.key.clone(), final_url: req.url.clone(),
        status: 200, content_length: Some(webm.len() as u64), content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buffer);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buffer, webm.as_ptr(), webm.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(tve_rust_buffer_seal(1, buffer, webm.len() as u64, clock_now_ns()), 0);
    let next = f.scope.complete_media_fetch(buffer, f.completion(&req, webm.len()), clock_now_ns()).unwrap();
    assert_eq!(next.phase, MediaRecoveryPhase::Configuring);
    assert_eq!(next.initializations.len(), 2);
    assert!(next.initializations.iter().any(|i| i.kind == MediaKind::Video && i.codec == MediaCodec::Vp9));
    assert!(next.initializations.iter().any(|i| i.kind == MediaKind::Audio && i.codec == MediaCodec::Opus));

    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding, clock_now_ns()).unwrap();
    f.scope.advance_media(MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns()).unwrap();
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
    let v0 = f.scope.reserve_media_packet(MediaKind::Video, clock_now_ns()).unwrap().unwrap();
    let a0 = f.scope.reserve_media_packet(MediaKind::Audio, clock_now_ns()).unwrap().unwrap();
    assert_eq!(tve_rust_lease_release(1, v0.lease), 0);
    assert_eq!(tve_rust_lease_release(1, a0.lease), 0);
    f.scope.media_packet_returned(f.key.clone(), v0.token).unwrap();
    f.scope.media_packet_returned(f.key.clone(), a0.token).unwrap();
    f.finish();
    idle();
}

#[test]
fn direct_window_live_elementary_audio_streams_across_windows() {
    use v1_scope::{Fixture, idle, limits, renderer_binding};

    // Build an infinite live ADTS AAC byte stream (~200KB, 131-byte frames ~50kbps) so window 1
    // (188*512 = 96256 bytes) splits cleanly mid-frame and window 2 rejoins the residual bytes seamlessly.
    let mut adts = vec![0xffu8, 0xf1, 0x4c, 0x80, 0x10, 0x7f, 0xfc]; // 7-byte ADTS header, frame_length = 131
    adts.resize(131, 0x21);
    let mut stream = Vec::with_capacity(220_000);
    while stream.len() < 220_000 { stream.extend_from_slice(&adts); }

    let first_len = 188 * 512;
    let w1 = &stream[..first_len];
    assert_ne!(first_len % adts.len(), 0, "window 1 should split mid-ADTS frame");

    idle();
    let mut f = Fixture::media_session(3918, limits());
    let step = f.scope.begin_media_source("https://radio.test/live.aac".into(), clock_now_ns()).unwrap();
    let req1 = step.fetch.unwrap();
    let buf1 = f.scope.open_media_body(MediaBodyResponse {
        request_id: req1.id, key: req1.key.clone(), final_url: req1.url.clone(),
        status: 200, content_length: None, content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buf1);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buf1, w1.as_ptr(), w1.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(tve_rust_buffer_seal(1, buf1, w1.len() as u64, clock_now_ns()), 0);
    let mut c1 = f.completion(&req1, w1.len());
    c1.content_length = None;
    let next1 = f.scope.complete_media_fetch(buf1, c1, clock_now_ns()).unwrap();
    assert_eq!(next1.phase, MediaRecoveryPhase::Configuring);
    assert_eq!(next1.initializations.len(), 1);
    assert_eq!(next1.initializations[0].kind, MediaKind::Audio);
    assert_eq!(next1.initializations[0].codec, MediaCodec::Aac);

    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
    let next2 = f.scope.advance_media(
        MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns(),
    ).unwrap();
    assert_eq!(next2.phase, MediaRecoveryPhase::Running);
    // Complete audio-only startup handshake so startup::applied() is true.
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
    for seq in 1..=2u64 {
        let pkt = f.scope.reserve_media_packet(MediaKind::Audio, clock_now_ns()).unwrap().unwrap();
        let timing = f.scope.media_render_timing(f.key.clone(), pkt.token, clock_now_ns()).unwrap();
        f.scope.accept_media_packet(f.key.clone(), pkt.token, clock_now_ns()).unwrap();
        f.scope.record_media_output(MediaOutputFact {
            binding: binding.clone(), sequence: seq, token: pkt.token,
            kind: MediaOutputFactKind::AudioBackendAccepted,
            actual_pts: timing.pts, actual_duration: timing.duration,
        }, clock_now_ns()).unwrap();
        assert_eq!(tve_rust_lease_release(1, pkt.lease), 0);
        f.scope.media_packet_returned(f.key.clone(), pkt.token).unwrap();
    }
    let cmd = f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap().unwrap();
    f.scope.claim_media_startup(cmd.clone(), clock_now_ns()).unwrap();
    f.scope.ack_media_startup(MediaStartupReceipt {
        binding: binding.clone(), command_id: cmd.command_id, actuation_sequence: 1,
        requested_rate_is_one: true, returned_rate_is_one: true,
        actual_target: cmd.render_target, native_monotonic_microseconds: 1_000,
    }).unwrap();
    // Advance clock via Platform observation so remaining audio lead drops below 6s -> schedules Window 2!
    let next2 = f.scope.advance_media(MediaControlEvent::Platform {
        fact: MediaPlatformFact {
            binding, sequence: 1, clock: RationalTime { ticks: 12, scale: 1, epoch: 0 },
            rate_is_zero: false, rate_is_one: true,
            video_pending: None, audio_pending: None,
            decode_in_flight: 0, video_ready: false, audio_ready: true,
            video_failed: false, audio_failed: false, configuring: false,
            free_video_slots: 0, free_audio_slots: 4, native_monotonic_ns: clock_now_ns(),
        },
    }, clock_now_ns()).unwrap();
    let req2 = next2.fetch.expect("live audio should schedule window 2");
    let w2_len = req2.maximum_bytes as usize;
    let w2 = &stream[first_len..first_len + w2_len];
    let buf2 = f.scope.open_media_body(MediaBodyResponse {
        request_id: req2.id, key: req2.key.clone(), final_url: req2.url.clone(),
        status: 200, content_length: None, content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buf2);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buf2, w2.as_ptr(), w2.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(tve_rust_buffer_seal(1, buf2, w2.len() as u64, clock_now_ns()), 0);
    let mut c2 = f.completion(&req2, w2.len());
    c2.content_length = None;
    let next3 = f.scope.complete_media_fetch(buf2, c2, clock_now_ns()).unwrap();
    assert_eq!(next3.rejected, None);
    assert!(f.scope.media_snapshot().unwrap().queued > 100);
    f.finish();
    idle();
}

#[test]
fn dash_segment_list_byterange_pto_and_rep_selection_work() {
    // 1. Representation selection picks highest-bandwidth video and AAC-preferred audio, and subtracts PTO.
    let pto_mpd = concat!(
        "<MPD type=\"static\" mediaPresentationDuration=\"PT8S\">\n",
        "  <Period id=\"1\">\n",
        "    <AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">\n",
        "      <SegmentTemplate timescale=\"1000\" presentationTimeOffset=\"10000\" initialization=\"$RepresentationID$/init.mp4\" media=\"$RepresentationID$/$Number$.m4s\" startNumber=\"1\">\n",
        "        <SegmentTimeline><S t=\"10000\" d=\"4000\" r=\"1\"/></SegmentTimeline>\n",
        "      </SegmentTemplate>\n",
        "      <Representation id=\"v360\" codecs=\"avc1.4d401e\" bandwidth=\"800000\"/>\n",
        "      <Representation id=\"v1080\" codecs=\"avc1.640028\" bandwidth=\"5000000\"/>\n",
        "    </AdaptationSet>\n",
        "    <AdaptationSet contentType=\"audio\" mimeType=\"audio/mp4\">\n",
        "      <SegmentTemplate timescale=\"1000\" presentationTimeOffset=\"10000\" initialization=\"$RepresentationID$/init.mp4\" media=\"$RepresentationID$/$Number$.m4s\" startNumber=\"1\">\n",
        "        <SegmentTimeline><S t=\"10000\" d=\"4000\" r=\"1\"/></SegmentTimeline>\n",
        "      </SegmentTemplate>\n",
        "      <Representation id=\"a_ac3\" codecs=\"ac-3\" bandwidth=\"384000\"/>\n",
        "      <Representation id=\"a_aac\" codecs=\"mp4a.40.2\" bandwidth=\"128000\"/>\n",
        "    </AdaptationSet>\n",
        "  </Period>\n",
        "</MPD>\n",
    );
    let parsed = dash::parse_mpd(pto_mpd.as_bytes(), "https://dash.test/pto.mpd").unwrap();
    assert!(parsed.video[0].initialization_url.ends_with("/v1080/init.mp4"));
    assert!(parsed.audio[0].initialization_url.ends_with("/a_aac/init.mp4"));
    assert_eq!(parsed.video[0].programme_date_time.ticks, 0);
    assert_eq!(parsed.video[1].programme_date_time.ticks, 4000);

    // 2. <SegmentList> with byte-range <Initialization range="..."> and <SegmentURL mediaRange="...">
    let list_mpd = concat!(
        "<MPD type=\"static\" mediaPresentationDuration=\"PT8S\">\n",
        "  <Period id=\"1\">\n",
        "    <AdaptationSet contentType=\"video\" mimeType=\"video/mp4\">\n",
        "      <Representation id=\"v\" codecs=\"avc1.64001f\" bandwidth=\"2000000\">\n",
        "        <BaseURL>video.mp4</BaseURL>\n",
        "        <SegmentList timescale=\"1000\" duration=\"4000\">\n",
        "          <Initialization range=\"0-799\"/>\n",
        "          <SegmentURL mediaRange=\"800-4999\"/>\n",
        "          <SegmentURL mediaRange=\"5000-9999\"/>\n",
        "        </SegmentList>\n",
        "      </Representation>\n",
        "    </AdaptationSet>\n",
        "    <AdaptationSet contentType=\"audio\" mimeType=\"audio/mp4\">\n",
        "      <Representation id=\"a\" codecs=\"mp4a.40.2\" bandwidth=\"128000\">\n",
        "        <BaseURL>audio.mp4</BaseURL>\n",
        "        <SegmentList timescale=\"1000\" duration=\"4000\">\n",
        "          <Initialization range=\"0-599\"/>\n",
        "          <SegmentURL mediaRange=\"600-2599\"/>\n",
        "        </SegmentList>\n",
        "      </Representation>\n",
        "    </AdaptationSet>\n",
        "  </Period>\n",
        "</MPD>\n",
    );
    let list = dash::parse_mpd(list_mpd.as_bytes(), "https://dash.test/list.mpd").unwrap();
    assert_eq!(list.video.len(), 2);
    assert_eq!(list.video[0].initialization_range, Some((0, 800)));
    assert_eq!(list.video[0].range_start, Some(800));
    assert_eq!(list.video[0].range_length, Some(4200));
    assert_eq!(list.video[1].range_start, Some(5000));
    assert_eq!(list.video[1].range_length, Some(5000));
    assert_eq!(list.audio[0].initialization_range, Some((0, 600)));
    assert_eq!(list.audio[0].range_start, Some(600));
    assert_eq!(list.audio[0].range_length, Some(2000));
}

#[test]
fn mkv_header_removal_hdr_and_hls_audio_only_master_work() {
    fn ebml_vint_size(n: usize) -> Vec<u8> {
        if n < 0x7f { vec![0x80 | (n as u8)] }
        else if n < 0x3fff { vec![0x40 | ((n >> 8) as u8), (n & 0xff) as u8] }
        else { vec![0x20 | ((n >> 16) as u8), ((n >> 8) & 0xff) as u8, (n & 0xff) as u8] }
    }
    fn elem(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend_from_slice(&ebml_vint_size(body.len()));
        out.extend_from_slice(body);
        out
    }
    fn simple_block(track: u8, rel_ts: i16, flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0x80 | track, (rel_ts >> 8) as u8, (rel_ts & 0xff) as u8, flags];
        b.extend_from_slice(payload);
        elem(&[0xa3], &b)
    }

    // 1. MKV with VP9 HDR10 Colour (BT.2020 + PQ=16) + AC-3 with mkvmerge Header Removal Compression (0x0b 0x77)
    let ebml_hdr = elem(&[0x1a, 0x45, 0xdf, 0xa3], &elem(&[0x42, 0x82], b"matroska"));
    let info = elem(&[0x15, 0x49, 0xa9, 0x66], &elem(&[0x2a, 0xd7, 0xb1], &[0x0f, 0x42, 0x40]));

    let mut colour = Vec::new();
    colour.extend_from_slice(&elem(&[0x55, 0xbb], &[9])); // BT.2020 primaries
    colour.extend_from_slice(&elem(&[0x55, 0xba], &[16])); // PQ (HDR10)
    colour.extend_from_slice(&elem(&[0x55, 0xb1], &[9])); // BT.2020 matrix
    let mut v_dim = Vec::new();
    v_dim.extend_from_slice(&elem(&[0xb0], &3840u16.to_be_bytes()));
    v_dim.extend_from_slice(&elem(&[0xba], &2160u16.to_be_bytes()));
    v_dim.extend_from_slice(&elem(&[0x55, 0xb0], &colour));
    let mut v_track = Vec::new();
    v_track.extend_from_slice(&elem(&[0xd7], &[1]));
    v_track.extend_from_slice(&elem(&[0x83], &[1]));
    v_track.extend_from_slice(&elem(&[0x86], b"V_VP9"));
    v_track.extend_from_slice(&elem(&[0xe0], &v_dim));

    let mut comp = Vec::new();
    comp.extend_from_slice(&elem(&[0x42, 0x54], &[3])); // ContentCompAlgo = 3 (Header Stripping)
    comp.extend_from_slice(&elem(&[0x42, 0x55], &[0x0b, 0x77])); // Stripped AC-3 syncword
    let enc = elem(&[0x62, 0x40], &elem(&[0x50, 0x34], &comp));
    let mut a_cfg = Vec::new();
    a_cfg.extend_from_slice(&elem(&[0xb5], &48000.0f32.to_be_bytes()));
    a_cfg.extend_from_slice(&elem(&[0x9f], &[6]));
    let mut a_track = Vec::new();
    a_track.extend_from_slice(&elem(&[0xd7], &[2]));
    a_track.extend_from_slice(&elem(&[0x83], &[2]));
    a_track.extend_from_slice(&elem(&[0x86], b"A_AC3"));
    a_track.extend_from_slice(&elem(&[0xe1], &a_cfg));
    a_track.extend_from_slice(&elem(&[0x6d, 0x80], &enc));

    let mut tracks_body = Vec::new();
    tracks_body.extend_from_slice(&elem(&[0xae], &v_track));
    tracks_body.extend_from_slice(&elem(&[0xae], &a_track));
    let tracks = elem(&[0x16, 0x54, 0xae, 0x6b], &tracks_body);

    let mut cluster_body = Vec::new();
    cluster_body.extend_from_slice(&elem(&[0xe7], &[0]));
    cluster_body.extend_from_slice(&simple_block(1, 0, 0x80, &[0x82, 0x49, 0x83, 0x42, 0x00]));
    cluster_body.extend_from_slice(&simple_block(2, 0, 0x80, &[0x11, 0x22, 0x33, 0x44])); // stripped AC-3 frame
    let cluster = elem(&[0x1f, 0x43, 0xb6, 0x75], &cluster_body);

    let mut seg = Vec::new();
    seg.extend_from_slice(&info);
    seg.extend_from_slice(&tracks);
    seg.extend_from_slice(&cluster);
    let mut mkv_bytes = ebml_hdr;
    mkv_bytes.extend_from_slice(&elem(&[0x18, 0x53, 0x80, 0x67], &seg));

    let demuxed = mkv::demux_mkv(&mkv_bytes, &|| false).expect("MKV with HDR10 + header-stripped AC-3 should demux");
    let v = demuxed.video.expect("video");
    let ci = v.init.color_info.expect("HDR10 color_info");
    assert_eq!(ci.dynamic_range, VideoDynamicRange::Hdr10);
    assert_eq!((ci.primaries, ci.transfer, ci.matrix), (9, 16, 9));
    let a = demuxed.audio.expect("audio");
    assert_eq!(a.init.codec, MediaCodec::Ac3);
    assert_eq!(a.payload.as_ref(), &[0x0b, 0x77, 0x11, 0x22, 0x33, 0x44]); // syncword restored!

    // 2. HLS Audio-Only Master Playlist selects highest-bitrate audio variant cleanly.
    let radio_master = concat!(
        "#EXTM3U\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.2\"\n",
        "low.m3u8\n",
        "#EXT-X-STREAM-INF:BANDWIDTH=256000,CODECS=\"mp4a.40.2\"\n",
        "high.m3u8\n",
    );
    let sel = source::master(radio_master.as_bytes(), "https://radio.test/master.m3u8")
        .expect("audio-only HLS master should select");
    assert_eq!(sel.video, "https://radio.test/high.m3u8");
    assert_eq!(sel.audio, "https://radio.test/high.m3u8");
}

#[test]
fn fmp4_he_aac_and_single_track_flv_work() {
    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }
    fn make_fmp4_aac_init(asc: &[u8]) -> Vec<u8> {
        let mut esds = vec![0u8, 0, 0, 0]; // version+flags
        let dec_spec: Vec<u8> = [vec![0x05, asc.len() as u8], asc.to_vec()].concat();
        let dec_cfg: Vec<u8> = [
            vec![0x04, (13 + dec_spec.len()) as u8, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0],
            dec_spec,
        ].concat();
        let es_desc: Vec<u8> = [
            vec![0x03, (3 + dec_cfg.len() + 3) as u8, 0, 1, 0],
            dec_cfg,
            vec![0x06, 0x01, 0x02],
        ].concat();
        esds.extend_from_slice(&es_desc);

        let mut mp4a = vec![0u8; 28];
        mp4a[7] = 1; // data_reference_index = 1
        mp4a[17] = 2; // channels = 2
        mp4a[19] = 16; // sample_size = 16
        mp4a[24..26].copy_from_slice(&48000u16.to_be_bytes());
        mp4a.extend_from_slice(&mp4_box(b"esds", &esds));

        let mut stsd = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend_from_slice(&mp4_box(b"mp4a", &mp4a));
        let empty_full = vec![0u8; 8];
        let mut stbl = mp4_box(b"stsd", &stsd);
        for t in [b"stts", b"stsc", b"stsz", b"stco"] {
            let b = if t == b"stsz" { vec![0u8; 12] } else { empty_full.clone() };
            stbl.extend_from_slice(&mp4_box(t, &b));
        }
        let mut minf = mp4_box(b"smhd", &[0u8; 8]);
        let mut dref = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        dref.extend_from_slice(&mp4_box(b"url ", &[0, 0, 0, 1]));
        minf.extend_from_slice(&mp4_box(b"dinf", &mp4_box(b"dref", &dref)));
        minf.extend_from_slice(&mp4_box(b"stbl", &stbl));

        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        let mut hdlr = vec![0u8; 25];
        hdlr[8..12].copy_from_slice(b"soun");
        let mut mdia = mp4_box(b"mdhd", &mdhd);
        mdia.extend_from_slice(&mp4_box(b"hdlr", &hdlr));
        mdia.extend_from_slice(&mp4_box(b"minf", &minf));

        let mut tkhd = vec![0u8; 84];
        tkhd[3] = 3; // enabled + in_movie
        tkhd[15] = 1; // track_id = 1
        let mut trak = mp4_box(b"tkhd", &tkhd);
        trak.extend_from_slice(&mp4_box(b"mdia", &mdia));

        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        mvhd[99] = 2; // next_track_id = 2
        let mut trex = vec![0u8; 24];
        trex[7] = 1; // track_id = 1
        trex[11] = 1; // default_sample_description_index = 1
        let mut moov = mp4_box(b"mvhd", &mvhd);
        moov.extend_from_slice(&mp4_box(b"trak", &trak));
        moov.extend_from_slice(&mp4_box(b"mvex", &mp4_box(b"trex", &trex)));

        let mut out = mp4_box(b"ftyp", b"isom\0\0\0\x01isom");
        out.extend_from_slice(&mp4_box(b"moov", &moov));
        out
    }

    // 1. Explicit hierarchical HE-AAC v1 (AOT=5, core=24kHz idx=6, ch=2, ext=48kHz idx=3, coreAOT=2, GASpec=000)
    // Bits: 00101 0110 0010 0011 00010 000 -> 0x2b 0x11 0x88 0x00 (4 bytes)
    let he_aac_v1 = make_fmp4_aac_init(&[0x2b, 0x11, 0x88, 0x00]);
    let init1 = fmp4::initialization(&he_aac_v1, &|| false).expect("HE-AAC v1 fMP4 init should parse");
    assert_eq!(init1.codec, MediaCodec::Aac);
    assert_eq!((init1.sample_rate, init1.channels), (48_000, 2));

    // 2. Backwards-compatible HE-AAC v2 (AOT=2, core=24kHz idx=6, ch=1, GASpec=000, sync=0x2b7, extAOT=5, sbr=1, ext=48kHz idx=3, sync=0x548, ps=1)
    // Bits: 00010 0110 0001 000 | 01010110111 00101 1 0011 | 10101001000 1 0000
    // Bytes: 0x13 0x08 0x56 0xe5 0x9d 0x48 0x80 (7 bytes)
    let he_aac_v2 = make_fmp4_aac_init(&[0x13, 0x08, 0x56, 0xe5, 0x9d, 0x48, 0x80]);
    let init2 = fmp4::initialization(&he_aac_v2, &|| false).expect("HE-AAC v2 fMP4 init should parse");
    assert_eq!(init2.codec, MediaCodec::Aac);
    assert_eq!((init2.sample_rate, init2.channels), (48_000, 2));

    // 3. Single-track audio-only HTTP-FLV (header flags = 0x04, no video tags) succeeds in stream_window!
    fn flv_tag(tag_type: u8, ts_ms: u32, body: &[u8]) -> Vec<u8> {
        let sz = body.len() as u32;
        let mut out = vec![
            tag_type,
            ((sz >> 16) & 0xff) as u8, ((sz >> 8) & 0xff) as u8, (sz & 0xff) as u8,
            ((ts_ms >> 16) & 0xff) as u8, ((ts_ms >> 8) & 0xff) as u8, (ts_ms & 0xff) as u8,
            ((ts_ms >> 24) & 0xff) as u8,
            0, 0, 0,
        ];
        out.extend_from_slice(body);
        out.extend_from_slice(&(11 + sz).to_be_bytes());
        out
    }
    let mut flv = b"FLV\x01\x04\0\0\0\x09\0\0\0\0".to_vec(); // 0x04 = audio only
    flv.extend_from_slice(&flv_tag(8, 0, &[0xaf, 0x00, 0x11, 0x90])); // AAC-LC 48kHz stereo seq header
    flv.extend_from_slice(&flv_tag(8, 0, &[0xaf, 0x01, 0x21, 0x10, 0x04, 0x60]));
    flv.extend_from_slice(&flv_tag(8, 21, &[0xaf, 0x01, 0x21, 0x10, 0x04, 0x60]));
    let (tracks, _tail) = flv::stream_window(&flv, None, &|| false).expect("audio-only FLV should demux");
    assert!(tracks.video.is_none());
    let a = tracks.audio.expect("FLV audio track");
    assert_eq!(a.init.codec, MediaCodec::Aac);
    assert_eq!(a.samples.len(), 2);
}

#[test]
fn fmp4_skips_extra_subtitle_and_metadata_tracks() {
    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }
    fn trak_box(track_id: u32, hdlr_type: &[u8; 4], timescale: u32, stsd_entry: Vec<u8>) -> Vec<u8> {
        let mut stsd = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend_from_slice(&stsd_entry);
        let empty = vec![0u8; 8];
        let mut stbl = mp4_box(b"stsd", &stsd);
        for t in [b"stts", b"stsc", b"stsz", b"stco"] {
            let b = if t == b"stsz" { vec![0u8; 12] } else { empty.clone() };
            stbl.extend_from_slice(&mp4_box(t, &b));
        }
        let media_hdr = if hdlr_type == b"vide" { mp4_box(b"vmhd", &[0u8; 12]) }
            else if hdlr_type == b"soun" { mp4_box(b"smhd", &[0u8; 8]) }
            else { mp4_box(b"nmhd", &[0u8; 4]) };
        let mut dref = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        dref.extend_from_slice(&mp4_box(b"url ", &[0, 0, 0, 1]));
        let mut minf = media_hdr;
        minf.extend_from_slice(&mp4_box(b"dinf", &mp4_box(b"dref", &dref)));
        minf.extend_from_slice(&mp4_box(b"stbl", &stbl));

        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&timescale.to_be_bytes());
        let mut hdlr = vec![0u8; 25];
        hdlr[8..12].copy_from_slice(hdlr_type);
        let mut mdia = mp4_box(b"mdhd", &mdhd);
        mdia.extend_from_slice(&mp4_box(b"hdlr", &hdlr));
        mdia.extend_from_slice(&mp4_box(b"minf", &minf));

        let mut tkhd = vec![0u8; 84];
        tkhd[3] = 3;
        tkhd[12..16].copy_from_slice(&track_id.to_be_bytes());
        let mut trak = mp4_box(b"tkhd", &tkhd);
        trak.extend_from_slice(&mp4_box(b"mdia", &mdia));
        mp4_box(b"trak", &trak)
    }

    // Audio track (track 1): AAC-LC 48kHz stereo
    let asc = [0x11u8, 0x90];
    let mut esds = vec![0u8, 0, 0, 0];
    let dec_spec: Vec<u8> = [vec![0x05, asc.len() as u8], asc.to_vec()].concat();
    let dec_cfg: Vec<u8> = [vec![0x04, (13 + dec_spec.len()) as u8, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], dec_spec].concat();
    let es_desc: Vec<u8> = [vec![0x03, (3 + dec_cfg.len() + 3) as u8, 0, 1, 0], dec_cfg, vec![0x06, 0x01, 0x02]].concat();
    esds.extend_from_slice(&es_desc);
    let mut mp4a = vec![0u8; 28];
    mp4a[7] = 1; mp4a[17] = 2; mp4a[19] = 16; mp4a[24..26].copy_from_slice(&48000u16.to_be_bytes());
    mp4a.extend_from_slice(&mp4_box(b"esds", &esds));
    let audio_trak = trak_box(1, b"soun", 48000, mp4_box(b"mp4a", &mp4a));

    // Subtitle/metadata track (track 2): wvtt
    let sub_trak = trak_box(2, b"text", 1000, mp4_box(b"wvtt", &[0u8; 16]));

    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
    mvhd[99] = 3;
    let mut trex1 = vec![0u8; 24];
    trex1[4..8].copy_from_slice(&1u32.to_be_bytes());
    trex1[11] = 1;
    let mut moov = mp4_box(b"mvhd", &mvhd);
    moov.extend_from_slice(&audio_trak);
    moov.extend_from_slice(&sub_trak);
    moov.extend_from_slice(&mp4_box(b"mvex", &mp4_box(b"trex", &trex1)));

    let mut init_bytes = mp4_box(b"ftyp", b"isom\0\0\0\x01isom");
    init_bytes.extend_from_slice(&mp4_box(b"moov", &moov));
    let init = fmp4::initialization(&init_bytes, &|| false).expect("init with extra wvtt track should parse");
    assert_eq!(init.track_id, 1);
    assert_eq!(init.codec, MediaCodec::Aac);

    // Media segment with traf for track 1 (audio) AND traf for track 2 (wvtt subtitle)
    let tfhd1 = mp4_box(b"tfhd", &[0x020008u32, 1, 1024].map(u32::to_be_bytes).concat());
    let tfdt1 = mp4_box(b"tfdt", &[0u8; 8]);
    let tfhd2 = mp4_box(b"tfhd", &[0x020008u32, 2, 1000].map(u32::to_be_bytes).concat());
    let tfdt2 = mp4_box(b"tfdt", &[0u8; 8]);
    let trun2 = mp4_box(b"trun", &[0x0201u32, 1, 0, 4].map(u32::to_be_bytes).concat());
    let traf2 = mp4_box(b"traf", &[tfhd2, tfdt2, trun2].concat());
    // Compute exact data_offset for traf1: 8 (moof hdr) + traf1_len + traf2_len + 8 (mdat hdr)
    let trun1_len = 8 + 16;
    let traf1_len = 8 + tfhd1.len() + tfdt1.len() + trun1_len;
    let data_off = (8 + traf1_len + traf2.len() + 8) as u32;
    let trun1 = mp4_box(b"trun", &[0x0201u32, 1, data_off, 4].map(u32::to_be_bytes).concat());
    let traf1 = mp4_box(b"traf", &[tfhd1, tfdt1, trun1].concat());
    let moof = mp4_box(b"moof", &[traf1, traf2].concat());
    let seg = [moof, mp4_box(b"mdat", &[0x21, 0x10, 0x04, 0x60])].concat();
    let parsed = fmp4::unit(&seg, 0, &init, &|| false).expect("fMP4 segment with extra wvtt traf should parse");
    assert_eq!(parsed.samples.len(), 1);
}

#[test]
fn mkv_multi_window_streaming_handles_large_attachments_and_split_blocks() {
    use v1_scope::{Fixture, idle, limits, renderer_binding};

    fn ebml_vint_size(n: usize) -> Vec<u8> {
        if n < 0x7f { vec![0x80 | (n as u8)] }
        else if n < 0x3fff { vec![0x40 | ((n >> 8) as u8), (n & 0xff) as u8] }
        else if n < 0x1f_ffff { vec![0x20 | ((n >> 16) as u8), ((n >> 8) & 0xff) as u8, (n & 0xff) as u8] }
        else { vec![0x10 | ((n >> 24) as u8), ((n >> 16) & 0xff) as u8, ((n >> 8) & 0xff) as u8, (n & 0xff) as u8] }
    }
    fn elem(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut out = id.to_vec();
        out.extend_from_slice(&ebml_vint_size(body.len()));
        out.extend_from_slice(body);
        out
    }
    fn simple_block(track: u8, rel_ts: i16, flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut b = vec![0x80 | track, (rel_ts >> 8) as u8, (rel_ts & 0xff) as u8, flags];
        b.extend_from_slice(payload);
        elem(&[0xa3], &b)
    }

    let ebml_hdr = elem(&[0x1a, 0x45, 0xdf, 0xa3], &elem(&[0x42, 0x82], b"matroska"));
    let info = elem(&[0x15, 0x49, 0xa9, 0x66], &elem(&[0x2a, 0xd7, 0xb1], &[0x0f, 0x42, 0x40]));

    let mut v_dim = Vec::new();
    v_dim.extend_from_slice(&elem(&[0xb0], &1920u16.to_be_bytes()));
    v_dim.extend_from_slice(&elem(&[0xba], &1080u16.to_be_bytes()));
    let mut v_track = Vec::new();
    v_track.extend_from_slice(&elem(&[0xd7], &[1]));
    v_track.extend_from_slice(&elem(&[0x83], &[1]));
    v_track.extend_from_slice(&elem(&[0x86], b"V_VP9"));
    v_track.extend_from_slice(&elem(&[0xe0], &v_dim));

    let opus_head = [
        b'O', b'p', b'u', b's', b'H', b'e', b'a', b'd',
        1, 2, 0x38, 0x01, 0x80, 0xbb, 0x00, 0x00, 0, 0, 0,
    ];
    let mut a_cfg = Vec::new();
    a_cfg.extend_from_slice(&elem(&[0xb5], &48000.0f32.to_be_bytes()));
    a_cfg.extend_from_slice(&elem(&[0x9f], &[2]));
    let mut a_track = Vec::new();
    a_track.extend_from_slice(&elem(&[0xd7], &[2]));
    a_track.extend_from_slice(&elem(&[0x83], &[2]));
    a_track.extend_from_slice(&elem(&[0x86], b"A_OPUS"));
    a_track.extend_from_slice(&elem(&[0x63, 0xa2], &opus_head));
    a_track.extend_from_slice(&elem(&[0xe1], &a_cfg));

    let mut tracks_body = Vec::new();
    tracks_body.extend_from_slice(&elem(&[0xae], &v_track));
    tracks_body.extend_from_slice(&elem(&[0xae], &a_track));
    let tracks = elem(&[0x16, 0x54, 0xae, 0x6b], &tracks_body);

    // 110 KB Void/Attachment padding between Tracks and first Cluster (spans past Window 1 = 96,256 bytes!)
    let big_void = elem(&[0xec], &vec![0u8; 110_000]);

    // Build two Clusters with realistic frame sizes so they span Window 2 and Window 3 cleanly.
    let v_frame = vec![0x82u8; 4096];
    let a_frame = vec![0xfcu8; 256];
    let mut c1 = elem(&[0xe7], &[0]); // Cluster 1 @ t=0ms
    for i in 0..20i16 {
        c1.extend_from_slice(&simple_block(1, i * 40, if i == 0 { 0x80 } else { 0x00 }, &v_frame));
        c1.extend_from_slice(&simple_block(2, i * 40, 0x80, &a_frame));
        c1.extend_from_slice(&simple_block(2, i * 40 + 20, 0x80, &a_frame));
    }
    let mut c2 = elem(&[0xe7], &800u16.to_be_bytes()); // Cluster 2 @ t=800ms
    for i in 0..30i16 {
        c2.extend_from_slice(&simple_block(1, i * 40, if i == 0 { 0x80 } else { 0x00 }, &v_frame));
        c2.extend_from_slice(&simple_block(2, i * 40, 0x80, &a_frame));
        c2.extend_from_slice(&simple_block(2, i * 40 + 20, 0x80, &a_frame));
    }

    // Unknown-size Segment (0x01ffffffffffffff) just like streaming/multi-GB MKV!
    let mut stream = ebml_hdr;
    stream.extend_from_slice(&[0x18, 0x53, 0x80, 0x67, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    stream.extend_from_slice(&info);
    stream.extend_from_slice(&tracks);
    stream.extend_from_slice(&big_void);
    stream.extend_from_slice(&elem(&[0x1f, 0x43, 0xb6, 0x75], &c1));
    stream.extend_from_slice(&elem(&[0x1f, 0x43, 0xb6, 0x75], &c2));

    let first_len = 188 * 512; // 96,256 bytes (ends inside big_void -> Window 1 defers!)
    idle();
    let mut f = Fixture::media_session(3919, limits());
    let step = f.scope.begin_media_source("https://vod.test/movie_4k.mkv".into(), clock_now_ns()).unwrap();
    let mut req = step.fetch.unwrap();
    let mut offset = 0usize;

    // Feed Window 1 (inside big_void -> defers cleanly with Next DirectWindow) and Window 2 (Cluster 1 -> Configuring!)
    let mut phase = MediaRecoveryPhase::Loading;
    for _ in 0..3 {
        let len = if offset == 0 { first_len } else { req.maximum_bytes as usize };
        let chunk = &stream[offset..offset + len];
        offset += len;
        let buf = f.scope.open_media_body(MediaBodyResponse {
            request_id: req.id, key: req.key.clone(), final_url: req.url.clone(),
            status: 200, content_length: None, content_range: None,
        }, clock_now_ns()).unwrap();
        f.buffers.push(buf);
        assert_eq!(unsafe { tve_rust_buffer_append(1, buf, chunk.as_ptr(), chunk.len() as u64, clock_now_ns()) }, 0);
        assert_eq!(tve_rust_buffer_seal(1, buf, chunk.len() as u64, clock_now_ns()), 0);
        let mut comp = f.completion(&req, chunk.len());
        comp.content_length = None;
        let adv = f.scope.complete_media_fetch(buf, comp, clock_now_ns()).unwrap();
        phase = adv.phase;
        if phase == MediaRecoveryPhase::Configuring {
            assert_eq!(adv.initializations.len(), 2);
            assert!(adv.initializations.iter().any(|i| i.kind == MediaKind::Video && i.codec == MediaCodec::Vp9));
            assert!(adv.initializations.iter().any(|i| i.kind == MediaKind::Audio && i.codec == MediaCodec::Opus));
            break;
        }
        req = adv.fetch.expect("deferred MKV window should request next chunk");
    }
    assert_eq!(phase, MediaRecoveryPhase::Configuring);

    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding, clock_now_ns()).unwrap();
    let adv = f.scope.advance_media(
        MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns(),
    ).unwrap();
    assert_eq!(adv.phase, MediaRecoveryPhase::Running);
    // Window 3 streams Cluster 2 seamlessly across split SimpleBlock boundary!
    if let Some(req3) = adv.fetch {
        let len = req3.maximum_bytes as usize;
        let chunk = &stream[offset..offset + len];
        let buf = f.scope.open_media_body(MediaBodyResponse {
            request_id: req3.id, key: req3.key.clone(), final_url: req3.url.clone(),
            status: 200, content_length: None, content_range: None,
        }, clock_now_ns()).unwrap();
        f.buffers.push(buf);
        assert_eq!(unsafe { tve_rust_buffer_append(1, buf, chunk.as_ptr(), chunk.len() as u64, clock_now_ns()) }, 0);
        assert_eq!(tve_rust_buffer_seal(1, buf, chunk.len() as u64, clock_now_ns()), 0);
        let mut comp = f.completion(&req3, chunk.len());
        comp.content_length = None;
        let adv3 = f.scope.complete_media_fetch(buf, comp, clock_now_ns()).unwrap();
        assert_eq!(adv3.rejected, None);
    }
    assert!(f.scope.media_snapshot().unwrap().queued > 40);
    f.finish();
    idle();
}

#[test]
fn isobmff_multi_window_streaming_progressive_and_fragmented_with_eof() {
    use v1_scope::{Fixture, idle, limits, renderer_binding};

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    // Build a fast-start progressive MP4 (ftyp + moov + mdat ~150KB, AAC-LC 48kHz stereo, 40 frames x 3500B = 140KB)
    // so Window 1 (96,256B) parses moov + first ~27 frames and Window 2 hits finite EOF cleanly!
    let asc = [0x11u8, 0x90];
    let mut esds = vec![0u8, 0, 0, 0];
    let dec_spec: Vec<u8> = [vec![0x05, asc.len() as u8], asc.to_vec()].concat();
    let dec_cfg: Vec<u8> = [vec![0x04, (13 + dec_spec.len()) as u8, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], dec_spec].concat();
    let es_desc: Vec<u8> = [vec![0x03, (3 + dec_cfg.len() + 3) as u8, 0, 1, 0], dec_cfg, vec![0x06, 0x01, 0x02]].concat();
    esds.extend_from_slice(&es_desc);
    let mut mp4a = vec![0u8; 28];
    mp4a[7] = 1; mp4a[17] = 2; mp4a[19] = 16; mp4a[24..26].copy_from_slice(&48000u16.to_be_bytes());
    mp4a.extend_from_slice(&mp4_box(b"esds", &esds));

    let frame_count = 40u32;
    let frame_size = 3500u32;
    let ftyp = mp4_box(b"ftyp", b"isom\0\0\0\x01isom");

    let build_prog_mp4 = |chunk_offset: u32| -> Vec<u8> {
        let mut stsd = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend_from_slice(&mp4_box(b"mp4a", &mp4a));
        let mut stts = vec![0u8, 0, 0, 0];
        stts.extend_from_slice(&1u32.to_be_bytes());
        stts.extend_from_slice(&frame_count.to_be_bytes());
        stts.extend_from_slice(&1024u32.to_be_bytes());
        let mut stsc = vec![0u8, 0, 0, 0];
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&frame_count.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        let mut stsz = vec![0u8, 0, 0, 0];
        stsz.extend_from_slice(&frame_size.to_be_bytes());
        stsz.extend_from_slice(&frame_count.to_be_bytes());
        let mut stco = vec![0u8, 0, 0, 0];
        stco.extend_from_slice(&1u32.to_be_bytes());
        stco.extend_from_slice(&chunk_offset.to_be_bytes());

        let mut stbl = mp4_box(b"stsd", &stsd);
        stbl.extend_from_slice(&mp4_box(b"stts", &stts));
        stbl.extend_from_slice(&mp4_box(b"stsc", &stsc));
        stbl.extend_from_slice(&mp4_box(b"stsz", &stsz));
        stbl.extend_from_slice(&mp4_box(b"stco", &stco));
        let mut dref = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        dref.extend_from_slice(&mp4_box(b"url ", &[0, 0, 0, 1]));
        let mut minf = mp4_box(b"smhd", &[0u8; 8]);
        minf.extend_from_slice(&mp4_box(b"dinf", &mp4_box(b"dref", &dref)));
        minf.extend_from_slice(&mp4_box(b"stbl", &stbl));
        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        let mut hdlr = vec![0u8; 25];
        hdlr[8..12].copy_from_slice(b"soun");
        let mut mdia = mp4_box(b"mdhd", &mdhd);
        mdia.extend_from_slice(&mp4_box(b"hdlr", &hdlr));
        mdia.extend_from_slice(&mp4_box(b"minf", &minf));
        let mut tkhd = vec![0u8; 84];
        tkhd[3] = 3; tkhd[15] = 1;
        let mut trak = mp4_box(b"tkhd", &tkhd);
        trak.extend_from_slice(&mp4_box(b"mdia", &mdia));
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        mvhd[99] = 2;
        let mut moov = mp4_box(b"mvhd", &mvhd);
        moov.extend_from_slice(&mp4_box(b"trak", &trak));
        let mut out = ftyp.clone();
        out.extend_from_slice(&mp4_box(b"moov", &moov));
        out
    };
    let header_len = build_prog_mp4(0).len();
    let mut mp4 = build_prog_mp4((header_len + 8) as u32);
    mp4.extend_from_slice(&mp4_box(b"mdat", &vec![0x21u8; (frame_count * frame_size) as usize]));

    // 1. End-to-end fast-start progressive MP4 over DirectWindow with finite EOF on Window 2!
    let first_len = 188 * 512;
    idle();
    let mut f = Fixture::media_session(3920, limits());
    let step = f.scope.begin_media_source("https://vod.test/podcast.m4a".into(), clock_now_ns()).unwrap();
    let req1 = step.fetch.unwrap();
    let w1 = &mp4[..first_len];
    let buf1 = f.scope.open_media_body(MediaBodyResponse {
        request_id: req1.id, key: req1.key.clone(), final_url: req1.url.clone(),
        status: 200, content_length: None, content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buf1);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buf1, w1.as_ptr(), w1.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(tve_rust_buffer_seal(1, buf1, w1.len() as u64, clock_now_ns()), 0);
    let mut c1 = f.completion(&req1, w1.len());
    c1.content_length = None;
    let adv1 = f.scope.complete_media_fetch(buf1, c1, clock_now_ns()).unwrap();
    assert_eq!(adv1.phase, MediaRecoveryPhase::Configuring);
    assert_eq!(adv1.initializations[0].codec, MediaCodec::Aac);

    let binding = renderer_binding(&f);
    f.scope.bind_media_renderer(binding.clone(), clock_now_ns()).unwrap();
    let adv2 = f.scope.advance_media(
        MediaControlEvent::ConfigurationReturned { succeeded: true }, clock_now_ns(),
    ).unwrap();
    assert_eq!(adv2.phase, MediaRecoveryPhase::Running);
    // Complete startup handshake + Platform observation so direct_window schedules Window 2!
    f.scope.media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns()).unwrap();
    for seq in 1..=2u64 {
        let pkt = f.scope.reserve_media_packet(MediaKind::Audio, clock_now_ns()).unwrap().unwrap();
        let timing = f.scope.media_render_timing(f.key.clone(), pkt.token, clock_now_ns()).unwrap();
        f.scope.accept_media_packet(f.key.clone(), pkt.token, clock_now_ns()).unwrap();
        f.scope.record_media_output(MediaOutputFact {
            binding: binding.clone(), sequence: seq, token: pkt.token,
            kind: MediaOutputFactKind::AudioBackendAccepted,
            actual_pts: timing.pts, actual_duration: timing.duration,
        }, clock_now_ns()).unwrap();
        assert_eq!(tve_rust_lease_release(1, pkt.lease), 0);
        f.scope.media_packet_returned(f.key.clone(), pkt.token).unwrap();
    }
    let cmd = f.scope.prepare_media_startup(binding.clone(), clock_now_ns()).unwrap().unwrap();
    f.scope.claim_media_startup(cmd.clone(), clock_now_ns()).unwrap();
    f.scope.ack_media_startup(MediaStartupReceipt {
        binding: binding.clone(), command_id: cmd.command_id, actuation_sequence: 1,
        requested_rate_is_one: true, returned_rate_is_one: true,
        actual_target: cmd.render_target, native_monotonic_microseconds: 1_000,
    }).unwrap();
    let adv2 = f.scope.advance_media(MediaControlEvent::Platform {
        fact: MediaPlatformFact {
            binding, sequence: 1, clock: RationalTime { ticks: 0, scale: 1, epoch: 0 },
            rate_is_zero: false, rate_is_one: true,
            video_pending: None, audio_pending: None,
            decode_in_flight: 0, video_ready: false, audio_ready: true,
            video_failed: false, audio_failed: false, configuring: false,
            free_video_slots: 0, free_audio_slots: 4, native_monotonic_ns: clock_now_ns(),
        },
    }, clock_now_ns()).unwrap();
    let req2 = adv2.fetch.expect("progressive MP4 should fetch window 2");
    let w2 = &mp4[first_len..];
    assert!((w2.len() as u64) < req2.maximum_bytes, "window 2 should be a short EOF chunk");
    let buf2 = f.scope.open_media_body(MediaBodyResponse {
        request_id: req2.id, key: req2.key.clone(), final_url: req2.url.clone(),
        status: 200, content_length: None, content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buf2);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buf2, w2.as_ptr(), w2.len() as u64, clock_now_ns()) }, 0);
    assert_eq!(tve_rust_buffer_seal(1, buf2, w2.len() as u64, clock_now_ns()), 0);
    let mut c2 = f.completion(&req2, w2.len());
    c2.content_length = None;
    let adv3 = f.scope.complete_media_fetch(buf2, c2, clock_now_ns()).unwrap();
    assert_eq!(adv3.rejected, None);
    assert!(adv3.fetch.is_none(), "finite MP4 EOF must stop scheduling further windows");
    assert_eq!(f.scope.media_snapshot().unwrap().queued, frame_count - 2);
    f.finish();
    idle();

    // 2. Fragmented MP4 (ftyp + moov(mvex) + moof1/mdat1 + moof2/mdat2) streamed in small 64-byte chunks!
    let mut stsd = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
    stsd.extend_from_slice(&mp4_box(b"mp4a", &mp4a));
    let mut stbl = mp4_box(b"stsd", &stsd);
    for t in [b"stts", b"stsc", b"stsz", b"stco"] {
        let b = if t == b"stsz" { vec![0u8; 12] } else { vec![0u8; 8] };
        stbl.extend_from_slice(&mp4_box(t, &b));
    }
    let mut dref = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
    dref.extend_from_slice(&mp4_box(b"url ", &[0, 0, 0, 1]));
    let mut minf = mp4_box(b"smhd", &[0u8; 8]);
    minf.extend_from_slice(&mp4_box(b"dinf", &mp4_box(b"dref", &dref)));
    minf.extend_from_slice(&mp4_box(b"stbl", &stbl));
    let mut mdhd = vec![0u8; 24];
    mdhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
    let mut hdlr = vec![0u8; 25];
    hdlr[8..12].copy_from_slice(b"soun");
    let mut mdia = mp4_box(b"mdhd", &mdhd);
    mdia.extend_from_slice(&mp4_box(b"hdlr", &hdlr));
    mdia.extend_from_slice(&mp4_box(b"minf", &minf));
    let mut tkhd = vec![0u8; 84];
    tkhd[3] = 3; tkhd[15] = 1;
    let mut trak = mp4_box(b"tkhd", &tkhd);
    trak.extend_from_slice(&mp4_box(b"mdia", &mdia));
    let mut mvhd = vec![0u8; 100];
    mvhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
    mvhd[99] = 2;
    let mut trex = vec![0u8; 24];
    trex[7] = 1; trex[11] = 1;
    let mut moov = mp4_box(b"mvhd", &mvhd);
    moov.extend_from_slice(&mp4_box(b"trak", &trak));
    moov.extend_from_slice(&mp4_box(b"mvex", &mp4_box(b"trex", &trex)));
    let make_frag = |tfdt_val: u32| -> Vec<u8> {
        let tfhd = mp4_box(b"tfhd", &[0x020008u32, 1, 1024].map(u32::to_be_bytes).concat());
        let tfdt = mp4_box(b"tfdt", &[0u32, tfdt_val].map(u32::to_be_bytes).concat());
        let trun_len = 8 + 16;
        let data_off = (8 + 8 + tfhd.len() + tfdt.len() + trun_len + 8) as u32;
        let trun = mp4_box(b"trun", &[0x0201u32, 1, data_off, 4].map(u32::to_be_bytes).concat());
        let moof = mp4_box(b"moof", &mp4_box(b"traf", &[tfhd, tfdt, trun].concat()));
        [moof, mp4_box(b"mdat", &[0x21, 0x10, 0x04, 0x60])].concat()
    };
    let fmp4_stream = [ftyp, mp4_box(b"moov", &moov), make_frag(0), make_frag(1024)].concat();
    let mut tail = None;
    let mut total_audio_samples = 0usize;
    for chunk in fmp4_stream.chunks(64) {
        let (out, next_tail) = fmp4::demux_isobmff_window(chunk, tail.as_ref(), &|| false).unwrap();
        if let Some(d) = out {
            total_audio_samples += d.audio.expect("fMP4 audio").samples.len();
        }
        tail = Some(next_tail);
    }
    assert_eq!(total_audio_samples, 2);
}

#[test]
fn local_file_url_policy_and_redirect_isolation_work() {
    assert!(source::url("file:///var/media/movie.mkv").is_ok());
    assert!(source::url("file://localhost/var/media/clip.mp4").is_ok());
    // Reject path traversal, remote hosts on file://, and root-only paths.
    assert!(source::url("file:///var/media/../../etc/passwd").is_err());
    assert!(source::url("file://evil.example/movie.mkv").is_err());
    assert!(source::url("file:///").is_err());
    // Never allow network -> file:// redirect, while allowing local file:// same-origin.
    assert_eq!(source::redirect_allowed("https://cdn.example/a.m3u8", "file:///var/media/a.ts"), Ok(false));
    assert_eq!(source::same_origin("file:///var/media/master.m3u8", "file:///var/media/seg1.ts"), Ok(true));
    // Local HLS master playlist resolves relative child URLs cleanly.
    let pl = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2000000,CODECS=\"avc1.64001f,mp4a.40.2\"\nsub/video.m3u8\n";
    let sel = source::master(pl.as_bytes(), "file:///var/media/master.m3u8").expect("local HLS master");
    assert_eq!(sel.video, "file:///var/media/sub/video.m3u8");
    // UDP, RTP (including multicast @-prefix) and RTMP URLs are accepted; HTTP -> RTMP/UDP redirect is blocked.
    assert!(source::url("udp://239.1.1.1:5000").is_ok());
    assert!(source::url("udp://@239.1.1.1:5000").is_ok());
    assert!(source::url("rtp://239.1.1.2:5004").is_ok());
    assert!(source::url("rtmp://live.example.com:1935/live/stream1").is_ok());
    assert_eq!(source::redirect_allowed("https://cdn.example/a.m3u8", "rtmp://live.example/app/s"), Ok(false));
    assert_eq!(source::redirect_allowed("https://cdn.example/a.m3u8", "udp://239.1.1.1:5000"), Ok(false));
}

#[test]
fn live_hint_duration_and_progressive_mp4_seek_work() {
    use v1_scope::{Fixture, idle, limits};

    fn mp4_box(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut out = ((8 + body.len()) as u32).to_be_bytes().to_vec();
        out.extend_from_slice(kind);
        out.extend_from_slice(body);
        out
    }

    // Build a fast-start progressive MP4 with mvhd duration = 48000*10 (10,000 ms), 40 AAC frames x 3500B.
    let asc = [0x11u8, 0x90];
    let mut esds = vec![0u8, 0, 0, 0];
    let dec_spec: Vec<u8> = [vec![0x05, asc.len() as u8], asc.to_vec()].concat();
    let dec_cfg: Vec<u8> = [vec![0x04, (13 + dec_spec.len()) as u8, 0x40, 0x15, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0], dec_spec].concat();
    let es_desc: Vec<u8> = [vec![0x03, (3 + dec_cfg.len() + 3) as u8, 0, 1, 0], dec_cfg, vec![0x06, 0x01, 0x02]].concat();
    esds.extend_from_slice(&es_desc);
    let mut mp4a = vec![0u8; 28];
    mp4a[7] = 1; mp4a[17] = 2; mp4a[19] = 16; mp4a[24..26].copy_from_slice(&48000u16.to_be_bytes());
    mp4a.extend_from_slice(&mp4_box(b"esds", &esds));

    let frame_count = 40u32;
    let frame_size = 3500u32;
    let ftyp = mp4_box(b"ftyp", b"isom\0\0\0\x01isom");
    let build = |chunk_offset: u32| -> Vec<u8> {
        let mut stsd = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        stsd.extend_from_slice(&mp4_box(b"mp4a", &mp4a));
        let mut stts = vec![0u8, 0, 0, 0];
        stts.extend_from_slice(&1u32.to_be_bytes());
        stts.extend_from_slice(&frame_count.to_be_bytes());
        stts.extend_from_slice(&1024u32.to_be_bytes());
        let mut stsc = vec![0u8, 0, 0, 0];
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        stsc.extend_from_slice(&frame_count.to_be_bytes());
        stsc.extend_from_slice(&1u32.to_be_bytes());
        let mut stsz = vec![0u8, 0, 0, 0];
        stsz.extend_from_slice(&frame_size.to_be_bytes());
        stsz.extend_from_slice(&frame_count.to_be_bytes());
        let mut stco = vec![0u8, 0, 0, 0];
        stco.extend_from_slice(&1u32.to_be_bytes());
        stco.extend_from_slice(&chunk_offset.to_be_bytes());
        let mut stbl = mp4_box(b"stsd", &stsd);
        stbl.extend_from_slice(&mp4_box(b"stts", &stts));
        stbl.extend_from_slice(&mp4_box(b"stsc", &stsc));
        stbl.extend_from_slice(&mp4_box(b"stsz", &stsz));
        stbl.extend_from_slice(&mp4_box(b"stco", &stco));
        let mut dref = vec![0u8, 0, 0, 0, 0, 0, 0, 1];
        dref.extend_from_slice(&mp4_box(b"url ", &[0, 0, 0, 1]));
        let mut minf = mp4_box(b"smhd", &[0u8; 8]);
        minf.extend_from_slice(&mp4_box(b"dinf", &mp4_box(b"dref", &dref)));
        minf.extend_from_slice(&mp4_box(b"stbl", &stbl));
        let mut mdhd = vec![0u8; 24];
        mdhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        let mut hdlr = vec![0u8; 25];
        hdlr[8..12].copy_from_slice(b"soun");
        let mut mdia = mp4_box(b"mdhd", &mdhd);
        mdia.extend_from_slice(&mp4_box(b"hdlr", &hdlr));
        mdia.extend_from_slice(&mp4_box(b"minf", &minf));
        let mut tkhd = vec![0u8; 84];
        tkhd[3] = 3; tkhd[15] = 1;
        let mut trak = mp4_box(b"tkhd", &tkhd);
        trak.extend_from_slice(&mp4_box(b"mdia", &mdia));
        let mut mvhd = vec![0u8; 100];
        mvhd[12..16].copy_from_slice(&48000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&(48000u32 * 10).to_be_bytes()); // 10,000 ms duration
        mvhd[99] = 2;
        let mut moov = mp4_box(b"mvhd", &mvhd);
        moov.extend_from_slice(&mp4_box(b"trak", &trak));
        let mut out = ftyp.clone();
        out.extend_from_slice(&mp4_box(b"moov", &moov));
        out
    };
    let header_len = build(0).len();
    let mdat_data_start = (header_len + 8) as u64;
    let mut mp4 = build(mdat_data_start as u32);
    mp4.extend_from_slice(&mp4_box(b"mdat", &vec![0x21u8; (frame_count * frame_size) as usize]));

    idle();
    let mut f = Fixture::media_session(3921, limits());
    let step = f.scope.begin_media_source("file:///var/media/movie.mp4".into(), clock_now_ns()).unwrap();
    let req = step.fetch.unwrap();
    let first_len = 188 * 512;
    let w1 = &mp4[..first_len];
    let buf = f.scope.open_media_body(MediaBodyResponse {
        request_id: req.id, key: req.key.clone(), final_url: req.url.clone(),
        status: 200, content_length: None, content_range: None,
    }, clock_now_ns()).unwrap();
    f.buffers.push(buf);
    assert_eq!(unsafe { tve_rust_buffer_append(1, buf, w1.as_ptr(), w1.len() as u64, clock_now_ns()) }, 0);
    // Verify live_hint returns 4 (IsoBmff) before sealing!
    let mut hint = 0u64;
    assert_eq!(unsafe { tve_rust_buffer_live_hint(1, buf, &mut hint) }, 0);
    assert_eq!(hint, 4);
    assert_eq!(tve_rust_buffer_seal(1, buf, w1.len() as u64, clock_now_ns()), 0);
    let mut c1 = f.completion(&req, w1.len());
    c1.content_length = None;
    let adv = f.scope.complete_media_fetch(buf, c1, clock_now_ns()).unwrap();
    assert_eq!(adv.phase, MediaRecoveryPhase::Configuring);

    // Verify tve_rust_media_duration_ms returns 10_000 ms from mvhd!
    let handle = f.scope.resource_scope_handle();
    let mut dur_ms = 0u64;
    assert_eq!(unsafe { tve_rust_media_duration_ms(1, handle, &mut dur_ms) }, 0);
    assert_eq!(dur_ms, 10_000);

    // Verify tve_rust_media_seek_ms(500ms) returns exact frame byte offset (~frame 24: 24 * 1024 / 48000 = 512ms)
    let mut byte_off = 0u64;
    assert_eq!(unsafe { tve_rust_media_seek_ms(1, handle, 500, &mut byte_off) }, 0);
    let expected_frame = (500u64 * 48_000 / 1000).div_ceil(1024); // frame 24
    assert_eq!(byte_off, mdat_data_start + expected_frame * u64::from(frame_size));
    f.finish();
    idle();
}

#[test]
fn ll_hls_partial_segment_live_edge_and_delta_skip_work() {
    let ll_m3u8 = concat!(
        "#EXTM3U\n",
        "#EXT-X-VERSION:9\n",
        "#EXT-X-TARGETDURATION:2\n",
        "#EXT-X-MEDIA-SEQUENCE:100\n",
        "#EXT-X-PART-INF:PART-TARGET=0.400\n",
        "#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.200,CAN-SKIP-UNTIL=12.0\n",
        "#EXT-X-SKIP:SKIPPED-SEGMENTS=5\n",
        "#EXT-X-MAP:URI=\"init.mp4\"\n",
        "#EXT-X-KEY:METHOD=AES-128,URI=\"https://keys.test/ll.key\"\n",
        "#EXT-X-PART:DURATION=0.400,URI=\"seg105.0.m4s\",INDEPENDENT=YES\n",
        "#EXT-X-PART:DURATION=0.400,URI=\"seg105.1.m4s\"\n",
        "#EXT-X-PART:DURATION=0.400,URI=\"seg105.2.m4s\",INDEPENDENT=YES\n",
        "#EXTINF:1.200,\n",
        "seg105.m4s\n",
        "#EXT-X-PART:DURATION=0.400,URI=\"seg106.0.m4s\",INDEPENDENT=YES,BYTERANGE=\"1000@0\"\n",
        "#EXT-X-PART:DURATION=0.400,URI=\"seg106.0.m4s\",BYTERANGE=\"1200\"\n",
        "#EXT-X-PART:DURATION=0.400,URI=\"seg106.2.m4s\"\n",
    );
    let (rows, hints) = source::playlist_rows_ll_hls(ll_m3u8.as_bytes(), "https://ll.test/live/v.m3u8")
        .expect("LL-HLS parts should parse");
    assert_eq!(rows.len(), 6);
    assert!(hints.can_block_reload);
    assert!(hints.can_skip);
    // Blocking reload URL must include _HLS_msn=106, _HLS_part=3, and _HLS_skip=YES!
    let reload = source::blocking_reload_url("https://ll.test/live/v.m3u8?auth=1", &hints);
    assert_eq!(reload, "https://ll.test/live/v.m3u8?auth=1&_HLS_msn=106&_HLS_part=3&_HLS_skip=YES");

    // Verify contiguous part-to-part AND segment-boundary transitions (seg 105 part 2 -> seg 106 part 0).
    for w in rows.windows(2) {
        assert!(crate::media_schedule::is_next_sequence(w[0].sequence, w[1].sequence));
    }
    // Verify implicit BYTERANGE continuation on seg106.0.m4s.
    assert_eq!((rows[3].range_start, rows[3].range_length), (Some(0), Some(1000)));
    assert_eq!((rows[4].range_start, rows[4].range_length), (Some(1000), Some(1200)));
    // Verify AES-128 implicit IV uses parent MSN (105 and 106), NOT composite part sequence!
    assert_eq!(rows[0].key_iv.as_deref(), Some(aes128::iv_from_sequence(105).as_slice()));
    assert_eq!(rows[3].key_iv.as_deref(), Some(aes128::iv_from_sequence(106).as_slice()));
    // Verify live-edge start picks index 3 (seg106.0.m4s, INDEPENDENT=YES, 1.2s behind live edge == PART-HOLD-BACK).
    assert_eq!(hints.independent_start_idx, Some(3));
}

#[test]
fn audit_android_radio_fact() {
    use v1_scope::{idle, limits, renderer_binding, Fixture};

    idle();
    let mut f = Fixture::media_session(3915, limits());
    let adts = [
        0xffu8, 0xf1, 0x4c, 0x80, 0x01, 0x7f, 0xfc, 0x21, 0x10, 0x04, 0x60,
    ];
    let mut raw_aac = Vec::new();
    for _ in 0..4 {
        raw_aac.extend_from_slice(&adts);
    }

    let step = f
        .scope
        .begin_media_source("https://radio.test/stream.aac".into(), clock_now_ns())
        .unwrap();
    let req = step.fetch.unwrap();
    let buffer = f
        .scope
        .open_media_body(
            MediaBodyResponse {
                request_id: req.id,
                key: req.key.clone(),
                final_url: req.url.clone(),
                status: 200,
                content_length: Some(raw_aac.len() as u64),
                content_range: None,
            },
            clock_now_ns(),
        )
        .unwrap();
    f.buffers.push(buffer);
    assert_eq!(
        unsafe {
            tve_rust_buffer_append(
                1,
                buffer,
                raw_aac.as_ptr(),
                raw_aac.len() as u64,
                clock_now_ns(),
            )
        },
        0
    );
    assert_eq!(
        tve_rust_buffer_seal(1, buffer, raw_aac.len() as u64, clock_now_ns()),
        0
    );
    let next = f
        .scope
        .complete_media_fetch(buffer, f.completion(&req, raw_aac.len()), clock_now_ns())
        .unwrap();
    assert_eq!(next.phase, MediaRecoveryPhase::Configuring);
    assert_eq!(next.initializations.len(), 1);
    assert_eq!(next.initializations[0].kind, MediaKind::Audio);
    assert_eq!(next.initializations[0].codec, MediaCodec::Aac);

    let binding = renderer_binding(&f);
    f.scope
        .bind_media_renderer(binding.clone(), clock_now_ns())
        .unwrap();
    f.scope
        .advance_media(
            MediaControlEvent::ConfigurationReturned { succeeded: true },
            clock_now_ns(),
        )
        .unwrap();
    let fact = MediaPlatformFact {
        binding: binding.clone(),
        sequence: 1,
        clock: RationalTime {
            ticks: 0,
            scale: 1,
            epoch: 0,
        },
        rate_is_zero: true,
        rate_is_one: false,
        video_pending: None,
        audio_pending: None,
        decode_in_flight: 0,
        video_ready: false,
        audio_ready: true,
        video_failed: true,
        audio_failed: false,
        configuring: false,
        free_video_slots: 4,
        free_audio_slots: 4,
        native_monotonic_ns: clock_now_ns(),
    };
    let res = f
        .scope
        .advance_media(MediaControlEvent::Platform { fact }, clock_now_ns());
    assert!(res.is_ok());
    f.scope
        .media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns())
        .unwrap();
    for seq in 1..=2u64 {
        let pkt = f
            .scope
            .reserve_media_packet(MediaKind::Audio, clock_now_ns())
            .unwrap()
            .unwrap();
        let timing = f
            .scope
            .media_render_timing(f.key.clone(), pkt.token, clock_now_ns())
            .unwrap();
        f.scope
            .accept_media_packet(f.key.clone(), pkt.token, clock_now_ns())
            .unwrap();
        f.scope
            .record_media_output(
                MediaOutputFact {
                    binding: binding.clone(),
                    sequence: seq,
                    token: pkt.token,
                    kind: MediaOutputFactKind::AudioBackendAccepted,
                    actual_pts: timing.pts,
                    actual_duration: timing.duration,
                },
                clock_now_ns(),
            )
            .unwrap();
        assert_eq!(tve_rust_lease_release(1, pkt.lease), 0);
        f.scope
            .media_packet_returned(f.key.clone(), pkt.token)
            .unwrap();
    }
    let startup = f
        .scope
        .prepare_media_startup(binding, clock_now_ns())
        .unwrap();
    assert!(
        startup.is_some(),
        "audio-only radio stream should reach startup command"
    );
    f.finish();
    idle();
}

#[test]
fn audit_dash_two_periods() {
    let mut xml = String::from(r#"<MPD type="static" mediaPresentationDuration="PT8S">"#);
    for n in [0, 4] {
        xml.push_str(&format!(
            r#"<Period id="p{n}" start="PT{n}S" duration="PT4S">"#
        ));
        for (k, c) in [("video", "avc1.64001f"), ("audio", "mp4a.40.2")] {
            xml.push_str(&format!(r#"<AdaptationSet contentType="{k}" mimeType="{k}/mp4"><SegmentTemplate timescale="1000" initialization="{k}/init.mp4" media="p{n}/{k}/$Number$.m4s" startNumber="1" duration="4000"/><Representation id="{k}" codecs="{c}" bandwidth="1000000"/></AdaptationSet>"#));
        }
        xml.push_str("</Period>");
    }
    xml.push_str("</MPD>");
    let parsed = dash::parse_mpd(xml.as_bytes(), "https://test.invalid/s.mpd").unwrap();
    eprintln!(
        "DASH periods {:?}",
        parsed
            .video
            .iter()
            .map(|r| &r.media_url)
            .collect::<Vec<_>>()
    );
    assert_eq!(parsed.video.len(), 2);
    assert_eq!(parsed.audio.len(), 2);
    for row in [&parsed.video[1], &parsed.audio[1]] {
        assert_eq!(row.sequence, 2);
        assert_eq!(row.programme_date_time.ticks, 4000);
        assert!(row.media_url.contains("/p4/"));
    }
}

#[test]
fn audit_ll_parts_only() {
    let m = r#"#EXTM3U
#EXT-X-VERSION:9
#EXT-X-TARGETDURATION:2
#EXT-X-MEDIA-SEQUENCE:100
#EXT-X-PART-INF:PART-TARGET=0.400
#EXT-X-SERVER-CONTROL:CAN-BLOCK-RELOAD=YES,PART-HOLD-BACK=1.200
#EXT-X-MAP:URI="i.mp4"
#EXT-X-PART:DURATION=0.4,URI="s0.m4s",INDEPENDENT=YES
#EXT-X-PART:DURATION=0.4,URI="s1.m4s"
"#;
    let base = "https://test.invalid/live.m3u8";
    let (rows, hints) = source::playlist_rows_ll_hls(m.as_bytes(), base).unwrap();
    eprintln!(
        "LL rows {} refresh {}",
        rows.len(),
        source::blocking_reload_url(base, &hints)
    );
    assert_eq!(hints.next_msn, Some(100));
}

#[test]
fn playlist_children_keep_origin_policy() {
    for address in [
        "file:///var/media/a.ts",
        "udp://media.invalid/live",
        "rtmp://test.invalid/live",
    ] {
        assert!(source::resolve("https://origin.invalid/master.m3u8", address).is_err());
    }
    assert!(source::resolve("file:///media/show/master.m3u8", "../other.ts").is_err());
    assert!(source::resolve(
        "https://origin.invalid/master.m3u8",
        "https://cdn.invalid/seg.ts"
    )
    .is_ok());
}

// Generate real interleaved containers instead of modifying checked-in assets.
fn generated_clip(name: &str) -> tempfile::NamedTempFile {
    let file = tempfile::Builder::new().suffix(name).tempfile().unwrap();
    let mut command = std::process::Command::new("ffmpeg");
    command.args([
        "-v",
        "error",
        "-y",
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=160x96:rate=25",
        "-f",
        "lavfi",
        "-i",
        "sine=sample_rate=48000",
        "-t",
        "3",
    ]);
    if name.ends_with(".webm") {
        command.args(["-c:v", "libvpx-vp9", "-g", "25", "-c:a", "libopus"]);
    } else {
        command.args(["-c:v", "libx264", "-g", "25", "-bf", "0", "-c:a", "aac"]);
    }
    match name {
        "fast.mp4" => {
            command.args(["-movflags", "+faststart"]);
        }
        "frag.mp4" => {
            command.args(["-movflags", "+empty_moov+default_base_moof+frag_keyframe"]);
        }
        _ => {}
    }
    assert!(command.arg(file.path()).status().unwrap().success());
    file
}

fn preview_fixture(name: &str) {
    use v1_scope::*;
    idle();
    let mut f = Fixture::media_session(4100, limits());
    f.scope.request_media_live_preroll(clock_now_ns()).unwrap();
    let raw = std::fs::read(generated_clip(name).path()).unwrap();
    let req = f
        .scope
        .begin_media_source(format!("https://media.invalid/{name}"), clock_now_ns())
        .unwrap()
        .fetch
        .unwrap();
    let buffer = f
        .scope
        .open_media_body(
            MediaBodyResponse {
                request_id: req.id,
                key: req.key.clone(),
                final_url: req.url.clone(),
                status: 200,
                content_length: Some(raw.len() as u64),
                content_range: None,
            },
            clock_now_ns(),
        )
        .unwrap();
    f.buffers.push(buffer);
    assert_eq!(
        unsafe {
            tve_rust_buffer_append(1, buffer, raw.as_ptr(), raw.len() as u64, clock_now_ns())
        },
        0
    );
    assert_eq!(
        tve_rust_buffer_seal(1, buffer, raw.len() as u64, clock_now_ns()),
        0
    );
    let next = f
        .scope
        .complete_media_fetch(buffer, f.completion(&req, raw.len()), clock_now_ns())
        .unwrap();
    assert_eq!(next.phase, MediaRecoveryPhase::Configuring);
    assert_eq!(next.initializations.len(), 2);
    let binding = renderer_binding(&f);
    f.scope
        .bind_media_renderer(binding.clone(), clock_now_ns())
        .unwrap();
    f.scope
        .advance_media(
            MediaControlEvent::ConfigurationReturned { succeeded: true },
            clock_now_ns(),
        )
        .unwrap();
    let mut cursor = 0;
    let mut end = time(0, 1);
    let mut first = None;
    let mut count = 0;
    loop {
        let packets = f
            .scope
            .preview_media_audio(binding.clone(), 1, cursor, time(0, 1), clock_now_ns())
            .unwrap();
        if packets.is_empty() {
            break;
        }
        for packet in packets {
            assert!(packet.token > cursor);
            first.get_or_insert((packet.token, packet.pts));
            cursor = packet.token;
            count += 1;
            end = map_programme(packet.pts, packet.duration).unwrap();
        }
    }
    eprintln!("stationary {name} packets={count} end={end:?}");
    assert!(compare_time(end, time(2, 1)).unwrap() > 0);
    f.scope
        .media_ingress_supply(f.key.clone(), 1, 4, 4, clock_now_ns())
        .unwrap();
    let (first_token, first_pts) = first.unwrap();
    loop {
        let packet = f
            .scope
            .reserve_media_packet(MediaKind::Audio, clock_now_ns())
            .unwrap()
            .unwrap();
        let timing = f
            .scope
            .media_render_timing(f.key.clone(), packet.token, clock_now_ns())
            .unwrap();
        f.scope
            .accept_media_packet(f.key.clone(), packet.token, clock_now_ns())
            .unwrap();
        assert_eq!(tve_rust_lease_release(1, packet.lease), 0);
        f.scope
            .media_packet_returned(f.key.clone(), packet.token)
            .unwrap();
        if packet.token == first_token {
            assert_eq!(first_pts, timing.pts);
            break;
        }
        // Edit-list priming may be decoded but must end before the preview clock.
        assert!(packet.token < first_token);
        assert!(
            compare_time(
                map_programme(timing.pts, timing.duration).unwrap(),
                time(0, 1)
            )
            .unwrap()
                <= 0
        );
    }
    f.finish();
    idle();
}

#[test]
fn smoke_clip_flv() {
    preview_fixture("clip.flv");
}

#[test]
fn smoke_clip_mkv() {
    preview_fixture("clip.mkv");
}

#[test]
fn smoke_clip_ts() {
    preview_fixture("clip.ts");
}

#[test]
fn smoke_clip_webm() {
    preview_fixture("clip.webm");
}

#[test]
fn smoke_fast_mp4() {
    preview_fixture("fast.mp4");
}

#[test]
fn smoke_frag_mp4() {
    preview_fixture("frag.mp4");
}

#[test]
fn smoke_tail_mp4() {
    preview_fixture("tail.mp4");
}

#[test]
fn indexed_local_reopen_prerolls_from_video_keyframe() {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::fd::AsRawFd;
    use v1_scope::*;
    for name in ["fast.mp4", "tail.mp4"] {
        idle();
        let mut f = Fixture::media_session(4171, limits());
        f.scope.request_media_live_preroll(clock_now_ns()).unwrap();
        let req = f
            .scope
            .begin_media_source(format!("file:///media/{name}"), clock_now_ns())
            .unwrap()
            .fetch
            .unwrap();
        let mut file = generated_clip(name).reopen().unwrap();
        let handle = f.scope.resource_scope_handle();
        let mut offset = 0;
        assert_eq!(
            unsafe { tve_rust_local_index(1, handle, req.id, file.as_raw_fd(), 1500, &mut offset) },
            0
        );
        assert_eq!(file.stream_position().unwrap(), 0);
        assert_eq!(crate::media::local_seekable(handle).unwrap(), 1000);
        file.seek(SeekFrom::Start(offset)).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        let buf = f
            .scope
            .open_media_body(
                MediaBodyResponse {
                    request_id: req.id,
                    key: req.key.clone(),
                    final_url: req.url.clone(),
                    status: 200,
                    content_length: Some(bytes.len() as u64),
                    content_range: None,
                },
                clock_now_ns(),
            )
            .unwrap();
        f.buffers.push(buf);
        assert_eq!(
            unsafe {
                tve_rust_buffer_append(1, buf, bytes.as_ptr(), bytes.len() as u64, clock_now_ns())
            },
            0
        );
        assert_eq!(
            tve_rust_buffer_seal(1, buf, bytes.len() as u64, clock_now_ns()),
            0
        );
        let step = f
            .scope
            .complete_media_fetch(buf, f.completion(&req, bytes.len()), clock_now_ns())
            .unwrap();
        assert_eq!(step.initializations.len(), 2);
        assert_eq!(crate::media::media_duration_ms(handle).unwrap(), 3000);
        f.scope
            .bind_media_renderer(renderer_binding(&f), clock_now_ns())
            .unwrap();
        f.scope
            .advance_media(
                MediaControlEvent::ConfigurationReturned { succeeded: true },
                clock_now_ns(),
            )
            .unwrap();
        let packets = f
            .scope
            .preview_media_audio(renderer_binding(&f), 1, 0, time(0, 1), clock_now_ns())
            .unwrap();
        assert!(!packets.is_empty());
        f.finish();
        idle();
    }
}
