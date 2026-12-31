use std::sync::Arc;
use std::sync::Weak;

use omc_core::ThreadManager;
use omc_core::config::Config;
use omc_extension_api::ExtensionRegistryBuilder;
use omc_login::AuthManager;

mod async_scorer;
mod sync_reviewer;

pub use async_scorer::install_local_skill_trust;
pub use sync_reviewer::install as install_reviewer;

/// Installs the guardian contributors into the extension registry.
pub fn install(
    registry: &mut ExtensionRegistryBuilder<Config>,
    auth_manager: Arc<AuthManager>,
    thread_manager: Weak<ThreadManager>,
) {
    async_scorer::install(registry, auth_manager, thread_manager.clone());
    install_reviewer(registry, thread_manager);
}
