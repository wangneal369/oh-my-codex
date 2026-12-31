use super::*;

pub(crate) struct AppsRequestProcessor {
    shutdown_token: CancellationToken,
    _shutdown_drop_guard: DropGuard,
}

impl AppsRequestProcessor {
    pub(crate) fn new(
        _thread_manager: Arc<ThreadManager>,
        _outgoing: Arc<OutgoingMessageSender>,
        _config_manager: ConfigManager,
        shutdown_token: CancellationToken,
    ) -> Self {
        let shutdown_drop_guard = shutdown_token.clone().drop_guard();
        Self {
            shutdown_token,
            _shutdown_drop_guard: shutdown_drop_guard,
        }
    }

    pub(crate) async fn apps_list(
        &self,
        _request_id: &ConnectionRequestId,
        _params: AppsListParams,
    ) -> Result<Option<ClientResponsePayload>, JSONRPCErrorError> {
        Ok(Some(
            AppsListResponse {
                data: Vec::new(),
                next_cursor: None,
            }
            .into(),
        ))
    }

    pub(crate) fn shutdown(&self) {
        self.shutdown_token.cancel();
    }
}

mod installed;
mod read;
