use codex_core::config::Config;
use codex_model_provider::ProviderAuthContext;

/// Local Memories startup is not gated by remote ChatGPT backend rate limits.
pub(crate) async fn rate_limits_ok(_auth_context: &ProviderAuthContext, _config: &Config) -> bool {
    true
}
