//! Reconnection helper for non-embedded app-server targets.

use crate::AppServerTarget;
use codex_app_server_client::AppServerClient;

pub(crate) async fn connect(_target: &AppServerTarget) -> color_eyre::Result<AppServerClient> {
    color_eyre::eyre::bail!("embedded sessions have no remote connection");
}
