use crate::*;
use std::collections::VecDeque;
pub(crate) struct Pending {
    pub id: u64, pub kind: HostCommandKind, pub ack: Option<HostResult>,
}
pub(crate) struct Finished { pub id: u64, pub result: HostResult }
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScopeLifetime { Fixed, StopOwnedMedia }
pub(crate) struct ScopeState {
    pub id: u64, pub handle: u64, pub key: ScopeKey, pub deadline: u64,
    // deadline is the fixed root, or the one-time media initialization deadline.
    pub lifetime: ScopeLifetime,
    pub high_water: u64, pub limits: ContractLimits, pub owner_alive: bool,
    pub revoked: bool, pub expired: bool, pub attach_issued: bool,
    pub attached: bool, pub detach_issued: bool, pub host_detached: bool,
    pub smoke_used: bool,
    pub media: Option<crate::media::MediaState>,
    pub pending: Vec<Pending>, pub finished: VecDeque<Finished>,
    pub buffers: u32, pub leases: u32, pub backings: u32,
    pub bytes: u64, pub peak: u64, pub created: u64, pub destroyed: u64,
    pub host_returns: u64, pub freeblocks: u64, pub cause: Option<CoreError>,
}
impl ScopeState {
    pub fn media_session(&self) -> bool { self.lifetime == ScopeLifetime::StopOwnedMedia }
    pub fn admission_deadline(&self) -> Result<Option<u64>, CoreError> {
        if !self.media_session() { return Ok(Some(self.deadline)); }
        if self.revoked { return Ok(None); }
        self.media.as_ref().map_or(Ok(Some(self.deadline)), |m| m.session_deadline(self.deadline))
    }
    pub fn revoke(&mut self, cause: Option<CoreError>) {
        self.revoked = true;
        if let Some(cause) = cause { self.cause.get_or_insert(cause); }
        if let Some(m) = self.media.as_mut() { m.revoke(); }
    }
    pub fn expire(&mut self, actual: u64) {
        // Normal Stop before start is also final for a stop-owned media scope.
        if self.media_session() && self.revoked { return; }
        let deadline = match self.admission_deadline() {
            Ok(value) => value,
            Err(error) => { self.revoke(Some(error)); return; }
        };
        if deadline.is_some_and(|deadline| actual >= deadline) {
            self.expired = true;
            // In a source-scheduled operation Stop already won. A late drain
            // observation may deny new work, but cannot manufacture its cause.
            if self.revoked && self.media.as_ref().is_some_and(|m| m.source_scheduled()) { return; }
            self.revoke(Some(CoreError::Expired));
        }
    }
    pub fn snapshot(&self) -> ScopeSnapshot {
        let logical = self.revoked && self.pending.iter().all(|p| p.ack.is_some())
            && self.media.as_ref().is_none_or(|m| m.logical());
        let physical = self.host_detached && self.pending.is_empty()
            && self.buffers == 0 && self.leases == 0 && self.backings == 0 && self.bytes == 0
            && self.media.as_ref().is_none_or(|m| m.physical());
        ScopeSnapshot { key: self.key.clone(), revoked: self.revoked, expired: self.expired,
            host_detached: self.host_detached, logical_done: logical, physical_returned: physical,
            pending_commands: self.pending.len() as u32, resource_handles: self.buffers,
            lease_handles: self.leases, live_backings: self.backings, allocated_bytes: self.bytes,
            peak_allocated_bytes: self.peak, backings_created: self.created,
            backings_destroyed: self.destroyed, successful_host_returns: self.host_returns,
            freeblock_callbacks: self.freeblocks, first_error: self.cause }
    }
}
