use std::sync::Arc;

use omc_analytics::AnalyticsEventsClient;
use omc_core::config::Config;
use omc_login::AuthManager;
use omc_runtime_agent_instance::RuntimeAuthSlot;

pub(crate) fn analytics_events_client_from_config(
    _auth_manager: Arc<AuthManager>,
    _config: &Config,
    _runtime_auth_slot: Option<RuntimeAuthSlot>,
) -> AnalyticsEventsClient {
    AnalyticsEventsClient::disabled()
}
