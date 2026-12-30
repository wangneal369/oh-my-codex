//! Stubbed feedback upload after removing `codex-feedback`.

use crate::app_event::FeedbackDestination;
use crate::app_event::FeedbackReceipt;
use codex_app_server_client::AppServerPath;
use codex_app_server_client::AppServerRequestHandle;
use codex_app_server_protocol::FeedbackParams;
use color_eyre::eyre::Result;
use color_eyre::eyre::eyre;

pub(super) async fn upload_feedback(
    _handle: &AppServerRequestHandle,
    _feedback: FeedbackParams,
    _share: Option<codex_app_server_protocol::FeedbackModelRequestShare>,
) -> Result<String> {
    Err(eyre!("Feedback uploads are disabled in this build"))
}

pub(super) async fn deliver_feedback(
    _request_handle: AppServerRequestHandle,
    _codex_home: Option<AppServerPath>,
    _params: FeedbackParams,
    _tui_log_dir: crate::session_logs::LogSource,
    _destination: FeedbackDestination,
) -> Result<FeedbackReceipt> {
    Err(eyre!("Feedback uploads are disabled in this build"))
}
