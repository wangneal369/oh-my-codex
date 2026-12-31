//! Centralized UI event classification, gating policy, and deferred loop transitions.

use super::super::working_directory;
use super::super::ThreadTransition;
use crate::app_event::AgentsOverviewAction;
use crate::app_event::AppEvent;
use crate::app_event::ManagedWorktreeCreated;
use crate::app_event::ManagedWorktreeMode;
use crate::app_event::ManagedWorktreeTransition;
use crate::status::remote_connection::ServerVersionNotice;
use codex_app_server_protocol::ThreadGoalStatus;
use codex_protocol::ThreadId;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::app) enum EventFamily {
    AgentsAndSide,
    ControlAndLifecycle,
    DiagnosticsAndWarnings,
    HistoryAndReplay,
    ModelAndSettings,
    OverlayAndUi,
    SessionAndWorktree,
    ThreadRouting,
    ToolsAndExternal,
    VoiceAndRealtime,
}

/// Deferred app-loop transitions drained on a fresh stack frame before polling again.
pub(in crate::app) enum LoopTransition {
    OpenResumePicker,
    WorkingDirectoryChange(working_directory::PendingWorkingDirectoryChange),
    StartManagedWorktree {
        mode: ManagedWorktreeMode,
        name: Option<String>,
    },
    ManagedWorktreeAttach(Box<working_directory::ManagedWorktreeAttach>),
    ManagedWorktreeTransition(Box<ManagedWorktreeTransition>),
    ManagedWorktreeCreated(Box<ManagedWorktreeCreated>),
}

pub(in crate::app) struct PendingMcpLoginStart {
    pub(in crate::app) request_id: String,
    pub(in crate::app) name: String,
    pub(in crate::app) environment_id: Option<String>,
    pub(in crate::app) thread_id: ThreadId,
    pub(in crate::app) completions: Vec<codex_app_server_protocol::McpServerOauthLoginCompletedNotification>,
}

/// Owns deferred dispatch transitions and centralizes event classification and gating.
#[derive(Default)]
pub(in crate::app) struct EventDispatcher {
    pub(in crate::app) input_drain: Option<ThreadTransition>,
    pub(in crate::app) startup_thread_start: bool,
    pub(in crate::app) server_version_notice: Option<ServerVersionNotice>,
    pub(in crate::app) open_resume_picker: bool,
    pub(in crate::app) working_directory_change: Option<working_directory::PendingWorkingDirectoryChange>,
    pub(in crate::app) start_managed_worktree: Option<(ManagedWorktreeMode, Option<String>)>,
    pub(in crate::app) managed_worktree_creation: bool,
    pub(in crate::app) managed_worktree_created: Option<Box<ManagedWorktreeCreated>>,
    pub(in crate::app) managed_worktree_transition: Option<Box<ManagedWorktreeTransition>>,
    pub(in crate::app) managed_worktree_attach: Option<Box<working_directory::ManagedWorktreeAttach>>,
    pub(in crate::app) mcp_login_start: Option<PendingMcpLoginStart>,
}

impl EventDispatcher {
    /// Route an already-gated `AppEvent` through its owning `EventFamily` handler.
    pub(super) fn dispatch<'a>(
        app: &'a mut super::super::App,
        tui: &'a mut crate::tui::Tui,
        app_server: &'a mut crate::app_server_session::AppServerSession,
        event: AppEvent,
        from_agents_overview: bool,
        sparkle_model: Option<String>,
    ) -> color_eyre::eyre::Result<super::DispatchOutcome<'a>> {
        let family = Self::classify(&event);
        match family {
            EventFamily::AgentsAndSide => {
                app.dispatch_agents_and_side(tui, app_server, event, from_agents_overview, sparkle_model)
            }
            EventFamily::ControlAndLifecycle => {
                app.dispatch_control_and_lifecycle(tui, app_server, event, sparkle_model)
            }
            EventFamily::DiagnosticsAndWarnings => {
                app.dispatch_diagnostics_and_warnings(tui, app_server, event, sparkle_model)
            }
            EventFamily::HistoryAndReplay => {
                app.dispatch_history_and_replay(tui, app_server, event, sparkle_model)
            }
            EventFamily::ModelAndSettings => {
                app.dispatch_model_and_settings(tui, app_server, event, sparkle_model)
            }
            EventFamily::OverlayAndUi => {
                app.dispatch_overlay_and_ui(tui, app_server, event, sparkle_model)
            }
            EventFamily::SessionAndWorktree => {
                app.dispatch_session_and_worktree(tui, app_server, event, sparkle_model)
            }
            EventFamily::ThreadRouting => {
                app.dispatch_thread_routing(tui, app_server, event, from_agents_overview, sparkle_model)
            }
            EventFamily::ToolsAndExternal => {
                app.dispatch_tools_and_external(tui, app_server, event, sparkle_model)
            }
            EventFamily::VoiceAndRealtime => {
                app.dispatch_voice_and_realtime(tui, app_server, event, sparkle_model)
            }
        }
    }

    /// Categorize every `AppEvent` variant into its owning domain family.
    pub(in crate::app) fn classify(event: &AppEvent) -> EventFamily {
        match event {
            AppEvent::OpenAgentsOverview
            | AppEvent::OpenAgentsOverviewFromKey(..)
            | AppEvent::ShowMoreAgentsOverview
            | AppEvent::SearchAgentsOverview(..)
            | AppEvent::AgentsOverviewSearchPage { .. }
            | AppEvent::AgentsOverviewGroupsUpdated
            | AppEvent::AgentsOverviewThreadsLoaded { .. }
            | AppEvent::OpenThreadLink { .. }
            | AppEvent::SelectAgentsOverviewThread { .. }
            | AppEvent::BackfillResumedSubagents { .. }
            | AppEvent::ForkAgentsOverviewThread { .. }
            | AppEvent::ForkAgentsOverviewThreadReady { .. }
            | AppEvent::RenameAgentsOverviewThread { .. }
            | AppEvent::ToggleAgentsOverviewPin { .. }
            | AppEvent::AgentsOverviewPinToggled { .. }
            | AppEvent::StopAgentsOverviewThread { .. }
            | AppEvent::HideAgentsOverviewThread { .. }
            | AppEvent::ConfirmAgentsOverviewAction { .. }
            | AppEvent::RunAgentsOverviewAction { .. }
            | AppEvent::OpenAgentPicker
            | AppEvent::DiscoverSidebarAgents(..)
            | AppEvent::AgentPickerThreadsLoaded { .. }
            | AppEvent::SelectAgentThread(..)
            | AppEvent::StartSide { .. }
            | AppEvent::SideCreated { .. }
            | AppEvent::SideChatRemovalFinished { .. }
            | AppEvent::SideChatArchived { .. }
            | AppEvent::OpenSidebarAgent { .. }
            | AppEvent::OpenSidebarDocument { .. }
            | AppEvent::OpenModelSidebarDocument { .. }
            | AppEvent::SidebarDocumentResolved { .. }
            | AppEvent::SidebarDocumentLoaded { .. }
            | AppEvent::SidebarFilesLoaded { .. }
            | AppEvent::SavedSideChatsLoaded { .. }
            | AppEvent::RequestSideArchive(..)
            | AppEvent::ArchiveSideThread { .. }
            | AppEvent::AgentsOverviewUsageLoaded { .. }
            | AppEvent::PersistAgentsOverviewGrouping(..) => EventFamily::AgentsAndSide,
            AppEvent::SystemSleep
            | AppEvent::ClearUi { .. }
            | AppEvent::RetryReconnect
            | AppEvent::ExitFromReconnect
            | AppEvent::Exit(..)
            | AppEvent::ConfirmedEmbeddedExit(..)
            | AppEvent::RunningTaskExit { .. }
            | AppEvent::Logout
            | AppEvent::FatalExitRequest(..) => EventFamily::ControlAndLifecycle,
            AppEvent::ReviewMisalignment(..)
            | AppEvent::ContinueMisalignment(..)
            | AppEvent::CloseMisalignmentReview
            | AppEvent::UserVerificationApproved { .. }
            | AppEvent::UserVerificationFinished { .. }
            | AppEvent::OpenWarnings
            | AppEvent::OpenOrganizationAnnouncement { .. }
            | AppEvent::UpdateWarnings { .. }
            | AppEvent::FullScreenUserVerificationRequest(..)
            | AppEvent::OpenFeedback
            | AppEvent::OpenFeedbackNote { .. }
            | AppEvent::OpenFeedbackConsent { .. }
            | AppEvent::SubmitFeedback { .. }
            | AppEvent::FeedbackSubmitted { .. } => EventFamily::DiagnosticsAndWarnings,
            AppEvent::ReplayAgentApprovals(..)
            | AppEvent::RequestOlderScrollbackHistory { .. }
            | AppEvent::OlderThreadHistoryLoaded { .. }
            | AppEvent::OpenTranscriptExportFilePrompt { .. }
            | AppEvent::CopyWarning(..)
            | AppEvent::ExportTranscript { .. }
            | AppEvent::SelectTranscriptCopy { .. }
            | AppEvent::TranscriptCopyClosed
            | AppEvent::CopySelection { .. }
            | AppEvent::AppendMessageHistoryEntry { .. }
            | AppEvent::LookupMessageHistoryEntry { .. }
            | AppEvent::LookupMessageHistoryBatch { .. }
            | AppEvent::SidePanePressAfterReplay { .. }
            | AppEvent::ResetTranscriptForThreadSwitch
            | AppEvent::ResetTranscriptForThreadSwitchPreservingScreen
            | AppEvent::RawOutputModeChanged { .. }
            | AppEvent::ImagesPrepared(..)
            | AppEvent::SideReplaySkillsLoaded { .. }
            | AppEvent::BeginInitialHistoryReplayBuffer
            | AppEvent::BeginThreadSwitchHistoryReplayBuffer
            | AppEvent::InsertHistoryCell(..)
            | AppEvent::InsertRecoveredHistoryCell { .. }
            | AppEvent::CompleteBackgroundCommand(..)
            | AppEvent::TurnTipReady { .. }
            | AppEvent::CommitRealtimeTranscriptHistory
            | AppEvent::EndInitialHistoryReplayBuffer
            | AppEvent::StartCommitAnimation
            | AppEvent::StopCommitAnimation
            | AppEvent::ApplyModelSelection { .. }
            | AppEvent::SettingsSelectionClosed
            | AppEvent::SettingsSelectionSettled
            | AppEvent::PersistModelSelection { .. }
            | AppEvent::PersistServiceTierSelection { .. }
            | AppEvent::PersistDaybreakSelection { .. }
            | AppEvent::FullscreenTranscriptSelected { .. }
            | AppEvent::YearRecap(..)
            | AppEvent::GenerateRecap { .. }
            | AppEvent::CheckRecap { .. }
            | AppEvent::RecapStarted { .. }
            | AppEvent::RecapGenerated { .. } => EventFamily::HistoryAndReplay,
            AppEvent::StatuslineRead(..)
            | AppEvent::AccountEmailLoaded { .. }
            | AppEvent::SecuritySetupLoaded { .. }
            | AppEvent::OpenExternalAgentConfigMigration
            | AppEvent::RefreshRateLimits { .. }
            | AppEvent::RateLimitsLoaded { .. }
            | AppEvent::OpenRateLimitResetCredits
            | AppEvent::OpenRateLimitResetConfirmation { .. }
            | AppEvent::ConsumeRateLimitResetCredit { .. }
            | AppEvent::RateLimitResetCreditConsumed { .. }
            | AppEvent::RefreshStatusLineWorkspaceHeadline { .. }
            | AppEvent::CheckPlugins { .. }
            | AppEvent::PluginsChecked { .. }
            | AppEvent::FetchPluginsList { .. }
            | AppEvent::FetchHooksList { .. }
            | AppEvent::PluginsLoaded { .. }
            | AppEvent::OpenPluginsList { .. }
            | AppEvent::PluginRemoteSectionsLoaded { .. }
            | AppEvent::HooksLoaded { .. }
            | AppEvent::OpenPluginDetailLoading { .. }
            | AppEvent::FetchPluginDetail { .. }
            | AppEvent::PluginDetailLoaded { .. }
            | AppEvent::OpenPluginInstallLoading { .. }
            | AppEvent::OpenPluginUninstallLoading { .. }
            | AppEvent::FetchPluginInstall { .. }
            | AppEvent::PluginInstallLoaded { .. }
            | AppEvent::FetchPluginUninstall { .. }
            | AppEvent::PluginUninstallLoaded { .. }
            | AppEvent::SetPluginEnabled { .. }
            | AppEvent::ConfigToggleSaved(..)
            | AppEvent::RefreshPluginMentions
            | AppEvent::RefreshCloudPluginPicker
            | AppEvent::RefreshCloudSkillPicker
            | AppEvent::PluginMentionsLoaded { .. }
            | AppEvent::OpenCloudPluginDetail { .. }
            | AppEvent::OpenCloudPluginsList { .. }
            | AppEvent::PluginInstallAuthAdvance { .. }
            | AppEvent::PluginInstallAuthAbandon
            | AppEvent::SkillsListLoaded { .. }
            | AppEvent::UpdateReasoningEffort(..)
            | AppEvent::UpdateLunaReserveReasoning { .. }
            | AppEvent::UpdateModel(..)
            | AppEvent::ScopedModelPicker { .. }
            | AppEvent::AstraSelectedFromModelPicker { .. }
            | AppEvent::OpenQuickDialEditor { .. }
            | AppEvent::OpenQuickDialSavePicker(..)
            | AppEvent::ConfirmQuickDial { .. }
            | AppEvent::SaveQuickDial { .. }
            | AppEvent::RecallQuickDial { .. }
            | AppEvent::CyberModelAutoReviewNotice
            | AppEvent::ToggleCloudServiceTier { .. }
            | AppEvent::SwitchToDaybreakModel { .. }
            | AppEvent::SyncModelCatalog
            | AppEvent::FetchModels { .. }
            | AppEvent::ModelsLoaded { .. }
            | AppEvent::ApiKeyCompatModelsLoaded { .. }
            | AppEvent::FetchPermissionProfiles { .. }
            | AppEvent::PermissionProfilesLoaded { .. }
            | AppEvent::OpenReasoningPopup { .. }
            | AppEvent::OpenAdvancedReasoningPopup { .. }
            | AppEvent::ApplyAdvancedReasoning { .. }
            | AppEvent::OpenPlanReasoningScopePrompt { .. }
            | AppEvent::OpenAllModelsPopup
            | AppEvent::ApplyPermissionShortcut { .. }
            | AppEvent::RefreshWindowsSandbox { .. }
            | AppEvent::OpenWindowsSandboxEnablePrompt { .. }
            | AppEvent::OpenWindowsSandboxFallbackPrompt { .. }
            | AppEvent::BeginWindowsSandboxElevatedSetup { .. }
            | AppEvent::BeginWindowsSandboxLegacySetup { .. }
            | AppEvent::EnableWindowsSandboxForAgentMode { .. }
            | AppEvent::UpdateAskForApprovalPolicy(..)
            | AppEvent::UpdateActivePermissionProfile(..)
            | AppEvent::SelectPermissionProfile(..)
            | AppEvent::UpdateApprovalsReviewer(..)
            | AppEvent::FetchExperimentalFeatures { .. }
            | AppEvent::UpdateFeatureFlags { .. }
            | AppEvent::SaveExperimentalFeatures { .. }
            | AppEvent::EnableFeatureForNewThreads(..)
            | AppEvent::UpdateMemorySettings { .. }
            | AppEvent::ResetMemories
            | AppEvent::UpdateRateLimitSwitchPromptHidden(..)
            | AppEvent::UpdatePlanModeReasoningEffort(..)
            | AppEvent::PersistRateLimitSwitchPromptHidden
            | AppEvent::PersistPlanModeReasoningEffort(..)
            | AppEvent::PersistModelMigrationPromptAcknowledged { .. }
            | AppEvent::OpenApprovalsPopup
            | AppEvent::OpenSkillsList
            | AppEvent::OpenManageSkillsPopup
            | AppEvent::SetSkillEnabled { .. }
            | AppEvent::SetAppEnabled { .. }
            | AppEvent::SetHookEnabled { .. }
            | AppEvent::TrustHook { .. }
            | AppEvent::TrustHooks { .. }
            | AppEvent::HookTrusted { .. }
            | AppEvent::ManageSkillsClosed
            | AppEvent::OpenPermissionsPopup
            | AppEvent::ResolvePermissionProfile { .. }
            | AppEvent::FullScreenApprovalRequest(..)
            | AppEvent::StatusLineBranchUpdated { .. }
            | AppEvent::StatusLineGitSummaryUpdated { .. }
            | AppEvent::StatusLineWorkspaceHeadlineUpdated { .. }
            | AppEvent::StatusLineSetup { .. }
            | AppEvent::StatusLineSetupCancelled
            | AppEvent::OpenStatuslinePicker(..)
            | AppEvent::CloseStatuslinePicker(..)
            | AppEvent::ChooseStatuslineProvider { .. }
            | AppEvent::CreateCustomStatusline { .. }
            | AppEvent::StatuslinePicker { .. }
            | AppEvent::TerminalTitleSetup { .. }
            | AppEvent::TerminalTitleSetupPreview { .. }
            | AppEvent::TerminalTitleSetupCancelled
            | AppEvent::Provider(..)
            | AppEvent::OpenConfigEditor(..)
            | AppEvent::TestConfigNotification
            | AppEvent::SendConfigTestNotification { .. }
            | AppEvent::SaveConfigPreference(..)
            | AppEvent::SaveReasoningSummary { .. }
            | AppEvent::RefreshConfigReasoningSummary
            | AppEvent::SyntaxThemeSelected { .. }
            | AppEvent::SyntaxThemePreviewed
            | AppEvent::OpenKeymapActionMenu { .. }
            | AppEvent::OpenKeymapReplaceBindingMenu { .. }
            | AppEvent::OpenKeymapCapture { .. }
            | AppEvent::OpenKeymapDebug
            | AppEvent::KeymapCaptured { .. }
            | AppEvent::KeymapCleared { .. } => EventFamily::ModelAndSettings,
            AppEvent::GuardAgentsTaskKey(..)
            | AppEvent::RefreshViewedThread { .. }
            | AppEvent::TaskSearchResult { .. }
            | AppEvent::RestoreBackgroundTerminals(..)
            | AppEvent::BackgroundTerminalsLoaded { .. }
            | AppEvent::RefreshThreadUsage { .. }
            | AppEvent::ThreadUsageLoaded { .. }
            | AppEvent::CommitPendingUsageOutput
            | AppEvent::CommitPendingUsageOutputAfterStreamShutdown
            | AppEvent::SendAddCreditsNudgeEmail { .. }
            | AppEvent::AddCreditsNudgeEmailFinished { .. }
            | AppEvent::ConnectorsLoaded { .. }
            | AppEvent::InstalledConnectorMentionsLoaded { .. }
            | AppEvent::OpenAppLink { .. }
            | AppEvent::OpenUrlInBrowser { .. }
            | AppEvent::OpenDesktopThread { .. }
            | AppEvent::RefreshConnectors { .. }
            | AppEvent::FetchConnectorsList { .. }
            | AppEvent::FetchInstalledConnectorMentions { .. }
            | AppEvent::OpenMarketplaceAddPrompt
            | AppEvent::OpenMarketplaceAddLoading { .. }
            | AppEvent::FetchMarketplaceAdd { .. }
            | AppEvent::MarketplaceAddLoaded { .. }
            | AppEvent::OpenMarketplaceRemoveConfirm { .. }
            | AppEvent::OpenMarketplaceRemoveLoading { .. }
            | AppEvent::FetchMarketplaceRemove { .. }
            | AppEvent::MarketplaceRemoveLoaded { .. }
            | AppEvent::OpenMarketplaceUpgradeLoading { .. }
            | AppEvent::FetchMarketplaceUpgrade { .. }
            | AppEvent::MarketplaceUpgradeLoaded { .. }
            | AppEvent::ConsolidateAgentMessage { .. }
            | AppEvent::DiscardCloudFragment { .. }
            | AppEvent::CorrectFlushedAgentMessage { .. }
            | AppEvent::ConsolidateProposedPlan(..)
            | AppEvent::SubmitUserMessageWithMode { .. } => EventFamily::OverlayAndUi,
            AppEvent::NewAgentsOverviewSession { .. }
            | AppEvent::NewAgentsOverviewWorktree { .. }
            | AppEvent::AgentsOverviewWorktreeCreated(..)
            | AppEvent::NewSession { .. }
            | AppEvent::ChooseNewSessionCheckout { .. }
            | AppEvent::NewSessionInCurrentWorktree { .. }
            | AppEvent::CycleNewConversationBackend
            | AppEvent::ChooseCloudEnvironment
            | AppEvent::StartCloudConversation { .. }
            | AppEvent::StartManagedWorktree { .. }
            | AppEvent::ManagedWorktreeCreated(..)
            | AppEvent::BrowseManagedWorktrees
            | AppEvent::ManagedWorktreesLoaded { .. }
            | AppEvent::ManagedWorktreeAction { .. }
            | AppEvent::ShowManagedWorktreeActions { .. }
            | AppEvent::ConfirmManagedWorktreeRemoval { .. }
            | AppEvent::RemoveManagedWorktree { .. }
            | AppEvent::ManagedWorktreeRemoved { .. }
            | AppEvent::ChangeWorkingDirectory { .. }
            | AppEvent::ResolveCloudTaskRead { .. }
            | AppEvent::ImplementPlanInFreshSession { .. }
            | AppEvent::ResumeBackendSession(..)
            | AppEvent::FocusCloudTask(..)
            | AppEvent::RetryCloudTask(..)
            | AppEvent::OpenDiff { .. }
            | AppEvent::SidebarDiffLoaded { .. }
            | AppEvent::DiffResult { .. }
            | AppEvent::CloudAccountAccessLost { .. }
            | AppEvent::CloudAccountLoginChecked { .. }
            | AppEvent::CloudAccountSkillsLoaded { .. }
            | AppEvent::RealtimeSessionLockStopped { .. }
            | AppEvent::SelectSessionModel { .. }
            | AppEvent::OpenReviewBranchPicker(..)
            | AppEvent::OpenReviewCommitPicker(..)
            | AppEvent::OpenReviewCustomPrompt
            | AppEvent::CloudFeedbackReady(..) => EventFamily::SessionAndWorktree,
            AppEvent::ThreadViewEvent { .. }
            | AppEvent::ThreadInterruptFailed(..)
            | AppEvent::BackendCompletion { .. }
            | AppEvent::ThreadNameSaved { .. }
            | AppEvent::SuggestThreadName { .. }
            | AppEvent::ThreadTitleStarted { .. }
            | AppEvent::GeneratedThreadTitle { .. }
            | AppEvent::SavedChatPrepared { .. }
            | AppEvent::SavedChatReleased { .. }
            | AppEvent::StartQueuedSavedChat
            | AppEvent::SubmitThreadOp { .. }
            | AppEvent::ConfirmSafetyBufferedRetry { .. }
            | AppEvent::RetrySafetyBufferedTurn { .. }
            | AppEvent::ContinueSafetyRecourse { .. }
            | AppEvent::ThreadHistoryEntryResponse { .. }
            | AppEvent::ResumeQueuedInput(..)
            | AppEvent::SyncThreadGitBranch { .. }
            | AppEvent::ContinueProviderChat { .. }
            | AppEvent::StartupThreadStarted { .. }
            | AppEvent::ThreadReplayFinished(..)
            | AppEvent::FocusParentAfterAgentReplay { .. }
            | AppEvent::OpenResumePicker
            | AppEvent::ResumeSessionByIdOrName(..)
            | AppEvent::ResumeUnarchivedThread(..)
            | AppEvent::ArchiveCurrentThread
            | AppEvent::ArchivePrimaryChecked(..)
            | AppEvent::ArchiveFinished { .. }
            | AppEvent::DeleteCurrentThread
            | AppEvent::ForkCurrentSession { .. }
            | AppEvent::RevertSessionForPromptEdit { .. }
            | AppEvent::FinishPromptRevert { .. }
            | AppEvent::CodexOp(..)
            | AppEvent::ApproveRecentAutoReviewDenial { .. }
            | AppEvent::ApplyBackendBannerFallback { .. }
            | AppEvent::FollowTranscript => EventFamily::ThreadRouting,
            AppEvent::Dot(..)
            | AppEvent::DynamicToolThreadStarted { .. }
            | AppEvent::DynamicToolResumeFailed { .. }
            | AppEvent::DynamicToolCallCompleted { .. }
            | AppEvent::TaskToolsAvailable { .. }
            | AppEvent::StartFileSearch(..)
            | AppEvent::FileSearchResult { .. }
            | AppEvent::OpenThreadGoalMenu { .. }
            | AppEvent::OpenThreadGoalEditor { .. }
            | AppEvent::SetThreadGoalDraft { .. }
            | AppEvent::SetThreadGoalStatus { .. }
            | AppEvent::ClearThreadGoal { .. }
            | AppEvent::OpenAnalytics { .. }
            | AppEvent::FetchMcpInventory { .. }
            | AppEvent::FetchMcpServerNames { .. }
            | AppEvent::McpServerNamesLoaded { .. }
            | AppEvent::StartMcpLogin { .. }
            | AppEvent::McpLoginStarted { .. }
            | AppEvent::McpInventoryLoaded { .. }
            | AppEvent::OpenFullAccessConfirmation { .. }
            | AppEvent::LaunchExternalEditor => EventFamily::ToolsAndExternal,
            AppEvent::VoiceControl { .. }
            | AppEvent::RealtimeConversationStateChanged
            | AppEvent::ResetRemovedVoice(..)
            | AppEvent::RealtimeSleepStopTimeout { .. }
            | AppEvent::BackgroundVoiceError { .. }
            | AppEvent::RealtimeWebrtcOfferCreated { .. }
            | AppEvent::RealtimeCallCreated { .. }
            | AppEvent::CloudRealtimeAttached { .. }
            | AppEvent::CloudRealtimeStopFailed { .. }
            | AppEvent::RealtimeWebrtcConnected { .. }
            | AppEvent::StopRealtimeConversation { .. }
            | AppEvent::OpenRealtimeSettings
            | AppEvent::OpenRealtimeSoundDevices
            | AppEvent::OpenRealtimeVoices
            | AppEvent::OpenRealtimeDevicePicker { .. }
            | AppEvent::OpenRealtimeInputChannels { .. }
            | AppEvent::RealtimeDevicesListed { .. }
            | AppEvent::PersistRealtimeDevice { .. }
            | AppEvent::PersistRealtimeInputChannel { .. }
            | AppEvent::RealtimeVoicesLoaded { .. }
            | AppEvent::RealtimeVoiceSaved { .. }
            | AppEvent::PersistRealtimeVoiceSelection { .. } => EventFamily::VoiceAndRealtime,
        }
    }

    /// Drain the next loop-header transition in priority order on a fresh stack frame.
    pub(in crate::app) fn take_next_transition(&mut self, resume_picker_ready: bool) -> Option<LoopTransition> {
        if self.open_resume_picker && resume_picker_ready {
            self.open_resume_picker = false;
            return Some(LoopTransition::OpenResumePicker);
        }
        if let Some(pending) = self.working_directory_change.take() {
            return Some(LoopTransition::WorkingDirectoryChange(pending));
        }
        if let Some((mode, name)) = self.start_managed_worktree.take() {
            return Some(LoopTransition::StartManagedWorktree { mode, name });
        }
        if let Some(attach) = self.managed_worktree_attach.take() {
            return Some(LoopTransition::ManagedWorktreeAttach(attach));
        }
        if let Some(transition) = self.managed_worktree_transition.take() {
            return Some(LoopTransition::ManagedWorktreeTransition(transition));
        }
        if let Some(created) = self.managed_worktree_created.take() {
            return Some(LoopTransition::ManagedWorktreeCreated(created));
        }
        None
    }

    pub(in crate::app) fn offline_allowed(event: &AppEvent) -> bool {
        matches!(
            event,
            AppEvent::RetryReconnect
                | AppEvent::CloudAccountAccessLost { .. }
                | AppEvent::CloudAccountLoginChecked { .. }
                | AppEvent::CloudAccountSkillsLoaded { .. }
                | AppEvent::ExitFromReconnect
                | AppEvent::OpenWarnings
                | AppEvent::StatusLineSetup { .. }
                | AppEvent::OpenStatuslinePicker(_)
                | AppEvent::CloseStatuslinePicker(_)
                | AppEvent::ChooseStatuslineProvider { .. }
                | AppEvent::CreateCustomStatusline { .. }
                | AppEvent::StatuslinePicker { .. }
                | AppEvent::StatusLineSetupCancelled
                | AppEvent::TerminalTitleSetup { .. }
                | AppEvent::TerminalTitleSetupPreview { .. }
                | AppEvent::TerminalTitleSetupCancelled
                | AppEvent::OpenConfigEditor(_)
                | AppEvent::Provider(_)
                | AppEvent::SyntaxThemeSelected { .. }
                | AppEvent::SyntaxThemePreviewed
                | AppEvent::OpenKeymapActionMenu { .. }
                | AppEvent::OpenKeymapReplaceBindingMenu { .. }
                | AppEvent::OpenKeymapCapture { .. }
                | AppEvent::OpenKeymapDebug
                | AppEvent::KeymapCaptured { .. }
                | AppEvent::KeymapCleared { .. }
                | AppEvent::TestConfigNotification
                | AppEvent::SendConfigTestNotification { .. }
                | AppEvent::SaveConfigPreference(_)
                | AppEvent::SaveReasoningSummary { .. }
                | AppEvent::RefreshConfigReasoningSummary
                | AppEvent::CopyWarning(_)
                | AppEvent::UpdateWarnings { .. }
                | AppEvent::CopySelection { .. }
                | AppEvent::SelectTranscriptCopy { .. }
                | AppEvent::ResumeQueuedInput(_)
                | AppEvent::TranscriptCopyClosed
                | AppEvent::ThreadInterruptFailed(_)
                | AppEvent::OlderThreadHistoryLoaded { .. }
                | AppEvent::InsertHistoryCell(_)
                | AppEvent::CloudFeedbackReady(..)
                | AppEvent::InsertRecoveredHistoryCell { .. }
                | AppEvent::CompleteBackgroundCommand(_)
                | AppEvent::CommitRealtimeTranscriptHistory
                | AppEvent::SideCreated { .. }
                | AppEvent::SideChatRemovalFinished { .. }
                | AppEvent::SideChatArchived { .. }
                | AppEvent::SavedChatPrepared { .. }
                | AppEvent::SavedChatReleased { .. }
                | AppEvent::StartQueuedSavedChat
                | AppEvent::OpenSidebarAgent { .. }
                | AppEvent::OpenSidebarDocument { .. }
                | AppEvent::OpenModelSidebarDocument { .. }
                | AppEvent::SidebarDocumentResolved { .. }
                | AppEvent::SidebarDocumentLoaded { .. }
                | AppEvent::SidebarFilesLoaded { .. }
                | AppEvent::SavedSideChatsLoaded { .. }
                | AppEvent::ThreadReplayFinished(_)
                | AppEvent::ResetTranscriptForThreadSwitch
                | AppEvent::ResetTranscriptForThreadSwitchPreservingScreen
                | AppEvent::FinishPromptRevert { .. }
                | AppEvent::ManagedWorktreeCreated(_)
                | AppEvent::AgentsOverviewWorktreeCreated(_)
                | AppEvent::ConfirmAgentsOverviewAction { action: AgentsOverviewAction::Archive, .. }
                | AppEvent::RunAgentsOverviewAction { action: AgentsOverviewAction::Archive, .. }
                | AppEvent::ToggleAgentsOverviewPin { .. }
                | AppEvent::AgentsOverviewPinToggled { .. }
                | AppEvent::ThreadNameSaved { .. }
                | AppEvent::ConfigToggleSaved(_)
                | AppEvent::ArchivePrimaryChecked(..)
                | AppEvent::ArchiveFinished { .. }
                | AppEvent::ResetRemovedVoice(..)
                | AppEvent::OpenAgentsOverview
                | AppEvent::OpenAgentsOverviewFromKey(_)
                | AppEvent::ShowMoreAgentsOverview
                | AppEvent::AgentsOverviewGroupsUpdated
                | AppEvent::AgentsOverviewThreadsLoaded { .. }
                | AppEvent::AgentsOverviewUsageLoaded { .. }
                | AppEvent::AppendMessageHistoryEntry { .. }
                | AppEvent::BeginInitialHistoryReplayBuffer
                | AppEvent::BeginThreadSwitchHistoryReplayBuffer
                | AppEvent::EndInitialHistoryReplayBuffer
                | AppEvent::UserVerificationFinished { .. }
                | AppEvent::DynamicToolCallCompleted { .. }
                | AppEvent::DynamicToolThreadStarted { .. }
                | AppEvent::DynamicToolResumeFailed { .. }
                | AppEvent::ResolveCloudTaskRead { .. }
                | AppEvent::TaskToolsAvailable { .. }
                | AppEvent::ThreadTitleStarted { .. }
                | AppEvent::GeneratedThreadTitle { .. }
                | AppEvent::RecapStarted { .. }
                | AppEvent::RecapGenerated { .. }
                | AppEvent::FatalExitRequest(_)
        )
    }

    pub(in crate::app) fn misalignment_blocked(event: &AppEvent) -> bool {
        matches!(
            event,
            AppEvent::OpenAgentPicker
                | AppEvent::SelectAgentThread(_)
                | AppEvent::OpenSidebarAgent { .. }
                | AppEvent::StartSide { .. }
                | AppEvent::ForkCurrentSession { .. }
                | AppEvent::StartManagedWorktree {
                    mode: ManagedWorktreeMode::Fork,
                    ..
                }
                | AppEvent::RevertSessionForPromptEdit { .. }
                | AppEvent::SetThreadGoalDraft { .. }
                | AppEvent::SetThreadGoalStatus {
                    status: ThreadGoalStatus::Active,
                    ..
                }
        )
    }

    pub(in crate::app) fn is_windows_sandbox_event(event: &AppEvent) -> bool {
        matches!(
            event,
            AppEvent::OpenWindowsSandboxEnablePrompt { .. }
                | AppEvent::OpenWindowsSandboxFallbackPrompt { .. }
                | AppEvent::BeginWindowsSandboxElevatedSetup { .. }
                | AppEvent::BeginWindowsSandboxLegacySetup { .. }
                | AppEvent::EnableWindowsSandboxForAgentMode { .. }
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app_event::ExitMode;

    #[test]
    fn classify_groups_representative_events_into_domain_families() {
        assert_eq!(
            EventDispatcher::classify(&AppEvent::SystemSleep),
            EventFamily::ControlAndLifecycle
        );
        assert_eq!(
            EventDispatcher::classify(&AppEvent::Exit(ExitMode::Immediate)),
            EventFamily::ControlAndLifecycle
        );
        assert_eq!(
            EventDispatcher::classify(&AppEvent::OpenResumePicker),
            EventFamily::ThreadRouting
        );
        assert_eq!(
            EventDispatcher::classify(&AppEvent::FollowTranscript),
            EventFamily::ThreadRouting
        );
        assert_eq!(
            EventDispatcher::classify(&AppEvent::BeginInitialHistoryReplayBuffer),
            EventFamily::HistoryAndReplay
        );
        assert_eq!(
            EventDispatcher::classify(&AppEvent::StartManagedWorktree {
                mode: ManagedWorktreeMode::Fork,
                name: None,
            }),
            EventFamily::SessionAndWorktree
        );
        assert_eq!(
            EventDispatcher::classify(&AppEvent::OpenAgentsOverview),
            EventFamily::AgentsAndSide
        );
        assert_eq!(
            EventDispatcher::classify(&AppEvent::OpenWarnings),
            EventFamily::DiagnosticsAndWarnings
        );
    }

    #[test]
    fn offline_and_misalignment_policies_gate_expected_events() {
        assert!(EventDispatcher::offline_allowed(&AppEvent::RetryReconnect));
        assert!(EventDispatcher::offline_allowed(&AppEvent::OpenWarnings));
        assert!(!EventDispatcher::offline_allowed(&AppEvent::OpenResumePicker));
        assert!(!EventDispatcher::offline_allowed(&AppEvent::OpenAgentPicker));

        assert!(EventDispatcher::misalignment_blocked(
            &AppEvent::OpenAgentPicker
        ));
        assert!(EventDispatcher::misalignment_blocked(
            &AppEvent::StartManagedWorktree {
                mode: ManagedWorktreeMode::Fork,
                name: None,
            }
        ));
        assert!(!EventDispatcher::misalignment_blocked(
            &AppEvent::StartManagedWorktree {
                mode: ManagedWorktreeMode::New,
                name: None,
            }
        ));
        assert!(!EventDispatcher::misalignment_blocked(&AppEvent::OpenWarnings));
    }

    #[test]
    fn take_next_transition_drains_in_priority_order_and_respects_picker_readiness() {
        let mut dispatcher = EventDispatcher {
            open_resume_picker: true,
            working_directory_change: Some(working_directory::PendingWorkingDirectoryChange {
                source_thread_id: ThreadId::new(),
                source_cwd: codex_utils_absolute_path::AbsolutePathBuf::from_absolute_path(
                    if cfg!(windows) { r"C:\tmp\src" } else { "/tmp/src" },
                )
                .unwrap(),
                destination: codex_utils_absolute_path::AbsolutePathBuf::from_absolute_path(
                    if cfg!(windows) { r"C:\tmp\next" } else { "/tmp/next" },
                )
                .unwrap(),
            }),
            start_managed_worktree: Some((ManagedWorktreeMode::New, Some("wt".into()))),
            ..Default::default()
        };

        // Picker not ready yet: working directory change runs first and leaves picker armed.
        assert!(matches!(
            dispatcher.take_next_transition(/*resume_picker_ready*/ false),
            Some(LoopTransition::WorkingDirectoryChange(_))
        ));
        assert!(dispatcher.open_resume_picker);

        // Once picker is ready, it preempts worktree start.
        assert!(matches!(
            dispatcher.take_next_transition(/*resume_picker_ready*/ true),
            Some(LoopTransition::OpenResumePicker)
        ));
        assert!(!dispatcher.open_resume_picker);

        // Remaining transition drains cleanly and then returns None.
        assert!(matches!(
            dispatcher.take_next_transition(/*resume_picker_ready*/ true),
            Some(LoopTransition::StartManagedWorktree {
                mode: ManagedWorktreeMode::New,
                ..
            })
        ));
        assert!(dispatcher.take_next_transition(/*resume_picker_ready*/ true).is_none());
    }

    #[tokio::test]
    async fn dispatch_routes_events_through_family_handlers() -> color_eyre::eyre::Result<()> {
        use crate::app::AppRunControl;
        use crate::app::ExitReason;
        use crate::app_server_session::AppServerSession;
        use crate::app_server_session::ThreadParamsMode;
        use crate::backend_id::BackendId;
        use codex_app_server_client::AppServerClient;
        use codex_app_server_client::InProcessAppServerClient;

        let (mut app, mut tui, _events) =
            Box::pin(crate::app::tests::view_routing_tests::make_routed_test_app()).await?;
        let (client, _commands, _server_events) = InProcessAppServerClient::channel(/*capacity*/ 8);
        let mut app_server = AppServerSession::new(
            BackendId::new(),
            AppServerClient::InProcess(client),
            ThreadParamsMode::Embedded,
        );

        let open_outcome = EventDispatcher::dispatch(
            &mut app,
            &mut tui,
            &mut app_server,
            AppEvent::OpenResumePicker,
            /*from_agents_overview*/ false,
            /*sparkle_model*/ None,
        )?;
        assert!(matches!(
            open_outcome,
            super::super::DispatchOutcome::Done(AppRunControl::Continue)
        ));
        drop(open_outcome);
        assert!(app.dispatcher.open_resume_picker);

        let exit_outcome = EventDispatcher::dispatch(
            &mut app,
            &mut tui,
            &mut app_server,
            AppEvent::FatalExitRequest("stop-now".into()),
            /*from_agents_overview*/ false,
            /*sparkle_model*/ None,
        )?;
        assert!(matches!(
            exit_outcome,
            super::super::DispatchOutcome::Done(AppRunControl::Exit(
                ExitReason::Fatal(ref msg)
            )) if msg == "stop-now"
        ));
        Ok(())
    }
}
