use std::sync::Arc;

use chrono::DateTime;
use chrono::Utc;
use codex_analytics::TurnAnalyticsMetadata;
use codex_extension_api::ExtensionData;
use codex_extension_api::ExtensionDataInit;
use codex_extension_api::ThreadIdleCause;
use codex_extension_api::TurnStartPhase;
use codex_protocol::error::CodexErrorDetails;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::SubAgentSource;
use codex_protocol::protocol::TokenUsage;
use codex_protocol::protocol::TurnAbortReason;

use crate::session::emit_subagent_session_started;
use crate::session::session::AppServerClientMetadata;
use crate::session::session::Session;
use crate::session::turn_context::TurnContext;

impl Session {
    #[tracing::instrument(level = "trace", skip_all, fields(turn_id = %turn_context.sub_id, phase = ?phase))]
    pub(super) async fn emit_turn_start_lifecycle(
        self: &Arc<Self>,
        turn_context: &TurnContext,
        token_usage_at_turn_start: Option<&TokenUsage>,
        phase: TurnStartPhase,
    ) {
        let metadata: Arc<dyn TurnAnalyticsMetadata> = turn_context.turn_metadata_state.clone();
        turn_context.extension_data.insert(metadata);
        turn_context
            .extension_data
            .insert(turn_context.session_telemetry.clone());
        let collaboration_mode = turn_context.collaboration_mode();
        for contributor in self.services.extensions.turn_lifecycle_contributors() {
            if contributor.turn_start_phase(&self.services.thread_extension_data) != phase {
                continue;
            }
            contributor
                .on_turn_start(codex_extension_api::TurnStartInput {
                    turn_id: turn_context.sub_id.as_str(),
                    collaboration_mode: &collaboration_mode,
                    token_usage_at_turn_start,
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                    turn_store: turn_context.extension_data.as_ref(),
                    has_output_schema: turn_context.final_output_json_schema.is_some(),
                })
                .await;
        }
    }

    pub(super) async fn emit_turn_stop_lifecycle(&self, turn_store: &ExtensionData) {
        for contributor in self.services.extensions.turn_lifecycle_contributors() {
            contributor
                .on_turn_stop(codex_extension_api::TurnStopInput {
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                    turn_store,
                })
                .await;
        }
    }

    pub(crate) async fn emit_thread_idle_lifecycle_if_idle(&self, cause: ThreadIdleCause) {
        let cause = {
            if self.turn_coordinator.has_turn().await {
                return;
            }
            if self.is_interrupted() {
                ThreadIdleCause::Interrupted
            } else {
                cause
            }
        };
        if self.input_queue.has_trigger_turn_mailbox_items() {
            return;
        }

        for contributor in self.services.extensions.thread_lifecycle_contributors() {
            contributor
                .on_thread_idle(codex_extension_api::ThreadIdleInput {
                    cause,
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                })
                .await;
        }
    }

    pub(crate) async fn emit_thread_reattach_lifecycle(&self, reattach_data: &ExtensionDataInit) {
        for contributor in self.services.extensions.thread_lifecycle_contributors() {
            contributor
                .on_thread_reattach(codex_extension_api::ThreadReattachInput {
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                    reattach_data,
                })
                .await;
        }
    }

    pub(crate) async fn emit_thread_ready_lifecycle(&self, session_source: &SessionSource) {
        let contributors = self.services.extensions.thread_lifecycle_contributors();
        // Hook-free reviewers must reach their owner without suspending after registration.
        // Otherwise cancellation can strand the registered thread before cleanup is installed.
        if contributors.is_empty() {
            return;
        }
        let (config, history_initialization, history_mode) = self.thread_ready_config().await;
        for contributor in contributors {
            contributor
                .on_thread_ready(codex_extension_api::ThreadReadyInput {
                    config: config.as_ref(),
                    session_source,
                    history_initialization,
                    history_mode,
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                })
                .await;
        }
    }

    pub(crate) async fn emit_thread_resume_lifecycle(&self) {
        for contributor in self.services.extensions.thread_lifecycle_contributors() {
            contributor
                .on_thread_resume(codex_extension_api::ThreadResumeInput {
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                })
                .await;
        }
    }

    pub(crate) async fn emit_subagent_session_started(
        &self,
        session_source: &SessionSource,
        client_metadata: AppServerClientMetadata,
        resumed_created_at: Option<DateTime<Utc>>,
    ) {
        let SessionSource::SubAgent(source @ SubAgentSource::ThreadSpawn { .. }) = session_source
        else {
            return;
        };
        let config = self.thread_config_snapshot().await;
        emit_subagent_session_started(
            &self.services.analytics_events_client,
            client_metadata,
            self.session_id(),
            self.thread_id(),
            config.parent_thread_id,
            config,
            source.clone(),
            resumed_created_at,
        );
    }

    pub(super) async fn emit_turn_abort_lifecycle(
        &self,
        reason: TurnAbortReason,
        turn_store: &ExtensionData,
    ) {
        for contributor in self.services.extensions.turn_lifecycle_contributors() {
            contributor
                .on_turn_abort(codex_extension_api::TurnAbortInput {
                    reason: reason.clone(),
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                    turn_store,
                })
                .await;
        }
    }

    pub(crate) async fn emit_turn_error_lifecycle(
        &self,
        turn_context: &TurnContext,
        error: CodexErrorInfo,
        error_details: &CodexErrorDetails,
    ) {
        for contributor in self.services.extensions.turn_lifecycle_contributors() {
            contributor
                .on_turn_error(codex_extension_api::TurnErrorInput {
                    turn_id: turn_context.sub_id.as_str(),
                    error: error.clone(),
                    error_details,
                    session_store: &self.services.session_extension_data,
                    thread_store: &self.services.thread_extension_data,
                    turn_store: turn_context.extension_data.as_ref(),
                })
                .await;
        }
    }
}
