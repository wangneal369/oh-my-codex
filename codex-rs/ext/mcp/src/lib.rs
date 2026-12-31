use omc_core::config::Config;
use omc_extension_api::ExtensionRegistryBuilder;

mod catalog_observability;
mod plugin;
mod plugin_contributor;
mod plugin_contributor_state;
mod plugin_providers;
mod stream_manager;

pub use omc_core_plugins::PluginListQuery;
pub use omc_core_plugins::PluginProvider;
pub use omc_core_plugins::PluginProviderError;
pub use omc_core_plugins::PluginProviderFuture;
pub use omc_core_plugins::PluginProviderResult;
pub use plugin_contributor::install_plugin_providers;
pub use plugin_contributor::install_plugins;
pub use plugin_contributor_state::PluginsThreadState;
pub use plugin_providers::PluginProviders;
pub use stream_manager::McpEventStreamManager;
pub use stream_manager::McpEventStreamUpdate;

pub fn install(_builder: &mut ExtensionRegistryBuilder<Config>) {}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
