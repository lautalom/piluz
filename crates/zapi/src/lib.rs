//! Typed async client for the Zulip REST and real-time events API.
//!
//! No UI, no SQL. The HTTP client sits behind the default `client` feature; with default
//! features off the crate provides only the DTOs and error types.
//!
//! Errors and `tracing` output from this crate never include API keys,
//! `Authorization` headers, email addresses, message bodies, or SSO one-time pads.

#[cfg(feature = "client")]
mod client;
mod error;
mod idempotency;
mod realm_url;
mod secret;
mod sso;
mod types;

#[cfg(feature = "client")]
pub use client::{MAX_PUBLIC_MEDIA_RESPONSE_BYTES, ZulipClient};
pub use error::ApiError;
pub use idempotency::{
    IDEMPOTENCY_KEY_FEATURE_LEVEL, IDEMPOTENCY_KEY_HEADER, IDEMPOTENCY_KEY_IN_USE, new_uuid_v4,
};
pub use realm_url::{
    is_gravatar_url, parse_realm_url, resolve_realm_url, resolve_realm_url_with_base,
};
pub use secret::{Credentials, SecretString};
pub use sso::{
    SSO_OTP_BYTES, SsoCallback, SsoOtp, build_sso_login_url, encrypt_sso_api_key,
    is_zulip_sso_callback, parse_sso_callback,
};
pub use types::*;

/// Minimum supported `zulip_feature_level`: Zulip 9.0 (ADR 0001).
pub const MIN_FEATURE_LEVEL: u32 = 277;

/// Returns an error when `found` is below [`MIN_FEATURE_LEVEL`].
pub fn check_feature_level(found: u32) -> Result<(), ApiError> {
    if found < MIN_FEATURE_LEVEL {
        Err(ApiError::UnsupportedFeatureLevel {
            found,
            minimum: MIN_FEATURE_LEVEL,
        })
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn feature_level_floor_is_zulip_9() {
        assert!(check_feature_level(276).is_err());
        assert!(check_feature_level(277).is_ok());
    }
}
