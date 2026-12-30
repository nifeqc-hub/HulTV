use crate::backing::Backing;
use crate::handles::Entry;
use crate::ledger::{self, BUFFER_CAPACITY, LEASE_CAPACITY, STORAGE_LIMIT};
use crate::CoreError;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(crate) fn create(scope_handle: u64, capacity: u64, now: u64) -> Result<u64, CoreError> {
    let mut g = ledger::lock(false)?;
    let index = g.scope_from_handle(scope_handle)?;
    create_locked(&mut g, index, capacity, now)
}
pub(crate) fn create_locked(g: &mut ledger::Ledger, index: usize, capacity: u64, now: u64) -> Result<u64, CoreError> {
    create_locked_classified(g, index, capacity, now).map_err(|error| match error {
        BufferOpenError::Capacity(error) | BufferOpenError::Other(error) => error,
    })
}

pub(crate) enum BufferOpenError {
    Capacity(CoreError),
    Other(CoreError),
}

// Storage and per-scope buffer admission are checked before allocation.
pub(crate) fn create_locked_classified(g: &mut ledger::Ledger, index: usize, capacity: u64, now: u64)
    -> Result<u64, BufferOpenError>
{
    g.gate(index, now).map_err(BufferOpenError::Other)?;
    let s = g.scope(index);
    if capacity == 0 || capacity > s.limits.resource_bytes || capacity > s.limits.storage_bytes - s.bytes
        || capacity > STORAGE_LIMIT - g.bytes { return Err(BufferOpenError::Capacity(CoreError::Budget)); }
    // V0 control scopes retain their shared in-memory ceiling, including
    // orphaned leases. Media playback has separate, disk-backed admission.
    if s.media.is_none() && !s.media_session() {
        const CONTROL_STORAGE: u64 = 24 * 1024 * 1024;
        let used: u64 = g.scopes.iter().flatten()
            .filter(|scope| scope.media.is_none() && !scope.media_session())
            .map(|scope| scope.bytes).sum();
        if capacity > CONTROL_STORAGE.saturating_sub(used) {
            return Err(BufferOpenError::Capacity(CoreError::Budget));
        }
    }
    if s.buffers >= BUFFER_CAPACITY { return Err(BufferOpenError::Capacity(CoreError::LedgerFull)); }
    g.check_metadata(index, 1, 1).map_err(BufferOpenError::Other)?;
    let slot = g.handles.vacant().map_err(BufferOpenError::Other)?;
    let owner = s.id;
    let disk = s.limits.storage_bytes > ledger::MEMORY_STORAGE_LIMIT;
    // Reserve both credits under the publication lock before touching the allocator.
    g.bytes += capacity;
    g.scope_mut(index).bytes += capacity;
    let allocation = match Backing::allocate(owner, capacity, disk) {
        Ok(value) => value,
        Err(error) => {
            g.bytes -= capacity;
            g.scope_mut(index).bytes -= capacity;
            return Err(if error == CoreError::Budget {
                BufferOpenError::Capacity(error)
            } else { BufferOpenError::Other(error) });
        }
    };
    let backing = Arc::new(allocation);
    g.peak = g.peak.max(g.bytes);
    let s = g.scope_mut(index);
    s.peak = s.peak.max(s.bytes);
    if let Err(error) = g.gate(index, now) {
        // Not published/charged: drop storage first, then roll back both reservations.
        drop(backing);
        g.bytes -= capacity;
            g.scope_mut(index).bytes -= capacity;
        return Err(BufferOpenError::Other(error));
    }
    g.created += 1;
    let s = g.scope_mut(index);
    s.created += 1;
    s.buffers += 1;
    s.backings += 1;
    backing.charged.store(true, Ordering::Release);
    Ok(g.handles.insert_at(slot, Entry::Buffer(backing)))
}
pub(crate) unsafe fn append_pointer(handle: u64, source: *const u8, length: usize, now: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let backing = g.handles.buffer(handle)?;
    let index = g.index(backing.owner)?;
    g.gate(index, now)?;
    let mut b = backing.bytes.lock().map_err(|_| CoreError::Poisoned)?;
    if b.sealed { return Err(CoreError::InvalidState); }
    let count = b.count;
    if length > backing.capacity as usize - count {
        return Err(if g.scope(index).limits.storage_bytes > ledger::MEMORY_STORAGE_LIMIT {
            CoreError::Budget
        } else { CoreError::Extent });
    }
    if length != 0 && source.is_null() { return Err(CoreError::InvalidIdentity); }
    // Range is checked before constructing a foreign slice. The host owns its readable memory.
    let data = if length == 0 { &[] } else { std::slice::from_raw_parts(source, length) };
    let storage = b.data.as_mut().ok_or(CoreError::InvalidHandle)?;
    // A previous append may have lost the deadline race before publishing its count.
    storage.write(count, data)?;
    g.gate(index, now)?; // Unsealed bytes receive no published count after expiry.
    b.count += data.len();
    Ok(())
}
pub(crate) fn seal(handle: u64, expected: u64, now: u64) -> Result<(), CoreError> {
    let mut g = ledger::lock(false)?;
    let backing = g.handles.buffer(handle)?;
    let index = g.index(backing.owner)?;
    g.gate(index, now)?;
    let mut b = backing.bytes.lock().map_err(|_| CoreError::Poisoned)?;
    if b.sealed { return Err(CoreError::InvalidState); }
    if expected == 0 || expected != b.count as u64 { return Err(CoreError::Extent); }
    b.sealed = true; Ok(())
}
pub(crate) fn lease(buffer: u64, offset: u64, length: u64, now: u64) -> Result<u64, CoreError> {
    let mut g = ledger::lock(false)?;
    let backing = g.handles.buffer(buffer)?;
    let index = g.index(backing.owner)?;
    g.gate(index, now)?;
    let offset = usize::try_from(offset).map_err(|_| CoreError::Overflow)?;
    let length = usize::try_from(length).map_err(|_| CoreError::Overflow)?;
    {
        let b = backing.bytes.lock().map_err(|_| CoreError::Poisoned)?;
        if !b.sealed { return Err(CoreError::NotSealed); }
        if length == 0 || offset > b.count || length > b.count - offset { return Err(CoreError::Extent); }
    }
    insert_lease(&mut g, index, backing, offset, length)
}
pub(crate) fn insert_lease(g: &mut ledger::Ledger, index: usize, backing: Arc<Backing>, offset: usize, length: usize) -> Result<u64, CoreError> {
    if g.scope(index).leases >= LEASE_CAPACITY { return Err(CoreError::LedgerFull); }
    g.check_metadata(index, 0, 1)?;
    let slot = g.handles.vacant()?;
    let observed = g.scope(index).high_water;
    g.gate(index, observed)?;
    let id = g.handles.insert_at(slot, Entry::Lease(backing, offset, length));
    g.scope_mut(index).leases += 1;
    Ok(id)
}
pub(crate) fn clone_lease(handle: u64, now: u64) -> Result<u64, CoreError> {
    let mut g = ledger::lock(false)?;
    let (backing, offset, length) = g.handles.lease(handle)?;
    let index = g.index(backing.owner)?;
    g.gate(index, now)?;
    insert_lease(&mut g, index, backing, offset, length)
}
pub(crate) fn view(handle: u64) -> Result<(*const u8, usize), CoreError> {
    let g = ledger::lock(true)?;
    let (backing, offset, length) = g.handles.lease(handle)?;
    let b = backing.bytes.lock().map_err(|_| CoreError::Poisoned)?;
    let data = b.data.as_ref().ok_or(CoreError::InvalidHandle)?;
    // The registered lease keeps this sealed allocation alive beyond this call.
    Ok((data.bytes(b.count).as_ptr().wrapping_add(offset), length))
}
pub(crate) fn take_lease_for_return(g: &mut ledger::Ledger, index: usize, handle: u64)
    -> Result<Entry, CoreError>
{
    match g.handles.get(handle)? {
        Entry::Lease(backing, _, _) if backing.owner == g.scope(index).id => {},
        _ => return Err(CoreError::InvalidHandle),
    }
    let entry = g.handles.remove(handle)?;
    g.scope_mut(index).leases -= 1;
    Ok(entry)
}

pub(crate) fn release(handle: u64, is_lease: bool, host_kind: Option<u32>) -> Result<(), CoreError> {
    let entry = {
        let mut g = ledger::lock(true)?;
        if let Some(kind) = host_kind {
            if kind != 1 && kind != 2 { return Err(CoreError::Unsupported); }
            g.host_attempts += 1;
            if kind == 1 { g.freeblocks += 1; }
        }
        let owner = match (g.handles.get(handle)?, is_lease) {
            (Entry::Lease(b, _, _), true) | (Entry::Buffer(b), false) => b.owner,
            _ => return Err(CoreError::InvalidHandle),
        };
        let index = g.index(owner)?;
        let entry = g.handles.remove(handle)?;
        let s = g.scope_mut(index);
        if is_lease { s.leases -= 1; } else { s.buffers -= 1; }
        if let Some(kind) = host_kind {
            s.host_returns += 1;
            if kind == 1 { s.freeblocks += 1; }
            g.host_returns += 1;
        }
        entry
    };
    drop(entry); // Must be outside the Ledger lock: Backing::drop returns both credits.
    Ok(())
}
