//! Cloud thread forking is removed in this local build.

use super::AppServerSession;
use super::AppServerStartedThread;
use super::Config;
use super::LocalSettings;
use super::ThreadId;
use color_eyre::Result;
use color_eyre::eyre::eyre;

impl AppServerSession {
    pub(super) async fn fork_cloud_thread(
        &mut self,
        _local_settings: &LocalSettings,
        _config: Config,
        _parent: ThreadId,
        _last_turn_id: Option<String>,
    ) -> Result<AppServerStartedThread> {
        Err(eyre!("Cloud connection unavailable"))
    }
}
