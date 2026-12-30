use crate::{Id128, CANDIDATE};
use std::sync::OnceLock;
use std::time::Instant;
static ORIGIN: OnceLock<Instant> = OnceLock::new();
fn origin() -> &'static Instant { ORIGIN.get_or_init(Instant::now) }
#[derive(Debug, Clone, uniffi::Record)]
pub struct ClockInfo { pub domain: Id128, pub now_ns: u64 }
#[uniffi::export]
pub fn clock_now_ns() -> u64 {
    u64::try_from(origin().elapsed().as_nanos()).unwrap_or(u64::MAX)
}
#[uniffi::export]
pub fn clock_info() -> ClockInfo {
    // The instance identity is an opaque value, never dereferenced by a host.
    let instance = origin() as *const Instant as usize as u64;
    let candidate = CANDIDATE.bytes().fold(0xcbf29ce484222325_u64,
        |h, b| (h ^ u64::from(b)).wrapping_mul(0x100000001b3));
    ClockInfo { domain: Id128 { hi: candidate, lo: instance }, now_ns: clock_now_ns() }
}
