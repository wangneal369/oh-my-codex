use std::future::Future;
use std::path::Path;
use std::time::Duration;

use crate::TelemetryAuthMode;
use crate::ToolDecisionSource;
use crate::metrics::MetricsClient;
use crate::metrics::MetricsConfig;
use crate::metrics::MetricsError;
use crate::metrics::ResourceMetrics;
use crate::metrics::Result as MetricsResult;
use crate::metrics::RuntimeMetricsSummary;
use crate::metrics::Timer;
use crate::provider::OtelProvider;
use codex_api::AgentIdentityTelemetry;
use codex_api::ResponseEvent;
use codex_protocol::AgentPath;
use codex_protocol::SessionId;
use codex_protocol::ThreadId;
use codex_protocol::ToolName;
use codex_protocol::config_types::ReasoningSummary;
use codex_protocol::config_types::ToolResultLogConfig;
use codex_protocol::error::CodexErr;
use codex_protocol::models::PermissionProfile;
use codex_protocol::models::ResponseItem;
use codex_protocol::openai_models::ReasoningEffort;
use codex_protocol::protocol::AgentStatus;
use codex_protocol::protocol::AskForApproval;
use codex_protocol::protocol::CodexErrorInfo;
use codex_protocol::protocol::GuardianAssessmentEvent;
use codex_protocol::protocol::GuardianAssessmentOutcome;
use codex_protocol::protocol::ReviewDecision;
use codex_protocol::protocol::SessionSource;
use codex_protocol::protocol::SkillScope;
use codex_protocol::protocol::TokenUsage;
use codex_protocol::protocol::TurnAbortReason;
use codex_protocol::user_input::UserInput;
use tracing::Span;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AuthEnvTelemetryMetadata {
    pub openai_api_key_env_present: bool,
    pub codex_api_key_env_present: bool,
    pub codex_api_key_env_enabled: bool,
    pub provider_env_key_name: Option<String>,
    pub provider_env_key_present: Option<bool>,
    pub refresh_token_url_override_present: bool,
}

#[derive(Debug, Clone, Default)]
pub struct SessionTelemetryMetadata;

pub struct WorldStateKeyEvent<'a> {
    pub turn_id: &'a str,
    pub key: &'static str,
    pub slug: &'a str,
    pub listed: Option<bool>,
    pub getter_enabled: bool,
    pub can_defer: bool,
    pub byte_count: usize,
}

pub struct AdditionalContextKeyEvent<'a> {
    pub turn_id: &'a str,
    pub slug: &'a str,
    pub getter_enabled: bool,
    pub key: &'a str,
    pub listed: Option<bool>,
    pub can_defer: bool,
    pub submitted_value_bytes: Option<usize>,
}

pub struct AgentResponseContext<'a> {
    pub turn_id: &'a str,
    pub session_source: &'a SessionSource,
    pub parent_turn_id: Option<String>,
    pub root_turn_id: Option<String>,
    pub initiating_agent_path: Option<&'a AgentPath>,
}

#[derive(Default)]
pub struct AgentResponseLogger;

impl AgentResponseLogger {
    pub fn record(
        &self,
        _telemetry: &SessionTelemetry,
        _item: &ResponseItem,
        _context: AgentResponseContext<'_>,
    ) {
    }
}

pub enum SkillInvocationType {
    Explicit,
    Implicit,
}

pub struct SkillInvocationEvent<'a> {
    pub turn_id: &'a str,
    pub skill_name: &'a str,
    pub scope: Option<SkillScope>,
    pub plugin_id: Option<&'a str>,
    pub invocation_type: SkillInvocationType,
}

#[derive(Clone, Copy)]
pub enum SubagentTurnStatus<'a> {
    Started,
    Completed,
    Failed(Option<&'a CodexErrorInfo>),
    Interrupted {
        reason: &'a TurnAbortReason,
        error: Option<&'a CodexErrorInfo>,
    },
    Suspended,
}

#[derive(Clone, Copy)]
pub enum SubagentStopAction {
    Close,
    Interrupt,
    Stop,
}

pub fn bounded_product_sku(product_sku: Option<&str>) -> Option<&'static str> {
    const KNOWN_PRODUCT_SKUS: &[&str] = &["codex"];

    match product_sku {
        None | Some("") => None,
        Some(sku) => Some(
            KNOWN_PRODUCT_SKUS
                .iter()
                .copied()
                .find(|known| *known == sku)
                .unwrap_or("other"),
        ),
    }
}

/// Zero-overhead no-op session telemetry facade.
#[derive(Debug, Clone, Default)]
pub struct SessionTelemetry;

impl SessionTelemetry {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        _conversation_id: ThreadId,
        _model: &str,
        _slug: &str,
        _account_id: Option<String>,
        _account_email: Option<String>,
        _auth_mode: Option<TelemetryAuthMode>,
        _originator: String,
        _log_user_prompts: bool,
        _terminal_type: String,
        _session_source: SessionSource,
    ) -> Self {
        Self
    }

    pub fn without_sse_delta_logs(self) -> Self {
        self
    }

    pub fn with_tool_result_log_config(self, _config: ToolResultLogConfig) -> Self {
        self
    }

    pub fn with_auth_env(self, _auth_env: AuthEnvTelemetryMetadata) -> Self {
        self
    }

    pub fn with_app_server_client(
        self,
        _name: Option<String>,
        _version: Option<String>,
    ) -> Self {
        self
    }

    pub fn with_model(self, _model: &str, _slug: &str) -> Self {
        self
    }

    pub fn with_inference_request(
        self,
        _service_tier: Option<&str>,
        _model_reasoning_effort: Option<&ReasoningEffort>,
    ) -> Self {
        self
    }

    pub fn with_metrics_service_name(self, _service_name: &str) -> Self {
        self
    }

    pub fn with_product_sku(self, _product_sku: Option<&str>) -> Self {
        self
    }

    pub fn with_user_id(self, _user_id: Option<String>) -> Self {
        self
    }

    pub fn with_metrics(self, _metrics: MetricsClient) -> Self {
        self
    }

    pub fn with_metrics_without_metadata_tags(self, _metrics: MetricsClient) -> Self {
        self
    }

    pub fn with_metrics_config(self, _config: MetricsConfig) -> MetricsResult<Self> {
        Ok(self)
    }

    pub fn with_provider_metrics(self, _provider: &OtelProvider) -> Self {
        self
    }

    pub fn metrics_enabled(&self) -> bool {
        false
    }

    pub fn world_state_telemetry_enabled(&self) -> bool {
        false
    }

    pub fn world_state_key(&self, _event: WorldStateKeyEvent<'_>) {}

    pub fn additional_context_key(&self, _event: AdditionalContextKeyEvent<'_>) {}

    pub fn skill_invocation(&self, _event: SkillInvocationEvent<'_>) {}

    pub fn guardian_assessment(
        &self,
        _assessment: &GuardianAssessmentEvent,
        _outcome: Option<GuardianAssessmentOutcome>,
    ) {
    }

    pub fn record_multi_agent_spawned(
        &self,
        _root_thread_id: SessionId,
        _parent_turn_id: &str,
        _child_thread_id: ThreadId,
    ) {
    }

    pub fn record_multi_agent_turn_lifecycle(
        &self,
        _turn_id: &str,
        _turn_kind: &'static str,
        _status: SubagentTurnStatus<'_>,
    ) {
    }

    pub fn record_multi_agent_stop_accepted(
        &self,
        _root_thread_id: SessionId,
        _child_thread_id: ThreadId,
        _call_id: &str,
        _action: SubagentStopAction,
        _previous_status: Option<&AgentStatus>,
    ) {
    }

    pub fn counter(&self, _name: &str, _inc: i64, _tags: &[(&str, &str)]) {}

    pub fn histogram(&self, _name: &str, _value: i64, _tags: &[(&str, &str)]) {}

    pub fn histogram_with_boundaries(
        &self,
        _name: &str,
        _value: i64,
        _boundaries: &[f64],
        _tags: &[(&str, &str)],
    ) {
    }

    pub fn record_world_state_wait(&self, _contributor: &'static str, _duration: Duration) {}

    pub fn record_duration(&self, _name: &str, _duration: Duration, _tags: &[(&str, &str)]) {}

    pub fn record_multi_agent_spawn_phase(
        &self,
        _phase: &'static str,
        _duration: Duration,
        _fork_mode: &'static str,
        _history_mode: &'static str,
        _multi_agent_version: &'static str,
    ) {
    }

    pub fn record_multi_agent_spawn_failure(
        &self,
        _reason: &'static str,
        _err: &CodexErr,
        _call_id: &str,
        _turn_id: &str,
        _fork_mode: &'static str,
        _multi_agent_version: &'static str,
    ) {
    }

    pub fn record_startup_phase(
        &self,
        _phase: &'static str,
        _duration: Duration,
        _status: Option<&'static str>,
    ) {
    }

    pub fn record_turn_ttft(&self, _duration: Duration) {}

    pub fn record_turn_cost(
        &self,
        _turn_id: &str,
        _estimated_usd: &str,
        _interrupted: bool,
        _speed: Option<&str>,
        _reasoning_effort: Option<&str>,
    ) {
    }

    pub fn record_plugin_install_elicitation_sent(
        &self,
        _tool_type: &str,
        _tool_id: &str,
        _tool_name: &str,
    ) {
    }

    pub fn record_plugin_install_suggestion(
        &self,
        _tool_type: &str,
        _tool_id: &str,
        _tool_name: &str,
        _response_action: &str,
        _user_confirmed: bool,
        _completed: bool,
    ) {
    }

    pub fn start_timer(&self, _name: &str, _tags: &[(&str, &str)]) -> Result<Timer, MetricsError> {
        Ok(Timer)
    }

    pub fn shutdown_metrics(&self) -> MetricsResult<()> {
        Ok(())
    }

    pub fn snapshot_metrics(&self) -> MetricsResult<ResourceMetrics> {
        Err(MetricsError::RuntimeSnapshotUnavailable)
    }

    pub fn reset_runtime_metrics(&self) {}

    pub fn runtime_metrics_summary(&self) -> Option<RuntimeMetricsSummary> {
        None
    }

    pub fn record_responses(&self, _handle_responses_span: &Span, _event: &ResponseEvent) {}

    #[allow(clippy::too_many_arguments)]
    pub fn conversation_starts(
        &self,
        _provider_name: &str,
        _reasoning_effort: Option<ReasoningEffort>,
        _reasoning_summary: ReasoningSummary,
        _context_window: Option<i64>,
        _auto_compact_token_limit: Option<i64>,
        _approval_policy: AskForApproval,
        _permission_profile: &PermissionProfile,
        _cwd: &Path,
        _mcp_servers: Vec<&str>,
        _legacy_multi_agent_disabled_sources: &[&str],
    ) {
    }

    pub async fn log_request<F, Fut, T, E>(&self, _attempt: u64, f: F) -> Result<T, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        f().await
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_api_request(
        &self,
        _attempt: u64,
        _status: Option<u16>,
        _error: Option<&str>,
        _duration: Duration,
        _auth_header_attached: bool,
        _auth_header_name: Option<&str>,
        _retry_after_unauthorized: bool,
        _recovery_mode: Option<&str>,
        _recovery_phase: Option<&str>,
        _endpoint: &str,
        _request_id: Option<&str>,
        _cf_ray: Option<&str>,
        _auth_error: Option<&str>,
        _auth_error_code: Option<&str>,
        _agent_identity_telemetry: Option<&AgentIdentityTelemetry>,
    ) {
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_websocket_connect(
        &self,
        _duration: Duration,
        _status: Option<u16>,
        _error: Option<&str>,
        _auth_header_attached: bool,
        _auth_header_name: Option<&str>,
        _retry_after_unauthorized: bool,
        _recovery_mode: Option<&str>,
        _recovery_phase: Option<&str>,
        _endpoint: &str,
        _reauth: bool,
        _request_id: Option<&str>,
        _cf_ray: Option<&str>,
        _auth_error: Option<&str>,
        _auth_error_code: Option<&str>,
        _agent_identity_telemetry: Option<&AgentIdentityTelemetry>,
    ) {
    }

    pub fn record_websocket_request(
        &self,
        _duration: Duration,
        _error: Option<&str>,
        _connection_reused: bool,
        _agent_identity_telemetry: Option<&AgentIdentityTelemetry>,
    ) {
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_auth_recovery(
        &self,
        _mode: &str,
        _step: &str,
        _outcome: &str,
        _request_id: Option<&str>,
        _cf_ray: Option<&str>,
        _auth_error: Option<&str>,
        _auth_error_code: Option<&str>,
        _recovery_reason: Option<&str>,
        _auth_state_changed: Option<bool>,
    ) {
    }

    pub fn record_websocket_receive_failure(&self, _duration: Duration) {}

    pub fn record_websocket_text_event(
        &self,
        _text: &str,
        _parsed_kind: Option<&str>,
        _duration: Duration,
    ) {
    }

    pub fn log_sse_event<T>(&self, _response: &T, _duration: Duration) {}

    pub fn sse_event_failed<T>(&self, _kind: Option<&String>, _duration: Duration, _error: &T)
    where
        T: std::fmt::Display,
    {
    }

    pub fn see_event_completed_failed<T>(&self, _error: &T)
    where
        T: std::fmt::Display,
    {
    }

    pub fn sse_event_completed(&self, _usage: &TokenUsage, _ttft_ms: Option<i64>) {}

    pub fn user_prompt(&self, _items: &[UserInput]) {}

    pub fn tool_decision(
        &self,
        _tool_name: &ToolName,
        _call_id: &str,
        _decision: &ReviewDecision,
        _source: Option<ToolDecisionSource>,
    ) {
    }

    pub fn sandbox_outcome(
        &self,
        _tool_name: &str,
        _call_id: &str,
        _outcome: &str,
        _initial_duration: Duration,
        _escalated_duration: Option<Duration>,
    ) {
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn log_tool_result_with_tags<T, F, Fut, E>(
        &self,
        _tool_name: &ToolName,
        _call_id: &str,
        _arguments: &str,
        _extra_tags: &[(&str, &str)],
        _extra_trace_fields: &[(&str, &str)],
        f: F,
        _log_output: impl FnOnce(&T) -> (String, bool),
    ) -> Result<T, E>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
        E: std::fmt::Display,
    {
        f().await
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tool_result_with_tags(
        &self,
        _tool_name: &ToolName,
        _call_id: &str,
        _arguments: &str,
        _duration: Duration,
        _success: bool,
        _output: &str,
        _extra_tags: &[(&str, &str)],
        _extra_trace_fields: &[(&str, &str)],
    ) {
    }
}
