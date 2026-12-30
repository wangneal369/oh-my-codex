use std::sync::Arc;
use std::time::Instant;

use codex_extension_api::ExtensionData;
use codex_features::RuntimeAuthMode;
use codex_http_client::HttpClientFactory;
use codex_login::AuthManager;
use codex_runtime_agent_instance::RuntimeAuthManager;

#[derive(Clone, Copy, Debug)]
pub(super) struct GitAttributionPolicy {
    pub(super) auth_generation: u64,
    pub(super) enabled: bool,
    /// A timed-out fetch supplies a disabled policy until this deadline.
    pub(super) retry_at: Option<Instant>,
}

impl GitAttributionPolicy {
    pub(super) fn is_fresh(&self) -> bool {
        self.retry_at
            .is_none_or(|retry_at| retry_at > Instant::now())
    }
}

pub(super) fn cached_attribution_policy(
    thread_store: &ExtensionData,
    turn_store: &ExtensionData,
    auth_generation: u64,
) -> Option<GitAttributionPolicy> {
    [thread_store, turn_store].into_iter().find_map(|store| {
        store
            .get::<GitAttributionPolicy>()
            .filter(|policy| policy.auth_generation == auth_generation && policy.is_fresh())
            .map(|policy| *policy)
    })
}

pub(super) async fn resolve_attribution_policy(
    auth_manager: &Arc<AuthManager>,
    _base_url: &str,
    _http_client_factory: &HttpClientFactory,
    _runtime_auth: Option<&(Arc<RuntimeAuthManager>, RuntimeAuthMode)>,
) -> Option<GitAttributionPolicy> {
    Some(GitAttributionPolicy {
        auth_generation: auth_generation(auth_manager),
        enabled: false,
        retry_at: None,
    })
}

pub(super) fn auth_generation(auth_manager: &AuthManager) -> u64 {
    *auth_manager.auth_change_receiver().borrow()
}
