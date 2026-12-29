//! Reconnection helper for non-embedded app-server targets.

use crate::AppServerTarget;
use codex_app_server_client::AppServerClient;

pub(crate) async fn connect(target: &AppServerTarget) -> color_eyre::Result<AppServerClient> {
    match target {
        AppServerTarget::Cloud => {
            color_eyre::eyre::bail!("Reopen Codex to reconnect the cloud backend.");
        }
        AppServerTarget::Embedded => {
            color_eyre::eyre::bail!("embedded sessions have no remote connection");
        }
    }
}
