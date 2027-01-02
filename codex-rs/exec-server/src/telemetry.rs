use std::time::Duration;

/// Registry-issued identity captured from the executor's authenticated relay connection.
pub(crate) struct ExecutorRegistration {
    pub(crate) environment_id: String,
    pub(crate) executor_registration_id: String,
}

impl ExecutorRegistration {
    pub(crate) fn new(environment_id: String, executor_registration_id: String) -> Option<Self> {
        if [&environment_id, &executor_registration_id]
            .iter()
            .any(|id| id.trim().is_empty() || id.len() > 256 || id.chars().any(char::is_control))
        {
            return None;
        }
        Some(Self {
            environment_id,
            executor_registration_id,
        })
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ConnectionTransport {
    Relay,
    Stdio,
    WebSocket,
}

pub(crate) fn record_recovery_retention_expired(reason: &str, retention: Duration) {
    tracing::event!(
        target: "codex_otel.log_only",
        parent: None,
        tracing::Level::INFO,
        event.name = "codex.exec_server.recovery_retention_expired",
        reason,
        retention_limit_ms = retention.as_millis() as u64,
    );
}

#[derive(Clone, Default)]
pub struct ExecServerTelemetry;

pub(crate) struct ConnectionMetricGuard;

pub(crate) struct ProcessMetricGuard {
    span: tracing::Span,
    result: &'static str,
}

impl ExecServerTelemetry {
    pub(crate) fn connection_started(
        &self,
        _transport: ConnectionTransport,
    ) -> ConnectionMetricGuard {
        ConnectionMetricGuard
    }

    pub(crate) fn request_completed(
        &self,
        _method: &'static str,
        _result: &'static str,
        _duration: Duration,
        _total_duration: Duration,
    ) {
    }

    pub(crate) fn request_queue_completed(&self, _method: &'static str, _duration: Duration) {}

    #[cfg(unix)]
    pub(crate) fn shell_snapshot_captured(
        &self,
        _duration: Duration,
        _result: Result<(), &'static str>,
        _capture_tags: &[(&str, &str)],
    ) {
    }

    /// One observation per eligible execution preparation, excluding prewarm.
    /// `used` means selected for replay, not that restoration or execution succeeded.
    #[cfg(unix)]
    pub(crate) fn shell_snapshot_command(
        &self,
        _wait: Duration,
        _state: &'static str,
        _outcome: &'static str,
    ) {
    }

    pub(crate) fn remote_registration_completed(&self, _result: &'static str, _duration: Duration) {}

    pub(crate) fn remote_rendezvous_completed(&self, _result: &'static str, _duration: Duration) {}

    pub(crate) fn remote_reconnect(&self, _reason: &'static str) {}

    pub(crate) fn process_started(&self, process_id: &str) -> ProcessMetricGuard {
        let span = tracing::info_span!(
            parent: None,
            "codex.exec_server.process",
            otel.kind = "internal",
            process.id = process_id,
            result = tracing::field::Empty,
        );
        ProcessMetricGuard {
            span,
            result: "unknown",
        }
    }
}

impl ProcessMetricGuard {
    pub(crate) fn finish(mut self, result: &'static str) {
        self.result = result;
    }
}

impl Drop for ProcessMetricGuard {
    fn drop(&mut self) {
        self.span.record("result", self.result);
    }
}
