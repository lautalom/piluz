//! The [`UrlSchemeController`] seam over the OS default-handler APIs, and its Rune backend.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use rune::{AppHandle, UrlSchemeError, UrlSchemeRestoreToken, UrlSchemeStatus};
use zplatform::{PILUZ_URL_SCHEME, PlatformError, ZULIP_SSO_URL_SCHEME};

use crate::AppHost;

/// Longest wait for one OS request. macOS asks the user to confirm a claim, so this leaves
/// time to answer.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(120);

/// Which app opens a URL scheme's links now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchemeOwner {
    Nobody,
    ThisApp,
    OtherApp,
}

/// Registers `piluz://`, and claims or gives back `zulip://` when the user asks (ADR 0005).
///
/// Calls block until the OS answers, so [`AppHost`] runs them on a blocking thread of its
/// network runtime. Error text must not contain a restore token or a local path.
pub trait UrlSchemeController: Send + Sync {
    /// Makes this app the `piluz://` handler.
    fn register_piluz(&self) -> Result<(), PlatformError>;
    /// Who handles `zulip://` now. Changes nothing.
    fn zulip_status(&self) -> Result<SchemeOwner, PlatformError>;
    /// Makes this app the `zulip://` handler and returns an opaque token naming the previous
    /// one. Only called for an explicit opt-in.
    fn claim_zulip(&self) -> Result<String, PlatformError>;
    /// Gives `zulip://` back to the handler `token` names, or drops this app's registration
    /// without one. Leaves a handler that has since taken the scheme over alone.
    fn restore_zulip(&self, token: Option<&str>) -> Result<(), PlatformError>;
}

/// [`UrlSchemeController`] over Rune's [`AppHandle`].
///
/// Rune takes each request on the UI thread and answers from another one, so these methods
/// must run on a blocking thread of a Tokio runtime, never on the UI thread.
#[derive(Clone)]
pub struct RuneUrlSchemeController {
    handle: AppHandle<AppHost>,
}

impl RuneUrlSchemeController {
    pub fn new(handle: AppHandle<AppHost>) -> Self {
        Self { handle }
    }
}

impl fmt::Debug for RuneUrlSchemeController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuneUrlSchemeController")
            .finish_non_exhaustive()
    }
}

impl UrlSchemeController for RuneUrlSchemeController {
    fn register_piluz(&self) -> Result<(), PlatformError> {
        // Registering rewrites desktop files or asks the user, so skip it when it is done.
        if let Ok(status) = wait(self.handle.url_scheme_status(PILUZ_URL_SCHEME))
            && owner(&status) == SchemeOwner::ThisApp
        {
            return Ok(());
        }
        wait(self.handle.register_url_scheme(PILUZ_URL_SCHEME))
    }

    fn zulip_status(&self) -> Result<SchemeOwner, PlatformError> {
        wait(self.handle.url_scheme_status(ZULIP_SSO_URL_SCHEME)).map(|s| owner(&s))
    }

    fn claim_zulip(&self) -> Result<String, PlatformError> {
        wait(self.handle.claim_url_scheme(ZULIP_SSO_URL_SCHEME)).map(|t| t.as_str().to_owned())
    }

    fn restore_zulip(&self, token: Option<&str>) -> Result<(), PlatformError> {
        // A token that no longer parses names no handler, so the registration is just dropped.
        let token = token.and_then(|t| t.parse::<UrlSchemeRestoreToken>().ok());
        wait(
            self.handle
                .restore_url_scheme(ZULIP_SSO_URL_SCHEME, token.as_ref()),
        )
        .map(|_| ())
    }
}

fn owner(status: &UrlSchemeStatus) -> SchemeOwner {
    match &status.handler {
        None => SchemeOwner::Nobody,
        Some(h) if h.is_current_app => SchemeOwner::ThisApp,
        Some(_) => SchemeOwner::OtherApp,
    }
}

/// Blocks on a Rune request. Rune's error text can quote local paths, so only the kind of
/// failure is kept.
fn wait<T>(request: impl Future<Output = Result<T, UrlSchemeError>>) -> Result<T, PlatformError> {
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|_| PlatformError::Unavailable("URL scheme requests need the app runtime"))?;
    match runtime.block_on(async { tokio::time::timeout(REQUEST_TIMEOUT, request).await }) {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(UrlSchemeError::Unsupported(_))) => Err(PlatformError::Unavailable(
            "URL schemes cannot be registered here",
        )),
        Ok(Err(UrlSchemeError::Invalid)) => Err(PlatformError::Backend(
            "the URL scheme request was invalid".to_owned(),
        )),
        Ok(Err(UrlSchemeError::Failed(_))) => Err(PlatformError::Backend(
            "the system refused the URL scheme request".to_owned(),
        )),
        Err(_) => Err(PlatformError::Backend(
            "the system did not answer the URL scheme request".to_owned(),
        )),
    }
}
