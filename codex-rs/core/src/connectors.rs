//! Minimal local connector metadata types retained after removing the cloud connectors crate
//! and ChatGPT cloud connector directory/runtime synchronization.

use std::collections::HashMap;
use std::sync::Arc;

use codex_config::ConfigRequirements;
use codex_config::types::ApprovalsReviewer;
use codex_exec_server::EnvironmentManager;
use codex_login::CodexAuth;
use codex_mcp::ToolInfo;
use codex_mcp::ToolPluginContext;
use codex_tools::DiscoverableTool;
use serde::Deserialize;
use serde::Serialize;

use crate::config::Config;
use crate::mcp::McpManager;
use crate::plugins::list_tool_suggest_discoverable_plugins;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppBranding {
    pub category: Option<String>,
    pub developer: Option<String>,
    pub website: Option<String>,
    pub privacy_policy: Option<String>,
    pub terms_of_service: Option<String>,
    #[serde(default)]
    pub is_discoverable_app: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppReview {
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppScreenshot {
    pub url: Option<String>,
    pub file_id: Option<String>,
    pub user_prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppMetadata {
    pub review: Option<AppReview>,
    pub categories: Option<Vec<String>>,
    pub sub_categories: Option<Vec<String>>,
    pub seo_description: Option<String>,
    pub screenshots: Option<Vec<AppScreenshot>>,
    pub developer: Option<String>,
    pub version: Option<String>,
    pub version_id: Option<String>,
    pub version_notes: Option<String>,
    pub first_party_requires_install: Option<bool>,
    pub show_in_composer_when_unlinked: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppInfo {
    pub id: String,
    pub name: String,
    pub description: Option<String>,
    pub logo_url: Option<String>,
    pub logo_url_dark: Option<String>,
    pub icon_assets: Option<HashMap<String, String>>,
    pub icon_dark_assets: Option<HashMap<String, String>>,
    pub distribution_channel: Option<String>,
    pub branding: Option<AppBranding>,
    pub app_metadata: Option<AppMetadata>,
    pub labels: Option<HashMap<String, String>>,
    pub install_url: Option<String>,
    #[serde(default)]
    pub is_accessible: bool,
    #[serde(default = "default_enabled")]
    pub is_enabled: bool,
    #[serde(default)]
    pub plugin_display_names: Vec<String>,
}

fn default_enabled() -> bool {
    true
}

#[derive(Debug, Clone)]
pub struct AccessibleConnectorsStatus {
    pub connectors: Vec<AppInfo>,
    pub codex_apps_ready: bool,
}

pub(crate) fn connector_display_label(connector: &AppInfo) -> String {
    connector.name.clone()
}

pub(crate) fn connector_mention_slug(connector: &AppInfo) -> String {
    let name = connector_display_label(connector);
    let mut normalized = String::with_capacity(name.len());
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            normalized.push(character.to_ascii_lowercase());
        } else {
            normalized.push('-');
        }
    }
    let normalized = normalized.trim_matches('-');
    if normalized.is_empty() {
        "app".to_string()
    } else {
        normalized.to_string()
    }
}

pub(crate) async fn list_tool_suggest_discoverable_tools_with_auth(
    config: &Config,
    plugins_manager: &codex_core_plugins::PluginsManager,
    auth: Option<&CodexAuth>,
    _accessible_connectors: &[AppInfo],
    loaded_plugin_app_connector_ids: &[String],
) -> anyhow::Result<Vec<DiscoverableTool>> {
    let discoverable_plugins = list_tool_suggest_discoverable_plugins(
        config,
        plugins_manager,
        auth,
        loaded_plugin_app_connector_ids,
    )
    .await?
    .into_iter()
    .map(DiscoverableTool::from);
    Ok(discoverable_plugins.collect())
}

pub fn list_cached_accessible_connectors_from_mcp_tools(
    _config: &Config,
    _auth: Option<&CodexAuth>,
) -> Option<Vec<AppInfo>> {
    Some(Vec::new())
}

pub(crate) fn refresh_accessible_connectors_cache_from_mcp_tools(
    _config: &Config,
    _auth: Option<&CodexAuth>,
    _mcp_tools: &[ToolInfo],
) {
}

pub async fn list_accessible_connectors_from_mcp_tools_with_mcp_manager(
    _config: &Config,
    _force_refetch: bool,
    _environment_manager: Arc<EnvironmentManager>,
    _mcp_manager: Arc<McpManager>,
) -> anyhow::Result<AccessibleConnectorsStatus> {
    Ok(AccessibleConnectorsStatus {
        connectors: Vec::new(),
        codex_apps_ready: true,
    })
}

pub(crate) fn accessible_connectors_from_mcp_tools(_mcp_tools: &[ToolInfo]) -> Vec<AppInfo> {
    Vec::new()
}

pub(crate) fn accessible_connector_id(_tool: &ToolInfo) -> Option<&str> {
    None
}

pub fn with_app_plugin_sources(
    mut connectors: Vec<AppInfo>,
    tool_plugin_context: &ToolPluginContext,
) -> Vec<AppInfo> {
    for connector in &mut connectors {
        connector.plugin_display_names = tool_plugin_context
            .plugin_display_names_for_connector_id(connector.id.as_str())
            .to_vec();
    }
    connectors
}

#[expect(clippy::too_many_arguments)]
pub(crate) fn mcp_approvals_reviewer_from_layers(
    _config_layer_stack: &codex_config::ConfigLayerStack,
    requirements: &ConfigRequirements,
    default_reviewer: ApprovalsReviewer,
    model: Option<&str>,
    _server_name: &str,
    _connector_id: Option<&str>,
    _link_id: Option<&str>,
    _tool: Option<(&str, Option<&str>)>,
) -> ApprovalsReviewer {
    resolve_mcp_approvals_reviewer(requirements, default_reviewer, model, || None)
}

pub(crate) fn resolve_mcp_approvals_reviewer(
    requirements: &ConfigRequirements,
    default_reviewer: ApprovalsReviewer,
    model: Option<&str>,
    configured_reviewer: impl FnOnce() -> Option<ApprovalsReviewer>,
) -> ApprovalsReviewer {
    if model.is_some_and(|model| requirements.auto_review_required_for_model(model)) {
        return ApprovalsReviewer::AutoReview;
    }

    if let Some(reviewer) = configured_reviewer()
        && requirements.approvals_reviewer.can_set(&reviewer).is_ok()
    {
        return reviewer;
    }

    if requirements
        .approvals_reviewer
        .can_set(&default_reviewer)
        .is_ok()
    {
        default_reviewer
    } else {
        requirements.approvals_reviewer.value()
    }
}
