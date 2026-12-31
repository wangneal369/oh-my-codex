//! Captures admitted executor hooks from this step's discovery and MCP policy.

use omc_core_plugins::executor_plugin_hook_sources;
use omc_core_plugins::executor_plugin_hook_sources_v2;
use omc_exec_server::ExecutorCapabilityDiscoverySnapshot;
use omc_exec_server::ExecutorCapabilityDiscoveryV2Snapshot;
use omc_extension_api::SelectedPluginSnapshot;
use omc_mcp::CODEX_APPS_MCP_SERVER_NAME;
use omc_mcp::McpBinding;
use omc_plugin::ExecutorPluginHookSource;

pub(crate) fn prepare_executor_hook_sources(
    mcp: &McpBinding,
    selected_plugins: &SelectedPluginSnapshot,
    discovery: Option<&ExecutorCapabilityDiscoverySnapshot>,
    discovery_v2: Option<&[ExecutorCapabilityDiscoveryV2Snapshot]>,
) -> Vec<ExecutorPluginHookSource> {
    let config = mcp.config();
    let lookup_enabled_tool = |server: &str, tool: &str| {
        let key = config.mcp_server_catalog.resolve_server_name(server)?;
        mcp.tool_info(key, tool).filter(|_tool_info| {
            server != CODEX_APPS_MCP_SERVER_NAME
        })
    };
    let sources = if let Some(snapshots) = discovery_v2 {
        executor_plugin_hook_sources_v2(snapshots, &config.plugins, lookup_enabled_tool)
            .into_iter()
            .filter(|source| {
                let root_id = format!("{}:{}", source.environment_id, source.plugin_id.as_key());
                selected_plugins
                    .plugins
                    .iter()
                    .any(|plugin| plugin.selected_root_id.as_deref() == Some(root_id.as_str()))
            })
            .collect()
    } else if let Some(snapshot) = discovery {
        executor_plugin_hook_sources(snapshot, &config.plugins, lookup_enabled_tool)
    } else {
        Vec::new()
    };
    sources
        .into_iter()
        .filter(|source| {
            !selected_plugins
                .disabled_plugin_ids
                .contains(&source.plugin_id.as_key())
        })
        .collect()
}
