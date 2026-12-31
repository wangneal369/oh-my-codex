use omc_core::config::Config;
use omc_features::RuntimeAuthMode;
use omc_login::AuthManager;
use omc_otel::SessionTelemetry;
use omc_protocol::ThreadId;
use omc_protocol::protocol::Event;
use omc_runtime_agent_instance::RuntimeAuthManager;
use std::sync::Arc;

pub(crate) struct TurnCostWorker;

#[derive(Clone)]
pub(crate) struct TurnCostWorkerHandle;

impl TurnCostWorker {
    pub(crate) fn spawn(
        _config: Arc<Config>,
        _auth_manager: Arc<AuthManager>,
        _runtime_auth: Option<(Arc<RuntimeAuthManager>, RuntimeAuthMode)>,
    ) -> Option<Self> {
        None
    }

    pub(crate) fn handle(&self) -> TurnCostWorkerHandle {
        TurnCostWorkerHandle
    }

    pub(crate) fn shutdown(&self) {}
}

impl TurnCostWorkerHandle {
    pub(crate) fn observe_event(
        &self,
        _thread_id: ThreadId,
        _thread_config: &Config,
        _event: &Event,
        _session_telemetry: impl FnOnce() -> SessionTelemetry,
    ) {
    }
}
