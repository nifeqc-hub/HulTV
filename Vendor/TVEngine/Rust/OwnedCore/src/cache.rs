//! Session-only reuse. URLs do not identify immutable content or an authorization context.
use crate::{CoreError, MediaInitialization, RationalTime};
use sha2::{Digest, Sha256};

// The caller owns the existing parsed initialization. Never retain a second copy
// of the HTTP body or trust a previous redirect on behalf of a later request.
pub(crate) fn initialization(
    bytes: &[u8], prior: Option<(MediaInitialization, RationalTime)>, cancelled: &dyn Fn() -> bool,
) -> Result<(MediaInitialization, RationalTime), CoreError> {
    if let Some(init) = prior {
        if !cancelled() && Sha256::digest(bytes)[..] == init.0.digest[..] && !cancelled() {
            return Ok(init);
        }
    }
    crate::fmp4::split_initialization(bytes, cancelled)
}
