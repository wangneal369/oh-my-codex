use std::collections::HashMap;
use std::future::Future;
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use crate::config::OtelExporter;
use codex_utils_string::sanitize_metric_tag_value;
use thiserror::Error;

pub type Result<T> = std::result::Result<T, MetricsError>;

#[derive(Debug, Error)]
pub enum MetricsError {
    #[error("operation metrics exceed the metadata size or tag count limit")]
    OperationMetadataTooLarge,
    #[error("metric name cannot be empty")]
    EmptyMetricName,
    #[error("metric name contains invalid characters: {name}")]
    InvalidMetricName { name: String },
    #[error("{label} cannot be empty")]
    EmptyTagComponent { label: String },
    #[error("{label} contains invalid characters: {value}")]
    InvalidTagComponent { label: String, value: String },
    #[error("metrics exporter is disabled")]
    ExporterDisabled,
    #[error("counter increment must be non-negative for {name}: {inc}")]
    NegativeCounterIncrement { name: String, inc: i64 },
    #[error("invalid OTLP metrics configuration: {message}")]
    InvalidConfig { message: String },
    #[error("runtime metrics snapshot reader is not enabled")]
    RuntimeSnapshotUnavailable,
}

#[derive(Clone, Debug)]
pub enum MetricsExporter {
    Otlp(OtelExporter),
}

#[derive(Clone, Debug)]
pub struct MetricsConfig {
    pub(crate) http_client_factory: codex_http_client::HttpClientFactory,
    pub(crate) resource_attributes: HashMap<String, String>,
}

impl MetricsConfig {
    pub fn with_http_client_factory(
        mut self,
        factory: codex_http_client::HttpClientFactory,
    ) -> Self {
        self.http_client_factory = factory;
        self
    }

    pub fn otlp(
        _environment: impl Into<String>,
        _service_name: impl Into<String>,
        _service_version: impl Into<String>,
        _exporter: OtelExporter,
    ) -> Self {
        Self {
            http_client_factory: codex_http_client::HttpClientFactory::new(
                codex_http_client::OutboundProxyPolicy::ReqwestDefault,
            ),
            resource_attributes: HashMap::new(),
        }
    }

    pub fn with_resource_attributes(mut self, attributes: HashMap<String, String>) -> Self {
        self.resource_attributes = attributes;
        self
    }

    pub fn with_export_interval(self, _interval: Duration) -> Self {
        self
    }

    pub fn with_runtime_reader(self) -> Self {
        self
    }

    pub fn with_tag(self, key: impl Into<String>, value: impl Into<String>) -> Result<Self> {
        let key = key.into();
        let value = value.into();
        validate_tag_key(&key)?;
        validate_tag_value(&value)?;
        Ok(self)
    }
}

/// Placeholder snapshot type returned only as `Err(MetricsError::RuntimeSnapshotUnavailable)`.
#[derive(Clone, Debug, Default)]
pub struct ResourceMetrics;

#[derive(Clone, Debug, Default)]
pub struct MetricsClient;

impl MetricsClient {
    pub fn new(_config: MetricsConfig) -> Result<Self> {
        Ok(Self)
    }

    pub fn counter(&self, _name: &str, _inc: i64, _tags: &[(&str, &str)]) -> Result<()> {
        Ok(())
    }

    pub fn counter_with_analytics_consent(
        &self,
        _name: &str,
        _inc: i64,
        _tags: &[(&str, &str)],
        _analytics_enabled: bool,
    ) -> Result<()> {
        Ok(())
    }

    pub fn counter_with_description(
        &self,
        _name: &str,
        _description: &str,
        _inc: i64,
        _tags: &[(&str, &str)],
    ) -> Result<()> {
        Ok(())
    }

    pub fn histogram(&self, _name: &str, _value: i64, _tags: &[(&str, &str)]) -> Result<()> {
        Ok(())
    }

    pub fn histogram_with_boundaries(
        &self,
        _name: &str,
        _value: i64,
        _boundaries: &[f64],
        _tags: &[(&str, &str)],
    ) -> Result<()> {
        Ok(())
    }

    pub fn gauge(&self, _name: &str, _value: i64, _tags: &[(&str, &str)]) -> Result<()> {
        Ok(())
    }

    pub fn gauge_with_description(
        &self,
        _name: &str,
        _description: &str,
        _value: i64,
        _tags: &[(&str, &str)],
    ) -> Result<()> {
        Ok(())
    }

    pub fn register_observable_gauge_with_description(
        &self,
        _name: &str,
        _description: &str,
        _observe: impl Fn() -> i64 + Send + Sync + 'static,
        _tags: &[(&str, &str)],
    ) -> Result<()> {
        Ok(())
    }

    pub fn record_duration(
        &self,
        _name: &str,
        _duration: Duration,
        _tags: &[(&str, &str)],
    ) -> Result<()> {
        Ok(())
    }

    pub fn record_duration_seconds_with_description(
        &self,
        _name: &str,
        _description: &str,
        _duration: Duration,
        _tags: &[(&str, &str)],
    ) -> Result<()> {
        Ok(())
    }

    pub fn start_timer(&self, _name: &str, _tags: &[(&str, &str)]) -> Result<Timer> {
        Ok(Timer)
    }

    pub fn snapshot(&self) -> Result<ResourceMetrics> {
        Err(MetricsError::RuntimeSnapshotUnavailable)
    }

    pub fn disable_global_recording(&self) {}

    pub fn shutdown(&self) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Default)]
pub struct Timer;

impl Timer {
    pub fn record(&self, _additional_tags: &[(&str, &str)]) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RuntimeMetricTotals {
    pub count: u64,
    pub duration_ms: u64,
}

impl RuntimeMetricTotals {
    pub fn is_empty(self) -> bool {
        self.count == 0 && self.duration_ms == 0
    }

    pub fn merge(&mut self, other: Self) {
        self.count = self.count.saturating_add(other.count);
        self.duration_ms = self.duration_ms.saturating_add(other.duration_ms);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct RuntimeMetricsSummary {
    pub tool_calls: RuntimeMetricTotals,
    pub api_calls: RuntimeMetricTotals,
    pub streaming_events: RuntimeMetricTotals,
    pub websocket_calls: RuntimeMetricTotals,
    pub websocket_events: RuntimeMetricTotals,
    pub responses_api_overhead_ms: u64,
    pub responses_api_inference_time_ms: u64,
    pub responses_api_engine_iapi_ttft_ms: u64,
    pub responses_api_engine_service_ttft_ms: u64,
    pub responses_api_engine_iapi_tbt_ms: f64,
    pub responses_api_engine_service_tbt_ms: f64,
    pub turn_ttft_ms: u64,
    pub turn_ttfm_ms: u64,
}

impl RuntimeMetricsSummary {
    pub fn is_empty(self) -> bool {
        self.tool_calls.is_empty()
            && self.api_calls.is_empty()
            && self.streaming_events.is_empty()
            && self.websocket_calls.is_empty()
            && self.websocket_events.is_empty()
            && self.responses_api_overhead_ms == 0
            && self.responses_api_inference_time_ms == 0
            && self.responses_api_engine_iapi_ttft_ms == 0
            && self.responses_api_engine_service_ttft_ms == 0
            && self.responses_api_engine_iapi_tbt_ms == 0.0
            && self.responses_api_engine_service_tbt_ms == 0.0
            && self.turn_ttft_ms == 0
            && self.turn_ttfm_ms == 0
    }

    pub fn merge(&mut self, other: Self) {
        self.tool_calls.merge(other.tool_calls);
        self.api_calls.merge(other.api_calls);
        self.streaming_events.merge(other.streaming_events);
        self.websocket_calls.merge(other.websocket_calls);
        self.websocket_events.merge(other.websocket_events);
        if other.responses_api_overhead_ms > 0 {
            self.responses_api_overhead_ms = other.responses_api_overhead_ms;
        }
        if other.responses_api_inference_time_ms > 0 {
            self.responses_api_inference_time_ms = other.responses_api_inference_time_ms;
        }
        if other.responses_api_engine_iapi_ttft_ms > 0 {
            self.responses_api_engine_iapi_ttft_ms = other.responses_api_engine_iapi_ttft_ms;
        }
        if other.responses_api_engine_service_ttft_ms > 0 {
            self.responses_api_engine_service_ttft_ms = other.responses_api_engine_service_ttft_ms;
        }
        if other.responses_api_engine_iapi_tbt_ms > 0.0 {
            self.responses_api_engine_iapi_tbt_ms = other.responses_api_engine_iapi_tbt_ms;
        }
        if other.responses_api_engine_service_tbt_ms > 0.0 {
            self.responses_api_engine_service_tbt_ms = other.responses_api_engine_service_tbt_ms;
        }
        if other.turn_ttft_ms > 0 {
            self.turn_ttft_ms = other.turn_ttft_ms;
        }
        if other.turn_ttfm_ms > 0 {
            self.turn_ttfm_ms = other.turn_ttfm_ms;
        }
    }

    pub fn responses_api_summary(&self) -> RuntimeMetricsSummary {
        Self {
            responses_api_overhead_ms: self.responses_api_overhead_ms,
            responses_api_inference_time_ms: self.responses_api_inference_time_ms,
            responses_api_engine_iapi_ttft_ms: self.responses_api_engine_iapi_ttft_ms,
            responses_api_engine_service_ttft_ms: self.responses_api_engine_service_ttft_ms,
            responses_api_engine_iapi_tbt_ms: self.responses_api_engine_iapi_tbt_ms,
            responses_api_engine_service_tbt_ms: self.responses_api_engine_service_tbt_ms,
            ..RuntimeMetricsSummary::default()
        }
    }
}

macro_rules! catalog_dimension {
    (
        $(#[$meta:meta])* $name:ident {
            $($(#[$variant_meta:meta])* $variant:ident => $label:literal),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum $name {
            $($(#[$variant_meta])* $variant),+
        }

        impl $name {
            const LABELS: &'static [&'static str] = &[$($label),+];

            pub fn as_str(self) -> &'static str {
                Self::LABELS[self as usize]
            }
        }
    };
}

catalog_dimension! {
    #[derive(Default)]
    CatalogLookupPurpose {
        #[default]
        Foreground => "foreground",
        ThreadStart => "thread_start",
        ColdResume => "cold_resume",
        Warmup => "warmup",
        Maintenance => "maintenance",
    }
}

catalog_dimension! {
    CatalogLookupResult {
        Hit => "hit",
        Miss => "miss",
        Bypass => "bypass",
        Error => "error",
        Fallback => "fallback",
    }
}

catalog_dimension! {
    CatalogLookupSource {
        CoreMemory => "core_memory",
        StartupMemory => "startup_memory",
        SharedCache => "shared_cache",
        Disk => "disk",
        OtherCache => "other_cache",
        Endpoint => "endpoint",
        Fallback => "fallback",
        None => "none",
    }
}

impl CatalogLookupPurpose {
    pub async fn scope<F: Future>(self, future: F) -> F::Output {
        future.await
    }

    pub async fn scope_with_endpoint<F: Future>(self, _endpoint: String, future: F) -> F::Output {
        future.await
    }

    pub fn dispatch_target(_matches_endpoint: impl FnOnce(&str) -> bool) -> &'static str {
        "unclassified"
    }

    pub fn current() -> Self {
        Self::default()
    }
}

pub const APP_VERSION_TAG: &str = "app.version";
pub const AUTH_MODE_TAG: &str = "auth_mode";
pub const MODEL_TAG: &str = "model";
pub const ORIGINATOR_TAG: &str = "originator";
pub const SERVICE_NAME_TAG: &str = "service_name";
pub const SESSION_SOURCE_TAG: &str = "session_source";

const OTHER_ORIGINATOR_TAG_VALUE: &str = "other";
const KNOWN_ORIGINATOR_TAG_VALUES: &[&str] = &[
    "codex_desktop",
    "codex-app-server",
    "codex_mcp_server",
    "codex_cli_rs",
    "codex-tui",
    "codex_vscode",
    "none",
    "codex_exec",
    "codex-cli",
    "codex_sdk_ts",
    "codex-app-server-sdk",
];

pub fn bounded_originator_tag_value(originator: &str) -> &'static str {
    let sanitized = sanitize_metric_tag_value(originator);
    KNOWN_ORIGINATOR_TAG_VALUES
        .iter()
        .copied()
        .find(|known| *known == sanitized.as_str())
        .unwrap_or(OTHER_ORIGINATOR_TAG_VALUE)
}

pub struct SessionMetricTagValues<'a> {
    pub auth_mode: Option<&'a str>,
    pub session_source: &'a str,
    pub originator: &'a str,
    pub service_name: Option<&'a str>,
    pub model: &'a str,
    pub app_version: &'a str,
}

impl<'a> SessionMetricTagValues<'a> {
    pub fn into_tags(self) -> Result<Vec<(&'static str, &'a str)>> {
        let mut tags = Vec::with_capacity(6);
        Self::push_optional_tag(&mut tags, AUTH_MODE_TAG, self.auth_mode)?;
        Self::push_optional_tag(&mut tags, SESSION_SOURCE_TAG, Some(self.session_source))?;
        Self::push_optional_tag(&mut tags, ORIGINATOR_TAG, Some(self.originator))?;
        Self::push_optional_tag(&mut tags, SERVICE_NAME_TAG, self.service_name)?;
        Self::push_optional_tag(&mut tags, MODEL_TAG, Some(self.model))?;
        Self::push_optional_tag(&mut tags, APP_VERSION_TAG, Some(self.app_version))?;
        Ok(tags)
    }

    fn push_optional_tag(
        tags: &mut Vec<(&'static str, &'a str)>,
        key: &'static str,
        value: Option<&'a str>,
    ) -> Result<()> {
        let Some(value) = value else {
            return Ok(());
        };
        validate_tag_key(key)?;
        validate_tag_value(value)?;
        tags.push((key, value));
        Ok(())
    }
}

pub fn global() -> Option<MetricsClient> {
    None
}

pub fn record_global_operation(
    _count_name: &str,
    _duration_name: &str,
    _duration: Duration,
    _tags: &[(&str, &str)],
) -> Result<()> {
    Ok(())
}

pub fn record_global_duration(
    _duration_name: &str,
    _duration: Duration,
    _tags: &[(&str, &str)],
) -> Result<()> {
    Ok(())
}

pub fn record_model_catalog_lookup(
    _purpose: CatalogLookupPurpose,
    _outcome: CatalogLookupResult,
    _source: CatalogLookupSource,
) {
}

static PROCESS_START_RECORDED: AtomicBool = AtomicBool::new(false);

pub fn record_process_start_once(_metrics: &MetricsClient, _originator: &str) -> Result<bool> {
    Ok(PROCESS_START_RECORDED
        .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
        .is_ok())
}

fn validate_tag_key(key: &str) -> Result<()> {
    validate_tag_component(key, "tag key", is_tag_key_char)
}

fn validate_tag_value(value: &str) -> Result<()> {
    validate_tag_component(value, "tag value", |c| c == ':' || is_tag_key_char(c))
}

fn validate_tag_component(value: &str, label: &str, is_valid: impl Fn(char) -> bool) -> Result<()> {
    if value.is_empty() {
        return Err(MetricsError::EmptyTagComponent {
            label: label.to_string(),
        });
    }
    if !value.chars().all(is_valid) {
        return Err(MetricsError::InvalidTagComponent {
            label: label.to_string(),
            value: value.to_string(),
        });
    }
    Ok(())
}

fn is_tag_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | '+')
}

pub const TOOL_CALL_COUNT_METRIC: &str = "codex.tool.call";
pub const TOOL_CALL_DURATION_METRIC: &str = "codex.tool.call.duration_ms";
pub const EXEC_COMMAND_DURATION_TOTAL_METRIC: &str = "codex.exec_command.duration_total_ms";
pub const EXEC_COMMAND_COUNT_METRIC: &str = "codex.exec_command.calls";
pub const EXEC_COMMAND_INITIAL_OUTPUT_COLLECTION_TOTAL_METRIC: &str =
    "codex.exec_command.initial_output_collection_total_ms";
pub const EXEC_COMMAND_INITIAL_OUTPUT_COLLECTION_COUNT_METRIC: &str =
    "codex.exec_command.initial_output_collection_calls";
pub const TOOL_CALL_UNIFIED_EXEC_METRIC: &str = "codex.tool.unified_exec";
pub const MULTI_AGENT_SPAWN_FAILURE_METRIC: &str = "codex.multi_agent.spawn.failure";
pub const MULTI_AGENT_SPAWN_PHASE_DURATION_METRIC: &str =
    "codex.multi_agent.spawn.phase.duration_ms";
pub const MULTI_AGENT_TURN_LIFECYCLE_METRIC: &str = "codex.multi_agent.turn.lifecycle";
pub const MULTI_AGENT_SPAWNED_METRIC: &str = "codex.multi_agent.spawned";
pub const MULTI_AGENT_STOP_ACCEPTED_METRIC: &str = "codex.multi_agent.stop_accepted";
pub const ARTIFACT_OPERATION_STARTED_METRIC: &str = "codex.artifact.operation.started";
pub const ARTIFACT_OPERATION_EXPECTED_OUTPUT_COUNT_METRIC: &str =
    "codex.artifact.operation.expected_output_count";
pub const PROCESS_START_METRIC: &str = "codex.process.start";
pub const EXEC_SERVER_CLIENT_REQUEST_COUNT_METRIC: &str = "exec_server_client_requests_total";
pub const API_CALL_COUNT_METRIC: &str = "codex.api_request";
pub const API_CALL_DURATION_METRIC: &str = "codex.api_request.duration_ms";
pub const SSE_EVENT_COUNT_METRIC: &str = "codex.sse_event";
pub const SSE_EVENT_DURATION_METRIC: &str = "codex.sse_event.duration_ms";
pub const WEBSOCKET_CONNECT_COUNT_METRIC: &str = "codex.websocket.connect";
pub const WEBSOCKET_CONNECT_DURATION_METRIC: &str = "codex.websocket.connect.duration_ms";
pub const WEBSOCKET_REQUEST_COUNT_METRIC: &str = "codex.websocket.request";
pub const WEBSOCKET_CONTINUATION_COUNT_METRIC: &str = "codex.websocket.continuation";
pub const WEBSOCKET_REQUEST_DURATION_METRIC: &str = "codex.websocket.request.duration_ms";
pub const WEBSOCKET_EVENT_COUNT_METRIC: &str = "codex.websocket.event";
pub const WEBSOCKET_EVENT_DURATION_METRIC: &str = "codex.websocket.event.duration_ms";
pub const RESPONSES_API_OVERHEAD_DURATION_METRIC: &str = "codex.responses_api_overhead.duration_ms";
pub const RESPONSES_API_INFERENCE_TIME_DURATION_METRIC: &str =
    "codex.responses_api_inference_time.duration_ms";
pub const RESPONSES_API_ENGINE_IAPI_TTFT_DURATION_METRIC: &str =
    "codex.responses_api_engine_iapi_ttft.duration_ms";
pub const RESPONSES_API_ENGINE_SERVICE_TTFT_DURATION_METRIC: &str =
    "codex.responses_api_engine_service_ttft.duration_ms";
pub const RESPONSES_API_ENGINE_IAPI_TBT_DURATION_METRIC: &str =
    "codex.responses_api_engine_iapi_tbt.duration_ms";
pub const RESPONSES_API_ENGINE_SERVICE_TBT_DURATION_METRIC: &str =
    "codex.responses_api_engine_service_tbt.duration_ms";
pub const REASONING_REPLAY_COUNT_METRIC: &str = "codex.responses.reasoning_replay";
pub const REASONING_ITEMS_REMOVED_METRIC: &str = "codex.responses.reasoning_items_removed";
pub const TURN_E2E_DURATION_METRIC: &str = "codex.turn.e2e_duration_ms";
pub const TURN_TTFT_DURATION_METRIC: &str = "codex.turn.ttft.duration_ms";
pub const TURN_TTFM_DURATION_METRIC: &str = "codex.turn.ttfm.duration_ms";
pub const TURN_PRE_SAMPLING_DURATION_METRIC: &str = "codex.turn.pre_sampling.duration_ms";
pub const TURN_CRITICAL_PATH_CAPTURE_METRIC: &str = "codex.turn.critical_path.capture";
pub const TURN_CRITICAL_PATH_DURATION_METRIC: &str = "codex.turn.critical_path.duration_ms";
pub const TURN_CRITICAL_PATH_COMPONENT_METRIC: &str = "codex.turn.critical_path.component_ms";
pub const TURN_NETWORK_PROXY_METRIC: &str = "codex.turn.network_proxy";
pub const TURN_MEMORY_METRIC: &str = "codex.turn.memory";
pub const TURN_TOOL_CALL_METRIC: &str = "codex.turn.tool.call";
pub const TURN_TOKEN_USAGE_METRIC: &str = "codex.turn.token_usage";
pub const TURN_COST_MICROUSD_METRIC: &str = "codex.turn.cost_microusd";
pub const TURN_UNIFIED_EXEC_RUNNING_PROCESSES_METRIC: &str =
    "codex.turn.unified_exec.running_processes";
pub const GUARDIAN_REVIEW_COUNT_METRIC: &str = "codex.guardian.review";
pub const GUARDIAN_REVIEW_DURATION_METRIC: &str = "codex.guardian.review.duration_ms";
pub const GUARDIAN_REVIEW_TTFT_DURATION_METRIC: &str = "codex.guardian.review.ttft.duration_ms";
pub const GUARDIAN_REVIEW_TOKEN_USAGE_METRIC: &str = "codex.guardian.review.token_usage";
pub const GUARDIAN_REVIEW_TRUNCATION_METRIC: &str = "codex.guardian.review.truncation";
pub const GUARDIAN_REVIEW_TRUNCATION_BYTES_METRIC: &str = "codex.guardian.review.truncation.bytes";
pub const GOAL_CREATED_METRIC: &str = "codex.goal.created";
pub const GOAL_RESUMED_METRIC: &str = "codex.goal.resumed";
pub const GOAL_COMPLETED_METRIC: &str = "codex.goal.completed";
pub const GOAL_BUDGET_LIMITED_METRIC: &str = "codex.goal.budget_limited";
pub const GOAL_USAGE_LIMITED_METRIC: &str = "codex.goal.usage_limited";
pub const GOAL_BLOCKED_METRIC: &str = "codex.goal.blocked";
pub const GOAL_TOKEN_COUNT_METRIC: &str = "codex.goal.token_count";
pub const GOAL_DURATION_SECONDS_METRIC: &str = "codex.goal.duration_s";
pub const PLUGIN_INSTALL_ELICITATION_SENT_METRIC: &str = "codex.plugins.install_elicitation.sent";
pub const PLUGIN_INSTALL_SUGGESTION_METRIC: &str = "codex.plugins.install_suggestion";
pub const CURATED_PLUGINS_STARTUP_SYNC_METRIC: &str = "codex.plugins.startup_sync";
pub const CURATED_PLUGINS_STARTUP_SYNC_FINAL_METRIC: &str = "codex.plugins.startup_sync.final";
pub const HOOK_RUN_METRIC: &str = "codex.hooks.run";
pub const HOOK_RUN_DURATION_METRIC: &str = "codex.hooks.run.duration_ms";
pub const STARTUP_PHASE_DURATION_METRIC: &str = "codex.startup.phase.duration_ms";
pub const STARTUP_PREWARM_DURATION_METRIC: &str = "codex.startup_prewarm.duration_ms";
pub const STARTUP_PREWARM_AGE_AT_FIRST_TURN_METRIC: &str =
    "codex.startup_prewarm.age_at_first_turn_ms";
pub const THREAD_STARTED_METRIC: &str = "codex.thread.started";
pub const ADDITIONAL_CONTEXT_COUNT_METRIC: &str = "codex.additional_context";
pub const WORLD_STATE_BYTE_COUNT_METRIC: &str = "codex.world_state.byte_count";
pub const ADDITIONAL_CONTEXT_VALUE_BYTES_METRIC: &str = "codex.additional_context.value_bytes";
pub static ADDITIONAL_CONTEXT_VALUE_BYTES_BUCKETS: LazyLock<Vec<f64>> = LazyLock::new(|| {
    let mut buckets = context_log_buckets(22.0)
        .into_iter()
        .chain([4096.0, 40_960.0])
        .collect::<Vec<_>>();
    buckets.sort_by(f64::total_cmp);
    buckets.dedup();
    buckets
});
pub const THREAD_SKILLS_ENABLED_TOTAL_METRIC: &str = "codex.thread.skills.enabled_total";
pub const THREAD_SKILLS_KEPT_TOTAL_METRIC: &str = "codex.thread.skills.kept_total";
pub const THREAD_SKILLS_DESCRIPTION_TRUNCATED_CHARS_METRIC: &str =
    "codex.thread.skills.description_truncated_chars";
pub const THREAD_SKILLS_TRUNCATED_METRIC: &str = "codex.thread.skills.truncated";
pub const THREAD_TOOLS_NAMESPACES_TOTAL_METRIC: &str = "codex.thread.tools.namespaces_total";
pub const THREAD_TOOLS_FRAGMENT_BYTES_METRIC: &str = "codex.thread.tools.fragment_bytes";
pub const TOOL_REGISTRATIONS_METRIC: &str = "codex.tools.registered";
pub const TOOL_REGISTRATIONS_METRIC_BUCKETS: &[f64] = &[
    0.0, 1.0, 2.0, 5.0, 10.0, 20.0, 30.0, 50.0, 75.0, 100.0, 150.0, 200.0, 300.0, 500.0, 750.0,
    1_000.0, 2_000.0, 5_000.0, 10_000.0, 20_000.0,
];
pub static THREAD_TOOLS_METRIC_BUCKETS: LazyLock<[f64; 511]> =
    LazyLock::new(|| context_log_buckets(15.0));
pub const TOOL_INCREMENTAL_UPDATES_METRIC: &str = "codex.tools.incremental_updates";
pub const TOOL_SPEC_DESCRIPTION_BYTES_METRIC: &str = "codex.tools.spec_description_bytes";
pub static TOOL_SPEC_DESCRIPTION_BYTES_METRIC_BUCKETS: LazyLock<[f64; 511]> =
    LazyLock::new(|| context_log_buckets(20.0));
pub const EXEC_TOOL_ENTRY_UPDATES_METRIC: &str = "codex.tools.exec_entry_updates";
pub const EXEC_TOOL_UPDATE_BYTES_METRIC: &str = "codex.tools.exec_update_bytes";
pub static THREAD_SKILLS_COUNT_METRIC_BUCKETS: LazyLock<[f64; 513]> =
    LazyLock::new(|| std::array::from_fn(|index| index as f64));
pub static THREAD_SKILLS_DESCRIPTION_TRUNCATED_CHARS_BUCKETS: LazyLock<[f64; 511]> =
    LazyLock::new(|| context_log_buckets(17.0));
pub const THREAD_SKILLS_TRUNCATED_BUCKETS: &[f64] = &[0.0, 1.0];

fn context_log_buckets(max_exponent: f64) -> [f64; 511] {
    std::array::from_fn(|index| {
        if index == 0 {
            0.0
        } else {
            2.0_f64.powf(max_exponent * (index - 1) as f64 / 509.0)
        }
    })
}
