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
    /// when there is no token or the system rejects it. Leaves a handler that has since taken
    /// the scheme over alone.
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
        let restore = |token: Option<&UrlSchemeRestoreToken>| {
            wait_raw(self.handle.restore_url_scheme(ZULIP_SSO_URL_SCHEME, token))
        };
        let mut result = restore(token.as_ref());
        // The token can come from another platform or name a handler the system refuses. The
        // user still gets to drop this app's registration.
        if token.is_some()
            && let Ok(Err(UrlSchemeError::Invalid | UrlSchemeError::Failed(_))) = result
        {
            tracing::info!("the zulip:// restore token was rejected; dropping the registration");
            result = restore(None);
        }
        flatten(result).map(|_| ())
    }
}

fn owner(status: &UrlSchemeStatus) -> SchemeOwner {
    match &status.handler {
        None => SchemeOwner::Nobody,
        Some(h) if h.is_current_app => SchemeOwner::ThisApp,
        Some(_) => SchemeOwner::OtherApp,
    }
}

/// Rune's answer to a request, or why there was none.
type Answer<T> = Result<Result<T, UrlSchemeError>, PlatformError>;

/// Blocks on a Rune request.
fn wait<T>(request: impl Future<Output = Result<T, UrlSchemeError>>) -> Result<T, PlatformError> {
    flatten(wait_raw(request))
}

/// Blocks on a Rune request and keeps Rune's own error. Do not log it: see [`flatten`].
fn wait_raw<T>(request: impl Future<Output = Result<T, UrlSchemeError>>) -> Answer<T> {
    let runtime = tokio::runtime::Handle::try_current()
        .map_err(|_| PlatformError::Unavailable("URL scheme requests need the app runtime"))?;
    runtime
        .block_on(async { tokio::time::timeout(REQUEST_TIMEOUT, request).await })
        .map_err(|_| {
            PlatformError::Backend("the system did not answer the URL scheme request".to_owned())
        })
}

/// Rune's error text can quote local paths, so only the kind of failure is kept.
fn flatten<T>(answer: Answer<T>) -> Result<T, PlatformError> {
    answer?.map_err(|err| match err {
        UrlSchemeError::Unsupported(_) => {
            PlatformError::Unavailable("URL schemes cannot be registered here")
        }
        UrlSchemeError::Invalid => {
            PlatformError::Backend("the URL scheme request was invalid".to_owned())
        }
        UrlSchemeError::Failed(_) => {
            PlatformError::Backend("the system refused the URL scheme request".to_owned())
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Instant;

    use rune::{App, AppSpec, Env, Runtime};
    use zplatform::MemorySecretStore;

    use super::*;

    /// Runs `call` on a blocking thread, as [`AppHost`] does, while `ui` answers its requests
    /// from Rune's in-memory handler table.
    fn answered<T: Send + 'static>(
        ui: &mut Runtime<AppHost>,
        network: &tokio::runtime::Runtime,
        call: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, Box<dyn std::error::Error>> {
        let task = network.spawn_blocking(call);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !task.is_finished() {
            if Instant::now() > deadline {
                return Err("the request was never answered".into());
            }
            ui.frame(1.0 / 60.0);
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(network.block_on(task)?)
    }

    #[test]
    fn a_rejected_token_still_drops_the_registration() -> Result<(), Box<dyn std::error::Error>> {
        let network = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let data = tempfile::tempdir()?;
        let dir = data.path().to_path_buf();
        let size = (400.0, 300.0);
        let app = App::new(AppSpec::new(
            "Piluz",
            size,
            AppHost::new_from_env,
            crate::view,
        ));
        let controller = RuneUrlSchemeController::new(app.handle());
        let mut ui = app
            .init(move || AppHost::new_offline(dir, Arc::new(MemorySecretStore::new())))
            .headless_runtime(size, Env::default());

        // Tokens Rune parses but refuses here: two from other platforms than the headless
        // one, and one for another scheme.
        for (token, requests) in [
            ("rune-url-scheme-restore:v1:macos:zulip:none", 2),
            ("rune-url-scheme-restore:v1:windows:zulip:absent", 2),
            ("rune-url-scheme-restore:v1:headless:other:none", 2),
            // Does not parse, so the first request already goes without a token.
            ("not-a-token", 1),
        ] {
            let c = controller.clone();
            let good = answered(&mut ui, &network, move || c.claim_zulip())??;
            let c = controller.clone();
            let owner = answered(&mut ui, &network, move || c.zulip_status())??;
            assert_eq!(owner, SchemeOwner::ThisApp, "{token}");
            assert!(ui.take_url_scheme_restore_requests().is_empty());

            let c = controller.clone();
            answered(&mut ui, &network, move || c.restore_zulip(Some(token)))??;
            assert_eq!(
                ui.take_url_scheme_restore_requests().len(),
                requests,
                "{token}"
            );
            let c = controller.clone();
            let owner = answered(&mut ui, &network, move || c.zulip_status())??;
            assert_eq!(owner, SchemeOwner::Nobody, "{token}");

            // A token the system accepts is used once, without the fallback.
            let c = controller.clone();
            answered(&mut ui, &network, move || c.claim_zulip())??;
            let c = controller.clone();
            answered(&mut ui, &network, move || c.restore_zulip(Some(&good)))??;
            assert_eq!(ui.take_url_scheme_restore_requests().len(), 1);
        }
        Ok(())
    }

    #[test]
    fn register_piluz_is_idempotent_and_flatten_strips_raw_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        let network = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let data = tempfile::tempdir()?;
        let dir = data.path().to_path_buf();
        let size = (400.0, 300.0);
        let app = App::new(AppSpec::new(
            "Piluz",
            size,
            AppHost::new_from_env,
            crate::view,
        ));
        let controller = RuneUrlSchemeController::new(app.handle());
        let mut ui = app
            .init(move || AppHost::new_offline(dir, Arc::new(MemorySecretStore::new())))
            .headless_runtime(size, Env::default());

        let c = controller.clone();
        answered(&mut ui, &network, move || c.register_piluz())??;
        assert_eq!(ui.take_url_scheme_restore_requests().len(), 0);
        let c = controller.clone();
        answered(&mut ui, &network, move || c.register_piluz())??;
        assert_eq!(ui.take_url_scheme_restore_requests().len(), 0);

        let failed = flatten::<()>(Ok(Err(UrlSchemeError::Failed(
            "/home/alice/secret.desktop".to_owned(),
        ))));
        let unsupported = flatten::<()>(Ok(Err(UrlSchemeError::Unsupported(
            "/secret/path".to_owned(),
        ))));
        let failed_msg = failed.err().map(|e| e.to_string()).unwrap_or_default();
        let unsupported_msg = unsupported.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(!failed_msg.contains("alice") && !failed_msg.contains("secret"));
        assert!(!unsupported_msg.contains("secret"));
        Ok(())
    }
}
