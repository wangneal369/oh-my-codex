//! Zero-export no-op observability seam for local-only Codex CLI builds.
//!
//! Preserves internal configuration types, validation helpers, metric constants,
//! and credential-storage classifications without OpenTelemetry or telemetry HTTP crates.

pub mod auth_storage;
mod config;
mod metrics;
mod provider;
mod session_telemetry;
mod trace_context;

use codex_protocol::auth::AuthMode;
use serde::Serialize;
use strum_macros::Display;

pub use crate::config::GatewayAuth;
pub use crate::config::GatewayTokenProvider;
pub use crate::config::OtelExporter;
pub use crate::config::OtelHeadersHelper;
pub use crate::config::OtelHttpProtocol;
pub use crate::config::OtelSettings;
pub use crate::config::OtelTlsConfig;
pub use crate::config::StatsigMetricsSettings;
pub use crate::config::validate_resource_attributes;
pub use crate::config::validate_span_attributes;
pub use crate::metrics::*;
pub use crate::provider::BlockingHttpService;
pub use crate::provider::BlockingMetricsDestination;
pub use crate::provider::OtelProvider;
pub use crate::session_telemetry::AdditionalContextKeyEvent;
pub use crate::session_telemetry::AgentResponseContext;
pub use crate::session_telemetry::AgentResponseLogger;
pub use crate::session_telemetry::AuthEnvTelemetryMetadata;
pub use crate::session_telemetry::SessionTelemetry;
pub use crate::session_telemetry::SessionTelemetryMetadata;
pub use crate::session_telemetry::SkillInvocationEvent;
pub use crate::session_telemetry::SkillInvocationType;
pub use crate::session_telemetry::SubagentStopAction;
pub use crate::session_telemetry::SubagentTurnStatus;
pub use crate::session_telemetry::WorldStateKeyEvent;
pub use crate::session_telemetry::bounded_product_sku;
pub use crate::trace_context::SpanLink;
pub use crate::trace_context::TraceContext;
pub use crate::trace_context::context_from_w3c_trace_context;
pub use crate::trace_context::current_span_trace_id;
pub use crate::trace_context::current_span_w3c_trace_context;
pub use crate::trace_context::inject_span_w3c_trace_headers;
pub use crate::trace_context::set_parent_from_context;
pub use crate::trace_context::set_parent_from_w3c_trace_context;
pub use crate::trace_context::span_w3c_trace_context;
pub use crate::trace_context::traceparent_context_from_env;
pub use crate::trace_context::validate_tracestate_entries;
pub use crate::trace_context::validate_tracestate_member;
pub use crate::trace_context::w3c_trace_context_from_context;
pub use codex_utils_string::sanitize_metric_tag_value;

#[derive(Debug, Clone, Serialize, Display)]
#[serde(rename_all = "snake_case")]
pub enum ToolDecisionSource {
    AutomatedReviewer,
    Config,
    User,
}

/// Coarsens the authentication domain into the dimensions used by telemetry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Display)]
pub enum TelemetryAuthMode {
    ApiKey,
    Chatgpt,
}

impl From<AuthMode> for TelemetryAuthMode {
    fn from(mode: AuthMode) -> Self {
        match mode {
            AuthMode::ApiKey | AuthMode::BedrockApiKey | AuthMode::BedrockAccessKeys => {
                Self::ApiKey
            }
            AuthMode::Chatgpt
            | AuthMode::ChatgptAuthTokens
            | AuthMode::Headers
            | AuthMode::AgentIdentity
            | AuthMode::PersonalAccessToken => Self::Chatgpt,
        }
    }
}

/// No-op global metrics installer retained for existing startup callers.
pub fn install_global_metrics(metrics: MetricsClient) -> MetricsClient {
    metrics
}

/// Returns `MetricsError::ExporterDisabled` because telemetry export is compiled out.
pub fn start_global_timer(_name: &str, _tags: &[(&str, &str)]) -> Result<Timer> {
    Err(MetricsError::ExporterDisabled)
}

/// Always returns `None` because the built-in Statsig metrics exporter is removed.
pub fn global_statsig_metrics_settings() -> Option<StatsigMetricsSettings> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::collections::HashMap;
    use std::time::Duration;

    #[test]
    fn noop_metrics_and_provider_never_enable_export() {
        let settings = OtelSettings {
            headers_helper: None,
            http_client_factory: codex_http_client::HttpClientFactory::new(
                codex_http_client::OutboundProxyPolicy::ReqwestDefault,
            ),
            environment: "test".to_string(),
            service_name: "codex".to_string(),
            service_version: "0.0.0".to_string(),
            exporter: OtelExporter::Statsig,
            trace_exporter: OtelExporter::OtlpHttp {
                auth: None,
                endpoint: "http://127.0.0.1:1/v1/traces".to_string(),
                headers: HashMap::new(),
                protocol: OtelHttpProtocol::Json,
                tls: None,
            },
            metrics_exporter: OtelExporter::Statsig,
            runtime_metrics: true,
            span_attributes: HashMap::new(),
            resource_attributes: HashMap::new(),
            tracestate: BTreeMap::new(),
        };

        assert!(OtelProvider::try_new(&settings).unwrap().is_none());
        assert!(OtelProvider::try_new_for_process(&settings).unwrap().is_none());
        assert!(global().is_none());
        assert!(global_statsig_metrics_settings().is_none());
        assert!(start_global_timer("test.timer", &[]).is_err());
        assert!(record_global_operation("a", "b", Duration::from_millis(1), &[]).is_ok());
        assert!(record_global_duration("b", Duration::from_millis(1), &[]).is_ok());
    }

    #[test]
    fn attribute_and_tracestate_validation_still_reject_invalid_input() {
        let empty_key = HashMap::from([(String::new(), "value".to_string())]);
        assert!(validate_span_attributes(&empty_key).is_err());
        assert!(validate_resource_attributes(&empty_key).is_err());

        let bad_fields = BTreeMap::from([("bad=field".to_string(), "value".to_string())]);
        assert!(validate_tracestate_member("vendor", &bad_fields).is_err());
    }
}
