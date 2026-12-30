use crate::handles::{Entry, Handles, Slot, HANDLE_CAPACITY};
use crate::state::{Finished, Pending, ScopeState};
use crate::*;
use std::mem::size_of;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::sync::atomic::Ordering;

pub(crate) const MEMORY_STORAGE_LIMIT: u64 = 64 * 1024 * 1024;
pub(crate) const STORAGE_LIMIT: u64 = 2 * 1024 * 1024 * 1024;
pub(crate) const RESOURCE_LIMIT: u64 = 128 * 1024 * 1024;
pub(crate) const METADATA_LIMIT: u64 = 4 * 1024 * 1024;
pub(crate) const SCOPE_CAPACITY: usize = 16;
pub(crate) const BUFFER_CAPACITY: u32 = 64;
pub(crate) const LEASE_CAPACITY: u32 = 1024;
const CONTROL_BYTES: usize = 32 + size_of::<ScopeState>() + 65 * size_of::<Pending>() + 64 * size_of::<Finished>();

pub(crate) struct Ledger {
    pub handles: Handles,
    pub scopes: Vec<Option<ScopeState>>,
    pub bytes: u64, pub peak: u64, pub created: u64, pub destroyed: u64,
    pub abandoned: u64, pub host_attempts: u64, pub host_returns: u64,
    pub freeblocks: u64, next_scope: u64, next_command: u64,
}
static LEDGER: OnceLock<Mutex<Ledger>> = OnceLock::new();
pub(crate) fn lock(cleanup: bool) -> Result<MutexGuard<'static, Ledger>, CoreError> {
    if POISONED.load(Ordering::Acquire) && !cleanup { return Err(CoreError::Poisoned); }
    let mutex = LEDGER.get_or_init(|| Mutex::new(Ledger::new()));
    match mutex.lock() {
        Ok(g) => {
            if POISONED.load(Ordering::Acquire) && !cleanup {
                Err(CoreError::Poisoned)
            } else {
                Ok(g)
            }
        },
        Err(e) if cleanup => Ok(e.into_inner()),
        Err(_) => Err(CoreError::Poisoned),
    }
}
impl Ledger {
    fn new() -> Self {
        Self { handles: Handles::new(), scopes: (0..SCOPE_CAPACITY).map(|_| None).collect(),
            bytes: 0, peak: 0, created: 0, destroyed: 0, abandoned: 0,
            host_attempts: 0, host_returns: 0, freeblocks: 0, next_scope: 1, next_command: 1 }
    }
    pub fn metadata_reservation() -> u64 {
        (HANDLE_CAPACITY * size_of::<Slot>() + SCOPE_CAPACITY * CONTROL_BYTES
            + HANDLE_CAPACITY * (size_of::<crate::backing::Backing>() + 16)) as u64
    }
    pub fn index(&self, scope: u64) -> Result<usize, CoreError> {
        self.scopes.iter().position(|s| s.as_ref().is_some_and(|s| s.id == scope))
            .ok_or(CoreError::InvalidHandle)
    }
    pub fn scope(&self, index: usize) -> &ScopeState { self.scopes[index].as_ref().expect("live scope slot") }
    pub fn scope_mut(&mut self, index: usize) -> &mut ScopeState { self.scopes[index].as_mut().expect("live scope slot") }
    pub fn scope_from_handle(&self, handle: u64) -> Result<usize, CoreError> {
        match self.handles.get(handle)? { Entry::Scope(id) => self.index(*id), _ => Err(CoreError::InvalidHandle) }
    }
    pub fn check_metadata(&self, index: usize, backings: u32, handles: u32) -> Result<(), CoreError> {
        self.check_metadata_delta(index, 0, backings, handles)
    }
    pub fn check_media_metadata(&self, index: usize, additional: u64) -> Result<(), CoreError> {
        self.check_metadata_delta(index, additional, 0, 0)
    }
    fn check_metadata_delta(&self, index: usize, media: u64, backings: u32, handles: u32) -> Result<(), CoreError> {
        let s = self.scope(index);
        let add = |a: u64, b: u64| a.checked_add(b).ok_or(CoreError::Overflow);
        let backing_count = add(u64::from(s.backings), u64::from(backings))?;
        let handle_count = add(add(u64::from(s.buffers), u64::from(s.leases))?, add(u64::from(handles), 1)?)?;
        let backing_bytes = backing_count.checked_mul((size_of::<crate::backing::Backing>() + 16) as u64).ok_or(CoreError::Overflow)?;
        let handle_bytes = handle_count.checked_mul(size_of::<Slot>() as u64).ok_or(CoreError::Overflow)?;
        let current = s.media.as_ref().map(|m| m.metadata).unwrap_or(0);
        let scope = add(add(add(CONTROL_BYTES as u64, backing_bytes)?, handle_bytes)?, add(current, media)?)?;
        let total_media = self.scopes.iter().flatten().filter_map(|s| s.media.as_ref())
            .try_fold(0u64, |a, m| add(a, m.metadata))?;
        let global = add(Self::metadata_reservation(), add(total_media, media)?)?;
        if scope > s.limits.metadata_bytes || global > METADATA_LIMIT { return Err(CoreError::Budget); }
        Ok(())
    }
    pub fn reconcile_poison(&mut self, index: usize) -> bool {
        let poisoned = POISONED.load(Ordering::Acquire);
        if poisoned {
            let s = self.scope_mut(index);
            s.revoke(Some(CoreError::Poisoned));
        }
        poisoned
    }
    pub fn issue(&mut self, index: usize, kind: HostCommandKind) -> Result<HostCommand, CoreError> {
        if self.scope(index).media_session() { return Err(CoreError::Unsupported); }
        let id = self.next_command;
        self.next_command = id.checked_add(1).ok_or(CoreError::Overflow)?;
        let s = self.scope_mut(index);
        s.pending.push(Pending { id, kind: kind.clone(), ack: None });
        Ok(HostCommand { key: s.key.clone(), command_id: id, deadline_ns: s.deadline, kind })
    }
    pub fn command_id_available(&self) -> Result<(), CoreError> {
        self.next_command.checked_add(1).map(|_| ()).ok_or(CoreError::Overflow)
    }
    pub fn gate(&mut self, index: usize, observed: u64) -> Result<(), CoreError> {
        self.admission(index, observed).map(|_| ())
    }
    pub fn admission(&mut self, index: usize, observed: u64) -> Result<u64, CoreError> {
        if self.reconcile_poison(index) {
            return Err(CoreError::Poisoned);
        }
        // This sample is taken after acquiring the publication/Stop lock.
        let actual = clock_now_ns();
        let s = self.scope_mut(index);
        s.expire(actual);
        if !s.owner_alive || s.revoked { return Err(if s.expired { CoreError::Expired } else { CoreError::Revoked }); }
        if let Some(source_floor) = s.media.as_ref().and_then(|m| m.source_admission_floor()) {
            if observed > actual || observed < source_floor { return Err(CoreError::InvalidTime); }
            // IO/render samples may queue in either order within this source.
            // Fact/request identities reject replay; expiry uses the lock's clock.
            s.high_water = actual;
        } else {
            if observed > actual || observed < s.high_water { return Err(CoreError::InvalidTime); }
            s.high_water = observed;
        }
        Ok(actual)
    }
    pub fn new_scope(&mut self, key: ScopeKey, deadline: u64, observed: u64,
                     limits: ContractLimits) -> Result<u64, CoreError> {
        key.validate()?;
        let actual = clock_now_ns();
        if key.clock_domain != clock_info().domain || observed > actual || deadline <= actual
            || deadline - actual > 30_000_000_000 { return Err(CoreError::InvalidTime); }
        if limits.storage_bytes == 0 || limits.storage_bytes > STORAGE_LIMIT
            || limits.resource_bytes == 0 || limits.resource_bytes > RESOURCE_LIMIT
            || limits.resource_bytes > limits.storage_bytes || limits.metadata_bytes == 0
            || limits.metadata_bytes > METADATA_LIMIT || limits.max_commands == 0 || limits.max_commands > 64
            || Self::metadata_reservation() > METADATA_LIMIT { return Err(CoreError::Budget); }
        if self.scopes.iter().flatten().any(|s| s.key == key) {
            return Err(CoreError::InvalidIdentity);
        }
        let scope_slot = self.scopes.iter().position(Option::is_none).ok_or(CoreError::LedgerFull)?;
        let handle_slot = self.handles.vacant()?;
        if CONTROL_BYTES as u64 + size_of::<Slot>() as u64 > limits.metadata_bytes { return Err(CoreError::Budget); }
        let pending = Vec::with_capacity(65);
        let finished = std::collections::VecDeque::with_capacity(64);
        if POISONED.load(Ordering::Acquire) { return Err(CoreError::Poisoned); }
        if clock_now_ns() >= deadline { return Err(CoreError::Expired); }
        let id = self.next_scope;
        self.next_scope = id.checked_add(1).ok_or(CoreError::Overflow)?;
        let handle = self.handles.insert_at(handle_slot, Entry::Scope(id));
        self.scopes[scope_slot] = Some(ScopeState {
            id, handle, key, deadline, lifetime: crate::state::ScopeLifetime::Fixed,
            high_water: observed, limits, owner_alive: true,
            revoked: false, expired: false, attach_issued: false, attached: false,
            detach_issued: false, host_detached: false,
            smoke_used: false, media: None,
            pending, finished,
            buffers: 0, leases: 0, backings: 0, bytes: 0, peak: 0, created: 0,
            destroyed: 0, host_returns: 0, freeblocks: 0, cause: None,
        });
        Ok(id)
    }
    // Only the constructor holds this unpublished scope; no native work exists.
    pub fn rollback_media_constructor(&mut self, index: usize) -> Result<(), CoreError> {
        let s = self.scope(index);
        if s.media.is_some() || s.buffers != 0 || s.leases != 0 || s.backings != 0
            || !s.pending.is_empty() || s.attach_issued { return Err(CoreError::InvalidState); }
        let handle = s.handle;
        self.handles.remove(handle)?;
        self.scopes[index] = None;
        Ok(())
    }
    pub fn reap(&mut self) {
        let handles = &self.handles;
        for state in self.scopes.iter_mut().flatten() {
            if !state.owner_alive {
                if let Some(m) = state.media.as_mut() { m.reap_orphan_tokens(handles); }
            }
            let mut index = 0;
            while index < state.pending.len() {
                let p = &state.pending[index];
                let returned = match p.kind {
                    HostCommandKind::ConsumeContractBuffer { lease } => !handles.is_live(lease),
                    _ => true,
                };
                if returned && p.ack.is_some() {
                    let pending = state.pending.remove(index);
                    if state.finished.len() == 64 { state.finished.pop_front(); }
                    if let Some(result) = pending.ack { state.finished.push_back(Finished { id: pending.id, result }); }
                } else { index += 1; }
            }
        }
        for slot in &mut self.scopes {
            if slot.as_ref().is_some_and(|s| !s.owner_alive && s.buffers == 0
                && s.leases == 0 && s.backings == 0 && s.bytes == 0
                && s.media.as_ref().is_none_or(|m| m.physical())) { *slot = None; }
        }
    }
    pub fn library_snapshot(&mut self) -> LibrarySnapshot {
        self.reap();
        let mut result = LibrarySnapshot { abandoned_scopes: self.abandoned,
            allocated_bytes: self.bytes, peak_allocated_bytes: self.peak,
            metadata_reserved_bytes: Self::metadata_reservation() + self.scopes.iter().flatten().filter_map(|s| s.media.as_ref()).map(|m| m.metadata).sum::<u64>(), backings_created: self.created,
            backings_destroyed: self.destroyed, host_return_attempts: self.host_attempts,
            successful_host_returns: self.host_returns, freeblock_callbacks: self.freeblocks,
            ..LibrarySnapshot::default() };
        for s in self.scopes.iter().flatten() {
            if s.owner_alive { result.live_scopes += 1; } else { result.orphan_scopes += 1; }
            result.resource_handles += s.buffers; result.lease_handles += s.leases;
            result.live_backings += s.backings;
        }
        result
    }
}
