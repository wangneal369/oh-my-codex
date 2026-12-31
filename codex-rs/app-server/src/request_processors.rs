use crate::bespoke_event_handling::apply_bespoke_event_handling;
use crate::command_exec::CommandExecManager;
use crate::command_exec::StartCommandExecParams;
use crate::config_manager::ConfigManager;
use crate::error_code::INPUT_TOO_LARGE_ERROR_CODE;
use crate::error_code::invalid_params;
use crate::models::supported_models;
use crate::outgoing_message::ConnectionId;
use crate::outgoing_message::ConnectionRequestId;
use crate::outgoing_message::OutgoingMessageSender;
use crate::outgoing_message::RequestContext;
use crate::outgoing_message::ThreadScopedOutgoingMessageSender;
use crate::skills_watcher::SkillsWatcher;
use crate::thread_status::ThreadWatchManager;
use crate::thread_status::resolve_thread_status;
use chrono::Duration as ChronoDuration;
use chrono::SecondsFormat;
use omc_analytics::AnalyticsEventsClient;
use omc_analytics::AnalyticsJsonRpcError;
use omc_analytics::InputError;
use omc_analytics::TurnSteerRequestError;
use omc_app_server_protocol::Account;
use omc_app_server_protocol::AccountLoginCompletedNotification;
use omc_app_server_protocol::AccountUpdatedNotification;
use omc_app_server_protocol::AdditionalContextEntry;
use omc_app_server_protocol::AdditionalContextKind;
use omc_app_server_protocol::AppSummary;
use omc_app_server_protocol::AppTemplateSummary;
use omc_app_server_protocol::AppTemplateUnavailableReason;
use omc_app_server_protocol::AppsInstalledParams;
use omc_app_server_protocol::AppsInstalledResponse;
use omc_app_server_protocol::AppsListParams;
use omc_app_server_protocol::AppsListResponse;
use omc_app_server_protocol::AppsReadParams;
use omc_app_server_protocol::AppsReadResponse;
use omc_app_server_protocol::AskForApproval;
use omc_app_server_protocol::AuthMode;
use omc_app_server_protocol::CancelLoginAccountParams;
use omc_app_server_protocol::CancelLoginAccountResponse;
use omc_app_server_protocol::CancelLoginAccountStatus;
use omc_app_server_protocol::ClientInfo;
use omc_app_server_protocol::ClientRequest;
use omc_app_server_protocol::ClientResponsePayload;
use omc_app_server_protocol::CodexErrorInfo;
use omc_app_server_protocol::CollaborationModeListParams;
use omc_app_server_protocol::CollaborationModeListResponse;
use omc_app_server_protocol::CommandExecParams;
use omc_app_server_protocol::CommandExecResizeParams;
use omc_app_server_protocol::CommandExecTerminateParams;
use omc_app_server_protocol::CommandExecWriteParams;
use omc_app_server_protocol::ConfigWarningNotification;
use omc_app_server_protocol::ConsumeAccountRateLimitResetCreditParams;
use omc_app_server_protocol::ConversationGitInfo;
use omc_app_server_protocol::ConversationSummary;
use omc_app_server_protocol::DeprecationNoticeNotification;
use omc_app_server_protocol::DynamicToolFunctionSpec;
use omc_app_server_protocol::DynamicToolNamespaceTool;
use omc_app_server_protocol::DynamicToolSpec;
use omc_app_server_protocol::EnvironmentAddParams;
use omc_app_server_protocol::EnvironmentAddResponse;
use omc_app_server_protocol::EnvironmentInfoParams;
use omc_app_server_protocol::EnvironmentInfoResponse;
use omc_app_server_protocol::EnvironmentShellInfo;
use omc_app_server_protocol::EnvironmentStatusKind;
use omc_app_server_protocol::EnvironmentStatusParams;
use omc_app_server_protocol::EnvironmentStatusResponse;
use omc_app_server_protocol::ExperimentalFeature as ApiExperimentalFeature;
use omc_app_server_protocol::ExperimentalFeatureListParams;
use omc_app_server_protocol::ExperimentalFeatureListResponse;
use omc_app_server_protocol::ExperimentalFeatureStage as ApiExperimentalFeatureStage;
use omc_app_server_protocol::FeedbackUploadParams;
use omc_app_server_protocol::GetAccountParams;
use omc_app_server_protocol::GetAccountRateLimitsResponse;
use omc_app_server_protocol::GetAccountResponse;
use omc_app_server_protocol::GetAccountTokenUsageParams;
use omc_app_server_protocol::GetAccountTokenUsageResponse;
use omc_app_server_protocol::GetAuthStatusParams;
use omc_app_server_protocol::GetAuthStatusResponse;
use omc_app_server_protocol::GetConversationSummaryParams;
use omc_app_server_protocol::GetConversationSummaryResponse;
use omc_app_server_protocol::GetWorkspaceMessagesResponse;
use omc_app_server_protocol::GitDiffToRemoteParams;
use omc_app_server_protocol::GitDiffToRemoteResponse;
use omc_app_server_protocol::GitInfo as ApiGitInfo;
use omc_app_server_protocol::HookHandlerMetadata;
use omc_app_server_protocol::HookMetadata;
use omc_app_server_protocol::HooksListParams;
use omc_app_server_protocol::HooksListResponse;
use omc_app_server_protocol::InitializeParams;
use omc_app_server_protocol::InitializeResponse;
use omc_app_server_protocol::JSONRPCErrorError;
use omc_app_server_protocol::ListMcpServerStatusParams;
use omc_app_server_protocol::ListMcpServerStatusResponse;
use omc_app_server_protocol::LoginAccountParams;
use omc_app_server_protocol::LoginAccountResponse;
use omc_app_server_protocol::LoginApiKeyParams;
use omc_app_server_protocol::LoginAppBrand;
use omc_app_server_protocol::LogoutAccountResponse;
use omc_app_server_protocol::MarketplaceAddParams;
use omc_app_server_protocol::MarketplaceAddResponse;
use omc_app_server_protocol::MarketplaceInterface;
use omc_app_server_protocol::MarketplaceRemoveParams;
use omc_app_server_protocol::MarketplaceRemoveResponse;
use omc_app_server_protocol::MarketplaceUpgradeErrorInfo;
use omc_app_server_protocol::MarketplaceUpgradeParams;
use omc_app_server_protocol::MarketplaceUpgradeResponse;
use omc_app_server_protocol::McpResourceReadParams;
use omc_app_server_protocol::McpResourceReadResponse;
use omc_app_server_protocol::McpServerOauthClientRegistration;
use omc_app_server_protocol::McpServerOauthLoginCompletedNotification;
use omc_app_server_protocol::McpServerOauthLoginParams;
use omc_app_server_protocol::McpServerOauthLoginResponse;
use omc_app_server_protocol::McpServerRefreshResponse;
use omc_app_server_protocol::McpServerStatus;
use omc_app_server_protocol::McpServerStatusDetail;
use omc_app_server_protocol::McpServerToolCallParams;
use omc_app_server_protocol::McpServerToolCallResponse;
use omc_app_server_protocol::MemoryResetResponse;
use omc_app_server_protocol::MockExperimentalMethodParams;
use omc_app_server_protocol::MockExperimentalMethodResponse;
use omc_app_server_protocol::ModelListParams;
use omc_app_server_protocol::ModelListResponse;
use omc_app_server_protocol::PermissionProfileListParams;
use omc_app_server_protocol::PermissionProfileListResponse;
use omc_app_server_protocol::PermissionProfileSummary;
use omc_app_server_protocol::PluginDetail;
use omc_app_server_protocol::PluginInstallParams;
use omc_app_server_protocol::PluginInstallResponse;
use omc_app_server_protocol::PluginInstalledParams;
use omc_app_server_protocol::PluginInstalledResponse;
use omc_app_server_protocol::PluginInterface;
use omc_app_server_protocol::PluginListMarketplaceKind;
use omc_app_server_protocol::PluginListParams;
use omc_app_server_protocol::PluginListResponse;
use omc_app_server_protocol::PluginMarketplaceEntry;
use omc_app_server_protocol::PluginReadParams;
use omc_app_server_protocol::PluginReadResponse;
use omc_app_server_protocol::PluginShareCheckoutParams;
use omc_app_server_protocol::PluginShareCheckoutResponse;
use omc_app_server_protocol::PluginShareContext;
use omc_app_server_protocol::PluginShareDeleteParams;
use omc_app_server_protocol::PluginShareDeleteResponse;
use omc_app_server_protocol::PluginShareDiscoverability;
use omc_app_server_protocol::PluginShareListItem;
use omc_app_server_protocol::PluginShareListParams;
use omc_app_server_protocol::PluginShareListResponse;
use omc_app_server_protocol::PluginSharePrincipal;
use omc_app_server_protocol::PluginSharePrincipalType;
use omc_app_server_protocol::PluginShareSaveParams;
use omc_app_server_protocol::PluginShareSaveResponse;
use omc_app_server_protocol::PluginShareTarget;
use omc_app_server_protocol::PluginShareUpdateDiscoverability;
use omc_app_server_protocol::PluginShareUpdateTargetsParams;
use omc_app_server_protocol::PluginShareUpdateTargetsResponse;
use omc_app_server_protocol::PluginSkillReadParams;
use omc_app_server_protocol::PluginSkillReadResponse;
use omc_app_server_protocol::PluginSource;
use omc_app_server_protocol::PluginSummary;
use omc_app_server_protocol::PluginUninstallParams;
use omc_app_server_protocol::PluginUninstallResponse;
use omc_app_server_protocol::RequestId;
use omc_app_server_protocol::ReviewStartParams;
use omc_app_server_protocol::ReviewStartResponse;
use omc_app_server_protocol::ReviewTarget as ApiReviewTarget;
use omc_app_server_protocol::SandboxMode;
use omc_app_server_protocol::SendAddCreditsNudgeEmailParams;
use omc_app_server_protocol::SendAddCreditsNudgeEmailResponse;
use omc_app_server_protocol::ServerNotification;
use omc_app_server_protocol::SkillSummary;
use omc_app_server_protocol::SkillsConfigWriteParams;
use omc_app_server_protocol::SkillsConfigWriteResponse;
use omc_app_server_protocol::SkillsExtraRootsSetParams;
use omc_app_server_protocol::SkillsExtraRootsSetResponse;
use omc_app_server_protocol::SkillsListParams;
use omc_app_server_protocol::SkillsListResponse;
use omc_app_server_protocol::SortDirection;
use omc_app_server_protocol::Thread;
use omc_app_server_protocol::ThreadApproveGuardianDeniedActionParams;
use omc_app_server_protocol::ThreadApproveGuardianDeniedActionResponse;
use omc_app_server_protocol::ThreadArchiveParams;
use omc_app_server_protocol::ThreadArchiveResponse;
use omc_app_server_protocol::ThreadArchivedNotification;
use omc_app_server_protocol::ThreadBackgroundTerminal;
use omc_app_server_protocol::ThreadBackgroundTerminalsCleanParams;
use omc_app_server_protocol::ThreadBackgroundTerminalsCleanResponse;
use omc_app_server_protocol::ThreadBackgroundTerminalsListParams;
use omc_app_server_protocol::ThreadBackgroundTerminalsListResponse;
use omc_app_server_protocol::ThreadBackgroundTerminalsTerminateParams;
use omc_app_server_protocol::ThreadBackgroundTerminalsTerminateResponse;
use omc_app_server_protocol::ThreadClosedNotification;
use omc_app_server_protocol::ThreadCompactStartParams;
use omc_app_server_protocol::ThreadCompactStartResponse;
use omc_app_server_protocol::ThreadDecrementElicitationParams;
use omc_app_server_protocol::ThreadDecrementElicitationResponse;
use omc_app_server_protocol::ThreadDeleteParams;
use omc_app_server_protocol::ThreadDeleteResponse;
use omc_app_server_protocol::ThreadDeletedNotification;
use omc_app_server_protocol::ThreadEnvironment;
use omc_app_server_protocol::ThreadForkParams;
use omc_app_server_protocol::ThreadForkResponse;
use omc_app_server_protocol::ThreadGoal;
use omc_app_server_protocol::ThreadGoalClearParams;
use omc_app_server_protocol::ThreadGoalClearResponse;
use omc_app_server_protocol::ThreadGoalClearedNotification;
use omc_app_server_protocol::ThreadGoalGetParams;
use omc_app_server_protocol::ThreadGoalGetResponse;
use omc_app_server_protocol::ThreadGoalSetParams;
use omc_app_server_protocol::ThreadGoalSetResponse;
use omc_app_server_protocol::ThreadGoalStatus;
use omc_app_server_protocol::ThreadGoalUpdatedNotification;
use omc_app_server_protocol::ThreadHistoryBuilder;
use omc_app_server_protocol::ThreadIncrementElicitationParams;
use omc_app_server_protocol::ThreadIncrementElicitationResponse;
use omc_app_server_protocol::ThreadInjectItemsParams;
use omc_app_server_protocol::ThreadInjectItemsResponse;
use omc_app_server_protocol::ThreadItemEntry;
use omc_app_server_protocol::ThreadItemPayload;
use omc_app_server_protocol::ThreadItemsListParams;
use omc_app_server_protocol::ThreadItemsListResponse;
use omc_app_server_protocol::ThreadItemsReadParams;
use omc_app_server_protocol::ThreadItemsReadResponse;
use omc_app_server_protocol::ThreadListCwdFilter;
use omc_app_server_protocol::ThreadListParams;
use omc_app_server_protocol::ThreadListResponse;
use omc_app_server_protocol::ThreadLoadedListParams;
use omc_app_server_protocol::ThreadLoadedListResponse;
use omc_app_server_protocol::ThreadMemoryModeSetParams;
use omc_app_server_protocol::ThreadMemoryModeSetResponse;
use omc_app_server_protocol::ThreadMetadataGitInfoUpdateParams;
use omc_app_server_protocol::ThreadMetadataUpdateParams;
use omc_app_server_protocol::ThreadMetadataUpdateResponse;
use omc_app_server_protocol::ThreadNameUpdatedNotification;
use omc_app_server_protocol::ThreadProjectUpdatedNotification;
use omc_app_server_protocol::ThreadReadParams;
use omc_app_server_protocol::ThreadReadResponse;
use omc_app_server_protocol::ThreadRealtimeAppendAudioParams;
use omc_app_server_protocol::ThreadRealtimeAppendAudioResponse;
use omc_app_server_protocol::ThreadRealtimeAppendSpeechParams;
use omc_app_server_protocol::ThreadRealtimeAppendSpeechResponse;
use omc_app_server_protocol::ThreadRealtimeAppendTextParams;
use omc_app_server_protocol::ThreadRealtimeAppendTextResponse;
use omc_app_server_protocol::ThreadRealtimeListVoicesResponse;
use omc_app_server_protocol::ThreadRealtimeStartParams;
use omc_app_server_protocol::ThreadRealtimeStartResponse;
use omc_app_server_protocol::ThreadRealtimeStartTransport;
use omc_app_server_protocol::ThreadRealtimeStopParams;
use omc_app_server_protocol::ThreadRealtimeStopResponse;
use omc_app_server_protocol::ThreadResumeInitialTurnsPageParams;
use omc_app_server_protocol::ThreadResumeParams;
use omc_app_server_protocol::ThreadResumeResponse;
use omc_app_server_protocol::ThreadSearchOccurrence;
use omc_app_server_protocol::ThreadSearchOccurrencesParams;
use omc_app_server_protocol::ThreadSearchOccurrencesResponse;
use omc_app_server_protocol::ThreadSearchParams;
use omc_app_server_protocol::ThreadSearchResponse;
use omc_app_server_protocol::ThreadSearchResult;
use omc_app_server_protocol::ThreadSearchSortKey;
use omc_app_server_protocol::ThreadSearchTextRange;
use omc_app_server_protocol::ThreadSetNameParams;
use omc_app_server_protocol::ThreadSetNameResponse;
use omc_app_server_protocol::ThreadSettings;
use omc_app_server_protocol::ThreadSettingsUpdateParams;
use omc_app_server_protocol::ThreadSettingsUpdateResponse;
use omc_app_server_protocol::ThreadShellCommandParams;
use omc_app_server_protocol::ThreadShellCommandResponse;
use omc_app_server_protocol::ThreadSortKey;
use omc_app_server_protocol::ThreadSourceKind;
use omc_app_server_protocol::ThreadStartParams;
use omc_app_server_protocol::ThreadStartResponse;
use omc_app_server_protocol::ThreadStartedNotification;
use omc_app_server_protocol::ThreadStatus;
use omc_app_server_protocol::ThreadTimelineListParams;
use omc_app_server_protocol::ThreadTimelineListResponse;
use omc_app_server_protocol::ThreadTurnsListParams;
use omc_app_server_protocol::ThreadTurnsListResponse;
use omc_app_server_protocol::ThreadUnarchiveParams;
use omc_app_server_protocol::ThreadUnarchiveResponse;
use omc_app_server_protocol::ThreadUnarchivedNotification;
use omc_app_server_protocol::ThreadUnsubscribeParams;
use omc_app_server_protocol::ThreadUnsubscribeResponse;
use omc_app_server_protocol::ThreadUnsubscribeStatus;
use omc_app_server_protocol::Turn;
use omc_app_server_protocol::TurnEnvironmentParams;
use omc_app_server_protocol::TurnError;
use omc_app_server_protocol::TurnInterruptParams;
use omc_app_server_protocol::TurnInterruptResponse;
use omc_app_server_protocol::TurnItemsView;
use omc_app_server_protocol::TurnSettingsUpdateParams;
use omc_app_server_protocol::TurnSettingsUpdateResponse;
use omc_app_server_protocol::TurnSettingsUpdateStatus;
use omc_app_server_protocol::TurnStartParams;
use omc_app_server_protocol::TurnStartResponse;
use omc_app_server_protocol::TurnStatus;
use omc_app_server_protocol::TurnSteerParams;
use omc_app_server_protocol::TurnSteerResponse;
use omc_app_server_protocol::UserInput as V2UserInput;
use omc_app_server_protocol::WindowsSandboxReadiness;
use omc_app_server_protocol::WindowsSandboxReadinessResponse;
use omc_app_server_protocol::WindowsSandboxSetupCompletedNotification;
use omc_app_server_protocol::WindowsSandboxSetupMode;
use omc_app_server_protocol::WindowsSandboxSetupStartParams;
use omc_app_server_protocol::WindowsSandboxSetupStartResponse;
use omc_arg0::Arg0DispatchPaths;
use omc_config::CloudConfigBundleLoadError;
use omc_config::CloudConfigBundleLoadErrorCode;
use omc_config::ConfigLayerStack;
use omc_config::loader::project_trust_key;
use omc_config::types::McpServerTransportConfig;
use omc_core::CodexThread;
use omc_core::ForkSnapshot;
use omc_core::NewThread;
use omc_core::NotSubmittedReason;
#[cfg(test)]
use omc_core::SessionMeta;
use omc_core::StartThreadOptions;
use omc_core::SteerSubmission;
use omc_core::ThreadConfigSnapshot;
use omc_core::ThreadManager;
use omc_core::ThreadSettingsUpdate;
use omc_core::TurnInput;
use omc_core::TurnInputRequest;
use omc_core::TurnInputSubmission;
use omc_core::TurnStartOptions;
use omc_core::config::Config;
use omc_core::config::ConfigOverrides;
use omc_core::config::NetworkProxyAuditMetadata;
use omc_core::config::edit::ConfigEdit;
use omc_core::config::edit::ConfigEditsBuilder;
use omc_core::exec::ExecCapturePolicy;
use omc_core::exec::ExecExpiration;
use omc_core::exec::ExecParams;
use omc_core::exec_env::create_env;
use omc_core::path_utils;
use omc_core::sandboxing::SandboxPermissions;
use omc_core::truncate_rollout_after_turn_id;
use omc_core::truncate_rollout_before_turn_id;
use omc_core::validate_environment_ids_and_cwds;
use omc_core::windows_sandbox::WindowsSandboxLevelExt;
use omc_core::windows_sandbox::WindowsSandboxSetupMode as CoreWindowsSandboxSetupMode;
use omc_core::windows_sandbox::WindowsSandboxSetupRequest;
use omc_core::windows_sandbox::sandbox_setup_is_complete;
use omc_core_plugins::PluginInstallError as CorePluginInstallError;
use omc_core_plugins::PluginInstallRequest;
use omc_core_plugins::PluginReadRequest;
use omc_core_plugins::PluginUninstallError as CorePluginUninstallError;
use omc_core_plugins::PluginsManager;
use omc_core_plugins::loader::load_plugin_apps;
use omc_core_plugins::manifest::PluginManifestInterface;
use omc_core_plugins::marketplace::MarketplaceError;
use omc_core_plugins::marketplace::MarketplacePluginSource;
use omc_core_plugins::marketplace_add::MarketplaceAddError;
use omc_core_plugins::marketplace_add::MarketplaceAddRequest;
use omc_core_plugins::marketplace_add::add_marketplace as add_marketplace_to_codex_home;
use omc_core_plugins::marketplace_remove::MarketplaceRemoveError;
use omc_core_plugins::marketplace_remove::MarketplaceRemoveRequest as CoreMarketplaceRemoveRequest;
use omc_core_plugins::marketplace_remove::remove_marketplace;
use omc_core_plugins::remote::RemoteMarketplace;
use omc_core_plugins::remote::RemoteMarketplaceSource;
use omc_core_plugins::remote::RemotePluginCatalogError;
use omc_core_plugins::remote::RemotePluginDetail as RemoteCatalogPluginDetail;
use omc_core_plugins::remote::RemotePluginServiceConfig;
use omc_core_plugins::remote::RemotePluginShareContext as RemoteCatalogPluginShareContext;
use omc_core_plugins::remote::RemotePluginSummary as RemoteCatalogPluginSummary;
use omc_exec_server::EnvironmentManager;
use omc_exec_server::EnvironmentObservedStatus;
use omc_exec_server::LOCAL_ENVIRONMENT_ID;
use omc_exec_server::LOCAL_FS;
use omc_features::FEATURES;
use omc_features::Feature;
use omc_features::Stage;
use omc_git_utils::git_diff_to_remote;
use omc_git_utils::resolve_root_git_project_for_trust;
use omc_login::AuthManager;
use omc_login::CODEX_OPEN_APP_URL;
use omc_login::CodexAuth;
use omc_login::LoginSuccessPage;
use omc_login::LoginSuccessPageBrand;
use omc_login::ServerOptions as LoginServerOptions;
use omc_login::ShutdownHandle;
use omc_login::complete_device_code_login;
use omc_login::login_with_api_key;
use omc_login::login_with_bedrock_api_key;
use omc_login::oauth_client_id;
use omc_login::request_device_code;
use omc_login::run_login_server;
use omc_mcp::McpRuntimeContext;
use omc_mcp::McpServerStatusSnapshot;
use omc_mcp::McpSnapshotDetail;
use omc_mcp::collect_mcp_server_status_snapshot_with_detail;
use omc_mcp::discover_supported_scopes;
use omc_mcp::read_mcp_resource as read_mcp_resource_without_thread;
use omc_mcp::resolve_oauth_scopes;
use omc_memories_write::clear_memory_roots_contents;
use omc_model_provider::create_model_provider;
use omc_models_manager::collaboration_mode_presets::builtin_collaboration_mode_presets;
use omc_protocol::ThreadId;
use omc_protocol::config_types::CollaborationMode;
use omc_protocol::config_types::ForcedLoginMethod;
use omc_protocol::config_types::Personality;
use omc_protocol::config_types::ReasoningSummary;
use omc_protocol::config_types::TrustLevel;
use omc_protocol::config_types::WindowsSandboxLevel;
use omc_protocol::error::CodexErr;
use omc_protocol::error::Result as CodexResult;
use omc_protocol::models::ResponseItem;
use omc_protocol::openai_models::ReasoningEffort;
use omc_protocol::protocol::AdditionalContextEntry as CoreAdditionalContextEntry;
use omc_protocol::protocol::AdditionalContextKind as CoreAdditionalContextKind;
use omc_protocol::protocol::AgentStatus;
use omc_protocol::protocol::ConversationAudioParams;
use omc_protocol::protocol::ConversationSpeechParams;
use omc_protocol::protocol::ConversationStartParams;
use omc_protocol::protocol::ConversationStartTransport;
use omc_protocol::protocol::ConversationTextParams;
use omc_protocol::protocol::EnvironmentConfigState;
use omc_protocol::protocol::EventMsg;
use omc_protocol::protocol::McpAuthStatus as CoreMcpAuthStatus;
use omc_protocol::protocol::Op;
use omc_protocol::protocol::RealtimeVoicesList;
use omc_protocol::protocol::ReviewRequest;
use omc_protocol::protocol::ReviewTarget as CoreReviewTarget;
use omc_protocol::protocol::SessionConfiguredEvent;
#[cfg(test)]
use omc_protocol::protocol::SessionMetaLine;
use omc_protocol::protocol::TurnEnvironmentRequest;
use omc_protocol::protocol::W3cTraceContext;
use omc_protocol::user_input::MAX_USER_INPUT_TEXT_CHARS;
use omc_protocol::user_input::UserInput as CoreInputItem;
use omc_rmcp_client::McpOAuthClientRegistration;
use omc_rmcp_client::StreamableHttpRedirectMode;
use omc_rmcp_client::perform_oauth_login_return_url;
use omc_rollout::InitialHistory;
use omc_rollout::ResumedHistory;
use omc_rollout::RolloutItem;
use omc_rollout::persisted_rollout_item;
use omc_rollout::state_db::StateDbHandle;
use omc_rollout::state_db::reconcile_rollout;
use omc_state::ThreadMetadata;
use omc_state::log_db::LogDbLayer;
use omc_thread_store::ArchiveThreadParams as StoreArchiveThreadParams;
use omc_thread_store::ArchiveThreadsParams as StoreArchiveThreadsParams;
use omc_thread_store::ClearableField as StoreClearableField;
use omc_thread_store::DeleteThreadsParams as StoreDeleteThreadsParams;
use omc_thread_store::GitInfoPatch as StoreGitInfoPatch;
use omc_thread_store::ItemSortKey as StoreItemSortKey;
use omc_thread_store::ListItemsParams as StoreListItemsParams;
use omc_thread_store::ListItemsPosition as StoreListItemsPosition;
use omc_thread_store::ListThreadsParams as StoreListThreadsParams;
use omc_thread_store::ListTimelineParams as StoreListTimelineParams;
use omc_thread_store::ListTurnsParams as StoreListTurnsParams;
use omc_thread_store::LoadThreadHistoryParams as StoreLoadThreadHistoryParams;
use omc_thread_store::LocalThreadStore;
use omc_thread_store::ReadThreadByRolloutPathParams as StoreReadThreadByRolloutPathParams;
use omc_thread_store::ReadThreadParams as StoreReadThreadParams;
use omc_thread_store::SearchThreadOccurrencesParams as StoreSearchThreadOccurrencesParams;
use omc_thread_store::SearchThreadsParams as StoreSearchThreadsParams;
use omc_thread_store::SortDirection as StoreSortDirection;
use omc_thread_store::StoredThread;
use omc_thread_store::StoredTurn;
use omc_thread_store::StoredTurnItemsView;
use omc_thread_store::StoredTurnStatus;
use omc_thread_store::ThreadMetadataPatch as StoreThreadMetadataPatch;
use omc_thread_store::ThreadRelationFilter as StoreThreadRelationFilter;
use omc_thread_store::ThreadSortKey as StoreThreadSortKey;
use omc_thread_store::ThreadStore;
use omc_thread_store::ThreadStoreError;
use omc_utils_absolute_path::AbsolutePathBuf;
use omc_utils_pty::DEFAULT_OUTPUT_BYTES_CAP;
use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Error as IoError;
use std::path::Path;
use std::path::PathBuf;
use std::result::Result;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::sync::Mutex;
use tokio::sync::SemaphorePermit;
use tokio::sync::broadcast;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;
use tokio_util::task::TaskTracker;
use toml::Value as TomlValue;

use self::thread_list_state::ThreadListState;
use tracing::Instrument;
use tracing::error;
use tracing::info;
use tracing::warn;
use uuid::Uuid;

#[cfg(test)]
use omc_app_server_protocol::ServerRequest;

pub(crate) mod account_processor;
mod apps_processor;
mod bedrock_auth;
mod catalog_processor;
mod command_exec_processor;
pub(crate) mod config_processor;
#[cfg(test)]
#[path = "request_processors/config_reload_tests.rs"]
mod config_reload_tests;
mod diagnostics;
mod environment_processor;
mod feedback_processor;
mod fs_processor;
mod git_processor;
mod initialize_processor;
mod marketplace_processor;
mod mcp_event_stream;
mod mcp_processor;
mod memory_status;
mod persisted_resume_settings;
mod plugins;
mod process_exec_processor;
mod projects;
mod remote_control_processor;
mod rollout;
mod search;
mod thread_attachments;
mod thread_enrichment;
mod thread_fork_goal;
mod thread_input;
pub(crate) mod thread_list_state;
mod thread_memory;
mod thread_processor;
mod thread_queue_processor;
mod thread_read_state;
mod thread_sections;
mod token_usage_replay;
mod turn_processor;
mod windows_sandbox_processor;

pub(crate) use account_processor::AccountRequestProcessor;
pub(crate) use apps_processor::AppsRequestProcessor;
pub(crate) use catalog_processor::CatalogRequestProcessor;
pub(crate) use command_exec_processor::CommandExecRequestProcessor;
pub(crate) use config_processor::ConfigRequestProcessor;
pub(crate) use diagnostics::read_server_diagnostics;
pub(crate) use environment_processor::EnvironmentRequestProcessor;
pub(crate) use feedback_processor::FeedbackRequestProcessor;
pub(crate) use fs_processor::FsRequestProcessor;
pub(crate) use git_processor::GitRequestProcessor;
pub(crate) use initialize_processor::InitializeRequestProcessor;
pub(crate) use marketplace_processor::MarketplaceRequestProcessor;
pub(crate) use mcp_event_stream::McpEventStreamReady;
pub(crate) use mcp_event_stream::McpEventStreams;
pub(crate) use mcp_processor::McpRequestProcessor;
pub(crate) use plugins::PluginRequestProcessor;
pub(crate) use process_exec_processor::ProcessExecRequestProcessor;
pub(crate) use projects::ProjectRequestProcessor;
pub(crate) use remote_control_processor::RemoteControlRequestProcessor;
pub(crate) use search::SearchRequestProcessor;
pub(crate) use thread_goal_processor::ThreadGoalRequestProcessor;
pub(crate) use thread_processor::ThreadRequestProcessor;
pub(crate) use thread_processor::ThreadResumeTarget;
pub(crate) use thread_processor::ThreadSearchDelivery;
pub(crate) use thread_queue_processor::ThreadQueueRequestProcessor;
pub(crate) use turn_processor::TurnRequestProcessor;
pub(crate) use windows_sandbox_processor::WindowsSandboxRequestProcessor;

use crate::error_code::internal_error;
use crate::error_code::invalid_request;
use crate::filters::compute_source_filters;
use crate::filters::source_kind_matches;
use crate::thread_state::ConnectionCapabilities;
use crate::thread_state::PendingThreadUnloads;
use crate::thread_state::ThreadListenerCommand;
use crate::thread_state::ThreadState;
use crate::thread_state::ThreadStateManager;
use token_usage_replay::restored_token_usage_turn_id;
use token_usage_replay::send_thread_token_usage_update_to_connection;

fn is_chatgpt_mobile_client(name: &str) -> bool {
    matches!(
        name,
        "codex_chatgpt_android_remote" | "codex_chatgpt_ios_remote"
    )
}

pub(crate) fn apply_live_thread_settings(
    thread: &mut Thread,
    loaded_thread: &CodexThread,
    config_snapshot: &ThreadConfigSnapshot,
) {
    apply_thread_view_settings(
        thread,
        loaded_thread,
        config_snapshot.model.clone(),
        config_snapshot.reasoning_effort.clone(),
        config_snapshot
            .environment_selections()
            .iter()
            .map(Into::into)
            .collect(),
    );
}

fn apply_thread_view_settings(
    thread: &mut Thread,
    loaded_thread: &CodexThread,
    model: String,
    reasoning_effort: Option<ReasoningEffort>,
    environments: Vec<ThreadEnvironment>,
) {
    thread.daybreak_program_propagation_enrolled =
        Some(loaded_thread.enabled(Feature::DaybreakProgramPropagation));
    thread.model = Some(model);
    thread.reasoning_effort = reasoning_effort;
    thread.environments = Some(environments);
}

fn resolve_request_cwd(cwd: Option<PathBuf>) -> Result<Option<AbsolutePathBuf>, JSONRPCErrorError> {
    cwd.map(|cwd| {
        AbsolutePathBuf::relative_to_current_dir(path_utils::normalize_for_native_workdir(cwd))
            .map_err(|err| invalid_request(format!("invalid cwd: {err}")))
    })
    .transpose()
}

fn resolve_turn_environment_requests(
    thread_manager: &ThreadManager,
    environments: Option<Vec<TurnEnvironmentParams>>,
) -> Result<Option<Vec<TurnEnvironmentRequest>>, JSONRPCErrorError> {
    let Some(environments) = environments else {
        return Ok(None);
    };
    let mut requests = Vec::with_capacity(environments.len());
    for environment in environments {
        let environment_id = environment.environment_id;
        let cwd = environment
            .cwd
            .to_inferred_path_uri()
            .ok_or_else(|| {
                invalid_request(format!(
                    "invalid cwd for environment `{environment_id}`: path `{}` does not use absolute POSIX or Windows path syntax",
                    environment.cwd
                ))
            })?;
        let workspace_roots = environment
            .runtime_workspace_roots
            .map(|roots| {
                let mut resolved_roots = Vec::new();
                for root in roots {
                    let root = root.to_inferred_path_uri().ok_or_else(|| {
                        invalid_request(format!(
                            "invalid runtime workspace root for environment `{environment_id}`: path `{root}` does not use absolute POSIX or Windows path syntax"
                        ))
                    })?;
                    if !resolved_roots.contains(&root) {
                        resolved_roots.push(root);
                    }
                }
                Ok::<_, JSONRPCErrorError>(resolved_roots)
            })
            .transpose()?
            .unwrap_or_else(|| vec![cwd.clone()]);
        requests.push(TurnEnvironmentRequest {
            environment_id,
            cwd,
            workspace_roots,
            config: EnvironmentConfigState::FromThread,
        });
    }
    validate_environment_ids_and_cwds(
        &thread_manager.environment_manager(),
        requests
            .iter()
            .map(|request| (request.environment_id.as_str(), &request.cwd)),
    )
    .map_err(environment_selection_error)?;
    Ok(Some(requests))
}

/// Named catalog and OAuth requests must see providers approved since startup.
async fn config_for_provider(
    manager: &ConfigManager,
    provider_id: Option<&str>,
) -> Result<Arc<Config>, JSONRPCErrorError> {
    manager
        .load_non_project_config_with_provider(provider_id)
        .await
        .map(Arc::new)
        .map_err(|err| config_load_error(&err))
}

fn resolve_runtime_workspace_roots(workspace_roots: Vec<AbsolutePathBuf>) -> Vec<AbsolutePathBuf> {
    let mut resolved_roots = Vec::new();
    for root in workspace_roots {
        if !resolved_roots.iter().any(|existing| existing == &root) {
            resolved_roots.push(root);
        }
    }
    resolved_roots
}

pub(crate) mod config_errors;
mod request_errors;
mod thread_delete;
mod thread_goal_processor;
mod thread_lifecycle;
mod thread_resume_redaction;
mod thread_summary;

use self::config_errors::*;
use self::request_errors::*;
use self::thread_goal_processor::api_thread_goal_from_state;
use self::thread_lifecycle::*;
use self::thread_resume_redaction::*;
use self::thread_summary::*;

pub(crate) use self::thread_lifecycle::populate_thread_turns_from_history;
pub(crate) use self::thread_summary::thread_settings_updated_notification;

pub(crate) fn build_legacy_api_turns_from_rollout_items(items: &[RolloutItem]) -> Vec<Turn> {
    let mut builder = ThreadHistoryBuilder::new();
    for item in items {
        if let Some(item) =
            persisted_rollout_item(item, omc_protocol::protocol::ThreadHistoryMode::Legacy)
        {
            builder.handle_rollout_item(item.as_ref());
        }
    }
    builder.finish()
}
