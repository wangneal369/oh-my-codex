use super::*;
use codex_app_server_protocol::FeedbackSaveParams;

#[derive(Clone, Default)]
pub(crate) struct FeedbackRequestProcessor;

impl FeedbackRequestProcessor {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) async fn feedback_upload(
        &self,
        _params: FeedbackUploadParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request(
            "feedback uploads are disabled in this build",
        ))
    }

    pub(crate) async fn feedback_save(
        &self,
        _params: FeedbackSaveParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Err(invalid_request(
            "feedback bundles are disabled in this build",
        ))
    }
}
