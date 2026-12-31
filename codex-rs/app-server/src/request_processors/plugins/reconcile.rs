//! Remote ChatGPT plugin reconciliation is disabled in lightweight local-only builds.

use super::*;
use crate::request_serialization::RequestSerializationQueues;
use codex_app_server_protocol::PluginReconcileParams;
use codex_app_server_protocol::PluginReconcileResponse;

impl PluginRequestProcessor {
    #[tracing::instrument(level = "debug", skip_all, fields(reason = ?params.reason))]
    pub(crate) async fn plugin_reconcile(
        &self,
        params: PluginReconcileParams,
        _config_processor: ConfigRequestProcessor,
        _request_serialization_queues: &RequestSerializationQueues,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        let _ = params;
        Ok(Some(PluginReconcileResponse::default().into()))
    }
}
