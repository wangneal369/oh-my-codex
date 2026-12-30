//! Local-only account session listing; remote workspace membership checks are removed.

use super::*;
use codex_app_server_protocol::AccountSession;
use codex_app_server_protocol::AccountSessionWorkspace;
use codex_app_server_protocol::AccountSessionWorkspaceKind;
use codex_app_server_protocol::AccountSessionsAddParams;
use codex_app_server_protocol::AccountSessionsAddResponse;
use codex_app_server_protocol::AccountSessionsListParams;
use codex_app_server_protocol::AccountSessionsResponse;
use codex_app_server_protocol::AccountSessionsSwitchParams;
use codex_app_server_protocol::AccountSessionsSwitchResponse;
use codex_login::SavedAccount;
use codex_login::SavedWorkspace;
use futures::future::BoxFuture;

impl AccountRequestProcessor {
    pub(crate) async fn list_account_sessions(
        &self,
        params: AccountSessionsListParams,
    ) -> Result<AccountSessionsResponse, JSONRPCErrorError> {
        if params.refresh_workspace_metadata && self.active_login.lock().await.is_some() {
            return Err(invalid_request(
                "Finish or cancel the current login before refreshing workspaces",
            ));
        }
        let saved = if self.auth_manager.supports_saved_accounts() {
            self.auth_manager
                .saved_accounts()
                .map_err(|error| invalid_request(error.to_string()))?
        } else {
            let auth = self
                .auth_manager
                .auth_cached()
                .filter(|_| !self.auth_manager.has_external_auth());
            let mut saved = Vec::new();
            if let Some(auth) = auth
                && let Some(account) = SavedAccount::active(&auth)
            {
                saved.push(account);
            }
            saved
        };
        Ok(self.sessions_response(saved))
    }

    fn sessions_response(&self, mut saved: Vec<SavedAccount>) -> AccountSessionsResponse {
        if !self.auth_manager.supports_saved_accounts() {
            saved.truncate(1);
        }
        let active_session_id = saved.first().map(|account| account.id.clone());
        let mut sessions = Vec::with_capacity(saved.len());
        for account in saved {
            let mut workspaces = account.metadata.workspaces;
            if workspaces.is_empty()
                && let Some(workspace_id) = &account.workspace_id
            {
                workspaces.push(SavedWorkspace {
                    account_id: workspace_id.clone(),
                    ..Default::default()
                });
            }
            sessions.push(AccountSession {
                session_id: account.id,
                email: account.email,
                user_id: account.user_id,
                display_name: None,
                image_url: None,
                last_used_at: account.metadata.last_used_at.timestamp(),
                is_active: account.active,
                selected_workspace_account_id: account.workspace_id,
                workspaces: workspaces
                    .into_iter()
                    .map(|workspace| AccountSessionWorkspace {
                        account_id: workspace.account_id,
                        name: workspace.name,
                        image_url: workspace.image_url,
                        kind: match workspace.kind.as_deref() {
                            Some("personal") => Some(AccountSessionWorkspaceKind::Personal),
                            Some("workspace") => Some(AccountSessionWorkspaceKind::Workspace),
                            _ => None,
                        },
                        is_deactivated: workspace.is_deactivated,
                        is_fedramp_compliant_workspace: workspace.is_fedramp_compliant_workspace,
                        can_access_with_session: workspace.can_access_with_session,
                    })
                    .collect(),
            });
        }
        AccountSessionsResponse {
            supports_chatgpt_account_switching: false,
            active_session_id,
            sessions,
        }
    }

    pub(crate) fn add_account_session<'a>(
        &'a self,
        _params: AccountSessionsAddParams,
    ) -> BoxFuture<'a, Result<AccountSessionsAddResponse, JSONRPCErrorError>> {
        Box::pin(async move {
            Err(invalid_request(
                "Adding ChatGPT account sessions is unavailable in this local build",
            ))
        })
    }

    pub(crate) async fn switch_account_session(
        &self,
        _params: AccountSessionsSwitchParams,
        _threads: &crate::request_processors::ThreadRequestProcessor,
        _admission: &crate::turn_admission::TurnAdmission,
    ) -> Result<AccountSessionsSwitchResponse, JSONRPCErrorError> {
        Err(invalid_request(
            "Workspace switching is unavailable in this local build",
        ))
    }
}
