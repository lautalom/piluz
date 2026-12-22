//! Zulip browser SSO for native apps: the `mobile_flow_otp` login URL and the
//! `zulip://login?otp_encrypted_api_key=...` callback.
//!
//! The app generates a one-time pad ([`SsoOtp`]), opens [`build_sso_login_url`] in the system
//! browser, and the server ends the SSO flow by redirecting to `zulip://login` with the API key
//! XORed against the pad. [`parse_sso_callback`] checks that callback and decrypts the key.
//!
//! The pad, the encrypted and plaintext keys, the email, and the raw URLs never appear in
//! `Debug` output or error messages.

use std::fmt;

use url::{Host, Url};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::{ApiError, ExternalAuthMethod, SecretString};

/// Length of the one-time pad in bytes. Zulip's `API_KEY_LENGTH` is 32, and the pad is sent as
/// 64 lowercase hex characters.
pub const SSO_OTP_BYTES: usize = 32;

/// Longest callback URL [`parse_sso_callback`] accepts.
const MAX_CALLBACK_LEN: usize = 4096;
/// Longest email address accepted from a callback (RFC 3696 limit).
const MAX_EMAIL_LEN: usize = 320;
const CALLBACK_PREFIX: &[u8] = b"zulip://login";
const OTP_PARAM: &str = "mobile_flow_otp";
const REDACTED: &str = "[REDACTED]";
const HEX: &[u8; 16] = b"0123456789abcdef";

/// The one-time pad for one SSO attempt. Zeroed on drop; `Debug` prints `[REDACTED]`. It is
/// neither `Copy` nor `Clone`, so each attempt has exactly one copy in memory.
pub struct SsoOtp([u8; SSO_OTP_BYTES]);

impl SsoOtp {
    /// A fresh pad from the operating system's random number generator.
    pub fn generate() -> Result<Self, ApiError> {
        let mut otp = Self([0; SSO_OTP_BYTES]);
        getrandom::fill(&mut otp.0)
            .map_err(|e| ApiError::Transport(format!("random number generator failed: {e}")))?;
        Ok(otp)
    }

    pub fn from_bytes(bytes: [u8; SSO_OTP_BYTES]) -> Self {
        Self(bytes)
    }

    /// The pad as 64 lowercase hex characters, the form the server expects in
    /// `mobile_flow_otp`.
    pub fn to_hex(&self) -> SecretString {
        let mut hex = String::with_capacity(SSO_OTP_BYTES * 2);
        for &b in &self.0 {
            push_hex(&mut hex, b);
        }
        SecretString::new(hex)
    }
}

impl Drop for SsoOtp {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for SsoOtp {}

impl fmt::Debug for SsoOtp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

/// A checked and decrypted `zulip://login` callback.
pub struct SsoCallback {
    pub email: String,
    pub api_key: SecretString,
    pub user_id: Option<u64>,
    /// The realm the caller expected, which the callback's `realm` matched by origin.
    pub realm_url: Url,
}

impl fmt::Debug for SsoCallback {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let realm = &self.realm_url;
        let realm_shown =
            if has_userinfo(realm) || realm.query().is_some() || realm.fragment().is_some() {
                REDACTED
            } else {
                realm.as_str()
            };
        f.debug_struct("SsoCallback")
            .field("email", &REDACTED)
            .field("api_key", &REDACTED)
            .field("user_id", &self.user_id)
            .field("realm_url", &realm_shown)
            .finish()
    }
}

/// True when `raw_url` starts with `zulip://login` (scheme and host compared ignoring ASCII
/// case) followed by the end of the string, `/`, `?`, or `#`. A cheap filter for deep links;
/// [`parse_sso_callback`] does the real validation.
pub fn is_zulip_sso_callback(raw_url: &str) -> bool {
    let bytes = raw_url.as_bytes();
    bytes.len() >= CALLBACK_PREFIX.len()
        && bytes[..CALLBACK_PREFIX.len()].eq_ignore_ascii_case(CALLBACK_PREFIX)
        && matches!(
            bytes.get(CALLBACK_PREFIX.len()),
            None | Some(b'/' | b'?' | b'#')
        )
}

/// The URL to open in the browser for `method`: its `login_url` resolved against `realm_url`,
/// with `mobile_flow_otp=<64 hex>` appended.
///
/// `realm_url` must be `https`, or `http` on a loopback host, with no userinfo, query, or
/// fragment. The resolved login URL must have the realm's origin, so a server cannot point the
/// pad at another host (`//evil.test/...`, `https://evil.test/...`, `javascript:...`).
///
/// The returned URL holds the pad in plain text; pass it to the browser and do not log it.
pub fn build_sso_login_url(
    realm_url: &Url,
    method: &ExternalAuthMethod,
    otp: &SsoOtp,
) -> Result<Url, ApiError> {
    validate_sso_realm(realm_url)?;
    let login = method.login_url.as_str();
    if login.trim().is_empty() {
        return Err(invalid("SSO login URL is blank"));
    }
    if login.chars().any(char::is_control) {
        return Err(invalid("SSO login URL contains control characters"));
    }
    let mut url = realm_url
        .join(login)
        .map_err(|_| invalid("SSO login URL does not resolve against the realm"))?;
    if !same_origin(&url, realm_url) {
        return Err(invalid("SSO login URL is not on the realm's origin"));
    }
    if has_userinfo(&url) {
        return Err(invalid("SSO login URL must not embed credentials"));
    }
    if !url.path().starts_with('/') {
        return Err(invalid("SSO login URL has no path"));
    }
    if url.fragment().is_some() {
        return Err(invalid("SSO login URL must not have a fragment"));
    }
    if url.query_pairs().any(|(k, _)| {
        k.eq_ignore_ascii_case(OTP_PARAM) || k.eq_ignore_ascii_case("desktop_flow_otp")
    }) {
        return Err(invalid("SSO login URL already carries a one-time pad"));
    }
    let hex = otp.to_hex();
    url.query_pairs_mut()
        .append_pair(OTP_PARAM, hex.expose_secret());
    Ok(url)
}

/// Zulip's `otp_encrypt_api_key`: the API key's ASCII bytes XORed with the pad, as 64
/// lowercase hex characters. `api_key` must be 32 printable, non-space ASCII characters.
///
/// Piluz only decrypts; this exists for the mock server and tests.
pub fn encrypt_sso_api_key(api_key: &str, otp: &SsoOtp) -> Result<String, ApiError> {
    let key = api_key.as_bytes();
    if key.len() != SSO_OTP_BYTES || !key.iter().copied().all(is_key_byte) {
        return Err(invalid("SSO API key must be 32 printable ASCII characters"));
    }
    let mut out = String::with_capacity(SSO_OTP_BYTES * 2);
    for (&k, &p) in key.iter().zip(&otp.0) {
        push_hex(&mut out, k ^ p);
    }
    Ok(out)
}

/// Checks a `zulip://login` callback against the realm the login started on and decrypts the
/// API key with `expected_otp`.
///
/// `expected_realm` must pass the same checks as in [`build_sso_login_url`]. Rejects URLs over
/// 4,096 bytes or with control characters; any scheme other than `zulip`, host other than
/// `login`, or path other than empty or `/`; userinfo, ports, and fragments; repeated
/// `otp_encrypted_api_key`, `email`, `user_id`, or `realm`; a `realm` with control characters,
/// on another origin, or with another path (ignoring trailing slashes); an email with control
/// characters; and keys that do not decrypt to 32 printable ASCII characters.
pub fn parse_sso_callback(
    raw_url: &str,
    expected_realm: &Url,
    expected_otp: &SsoOtp,
) -> Result<SsoCallback, ApiError> {
    validate_sso_realm(expected_realm)?;
    if raw_url.len() > MAX_CALLBACK_LEN {
        return Err(invalid("SSO callback exceeds 4096 bytes"));
    }
    if raw_url.chars().any(char::is_control) {
        return Err(invalid("SSO callback contains control characters"));
    }
    let url = Url::parse(raw_url).map_err(|_| invalid("SSO callback is not a valid URL"))?;
    let host_ok = url
        .host_str()
        .is_some_and(|h| h.eq_ignore_ascii_case("login"));
    if url.scheme() != "zulip" || !host_ok || !matches!(url.path(), "" | "/") {
        return Err(invalid("SSO callback has the wrong scheme, host, or path"));
    }
    if has_userinfo(&url) || url.port().is_some() {
        return Err(invalid("SSO callback must not have userinfo or a port"));
    }
    if url.fragment().is_some() {
        return Err(invalid("SSO callback must not have a fragment"));
    }

    let mut encrypted = None;
    let mut email = None;
    let mut user_id = None;
    let mut realm = None;
    for (key, value) in url.query_pairs() {
        let slot = match key.as_ref() {
            "otp_encrypted_api_key" => &mut encrypted,
            "email" => &mut email,
            "user_id" => &mut user_id,
            "realm" => &mut realm,
            _ => continue,
        };
        if slot.is_some() {
            return Err(invalid("SSO callback repeats a parameter"));
        }
        *slot = Some(value);
    }

    let realm = realm.ok_or_else(|| invalid("SSO callback has no realm"))?;
    // Percent-decoding can produce control characters that the raw URL check never saw, and
    // the URL parser would silently strip some of them.
    if realm.chars().any(char::is_control) {
        return Err(invalid("SSO callback realm contains control characters"));
    }
    let realm = Url::parse(&realm).map_err(|_| invalid("SSO callback realm is not a valid URL"))?;
    if has_userinfo(&realm) || realm.query().is_some() || realm.fragment().is_some() {
        return Err(invalid(
            "SSO callback realm must not have userinfo, a query, or a fragment",
        ));
    }
    if !same_origin(&realm, expected_realm)
        || realm.path().trim_end_matches('/') != expected_realm.path().trim_end_matches('/')
    {
        return Err(invalid("SSO callback is for a different realm"));
    }

    let encrypted =
        encrypted.ok_or_else(|| invalid("SSO callback has no otp_encrypted_api_key"))?;
    let api_key = decrypt_api_key(encrypted.as_bytes(), expected_otp)?;

    let email = email.ok_or_else(|| invalid("SSO callback has no email"))?;
    // Checked before trimming, which would remove leading and trailing control characters.
    if email.chars().any(char::is_control) {
        return Err(invalid("SSO callback email contains control characters"));
    }
    let email = email.trim();
    if email.is_empty() || email.chars().count() > MAX_EMAIL_LEN {
        return Err(invalid("SSO callback email is empty or too long"));
    }

    let user_id = match user_id {
        None => None,
        Some(raw) => match raw.parse::<u64>() {
            Ok(id) if id > 0 => Some(id),
            _ => return Err(invalid("SSO callback user_id is not a positive integer")),
        },
    };

    Ok(SsoCallback {
        email: email.to_owned(),
        api_key,
        user_id,
        realm_url: expected_realm.clone(),
    })
}

/// Decodes 64 hex characters, XORs them with the pad, and returns the key if every byte is
/// printable, non-space ASCII. Intermediate buffers are zeroed.
fn decrypt_api_key(hex: &[u8], otp: &SsoOtp) -> Result<SecretString, ApiError> {
    if hex.len() != SSO_OTP_BYTES * 2 {
        return Err(invalid(
            "SSO callback otp_encrypted_api_key must be 64 hex characters",
        ));
    }
    let mut key = Zeroizing::new([0u8; SSO_OTP_BYTES]);
    let pairs = hex.as_chunks::<2>().0;
    for ((out, &[hi, lo]), pad) in key.iter_mut().zip(pairs).zip(&otp.0) {
        let (Some(hi), Some(lo)) = (hex_value(hi), hex_value(lo)) else {
            return Err(invalid(
                "SSO callback otp_encrypted_api_key must be 64 hex characters",
            ));
        };
        *out = ((hi << 4) | lo) ^ pad;
    }
    if !key.iter().copied().all(is_key_byte) {
        return Err(invalid(
            "SSO callback key does not decrypt with this one-time pad",
        ));
    }
    let text = std::str::from_utf8(&key[..])
        .map_err(|_| invalid("SSO callback key does not decrypt with this one-time pad"))?;
    Ok(SecretString::new(text.to_owned()))
}

/// Requires `https`, or `http` on a loopback host, and no userinfo, query, or fragment.
fn validate_sso_realm(url: &Url) -> Result<(), ApiError> {
    let scheme_ok = match url.scheme() {
        "https" => url.host().is_some(),
        "http" => is_loopback_host(url),
        _ => false,
    };
    if !scheme_ok {
        return Err(invalid(
            "realm URL must use https unless the host is loopback",
        ));
    }
    if has_userinfo(url) {
        return Err(invalid("realm URL must not embed credentials"));
    }
    if url.query().is_some() || url.fragment().is_some() {
        return Err(invalid("realm URL must not have a query or fragment"));
    }
    Ok(())
}

/// Same scheme, host (ignoring ASCII case), and port, counting a scheme's default port.
fn same_origin(a: &Url, b: &Url) -> bool {
    let hosts_match = match (a.host_str(), b.host_str()) {
        (Some(x), Some(y)) => x.eq_ignore_ascii_case(y),
        _ => false,
    };
    a.scheme().eq_ignore_ascii_case(b.scheme())
        && hosts_match
        && a.port_or_known_default() == b.port_or_known_default()
}

fn has_userinfo(url: &Url) -> bool {
    !url.username().is_empty() || url.password().is_some()
}

/// True for loopback hosts: `127.0.0.0/8`, `::1`, `localhost`, and `*.localhost`.
pub(crate) fn is_loopback_host(url: &Url) -> bool {
    match url.host() {
        Some(Host::Ipv4(ip)) => ip.is_loopback(),
        Some(Host::Ipv6(ip)) => ip.is_loopback(),
        Some(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            domain == "localhost" || domain.ends_with(".localhost")
        }
        None => false,
    }
}

/// Printable ASCII other than space, the alphabet of Zulip API keys.
fn is_key_byte(b: u8) -> bool {
    (0x21..=0x7e).contains(&b)
}

fn push_hex(out: &mut String, b: u8) {
    out.push(char::from(HEX[usize::from(b >> 4)]));
    out.push(char::from(HEX[usize::from(b & 0x0f)]));
}

fn hex_value(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn invalid(message: &str) -> ApiError {
    ApiError::InvalidUrl(message.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const KEY: &str = "abcdEFGH1234ijklMNOP5678qrstUVWX";
    const EMAIL: &str = "owner@zune.test";
    /// Bytes 0x00..=0x1f as hex.
    const OTP_HEX: &str = "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f";
    /// `otp_encrypt_api_key(KEY, OTP_HEX)` computed with Zulip's Python implementation.
    const ENCRYPTED: &str = "616361674143414f393b393f656765635d5f5d432123212f696b696f494b4947";
    /// `otp_encrypt_api_key(KEY, "ff" * 32)`.
    const ENCRYPTED_FF: &str = "9e9d9c9bbab9b8b7cecdcccb96959493b2b1b0afcac9c8c78e8d8c8baaa9a8a7";

    fn otp() -> SsoOtp {
        let mut bytes = [0u8; SSO_OTP_BYTES];
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = i as u8;
        }
        SsoOtp::from_bytes(bytes)
    }

    fn realm() -> Url {
        Url::parse("https://chat.zune.test/").unwrap_or_else(|_| unreachable!("static URL"))
    }

    fn method(login_url: &str) -> ExternalAuthMethod {
        ExternalAuthMethod {
            name: "saml:okta".to_owned(),
            display_name: "Okta".to_owned(),
            display_icon: None,
            login_url: login_url.to_owned(),
            signup_url: "/accounts/register/social/saml/okta".to_owned(),
        }
    }

    fn callback(encrypted: &str, email: &str, user_id: &str, realm: &str) -> String {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("otp_encrypted_api_key", encrypted)
            .append_pair("email", email)
            .append_pair("user_id", user_id)
            .append_pair("realm", realm)
            .finish();
        format!("zulip://login?{query}")
    }

    fn err_text(err: &ApiError) -> String {
        format!("{err} {err:?}")
    }

    /// Asserts the error is an `InvalidUrl` whose text has none of the secrets.
    fn assert_quiet_rejection(result: Result<SsoCallback, ApiError>, case: &str) {
        let Err(err) = result else {
            panic!("{case}: accepted");
        };
        assert!(matches!(err, ApiError::InvalidUrl(_)), "{case}: {err:?}");
        let text = err_text(&err);
        for secret in [KEY, EMAIL, "owner", ENCRYPTED, OTP_HEX, "zulip://"] {
            assert!(!text.contains(secret), "{case}: {secret} leaked in {text}");
        }
    }

    #[test]
    fn otp_hex_is_64_lowercase_chars_and_generate_differs() -> TestResult {
        assert_eq!(otp().to_hex().expose_secret(), OTP_HEX);
        let a = SsoOtp::generate()?;
        let b = SsoOtp::generate()?;
        let (ha, hb) = (a.to_hex(), b.to_hex());
        assert_eq!(ha.expose_secret().len(), 64);
        assert!(
            ha.expose_secret()
                .bytes()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
        );
        assert_ne!(ha.expose_secret(), hb.expose_secret());
        Ok(())
    }

    #[test]
    fn debug_output_is_redacted() {
        let otp = otp();
        assert_eq!(format!("{otp:?}"), REDACTED);
        assert_eq!(format!("{otp:#?}"), REDACTED);
        let cb = SsoCallback {
            email: EMAIL.to_owned(),
            api_key: SecretString::new(KEY),
            user_id: Some(9),
            realm_url: realm(),
        };
        let shown = format!("{cb:?} {cb:#?}");
        assert!(shown.contains("user_id: Some(9)"), "{shown}");
        assert!(shown.contains("https://chat.zune.test/"), "{shown}");
        assert!(!shown.contains(EMAIL) && !shown.contains(KEY), "{shown}");

        let with_secret_realm = SsoCallback {
            realm_url: Url::parse("https://u:p@chat.zune.test/?api_key=x#frag")
                .unwrap_or_else(|_| unreachable!("static URL")),
            ..cb
        };
        let shown = format!("{with_secret_realm:?}");
        assert!(
            !shown.contains("u:p") && !shown.contains("api_key="),
            "{shown}"
        );
        assert!(shown.contains(r#"realm_url: "[REDACTED]""#), "{shown}");
    }

    #[test]
    fn encrypt_matches_zulip_reference_vectors() -> TestResult {
        assert_eq!(encrypt_sso_api_key(KEY, &otp())?, ENCRYPTED);
        let ff = SsoOtp::from_bytes([0xff; SSO_OTP_BYTES]);
        assert_eq!(encrypt_sso_api_key(KEY, &ff)?, ENCRYPTED_FF);
        Ok(())
    }

    #[test]
    fn encrypt_rejects_malformed_keys() {
        let space = format!("{} ", &KEY[..31]);
        let non_ascii = format!("{}é", &KEY[..30]);
        for bad in [
            "",
            &KEY[..31],
            &format!("{KEY}x"),
            space.as_str(),
            non_ascii.as_str(),
        ] {
            let err = encrypt_sso_api_key(bad, &otp()).err();
            assert!(matches!(err, Some(ApiError::InvalidUrl(_))), "{bad:?}");
        }
    }

    #[test]
    fn is_zulip_sso_callback_checks_scheme_and_host() {
        for yes in [
            "zulip://login",
            "zulip://login?x=1",
            "ZULIP://LOGIN/?x=1",
            "Zulip://Login#f",
        ] {
            assert!(is_zulip_sso_callback(yes), "{yes}");
        }
        for no in [
            "zulip://login.evil.test/?x=1",
            "zulip://logins",
            "zulip://log",
            "https://login",
            "zulip:login",
            "",
        ] {
            assert!(!is_zulip_sso_callback(no), "{no}");
        }
    }

    #[test]
    fn login_url_appends_the_pad_on_the_realm_origin() -> TestResult {
        let url = build_sso_login_url(
            &realm(),
            &method("/accounts/login/social/saml/okta"),
            &otp(),
        )?;
        assert_eq!(
            url.as_str(),
            format!(
                "https://chat.zune.test/accounts/login/social/saml/okta?mobile_flow_otp={OTP_HEX}"
            )
        );
        let with_query = build_sso_login_url(
            &realm(),
            &method("/accounts/login/social/google?next=%2F"),
            &otp(),
        )?;
        assert_eq!(
            with_query.query(),
            Some(format!("next=%2F&mobile_flow_otp={OTP_HEX}").as_str())
        );
        let absolute = build_sso_login_url(
            &realm(),
            &method("https://CHAT.zune.test:443/accounts/login/social/github"),
            &otp(),
        )?;
        assert_eq!(absolute.host_str(), Some("chat.zune.test"));
        let loopback = Url::parse("http://127.0.0.1:9991/")?;
        let local = build_sso_login_url(&loopback, &method("/accounts/login/social/dev"), &otp())?;
        assert_eq!(local.port(), Some(9991));
        Ok(())
    }

    #[test]
    fn login_url_rejects_unsafe_methods() {
        for bad in [
            "",
            "   ",
            "https://evil.test/accounts/login/social/google",
            "//evil.test/accounts/login/social/google",
            "/\\evil.test/accounts/login",
            "http://chat.zune.test/accounts/login/social/google",
            "https://chat.zune.test:8443/accounts/login/social/google",
            "https://user:pw@chat.zune.test/accounts/login",
            "javascript:alert(1)",
            "data:text/html,hi",
            "/accounts/login/social/google?mobile_flow_otp=abc",
            "/accounts/login/social/google?desktop_flow_otp=abc",
            "/accounts/login/social/google?MOBILE_FLOW_OTP=abc",
            "/accounts/login/social/google?Desktop_Flow_Otp=abc",
            "/accounts/login/social/google#frag",
            "/accounts/login\n/social/google",
            "/accounts/login\t/social/google",
            "/accounts/login\u{7f}",
        ] {
            let result = build_sso_login_url(&realm(), &method(bad), &otp());
            let Err(err) = result else {
                panic!("{bad:?} accepted");
            };
            assert!(matches!(err, ApiError::InvalidUrl(_)), "{bad:?}: {err:?}");
            assert!(!err_text(&err).contains(OTP_HEX), "{bad:?}");
        }
    }

    #[test]
    fn login_url_rejects_unsafe_realms() -> TestResult {
        for bad in [
            "http://chat.zune.test/",
            "https://u:p@chat.zune.test/",
            "https://chat.zune.test/?x=1",
            "https://chat.zune.test/#f",
            "ftp://chat.zune.test/",
        ] {
            let realm = Url::parse(bad)?;
            let result = build_sso_login_url(&realm, &method("/accounts/login"), &otp());
            assert!(matches!(result, Err(ApiError::InvalidUrl(_))), "{bad}");
        }
        Ok(())
    }

    #[test]
    fn callback_round_trip() -> TestResult {
        let raw = callback(ENCRYPTED, EMAIL, "9", "https://chat.zune.test");
        assert!(is_zulip_sso_callback(&raw));
        let cb = parse_sso_callback(&raw, &realm(), &otp())?;
        assert_eq!(cb.api_key.expose_secret(), KEY);
        assert_eq!(cb.email, EMAIL);
        assert_eq!(cb.user_id, Some(9));
        assert_eq!(cb.realm_url, realm());

        // Upper-case hex, a trailing slash path, an omitted user_id, and padded email.
        let raw = format!(
            "zulip://login/?otp_encrypted_api_key={}&email=%20{EMAIL}%20&realm=https%3A%2F%2Fchat.zune.test%3A443%2F",
            ENCRYPTED.to_ascii_uppercase()
        );
        let cb = parse_sso_callback(&raw, &realm(), &otp())?;
        assert_eq!(cb.api_key.expose_secret(), KEY);
        assert_eq!(cb.email, EMAIL);
        assert_eq!(cb.user_id, None);
        Ok(())
    }

    #[test]
    fn callback_with_wrong_otp_is_rejected() {
        // The 0xff pad turns the key into bytes >= 0x80.
        let wrong = SsoOtp::from_bytes([0xff; SSO_OTP_BYTES]);
        let raw = callback(ENCRYPTED, EMAIL, "9", "https://chat.zune.test");
        assert_quiet_rejection(parse_sso_callback(&raw, &realm(), &wrong), "wrong otp");
    }

    #[test]
    fn callback_with_control_or_non_ascii_plaintext_is_rejected() {
        // A key ending in a space, a NUL, or a byte >= 0x80, each encrypted with the pad.
        let pad = otp();
        for tail in [0x20u8, 0x00, 0xc3] {
            let mut plain = [b'a'; SSO_OTP_BYTES];
            plain[SSO_OTP_BYTES - 1] = tail;
            let mut hex = String::new();
            for (b, p) in plain.iter().zip(&pad.0) {
                push_hex(&mut hex, b ^ p);
            }
            let raw = callback(&hex, EMAIL, "9", "https://chat.zune.test");
            assert_quiet_rejection(
                parse_sso_callback(&raw, &realm(), &pad),
                &format!("plaintext ending {tail:#x}"),
            );
        }
    }

    #[test]
    fn callback_for_another_realm_is_rejected() {
        for other in [
            "https://evil.test",
            "http://chat.zune.test",
            "https://chat.zune.test:8443",
            "https://chat.zune.test.evil.test",
            "https://u:p@chat.zune.test",
            "https://chat.zune.test/?x=1",
            "https://chat.zune.test/#f",
            "not a url",
        ] {
            let raw = callback(ENCRYPTED, EMAIL, "9", other);
            assert_quiet_rejection(parse_sso_callback(&raw, &realm(), &otp()), other);
        }
        let raw = format!("zulip://login?otp_encrypted_api_key={ENCRYPTED}&email=a%40b.test");
        assert_quiet_rejection(parse_sso_callback(&raw, &realm(), &otp()), "no realm");
    }

    #[test]
    fn callback_with_unsafe_expected_realm_is_rejected() -> TestResult {
        // The callback names the same origin each time, so only `expected_realm` is at fault.
        for bad in [
            "http://chat.zune.test/",
            "https://u:p@chat.zune.test/",
            "https://chat.zune.test/?x=1",
            "https://chat.zune.test/#f",
            "ftp://chat.zune.test/",
        ] {
            let expected = Url::parse(bad)?;
            let realm_param = format!("{}://chat.zune.test", expected.scheme());
            let raw = callback(ENCRYPTED, EMAIL, "9", &realm_param);
            assert_quiet_rejection(parse_sso_callback(&raw, &expected, &otp()), bad);
        }
        // Loopback http is allowed.
        let local = Url::parse("http://127.0.0.1:9991/")?;
        let raw = callback(ENCRYPTED, EMAIL, "9", "http://127.0.0.1:9991");
        assert!(parse_sso_callback(&raw, &local, &otp()).is_ok());
        Ok(())
    }

    #[test]
    fn callback_realm_and_email_controls_and_paths_are_checked() -> TestResult {
        let good = callback(ENCRYPTED, EMAIL, "9", "https://chat.zune.test");
        let cases = [
            (
                "encoded newline in realm",
                good.replace(
                    "realm=https%3A%2F%2Fchat.zune.test",
                    "realm=https%3A%2F%2Fchat%0A.zune.test",
                ),
            ),
            (
                "realm on another path",
                good.replace(
                    "realm=https%3A%2F%2Fchat.zune.test",
                    "realm=https://chat.zune.test/other",
                ),
            ),
            (
                "encoded CR/LF around email",
                good.replace("email=owner%40zune.test", "email=%0Aowner%40zune.test%0D"),
            ),
        ];
        for (case, raw) in cases {
            assert_ne!(raw, good, "{case}: replacement did not apply");
            assert_quiet_rejection(parse_sso_callback(&raw, &realm(), &otp()), case);
        }

        // With and without a trailing slash, the realm root matches.
        for realm_param in ["https://chat.zune.test", "https://chat.zune.test/"] {
            let raw = callback(ENCRYPTED, EMAIL, "9", realm_param);
            assert!(
                parse_sso_callback(&raw, &realm(), &otp()).is_ok(),
                "{realm_param}"
            );
        }
        // A realm served under a path matches only that path.
        let sub = Url::parse("https://chat.zune.test/zulip/")?;
        for (realm_param, ok) in [
            ("https://chat.zune.test/zulip", true),
            ("https://chat.zune.test/zulip/", true),
            ("https://chat.zune.test", false),
            ("https://chat.zune.test/other", false),
        ] {
            let raw = callback(ENCRYPTED, EMAIL, "9", realm_param);
            assert_eq!(
                parse_sso_callback(&raw, &sub, &otp()).is_ok(),
                ok,
                "{realm_param}"
            );
        }
        Ok(())
    }

    #[test]
    fn callback_with_repeated_parameters_is_rejected() {
        let base = callback(ENCRYPTED, EMAIL, "9", "https://chat.zune.test");
        for extra in [
            format!("&otp_encrypted_api_key={ENCRYPTED}"),
            "&email=other%40zune.test".to_owned(),
            "&user_id=10".to_owned(),
            "&realm=https%3A%2F%2Fchat.zune.test".to_owned(),
        ] {
            let raw = format!("{base}{extra}");
            assert_quiet_rejection(parse_sso_callback(&raw, &realm(), &otp()), &extra);
        }
        // Unknown parameters are ignored.
        let raw = format!("{base}&extra=1&extra=2");
        assert!(parse_sso_callback(&raw, &realm(), &otp()).is_ok());
    }

    #[test]
    fn callback_with_bad_shape_is_rejected() {
        let good = callback(ENCRYPTED, EMAIL, "9", "https://chat.zune.test");
        let query = good.trim_start_matches("zulip://login?");
        let oversized = format!("{good}&pad={}", "x".repeat(MAX_CALLBACK_LEN));
        let cases = [
            ("fragment", format!("{good}#frag")),
            ("userinfo", format!("zulip://user:pw@login?{query}")),
            ("port", format!("zulip://login:80?{query}")),
            ("host", format!("zulip://login.evil.test?{query}")),
            ("scheme", format!("piluz://login?{query}")),
            ("path", format!("zulip://login/x?{query}")),
            ("oversized", oversized),
            ("newline", format!("{good}\n")),
            ("nul", good.replace("user_id=9", "user_id=9\0")),
            ("tab", good.replace("email=", "email=\t")),
            ("user_id zero", good.replace("user_id=9", "user_id=0")),
            ("user_id text", good.replace("user_id=9", "user_id=nine")),
            ("user_id negative", good.replace("user_id=9", "user_id=-9")),
            ("user_id empty", good.replace("user_id=9", "user_id=")),
            ("short key", good.replace(ENCRYPTED, &ENCRYPTED[..62])),
            (
                "non-hex key",
                good.replace(ENCRYPTED, &format!("zz{}", &ENCRYPTED[2..])),
            ),
            (
                "empty email",
                good.replace("email=owner%40zune.test", "email=++"),
            ),
            (
                "email control",
                good.replace("email=owner%40zune.test", "email=a%07b"),
            ),
            (
                "long email",
                good.replace(
                    "email=owner%40zune.test",
                    &format!("email={}", "a".repeat(321)),
                ),
            ),
            ("no email", good.replace("email=owner%40zune.test&", "")),
            (
                "no key",
                good.replace(&format!("otp_encrypted_api_key={ENCRYPTED}&"), ""),
            ),
        ];
        for (case, raw) in cases {
            assert_quiet_rejection(parse_sso_callback(&raw, &realm(), &otp()), case);
        }
        // Exactly 4,096 bytes is still accepted.
        let pad = MAX_CALLBACK_LEN - good.len() - "&pad=".len();
        let max = format!("{good}&pad={}", "x".repeat(pad));
        assert_eq!(max.len(), MAX_CALLBACK_LEN);
        assert!(parse_sso_callback(&max, &realm(), &otp()).is_ok());
    }
}
