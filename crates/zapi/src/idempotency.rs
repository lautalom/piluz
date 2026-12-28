//! Keys that let `POST /messages` be repeated without sending the message twice.
//!
//! See <https://zulip.com/api/http-headers>.

use crate::ApiError;

/// First `zulip_feature_level` that honours the `Idempotency-Key` header (Zulip 14.0).
pub const IDEMPOTENCY_KEY_FEATURE_LEVEL: u32 = 529;

pub const IDEMPOTENCY_KEY_HEADER: &str = "idempotency-key";

/// The error code of an HTTP 409 for a key whose first request is still running.
pub const IDEMPOTENCY_KEY_IN_USE: &str = "IDEMPOTENCY_KEY_IN_USE";

const HEX: &[u8; 16] = b"0123456789abcdef";

/// A fresh random UUID (version 4) in the hyphenated form Zulip requires of an
/// `Idempotency-Key`.
pub fn new_uuid_v4() -> Result<String, ApiError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| ApiError::Connect(format!("random number generator failed: {e}")))?;
    Ok(uuid_v4(bytes))
}

/// `bytes` as a UUID, with the version and variant bits of RFC 9562 set.
fn uuid_v4(mut bytes: [u8; 16]) -> String {
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut out = String::with_capacity(36);
    for (i, b) in bytes.into_iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            out.push('-');
        }
        out.push(char::from(HEX[usize::from(b >> 4)]));
        out.push(char::from(HEX[usize::from(b & 0x0f)]));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_hyphenated_version_4_uuids() -> Result<(), ApiError> {
        assert_eq!(uuid_v4([0; 16]), "00000000-0000-4000-8000-000000000000");
        assert_eq!(uuid_v4([0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        let key = new_uuid_v4()?;
        assert_eq!(key.len(), 36);
        assert_ne!(key, new_uuid_v4()?);
        Ok(())
    }
}
