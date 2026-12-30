//! Local-only account reading without ChatGPT workspace routing discovery.

use super::*;
use codex_config::ConfigLoadError;
use codex_core::config::ProjectLayers::FromSession;
use codex_core::config::ProjectLayers::Refreshed;
use codex_http_client::NetworkPolicyDenied;
use codex_login::WorkspaceRouting;
use codex_login::WorkspaceRoutingRequest;
use codex_login::WorkspaceRoutingResolver;
use codex_model_provider::ProviderAccount;
use codex_model_provider::ProviderAccountError;
use codex_model_provider::ProviderAccountState;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::Weak;
use tokio::sync::Semaphore;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct WorkspaceRoutingKey {
    auth_generation: u64,
    chatgpt_account_id: String,
    discovery_override: Option<String>,
    effective_chatgpt_base_url: String,
    required_chatgpt_base_url: Option<String>,
}

#[allow(dead_code)]
pub(super) type WorkspaceRoutingFetches = HashMap<WorkspaceRoutingKey, Weak<WorkspaceRoutingFetch>>;

#[allow(dead_code)]
pub(super) struct WorkspaceRoutingFetch {
    #[allow(dead_code)]
    discovery: Semaphore,
    #[allow(dead_code)]
    routing: Mutex<Option<CachedWorkspaceRouting>>,
}

#[derive(Clone)]
pub(super) struct CachedWorkspaceRouting {
    #[allow(dead_code)]
    key: WorkspaceRoutingKey,
    #[allow(dead_code)]
    routing: WorkspaceRouting,
    #[allow(dead_code)]
    name: Option<String>,
}

pub(super) struct AccountRead {
    account_state: ProviderAccountState,
    user_id: Option<String>,
    #[allow(dead_code)]
    pub(super) workspace_routing: Option<WorkspaceRouting>,
    workspace_name: Option<String>,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum AccountReadError {
    #[error(transparent)]
    InvalidAccount(#[from] ProviderAccountError),
    #[error(transparent)]
    Routing(#[from] WorkspaceRoutingError),
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub(super) enum WorkspaceRoutingError {
    #[error("failed to load workspace requirements: {0}")]
    RequirementsLoad(String),
}

fn workspace_config_load_reason(error: &io::Error) -> String {
    let mut current = error
        .get_ref()
        .map(|source| source as &(dyn std::error::Error + 'static));
    while let Some(source) = current {
        if let Some(config) = source.downcast_ref::<ConfigLoadError>() {
            let config = config.config_error();
            let start = config.range.start;
            if !config.path.is_absolute() {
                return format!(
                    "invalid non-file configuration at line {}, column {}",
                    start.line, start.column
                );
            }
            return format!(
                "invalid configuration at {}:{}:{}",
                config.path.display(),
                start.line,
                start.column
            );
        }
        if let Some(policy) = source.downcast_ref::<NetworkPolicyDenied>() {
            return policy.to_string();
        }
        current = source.source();
    }
    match error.raw_os_error() {
        Some(code) => io::Error::from_raw_os_error(code).to_string(),
        None => error.kind().to_string(),
    }
}

impl WorkspaceRoutingResolver for AccountRequestProcessor {
    fn resolve(
        &self,
        _request: WorkspaceRoutingRequest,
    ) -> Pin<Box<dyn Future<Output = io::Result<Option<WorkspaceRouting>>> + Send + '_>> {
        Box::pin(async move { Ok(None) })
    }
}

impl AccountRequestProcessor {
    pub(super) async fn read_account_for_background_workspace_routing(
        &self,
    ) -> Result<Option<AccountRead>, AccountReadError> {
        Ok(None)
    }

    pub(crate) fn notify_workspace_routing_to_connection(&self, _connection_id: ConnectionId) {}

    pub(crate) async fn get_account(
        &self,
        params: GetAccountParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        self.refresh_token_if_requested(params.refresh_token).await;
        let read = self
            .read_account(/*request*/ None)
            .await
            .map_err(|error| match error {
                AccountReadError::InvalidAccount(error) => invalid_request(error.to_string()),
                AccountReadError::Routing(error) => internal_error(error.to_string()),
            })?;
        let mut account = read.account_state.account.map(Account::from);
        if let Some(Account::Chatgpt { workspace_name, .. }) = &mut account {
            *workspace_name = read.workspace_name;
        }
        Ok(Some(
            GetAccountResponse {
                account,
                user_id: read.user_id,
                requires_openai_auth: read.account_state.requires_openai_auth,
                workspace_routing: None,
            }
            .into(),
        ))
    }

    pub(super) async fn read_account(
        &self,
        request: Option<&WorkspaceRoutingRequest>,
    ) -> Result<AccountRead, AccountReadError> {
        let session = request.and_then(|request| request.session.as_ref());
        let load_config = |layers| {
            self.config_manager
                .load_workspace_routing_config(session.map(Arc::as_ref), layers)
        };
        let result = if session.is_some()
            && let Ok(config) = load_config(FromSession).await
        {
            Ok(Arc::new(config.workspace_routing_session()))
        } else {
            load_config(Refreshed)
                .await
                .map(|config| Arc::new(config.workspace_routing_session()))
        };
        let config = match result {
            Ok(config) => config,
            Err(_)
                if !self
                    .auth_manager
                    .auth_cached()
                    .as_ref()
                    .is_some_and(CodexAuth::is_chatgpt_auth) =>
            {
                Arc::new(self.config.workspace_routing_session())
            }
            Err(error) => {
                return Err(WorkspaceRoutingError::RequirementsLoad(
                    workspace_config_load_reason(&error),
                )
                .into());
            }
        };
        let auth = self.auth_manager.auth_cached();
        let provider = create_model_provider(
            config.model_provider.clone(),
            Some(self.auth_manager.clone()),
        );
        let account_state = provider
            .account_state()
            .map_err(AccountReadError::InvalidAccount)?;
        let user_id = auth
            .as_ref()
            .filter(|_| {
                matches!(
                    &account_state.account,
                    Some(ProviderAccount::Chatgpt { .. })
                )
            })
            .and_then(CodexAuth::get_chatgpt_user_id);
        Ok(AccountRead {
            account_state,
            user_id,
            workspace_routing: None,
            workspace_name: None,
        })
    }
}
