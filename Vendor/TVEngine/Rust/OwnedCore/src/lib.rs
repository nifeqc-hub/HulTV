mod contract;
mod types;
mod clock;
mod handles;
mod state;
mod ledger;
mod control;
mod backing;
mod resource;
mod resource_ffi;
mod time;
mod media_types;
mod source;
mod video_color;
mod fmp4;
mod ts;
mod probe;
mod flv;
mod mkv;
mod dash;
mod aes128;
mod cache;
mod media_schedule;
mod media;

pub use contract::*;
pub use types::*;
pub use clock::*;
pub use time::*;
pub use media_types::*;
pub use source::parse_programme_date_time;
pub use resource_ffi::*;

use std::fmt;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};

uniffi::setup_scaffolding!();

pub(crate) static POISONED: AtomicBool = AtomicBool::new(false);
pub(crate) const CANDIDATE: &str = match option_env!("TVE_RUST_CANDIDATE_ID") {
    Some(value) => value,
    None => "tvengine-dev",
};
pub(crate) const CAPS: u64 = 0x7ff; // bit10: direct stream windows; bit9: explicit stop-owned media lifetime/member facts, not platform PASS

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Error)]
#[repr(i32)]
pub enum CoreError {
    WrongAbi = 1, MissingCapability, InvalidIdentity, InvalidTime, Overflow,
    Extent, Budget, Expired, Revoked, InvalidHandle, ForeignScope, StaleAck,
    AckConflict, LedgerFull, NotSealed, InvalidState, HostFailure, Allocation,
    Poisoned, Panic, Unsupported,
}
impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { write!(f, "{self:?}") }
}
impl std::error::Error for CoreError {}

pub(crate) fn boundary<T>(f: impl FnOnce() -> Result<T, CoreError>) -> Result<T, CoreError> {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => result,
        Err(_) => { POISONED.store(true, Ordering::Release); Err(CoreError::Panic) }
    }
}

#[derive(Debug, Clone, uniffi::Record)]
pub struct AbiInfo {
    pub control_major: u32, pub resource_major: u32, pub capabilities: u64,
    pub crate_version: String, pub candidate_id: String,
}
#[uniffi::export]
pub fn abi_info() -> AbiInfo {
    AbiInfo { control_major: 1, resource_major: 1, capabilities: CAPS,
        crate_version: env!("CARGO_PKG_VERSION").into(), candidate_id: CANDIDATE.into() }
}

#[cfg(test)]
mod tests;
