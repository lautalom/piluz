//! Secret-holding types whose formatting never reveals their contents.

use std::fmt;

use serde::{Deserialize, Deserializer};
use url::Url;
use zeroize::{Zeroize, ZeroizeOnDrop};

const REDACTED: &str = "[REDACTED]";

/// A secret string (API key, password, one-time pad). Zeroed on drop; `Debug` and `Display`
/// print `[REDACTED]`. There is deliberately no `Serialize` impl.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    /// Returns the secret. Call only where the value leaves the process for its intended
    /// recipient (an HTTP auth header, the OS keychain).
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for SecretString {}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self)
    }
}

/// Login material for one Account. `username` is usually the user's email, so it is
/// redacted along with the API key.
#[derive(Clone)]
pub struct Credentials {
    pub realm_url: Url,
    pub username: String,
    pub api_key: SecretString,
}

impl fmt::Debug for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Credentials")
            .field("realm_url", &self.realm_url.as_str())
            .field("username", &format_args!("{REDACTED}"))
            .field("api_key", &self.api_key)
            .finish()
    }
}

impl fmt::Display for Credentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &str = "abcdEFGH1234ijklMNOP5678qrstUVWX";
    const USER: &str = "owner@zune.test";

    #[test]
    fn secret_string_formats_redacted() {
        let s = SecretString::new(KEY);
        assert_eq!(format!("{s:?}"), REDACTED);
        assert_eq!(format!("{s}"), REDACTED);
        assert_eq!(format!("{s:#?}"), REDACTED);
        assert_eq!(s.expose_secret(), KEY);
    }

    #[test]
    fn credentials_format_without_username_or_key() -> Result<(), url::ParseError> {
        let creds = Credentials {
            realm_url: Url::parse("https://chat.zune.test")?,
            username: USER.to_owned(),
            api_key: SecretString::new(KEY),
        };
        for shown in [
            format!("{creds:?}"),
            format!("{creds:#?}"),
            format!("{creds}"),
        ] {
            assert!(shown.contains(REDACTED), "{shown}");
            assert!(!shown.contains(KEY), "{shown}");
            assert!(!shown.contains(USER), "{shown}");
            assert!(!shown.contains("owner"), "{shown}");
        }
        Ok(())
    }
}
