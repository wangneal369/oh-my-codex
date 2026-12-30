//! Handles persistent thread-settings updates and serializes their persistence
//! with checkpoints written directly to storage.

use super::session::Session;
use super::session::SessionSettingsCommit;
use super::session::SessionSettingsUpdate;
use super::step_settings::StepSettingsUpdate;
use crate::WithTurnExtensionData;
use crate::codex_thread::ThreadConfigSnapshot;
use crate::config::ConstraintResult;
use codex_code_mode::normalize_code_mode_identifier;
use codex_extension_api::ExtensionDataInit;
use codex_history::RolloutItem;
use codex_protocol::capabilities::SelectedCapabilityRoot;
use codex_protocol::config_types::ApprovalsReviewer;
use codex_protocol::dynamic_tools::DynamicToolFunctionSpec;
use codex_protocol::dynamic_tools::DynamicToolNamespaceSpec;
use codex_protocol::dynamic_tools::DynamicToolNamespaceTool;
use codex_protocol::dynamic_tools::DynamicToolSpec;
use codex_protocol::error::CodexErr;
use codex_protocol::error::Result as CodexResult;
use codex_protocol::protocol::Event;
use codex_protocol::protocol::EventMsg;
use codex_protocol::protocol::ThreadSettingsAppliedEvent;
use codex_protocol::protocol::ThreadSettingsOverrides;
use codex_protocol::protocol::ThreadSettingsSnapshot;
use codex_thread_store::ThreadStoreError;
use codex_thread_store::ThreadStoreResult;
use codex_tools::ToolName;
use codex_tools::code_mode_name_for_tool_name;
use std::collections::HashMap;
use std::sync::Arc;
use tokio::sync::OwnedSemaphorePermit;
use tokio::sync::SemaphorePermit;

impl Session {
    /// Persist before publishing so a failed write cannot change the running catalog.
    pub(crate) async fn replace_dynamic_tools(
        &self,
        tools: Vec<DynamicToolSpec>,
    ) -> CodexResult<()> {
        if self.tool_policy.dynamic_tools_only {
            return Err(CodexErr::UnsupportedOperation(
                "Dynamic tools are fixed by the startup tool policy.".into(),
            ));
        }
        let _settings_guard = acquire_persistence_lock(self).await;
        if let Some(live_thread) = self.live_thread() {
            let config = self.get_config().await;
            if !config.allow_persistent_dynamic_tool_updates {
                return Err(CodexErr::UnsupportedOperation(
                    "The host has disabled dynamic tool updates for persistent threads.".into(),
                ));
            }
            {
                let mut state = self.state.lock().await;
                if !state.dynamic_tools_write_pending
                    && DynamicToolCatalog(&state.persisted_dynamic_tools)
                        == DynamicToolCatalog(&tools)
                {
                    // Keep the persisted order and undo any temporary resume override.
                    state.session_configuration.dynamic_tools =
                        Arc::clone(&state.persisted_dynamic_tools);
                    return Ok(());
                }
                state.dynamic_tools_write_pending = true;
            }
            let persistence_error = |error: ThreadStoreError| match error {
                ThreadStoreError::Unsupported { .. } => {
                    CodexErr::UnsupportedOperation(error.to_string())
                }
                _ => CodexErr::Fatal(format!("failed to replace dynamic tools: {error}")),
            };
            live_thread
                .append_items(&[RolloutItem::DynamicToolsUpdated {
                    thread_id: self.thread_id(),
                    tools: tools.clone(),
                }])
                .await
                .map_err(persistence_error)?;
            live_thread.flush().await.map_err(persistence_error)?;
        }
        let tools = Arc::from(tools);
        let mut state = self.state.lock().await;
        state.dynamic_tools_write_pending = false;
        state.persisted_dynamic_tools = Arc::clone(&tools);
        state.session_configuration.dynamic_tools = tools;
        Ok(())
    }

    /// Captures and flushes current settings under the shared persistence permit.
    pub(crate) async fn checkpoint_thread_settings(&self) -> ThreadStoreResult<()> {
        let _settings_guard = acquire_persistence_lock(self).await;
        if let Some(live_thread) = self.live_thread() {
            live_thread
                .append_items(&[RolloutItem::EventMsg(applied_event(self).await)])
                .await?;
            live_thread.flush().await?;
        }
        Ok(())
    }
}

/// A borrowed catalog whose equality ignores order when tool names are unambiguous.
struct DynamicToolCatalog<'a>(&'a [DynamicToolSpec]);

impl PartialEq for DynamicToolCatalog<'_> {
    fn eq(&self, other: &Self) -> bool {
        if self.0 == other.0 {
            return true;
        }
        if self.0.len() != other.0.len() {
            return false;
        }

        self.index()
            .is_some_and(|index| other.index() == Some(index))
    }
}

#[derive(Default, PartialEq)]
struct CatalogIndex<'a> {
    namespaces: HashMap<&'a str, &'a str>,
    functions: HashMap<String, (Option<&'a str>, &'a DynamicToolFunctionSpec)>,
}

impl<'a> DynamicToolCatalog<'a> {
    // Code Mode takes the first function with a given normalized name. A reorder
    // can change the winner, so collisions prevent an order-independent comparison.
    fn index(&self) -> Option<CatalogIndex<'a>> {
        let mut catalog = CatalogIndex::default();
        let mut add = |namespace: Option<&'a str>, tool: &'a DynamicToolFunctionSpec| {
            let name = ToolName::new(namespace.map(str::to_owned), &tool.name);
            let key = normalize_code_mode_identifier(&code_mode_name_for_tool_name(&name));
            catalog
                .functions
                .insert(key, (namespace, tool))
                .is_none()
                .then_some(())
        };
        for spec in self.0 {
            match spec {
                DynamicToolSpec::Function(tool) => add(None, tool)?,
                DynamicToolSpec::Namespace(DynamicToolNamespaceSpec {
                    name,
                    description,
                    tools,
                }) => {
                    if catalog.namespaces.insert(name, description).is_some() {
                        return None;
                    }
                    for DynamicToolNamespaceTool::Function(tool) in tools {
                        add(Some(name), tool)?;
                    }
                }
            }
        }
        Some(catalog)
    }
}

/// Core thread-settings update composing protocol overrides with the two
/// core-only runtime fields that do not cross the wire protocol.
#[derive(Clone, Default)]
pub struct ThreadSettingsUpdate {
    /// Protocol-level thread-settings overrides.
    pub overrides: ThreadSettingsOverrides,
    /// Replaces the data captured by future turns. Omission preserves it.
    pub turn_extension_init: Option<ExtensionDataInit>,
    /// Retained selection when restoring an effective reviewer forced by policy.
    pub requested_approvals_reviewer: Option<ApprovalsReviewer>,
}

impl From<ThreadSettingsOverrides> for ThreadSettingsUpdate {
    fn from(overrides: ThreadSettingsOverrides) -> Self {
        Self {
            overrides,
            turn_extension_init: None,
            requested_approvals_reviewer: None,
        }
    }
}

impl From<WithTurnExtensionData<ThreadSettingsOverrides>> for ThreadSettingsUpdate {
    fn from(value: WithTurnExtensionData<ThreadSettingsOverrides>) -> Self {
        Self {
            overrides: value.request,
            turn_extension_init: value.turn_extension_init,
            requested_approvals_reviewer: None,
        }
    }
}

/// Applies standalone thread settings. The caller holds the persistence permit through notification.
pub(super) async fn update(
    session: &Session,
    overrides: impl Into<WithTurnExtensionData<ThreadSettingsOverrides>>,
    reply_requested: bool,
) -> ConstraintResult<SessionSettingsCommit> {
    let mut updates = prepare_update(
        overrides.into(),
        &session.services.selected_capability_roots,
    );
    updates.persist_effort = updates.step_settings.effort.is_some()
        || updates.step_settings.collaboration_mode.is_some();
    updates.host_acceptance_in_reply = reply_requested;
    let commit = session.update_settings(updates).await?;
    let has_running_turn = session
        .turn_coordinator
        .read_active_turn(|active| active.is_some_and(|turn| turn.running().is_some()))
        .await;
    // A registered running task retains its lineage so it can be recovered after a daemon
    // restart. Reservations and finishing turns have no interrupted work to continue.
    if !has_running_turn {
        session.state.lock().await.last_started_turn_id = None;
    }
    Ok(commit)
}

impl Session {
    /// Preview the settings Core would save without mutating live session state.
    pub(crate) async fn preview_thread_settings_overrides(
        &self,
        overrides: impl Into<ThreadSettingsUpdate>,
    ) -> ConstraintResult<ThreadConfigSnapshot> {
        let updates = prepare_update(overrides, &self.services.selected_capability_roots);
        self.preview_settings(&updates).await
    }

    /// Restores thread-owned mutable settings captured from another loaded runtime.
    pub(crate) async fn restore_thread_settings(
        &self,
        settings: impl Into<ThreadSettingsUpdate>,
    ) -> ConstraintResult<()> {
        let updates = prepare_update(settings, &self.services.selected_capability_roots);
        let commit = self.update_settings(updates).await?;
        if let Some(accepted) = commit.host_acceptance {
            let _ = accepted.await;
        }
        Ok(())
    }
}

/// Converts protocol or core thread-settings overrides into the internal settings update shape.
pub(super) fn prepare_update(
    overrides: impl Into<ThreadSettingsUpdate>,
    roots: &[SelectedCapabilityRoot],
) -> SessionSettingsUpdate {
    let ThreadSettingsUpdate {
        overrides,
        turn_extension_init,
        requested_approvals_reviewer,
    } = overrides.into();
    let ThreadSettingsOverrides {
        request_country,
        environments: environment_requests,
        runtime_workspace_roots,
        profile_workspace_roots,
        approval_policy,
        approvals_reviewer,
        sandbox_policy,
        permission_profile,
        active_permission_profile,
        windows_sandbox_level,
        model,
        effort,
        summary,
        service_tier,
        collaboration_mode,
        personality,
        disabled_plugin_ids,
    } = overrides;
    SessionSettingsUpdate {
        requested_approvals_reviewer,
        turn_extension_init,
        step_settings: StepSettingsUpdate {
            request_country,
            model,
            effort,
            collaboration_mode,
            reasoning_summary: summary,
            service_tier,
            personality,
            approval_policy,
            approvals_reviewer,
        },
        environments: environment_requests.map(|requests| requests.select(roots)),
        runtime_workspace_roots,
        profile_workspace_roots,
        sandbox_policy,
        permission_profile,
        active_permission_profile,
        windows_sandbox_level,
        disabled_plugin_ids,
        ..Default::default()
    }
}

/// Orders checkpoint publication with settings and history writes that must survive replay.
pub(super) async fn acquire_persistence_lock(session: &Session) -> SemaphorePermit<'_> {
    session
        .thread_settings_persistence
        .acquire()
        .await
        .unwrap_or_else(|_| unreachable!("thread settings persistence semaphore is never closed"))
}

/// Keep checkpoint ordering when a history write outlives its caller.
pub(super) async fn acquire_owned_persistence_lock(session: &Session) -> OwnedSemaphorePermit {
    Arc::clone(&session.thread_settings_persistence)
        .acquire_owned()
        .await
        .unwrap_or_else(|_| unreachable!("thread settings persistence semaphore is never closed"))
}

/// Applies persistent settings and emits the resulting thread-owned snapshot.
pub(super) async fn apply_update(
    session: &Session,
    submission_id: String,
    updates: SessionSettingsUpdate,
) -> ConstraintResult<()> {
    let _settings_guard = acquire_persistence_lock(session).await;
    let commit = session.update_settings(updates).await?;
    emit_applied(session, submission_id, commit.snapshot).await;
    Ok(())
}

/// Emits the snapshot published by one successful settings update.
pub(super) async fn emit_applied(
    session: &Session,
    submission_id: String,
    snapshot: ThreadSettingsSnapshot,
) {
    let msg = EventMsg::ThreadSettingsApplied(ThreadSettingsAppliedEvent {
        thread_id: Some(session.thread_id()),
        thread_settings: snapshot,
    });
    session
        .send_event_raw_without_materializing_rollout(Event {
            id: submission_id,
            msg,
        })
        .await;
}

/// Builds a current thread-owned snapshot for storage checkpoints.
pub(super) async fn applied_event(session: &Session) -> EventMsg {
    EventMsg::ThreadSettingsApplied(ThreadSettingsAppliedEvent {
        thread_id: Some(session.thread_id()),
        thread_settings: session.thread_settings_snapshot().await,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::tests::make_session_and_context_with_rx;
    use codex_protocol::RequestCountry;
    use codex_protocol::config_types::Personality;
    use codex_protocol::config_types::ReasoningSummary;
    use codex_protocol::openai_models::ReasoningEffort;
    use codex_protocol::protocol::AskForApproval;
    use pretty_assertions::assert_eq;

    #[test]
    fn prepare_update_unifies_protocol_and_core_overrides() {
        let mut init = ExtensionDataInit::new();
        init.insert(42u32);
        let overrides = ThreadSettingsOverrides {
            request_country: Some(RequestCountry::from_iso_code("US").expect("valid country")),
            approval_policy: Some(AskForApproval::Never),
            approvals_reviewer: Some(ApprovalsReviewer::AutoReview),
            model: Some("gpt-5.4".into()),
            effort: Some(Some(ReasoningEffort::High)),
            summary: Some(ReasoningSummary::Detailed),
            service_tier: Some(None),
            personality: Some(Personality::Pragmatic),
            disabled_plugin_ids: Some(vec!["plugin-a".into()]),
            ..Default::default()
        };

        let from_protocol = prepare_update(overrides.clone(), &[]);
        let from_with_ext = prepare_update(
            WithTurnExtensionData::new(overrides.clone(), init.clone()),
            &[],
        );
        let from_core = prepare_update(
            ThreadSettingsUpdate {
                overrides,
                turn_extension_init: Some(init),
                requested_approvals_reviewer: Some(ApprovalsReviewer::User),
            },
            &[],
        );

        assert_eq!(from_protocol.requested_approvals_reviewer, None);
        assert!(from_protocol.turn_extension_init.is_none());
        assert_eq!(from_with_ext.requested_approvals_reviewer, None);
        assert_eq!(
            from_with_ext
                .turn_extension_init
                .as_ref()
                .and_then(|init| init.get::<u32>())
                .as_deref(),
            Some(&42)
        );
        assert_eq!(
            from_core.requested_approvals_reviewer,
            Some(ApprovalsReviewer::User)
        );
        assert_eq!(
            from_core
                .turn_extension_init
                .as_ref()
                .and_then(|init| init.get::<u32>())
                .as_deref(),
            Some(&42)
        );

        assert_eq!(from_protocol.step_settings.approval_policy, Some(AskForApproval::Never));
        assert_eq!(from_protocol.step_settings.approvals_reviewer, Some(ApprovalsReviewer::AutoReview));
        assert_eq!(from_protocol.step_settings.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(from_protocol.step_settings.effort, Some(Some(ReasoningEffort::High)));
        assert_eq!(from_protocol.step_settings.reasoning_summary, Some(ReasoningSummary::Detailed));
        assert_eq!(from_protocol.step_settings.service_tier, Some(None));
        assert_eq!(from_protocol.step_settings.personality, Some(Personality::Pragmatic));
        assert_eq!(from_protocol.disabled_plugin_ids.as_deref(), Some(&["plugin-a".to_string()][..]));

        assert_eq!(from_with_ext.step_settings.approval_policy, Some(AskForApproval::Never));
        assert_eq!(from_with_ext.step_settings.approvals_reviewer, Some(ApprovalsReviewer::AutoReview));
        assert_eq!(from_with_ext.step_settings.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(from_with_ext.step_settings.effort, Some(Some(ReasoningEffort::High)));
        assert_eq!(from_with_ext.step_settings.reasoning_summary, Some(ReasoningSummary::Detailed));
        assert_eq!(from_with_ext.step_settings.service_tier, Some(None));
        assert_eq!(from_with_ext.step_settings.personality, Some(Personality::Pragmatic));
        assert_eq!(from_with_ext.disabled_plugin_ids.as_deref(), Some(&["plugin-a".to_string()][..]));

        assert_eq!(from_core.step_settings.approval_policy, Some(AskForApproval::Never));
        assert_eq!(from_core.step_settings.approvals_reviewer, Some(ApprovalsReviewer::AutoReview));
        assert_eq!(from_core.step_settings.model.as_deref(), Some("gpt-5.4"));
        assert_eq!(from_core.step_settings.effort, Some(Some(ReasoningEffort::High)));
        assert_eq!(from_core.step_settings.reasoning_summary, Some(ReasoningSummary::Detailed));
        assert_eq!(from_core.step_settings.service_tier, Some(None));
        assert_eq!(from_core.step_settings.personality, Some(Personality::Pragmatic));
        assert_eq!(from_core.disabled_plugin_ids.as_deref(), Some(&["plugin-a".to_string()][..]));
    }

    #[tokio::test]
    async fn preview_apply_and_restore_are_equivalent_through_unified_pipeline() {
        let (session, _turn, _events) = make_session_and_context_with_rx().await;
        // Seed explicit baseline values so restoring the baseline verifies round-trip restore
        // for summary and personality instead of leaving None fields unchanged.
        session
            .restore_thread_settings(ThreadSettingsOverrides {
                summary: Some(ReasoningSummary::Auto),
                personality: Some(Personality::Friendly),
                ..Default::default()
            })
            .await
            .expect("seed baseline");
        let baseline = session.restorable_thread_settings().await;
        let before = session.thread_config_snapshot().await;

        let mut ext_init = ExtensionDataInit::new();
        ext_init.insert(String::from("marker-value"));
        let candidate = ThreadSettingsUpdate {
            overrides: ThreadSettingsOverrides {
                approval_policy: Some(AskForApproval::Never),
                summary: Some(ReasoningSummary::Detailed),
                personality: Some(Personality::Pragmatic),
                disabled_plugin_ids: Some(vec!["disabled-one".into()]),
                ..Default::default()
            },
            turn_extension_init: Some(ext_init),
            requested_approvals_reviewer: Some(ApprovalsReviewer::User),
        };

        let preview = session
            .preview_thread_settings_overrides(candidate.clone())
            .await
            .expect("valid override preview");
        let still_before = session.thread_config_snapshot().await;
        assert_eq!(still_before.approval_policy, before.approval_policy);
        assert_eq!(still_before.reasoning_summary, before.reasoning_summary);
        assert_eq!(still_before.personality, before.personality);
        assert_eq!(still_before.disabled_plugin_ids, before.disabled_plugin_ids);

        session
            .restore_thread_settings(candidate)
            .await
            .expect("restore candidate");
        let after = session.thread_config_snapshot().await;
        assert_eq!(after.approval_policy, preview.approval_policy);
        assert_eq!(after.reasoning_summary, preview.reasoning_summary);
        assert_eq!(after.personality, preview.personality);
        assert_eq!(after.disabled_plugin_ids, preview.disabled_plugin_ids);
        assert_eq!(
            after.turn_extension_init.get::<String>().as_deref().map(String::as_str),
            Some("marker-value")
        );

        let captured = session.restorable_thread_settings().await;
        assert_eq!(
            captured.requested_approvals_reviewer,
            Some(ApprovalsReviewer::User)
        );
        assert_eq!(
            captured.overrides.disabled_plugin_ids.as_deref(),
            Some(&["disabled-one".to_string()][..])
        );

        session
            .restore_thread_settings(baseline)
            .await
            .expect("restore baseline");
        let restored = session.thread_config_snapshot().await;
        assert_eq!(restored.approval_policy, before.approval_policy);
        assert_eq!(restored.disabled_plugin_ids, before.disabled_plugin_ids);
        assert_eq!(restored.reasoning_summary, before.reasoning_summary);
        assert_eq!(restored.personality, before.personality);
    }
}
