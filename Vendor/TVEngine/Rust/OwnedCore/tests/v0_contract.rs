//! Public V0 contract vectors. Run with the standard --test-threads=1 option.
//! These bytes are not media and these host commands do not authorize playback.
use std::sync::{Arc, Barrier};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;
use tve_owned_core::*;

const MIB: u64 = 1024 * 1024;
static CLEANUP_ERRORS: AtomicU32 = AtomicU32::new(0);

// Consume G2's public C exports; layout assertions below are independent constants.
type View = TVERustView;

fn id(lo: u64) -> Id128 { Id128 { hi: 1 << 63, lo } }
fn key(n: u64) -> ScopeKey {
    ScopeKey { source: id(n), source_generation: 1, request: id(n + 1000),
        host_generation: 1, clock_domain: clock_info().domain }
}
fn limits(storage: u64, resource: u64) -> ContractLimits {
    ContractLimits { storage_bytes: storage, resource_bytes: resource,
        metadata_bytes: 4 * MIB, max_commands: 2 }
}
fn time(ticks: i64, scale: u32) -> RationalTime { RationalTime { ticks, scale, epoch: 0 } }
fn expect_time(actual: RationalTime, ticks: i64, scale: u32) {
    assert_eq!((actual.ticks, actual.scale, actual.epoch), (ticks, scale, 0));
}
fn cleanup_status(operation: &str, status: i32) {
    if status != 0 {
        CLEANUP_ERRORS.fetch_add(1, Ordering::SeqCst);
        eprintln!("V0_CLEANUP_ERROR operation={operation} status={status}");
    }
}

// This only records caller-owned tokens for scope cleanup, not a second resource ledger.
struct ScopeFixture {
    scope: Arc<ContractScope>,
    key: ScopeKey,
    buffers: Vec<u64>,
    leases: Vec<u64>,
    unacknowledged: Vec<HostCommand>,
}
impl ScopeFixture {
    fn new(n: u64, storage: u64, resource: u64) -> Self {
        let key = key(n);
        let now = clock_now_ns();
        let scope = ContractScope::new(key.clone(), now + 30_000_000_000, now,
            limits(storage, resource), 1, 1, 0x3f).expect("valid V0 scope");
        Self { scope, key, buffers: vec![], leases: vec![], unacknowledged: vec![] }
    }
    fn record(&mut self, commands: &[HostCommand]) {
        for command in commands {
            if !self.unacknowledged.iter().any(|c| c.command_id == command.command_id) {
                self.unacknowledged.push(command.clone());
            }
            if let HostCommandKind::ConsumeContractBuffer { lease } = command.kind {
                if !self.leases.contains(&lease) { self.leases.push(lease); }
            }
        }
    }
    fn event(&mut self, event: ContractEvent) -> Result<AdvanceResult, CoreError> {
        let result = self.scope.advance(event, clock_now_ns());
        if let Ok(ref result) = result { self.record(&result.commands); }
        result
    }
    fn ack(&mut self, command: &HostCommand, result: HostResult) -> Result<AdvanceResult, CoreError> {
        let answer = self.event(ContractEvent::Acknowledge {
            key: command.key.clone(), command_id: command.command_id, result,
        });
        if answer.is_ok() { self.unacknowledged.retain(|c| c.command_id != command.command_id); }
        answer
    }
    fn attach(&mut self) {
        let result = self.event(ContractEvent::AttachHost).unwrap();
        assert_eq!(result.commands.len(), 1);
        assert!(matches!(result.commands[0].kind, HostCommandKind::AttachHost));
        // The Rust contract host binds this exact key before acknowledging it.
        assert_eq!(result.commands[0].key, self.key);
        self.ack(&result.commands[0], HostResult::Done).unwrap();
    }
    fn create(&mut self, capacity: u64) -> u64 {
        let mut buffer = 0;
        let status = unsafe { tve_rust_buffer_create(1, self.scope.resource_scope_handle(),
            capacity, clock_now_ns(), &mut buffer) };
        if status == 0 { self.buffers.push(buffer); }
        assert_eq!(status, 0);
        assert_ne!(buffer, 0);
        buffer
    }
    fn seal_bytes(&mut self, capacity: u64, bytes: &[u8]) -> u64 {
        let buffer = self.create(capacity);
        assert_eq!(unsafe { tve_rust_buffer_append(1, buffer, bytes.as_ptr(), bytes.len() as u64,
            clock_now_ns()) }, 0);
        assert_eq!(unsafe { tve_rust_buffer_seal(1, buffer, bytes.len() as u64, clock_now_ns()) }, 0);
        buffer
    }
    fn lease(&mut self, buffer: u64, offset: u64, length: u64) -> u64 {
        let mut lease = 0;
        let status = unsafe { tve_rust_buffer_lease(1, buffer, offset, length, clock_now_ns(), &mut lease) };
        if status == 0 { self.leases.push(lease); }
        assert_eq!(status, 0);
        assert_ne!(lease, 0);
        lease
    }
    fn clone_lease(&mut self, lease: u64) -> u64 {
        let mut cloned = 0;
        let status = unsafe { tve_rust_lease_clone(1, lease, clock_now_ns(), &mut cloned) };
        if status == 0 { self.leases.push(cloned); }
        assert_eq!(status, 0);
        cloned
    }
    fn release_buffer(&mut self, buffer: u64) {
        self.buffers.retain(|v| *v != buffer);
        assert_eq!(unsafe { tve_rust_buffer_release(1, buffer) }, 0);
    }
    fn release_lease(&mut self, lease: u64) {
        self.leases.retain(|v| *v != lease);
        assert_eq!(unsafe { tve_rust_lease_release(1, lease) }, 0);
    }
}
impl Drop for ScopeFixture {
    fn drop(&mut self) {
        match self.event(ContractEvent::Stop) {
            Ok(_) => (),
            Err(e) => { CLEANUP_ERRORS.fetch_add(1, Ordering::SeqCst); eprintln!("V0_CLEANUP_ERROR stop={e}"); }
        }
        for lease in self.leases.drain(..) {
            cleanup_status("lease_release", unsafe { tve_rust_lease_release(1, lease) });
        }
        for buffer in self.buffers.drain(..) {
            cleanup_status("buffer_release", unsafe { tve_rust_buffer_release(1, buffer) });
        }
        // At this point a cancelled consume is refused; the local host detaches before its ACK.
        for command in std::mem::take(&mut self.unacknowledged) {
            let result = match command.kind {
                HostCommandKind::DetachHost => HostResult::Done,
                _ => HostResult::Failed { code: CoreError::Revoked as u32 },
            };
            if let Err(e) = self.scope.advance(ContractEvent::Acknowledge {
                key: command.key, command_id: command.command_id, result,
            }, clock_now_ns()) {
                CLEANUP_ERRORS.fetch_add(1, Ordering::SeqCst);
                eprintln!("V0_CLEANUP_ERROR acknowledge={e}");
            }
        }
    }
}
struct DetachedLease(u64);
impl Drop for DetachedLease {
    fn drop(&mut self) {
        if self.0 != 0 { cleanup_status("orphan_release", unsafe { tve_rust_lease_release(1, self.0) }); }
    }
}
fn view(lease: u64) -> View {
    let mut value = View { abi_major: 1, struct_size: 32, lease: 0, data: std::ptr::null(), length: 0 };
    assert_eq!(unsafe { tve_rust_lease_view(1, lease, &mut value) }, 0);
    assert_eq!(value.lease, lease);
    value
}
fn bytes(lease: u64) -> Vec<u8> {
    let value = view(lease);
    // Only dereference during the lifetime of this still-owned live token.
    unsafe { std::slice::from_raw_parts(value.data, value.length as usize) }.to_vec()
}
fn assert_idle() {
    let s = library_snapshot();
    assert!(!s.poisoned, "a poisoned zero snapshot cannot grant Returned credit");
    assert_eq!((s.live_scopes, s.orphan_scopes, s.resource_handles, s.lease_handles, s.live_backings),
        (0, 0, 0, 0, 0), "the test process must have no foreign or leaked consumer");
    assert_eq!(s.allocated_bytes, 0);
    assert_eq!(s.backings_created, s.backings_destroyed);
    assert!(s.metadata_reserved_bytes <= 4 * MIB);
    assert_eq!(CLEANUP_ERRORS.load(Ordering::SeqCst), 0);
}

fn abi_time_and_metadata() {
    let info = abi_info();
    assert_eq!((info.control_major, info.resource_major, info.capabilities), (1, 1, 0x7ff));
    assert_eq!(info.crate_version, "0.1.0");
    assert!(!info.candidate_id.is_empty());
    let mut resource_major = 0;
    assert_eq!(unsafe { tve_rust_resource_abi(&mut resource_major) }, 0);
    assert_eq!(resource_major, 1);
    let before = clock_now_ns();
    let mut c_now = 0;
    assert_eq!(unsafe { tve_rust_clock_now_ns(&mut c_now) }, 0);
    assert!(before <= c_now && c_now <= clock_now_ns());
    for (major, caps, expected) in [(2, 0x3f, CoreError::WrongAbi),
        (1, 1 << 63, CoreError::MissingCapability)] {
        let now = clock_now_ns();
        assert!(matches!(ContractScope::new(key(1), now + 1_000_000_000, now,
            limits(32, 16), major, 1, caps), Err(e) if e == expected));
    }
    let mut invalid = key(2); invalid.source = Id128 { hi: 0, lo: 0 };
    let now = clock_now_ns();
    assert!(matches!(ContractScope::new(invalid, now + 1_000_000_000, now,
        limits(32, 16), 1, 1, 0x3f), Err(CoreError::InvalidIdentity)));
    expect_time(normalize_time(time(512, 12800)).unwrap(), 1, 25);
    expect_time(normalize_time(time(1024, 48000)).unwrap(), 8, 375);
    expect_time(normalize_time(time(204800, 12800)).unwrap(), 16, 1);
    expect_time(normalize_time(time(i64::MIN, 2)).unwrap(), i64::MIN / 2, 1);
    assert_eq!(compare_time(time(1, 25), time(8, 375)).unwrap(), 1);
    assert!(matches!(normalize_time(time(1, 0)), Err(CoreError::InvalidTime)));
    let mut other_epoch = time(1, 25); other_epoch.epoch = 1;
    assert!(matches!(compare_time(time(1, 25), other_epoch), Err(CoreError::InvalidTime)));
    assert!(matches!(map_programme(time(i64::MAX, 1), time(1, 1)), Err(CoreError::Overflow)));
    let schedule = ScheduleValues { key: key(3), axis: id(30), revision: 7,
        anchor_programme: time(16, 1), anchor_host_ns: 100_000_000_000,
        target_delay_ns: 2_000_000_000, rate_num: 1, rate_den: 1 };
    expect_time(presentation_target(schedule.clone(), CoreProgrammeTime { axis: id(30), revision: 7,
        time: time(401, 25) }).unwrap(), 102_040_000_000, 1);
    expect_time(presentation_target(schedule.clone(), CoreProgrammeTime { axis: id(30), revision: 7,
        time: time(6008, 375) }).unwrap(), 306_064_000_000, 3);
    assert!(matches!(presentation_target(schedule.clone(), CoreProgrammeTime { axis: id(31), revision: 7,
        time: time(16, 1) }), Err(CoreError::InvalidIdentity)));
    let mut unsupported = schedule; unsupported.rate_num = 2;
    assert!(matches!(presentation_target(unsupported, CoreProgrammeTime { axis: id(30), revision: 7,
        time: time(16, 1) }), Err(CoreError::Unsupported)));
    let sample = SampleBinding { unit: UnitBinding { source: key(4).source, generation: 1,
        track: id(41), playlist: id(42), playlist_revision: 1, msn: 0, dsn: 0,
        init_digest: vec![1; 32], config_digest: vec![2; 32], resource: id(43),
        byte_origin: 1000, byte_count: 16 }, ordinal: 0, dts: time(1, 25), pts: time(0, 25),
        duration: time(1, 25), resource_offset: 4, payload_length: 8 };
    validate_sample(key(4), sample.clone()).unwrap(); // A signed negative CTO is legal.
    let mut outside = sample.clone(); outside.resource_offset = 12;
    assert!(matches!(validate_sample(key(4), outside), Err(CoreError::Extent)));
    let mut foreign = sample; foreign.unit.generation = 2;
    assert!(matches!(validate_sample(key(4), foreign), Err(CoreError::InvalidIdentity)));
}

fn resource_bounds_and_ack_order() {
    let mut f = ScopeFixture::new(10, 32, 16);
    f.attach();
    let baseline = library_snapshot();
    let data: Vec<u8> = (0..16).collect();
    let buffer = f.seal_bytes(16, &data);
    let spare = f.create(16);
    let mut rejected = 123;
    assert_eq!(unsafe { tve_rust_buffer_create(1, f.scope.resource_scope_handle(), 1,
        clock_now_ns(), &mut rejected) }, CoreError::Budget as i32);
    assert_eq!(rejected, 0);
    let oversized_source = [0_u8; 17]; // The foreign source itself remains valid for all 17 bytes.
    assert_eq!(unsafe { tve_rust_buffer_append(1, spare, oversized_source.as_ptr(), 17, clock_now_ns()) },
        CoreError::Extent as i32);
    assert_eq!(unsafe { tve_rust_buffer_lease(1, spare, 0, 1, clock_now_ns(), &mut rejected) },
        CoreError::NotSealed as i32);
    assert_eq!(unsafe { tve_rust_buffer_seal(1, spare, 1, clock_now_ns()) }, CoreError::Extent as i32);
    f.release_buffer(spare);
    let original = f.lease(buffer, 4, 8);
    let clone = f.clone_lease(original);
    assert_eq!(bytes(original), (4..12).collect::<Vec<u8>>());
    assert_eq!(view(original).data, view(clone).data);
    assert_eq!(std::mem::size_of::<View>(), 32);
    assert_eq!(std::mem::align_of::<View>(), 8);
    assert_eq!(std::mem::offset_of!(View, data), 16);
    #[repr(C, align(8))]
    struct ShortHeader { abi: u32, size: u32, canary: u64 }
    let mut short = ShortHeader { abi: 1, size: 8, canary: 0xdead_beef_fade_cafe };
    assert_eq!(unsafe { tve_rust_lease_view(1, original, (&mut short as *mut ShortHeader).cast()) }, 6);
    assert_eq!((short.abi, short.size, short.canary), (1, 8, 0xdead_beef_fade_cafe));
    assert_eq!(unsafe { tve_rust_buffer_create(2, f.scope.resource_scope_handle(), 1,
        clock_now_ns(), &mut rejected) }, 1);
    assert_eq!(rejected, 0);
    assert_eq!(unsafe { tve_rust_buffer_create(1, f.scope.resource_scope_handle(), 1,
        clock_now_ns(), std::ptr::null_mut()) }, 3);
    let first = f.event(ContractEvent::OfferContractBuffer { lease: original }).unwrap().commands.remove(0);
    let second = f.event(ContractEvent::OfferContractBuffer { lease: clone }).unwrap().commands.remove(0);
    assert_ne!(first.command_id, second.command_id);
    assert!(matches!(f.event(ContractEvent::OfferContractBuffer { lease: original }), Err(CoreError::LedgerFull)));
    let mut foreign_key = f.key.clone(); foreign_key.host_generation += 1;
    assert!(matches!(f.event(ContractEvent::Acknowledge { key: foreign_key,
        command_id: first.command_id, result: HostResult::Done }), Err(CoreError::ForeignScope)));
    assert_eq!(f.scope.snapshot().pending_commands, 2);
    assert!(f.scope.snapshot().first_error.is_none());
    let first_host = match first.kind { HostCommandKind::ConsumeContractBuffer { lease } => lease, _ => panic!("consume") };
    let second_host = match second.kind { HostCommandKind::ConsumeContractBuffer { lease } => lease, _ => panic!("consume") };
    assert_eq!(bytes(first_host), (4..12).collect::<Vec<u8>>());
    f.ack(&second, HostResult::Done).unwrap(); // ACK does not return its host lease.
    f.release_lease(second_host);
    assert_eq!(f.scope.snapshot().pending_commands, 1); // Necessary snapshot, no synthetic event.
    f.release_lease(first_host); // Reverse order: release before ACK still needs the ACK.
    assert_eq!(f.scope.snapshot().pending_commands, 1);
    f.ack(&first, HostResult::Done).unwrap();
    assert_eq!(f.scope.snapshot().pending_commands, 0);
    assert_eq!(f.ack(&first, HostResult::Done).unwrap().disposition, AdvanceDisposition::DuplicateIgnored);
    assert!(matches!(f.ack(&first, HostResult::Failed { code: 1 }), Err(CoreError::AckConflict)));
    f.release_buffer(buffer);
    f.release_lease(original);
    assert_eq!(f.scope.snapshot().allocated_bytes, 16);
    f.release_lease(clone);
    assert_eq!(unsafe { tve_rust_lease_release(1, clone) }, CoreError::InvalidHandle as i32);
    let after = library_snapshot();
    assert_eq!(after.allocated_bytes, 0);
    assert_eq!(after.backings_created - baseline.backings_created, 2);
    assert_eq!(after.backings_destroyed - baseline.backings_destroyed, 2);
}

fn global_budget_survives_scope_drop() {
    let baseline = library_snapshot();
    let mut a = ScopeFixture::new(20, 24 * MIB, 8 * MIB);
    let mut b = ScopeFixture::new(21, 24 * MIB, 8 * MIB);
    let mut c = ScopeFixture::new(22, 24 * MIB, 8 * MIB);
    let mut newcomer = ScopeFixture::new(23, 24 * MIB, 8 * MIB);
    let ba = a.seal_bytes(8 * MIB, &[1; 16]);
    let bb = b.seal_bytes(8 * MIB, &[2; 16]);
    let bc = c.seal_bytes(8 * MIB, &[3; 16]);
    let la = a.lease(ba, 0, 16);
    let lb = b.lease(bb, 0, 16);
    let lc = c.lease(bc, 0, 16);
    let mut out = 999;
    let create_small = |out: &mut u64| unsafe { tve_rust_buffer_create(1,
        newcomer.scope.resource_scope_handle(), 1, clock_now_ns(), out) };
    assert_eq!(create_small(&mut out), CoreError::Budget as i32);
    assert_eq!(out, 0);
    a.release_buffer(ba);
    a.leases.retain(|v| *v != la);
    let mut orphan = DetachedLease(la);
    a.event(ContractEvent::Stop).unwrap();
    assert!(!a.scope.snapshot().physical_returned);
    drop(a); // Only the actual lease now owns the old scope's backing debt.
    assert_eq!(library_snapshot().orphan_scopes, 1);
    assert_eq!(library_snapshot().allocated_bytes, 24 * MIB);
    assert_eq!(create_small(&mut out), CoreError::Budget as i32);
    assert_eq!(bytes(orphan.0), vec![1; 16]);
    let returned = orphan.0; orphan.0 = 0;
    assert_eq!(unsafe { tve_rust_lease_release(1, returned) }, 0);
    let after = library_snapshot();
    assert_eq!(after.orphan_scopes, 0);
    assert_eq!(after.allocated_bytes, 16 * MIB);
    assert_eq!(after.backings_destroyed, baseline.backings_destroyed + 1);
    assert_eq!(bytes(lb), vec![2; 16]);
    assert_eq!(bytes(lc), vec![3; 16]);
    assert_eq!(create_small(&mut out), 0);
    newcomer.buffers.push(out);
    assert!(library_snapshot().peak_allocated_bytes <= 24 * MIB);
}

fn revocation_and_concurrent_submission() {
    for (i, operation) in ["create", "clone", "offer"].iter().enumerate() {
        let mut f = ScopeFixture::new(30 + i as u64, 32, 16);
        f.attach();
        let buffer = f.seal_bytes(16, &[7; 16]);
        let lease = f.lease(buffer, 0, 16);
        let barrier = Arc::new(Barrier::new(3));
        let stop_scope = f.scope.clone(); let stop_barrier = barrier.clone();
        let stop = std::thread::spawn(move || {
            stop_barrier.wait(); stop_scope.advance(ContractEvent::Stop, clock_now_ns())
        });
        let work_scope = f.scope.clone(); let work_barrier = barrier.clone();
        let op = *operation;
        let work = std::thread::spawn(move || {
            work_barrier.wait();
            if op == "offer" {
                (0, 0, Some(work_scope.advance(ContractEvent::OfferContractBuffer { lease }, clock_now_ns())))
            } else {
                let mut out = 0;
                let status = unsafe {
                    if op == "create" { tve_rust_buffer_create(1, work_scope.resource_scope_handle(), 1, clock_now_ns(), &mut out) }
                    else { tve_rust_lease_clone(1, lease, clock_now_ns(), &mut out) }
                };
                (status, out, None)
            }
        });
        barrier.wait();
        let stopped = stop.join().expect("Stop worker");
        let (status, token, offered) = work.join().expect("submission worker");
        if status == 0 && token != 0 {
            if op == "create" { f.buffers.push(token); } else { f.leases.push(token); }
        }
        if let Some(Ok(ref result)) = offered { f.record(&result.commands); }
        if let Ok(ref result) = stopped { f.record(&result.commands); }
        stopped.unwrap();
        assert!(f.scope.snapshot().revoked);
        if let Some(answer) = offered {
            match answer {
                Ok(result) => assert!(result.commands.iter().all(|c| matches!(c.kind, HostCommandKind::ConsumeContractBuffer { .. }))),
                Err(e) => assert_eq!(e, CoreError::Revoked),
            }
        } else { assert!(status == 0 || status == CoreError::Revoked as i32); }
        let mut out = 111;
        assert_eq!(unsafe { tve_rust_buffer_create(1, f.scope.resource_scope_handle(), 1, clock_now_ns(), &mut out) }, 9);
        assert_eq!(out, 0);
        assert_eq!(unsafe { tve_rust_lease_clone(1, lease, clock_now_ns(), &mut out) }, 9);
        assert!(matches!(f.event(ContractEvent::OfferContractBuffer { lease }), Err(CoreError::Revoked)));
        assert_eq!(bytes(lease), vec![7; 16]); // Revocation cannot free a live caller lease.
    }
    // Reaching command capacity cannot prevent the reserved Detach command.
    let mut f = ScopeFixture::new(40, 32, 16); f.attach();
    let buffer = f.seal_bytes(16, &[8; 16]); let lease = f.lease(buffer, 0, 16);
    f.event(ContractEvent::OfferContractBuffer { lease }).unwrap();
    f.event(ContractEvent::OfferContractBuffer { lease }).unwrap();
    assert!(matches!(f.event(ContractEvent::OfferContractBuffer { lease }), Err(CoreError::LedgerFull)));
    let stopped = f.event(ContractEvent::Stop).unwrap();
    assert_eq!(stopped.commands.len(), 1);
    assert!(matches!(stopped.commands[0].kind, HostCommandKind::DetachHost));
}

fn host_failure_revokes_without_external_stop() {
    let mut f = ScopeFixture::new(55, 32, 16);
    f.attach();
    let buffer = f.seal_bytes(16, &[9; 16]);
    let lease = f.lease(buffer, 0, 16);
    let command = f.event(ContractEvent::OfferContractBuffer { lease }).unwrap().commands.remove(0);
    let primary = match command.kind {
        HostCommandKind::ConsumeContractBuffer { lease } => lease,
        _ => panic!("expected consume"),
    };
    f.release_lease(primary);
    // A host failure report is the contract input; no preceding Stop supplies revocation.
    let failed = f.ack(&command, HostResult::Failed { code: 123 }).unwrap();
    assert_eq!(failed.commands.len(), 1);
    assert!(matches!(failed.commands[0].kind, HostCommandKind::DetachHost));
    let state = f.scope.snapshot();
    assert!(state.revoked);
    assert_eq!(state.first_error, Some(CoreError::HostFailure));
    assert!(matches!(f.event(ContractEvent::OfferContractBuffer { lease }), Err(CoreError::Revoked)));
    f.ack(&failed.commands[0], HostResult::Done).unwrap();
    assert!(f.scope.snapshot().host_detached);
    assert_eq!(f.scope.snapshot().pending_commands, 0);
    assert_eq!(f.scope.snapshot().first_error, Some(CoreError::HostFailure));
    assert_eq!(bytes(lease), vec![9; 16]);
}

fn scope_incarnation_rejects_old_ack() {
    let mut old = ScopeFixture::new(60, 32, 16);
    let attach = old.event(ContractEvent::AttachHost).unwrap().commands.remove(0);
    old.ack(&attach, HostResult::Done).unwrap();
    let duplicate = || {
        let now = clock_now_ns();
        ContractScope::new(key(60), now + 30_000_000_000, now, limits(32, 16), 1, 1, 0x3f)
    };
    assert!(matches!(duplicate(), Err(CoreError::InvalidIdentity)));
    let buffer = old.seal_bytes(16, &[6; 16]);
    let lease = old.lease(buffer, 0, 16);
    old.release_buffer(buffer);
    old.leases.retain(|v| *v != lease);
    let orphan = DetachedLease(lease);
    drop(old);
    assert_eq!(library_snapshot().orphan_scopes, 1);
    assert!(matches!(duplicate(), Err(CoreError::InvalidIdentity)));
    drop(orphan);
    assert_eq!(library_snapshot().orphan_scopes, 0);
    let mut new = ScopeFixture::new(60, 32, 16);
    let current = new.event(ContractEvent::AttachHost).unwrap().commands.remove(0);
    assert!(current.command_id > attach.command_id);
    assert!(matches!(new.ack(&attach, HostResult::Done), Err(CoreError::StaleAck)));
    assert_eq!(new.scope.snapshot().pending_commands, 1);
    assert!(new.scope.snapshot().first_error.is_none());
    new.ack(&current, HostResult::Done).unwrap();
}

fn actual_expiry_rejects_cached_time() {
    let now = clock_now_ns();
    let scope = ContractScope::new(key(50), now + 200_000_000, now,
        limits(32, 16), 1, 1, 0x3f).unwrap();
    let mut f = ScopeFixture { key: key(50), scope, buffers: vec![], leases: vec![], unacknowledged: vec![] };
    std::thread::sleep(Duration::from_millis(250));
    let mut out = 999;
    let status = unsafe { tve_rust_buffer_create(1, f.scope.resource_scope_handle(), 1, now, &mut out) };
    assert_eq!(status, CoreError::Expired as i32, "cached event time must never extend the actual deadline");
    assert_eq!(out, 0);
    assert!(f.scope.snapshot().expired);
    // Cleanup uses real current time and is not rejected for the expired business lease.
    f.event(ContractEvent::Stop).unwrap();
    let done = f.scope.snapshot();
    assert!(done.host_detached && done.logical_done && done.physical_returned);
}

#[test]
fn v0_public_contract() {
    assert_idle();
    abi_time_and_metadata(); assert_idle();
    resource_bounds_and_ack_order(); assert_idle();
    global_budget_survives_scope_drop(); assert_idle();
    revocation_and_concurrent_submission(); assert_idle();
    host_failure_revokes_without_external_stop(); assert_idle();
    scope_incarnation_rejects_old_ack(); assert_idle();
    actual_expiry_rejects_cached_time(); assert_idle();
    let s = library_snapshot();
    println!("V0_PUBLIC_CONTRACT candidate={} created={} destroyed={} bytes={} leases={} cleanupErrors=0",
        abi_info().candidate_id, s.backings_created, s.backings_destroyed, s.allocated_bytes, s.lease_handles);
}
