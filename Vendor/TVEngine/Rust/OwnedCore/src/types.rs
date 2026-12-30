use crate::{CoreError, RationalTime};

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct Id128 { pub hi: u64, pub lo: u64 }
impl Id128 { pub(crate) fn is_zero(self) -> bool { self.hi == 0 && self.lo == 0 } }
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ScopeKey {
    pub source: Id128, pub source_generation: u64, pub request: Id128,
    pub host_generation: u64, pub clock_domain: Id128,
}
impl ScopeKey {
    pub(crate) fn validate(&self) -> Result<(), CoreError> {
        if self.source.is_zero() || self.request.is_zero() || self.clock_domain.is_zero()
            || self.source_generation == 0 || self.host_generation == 0 {
            Err(CoreError::InvalidIdentity)
        } else { Ok(()) }
    }
}
#[derive(Debug, Clone, uniffi::Record)]
pub struct ContractLimits {
    pub storage_bytes: u64, pub resource_bytes: u64, pub metadata_bytes: u64,
    pub max_commands: u32,
}
#[derive(Debug, Clone, uniffi::Record)]
pub struct UnitBinding {
    pub source: Id128, pub generation: u64, pub track: Id128, pub playlist: Id128,
    pub playlist_revision: u64, pub msn: i64, pub dsn: i64,
    pub init_digest: Vec<u8>, pub config_digest: Vec<u8>, pub resource: Id128,
    pub byte_origin: u64, pub byte_count: u64,
}
#[derive(Debug, Clone, uniffi::Record)]
pub struct SampleBinding {
    pub unit: UnitBinding, pub ordinal: u32, pub dts: RationalTime,
    pub pts: RationalTime, pub duration: RationalTime,
    pub resource_offset: u64, pub payload_length: u64,
}
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum HostResult { Done, Failed { code: u32 } }
#[derive(Debug, Clone, uniffi::Enum)]
pub enum ContractEvent {
    AttachHost, OfferContractBuffer { lease: u64 },
    Acknowledge { key: ScopeKey, command_id: u64, result: HostResult }, Stop,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum AdvanceDisposition { Applied, DuplicateIgnored, LateCleanupOnly }
#[derive(Debug, Clone, uniffi::Enum)]
pub enum HostCommandKind { AttachHost, ConsumeContractBuffer { lease: u64 }, DetachHost }
#[derive(Debug, Clone, uniffi::Record)]
pub struct HostCommand {
    pub key: ScopeKey, pub command_id: u64, pub deadline_ns: u64, pub kind: HostCommandKind,
}
#[derive(Debug, Clone, uniffi::Record)]
pub struct AdvanceResult { pub disposition: AdvanceDisposition, pub commands: Vec<HostCommand> }
#[derive(Debug, Clone, uniffi::Record)]
pub struct ScopeSnapshot {
    pub key: ScopeKey, pub revoked: bool, pub expired: bool, pub host_detached: bool,
    pub logical_done: bool, pub physical_returned: bool, pub pending_commands: u32,
    pub resource_handles: u32, pub lease_handles: u32, pub live_backings: u32,
    pub allocated_bytes: u64, pub peak_allocated_bytes: u64,
    pub backings_created: u64, pub backings_destroyed: u64,
    pub successful_host_returns: u64, pub freeblock_callbacks: u64,
    pub first_error: Option<CoreError>,
}
#[derive(Debug, Clone, Default, uniffi::Record)]
pub struct LibrarySnapshot {
    pub poisoned: bool, pub live_scopes: u32, pub orphan_scopes: u32, pub abandoned_scopes: u64,
    pub resource_handles: u32, pub lease_handles: u32, pub live_backings: u32,
    pub allocated_bytes: u64, pub peak_allocated_bytes: u64, pub metadata_reserved_bytes: u64,
    pub backings_created: u64, pub backings_destroyed: u64,
    pub host_return_attempts: u64, pub successful_host_returns: u64,
    pub freeblock_callbacks: u64,
}
