//! Inert placeholders retained where local MCP runtime plumbing expects cache type handles.
//! Cloud connector runtime caching and ChatGPT Apps directories have been removed.

use codex_login::CodexAuth;

/// Inert key scoped to the active auth identity (no cloud connector cache backing it).
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct CodexAppsToolsCacheKey {
    chatgpt_user_id: Option<String>,
    account_id: Option<String>,
}

impl CodexAppsToolsCacheKey {
    pub fn personal(chatgpt_user_id: Option<String>, account_id: Option<String>) -> Self {
        Self {
            chatgpt_user_id,
            account_id,
        }
    }
}

/// Builds a [`CodexAppsToolsCacheKey`] for `auth`.
pub fn codex_apps_tools_cache_key(auth: Option<&CodexAuth>) -> CodexAppsToolsCacheKey {
    let _ = auth;
    CodexAppsToolsCacheKey::default()
}

/// Inert handle; cloud connector caching is disabled in lightweight local builds.
#[derive(Clone, Debug, Default)]
pub struct CodexAppsToolsCache;

impl CodexAppsToolsCache {
    pub fn new_without_cache() -> Self {
        Self
    }

    pub fn is_enabled(&self) -> bool {
        false
    }

    pub fn shares_account_snapshot(&self) -> bool {
        false
    }
}
