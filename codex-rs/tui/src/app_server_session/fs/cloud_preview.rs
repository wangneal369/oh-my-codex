//! Document resolution for local app-server file previews.

use super::AppServerFileSystem;
use codex_app_server_client::AppServerPath;
use codex_protocol::ThreadId;
use codex_protocol::items::MessageFileEnvironment;
use codex_utils_path_uri::PathUri;
use codex_utils_path_uri::RegisteredPath;
use color_eyre::Result;
use color_eyre::eyre::eyre;

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct ResolvedDocument {
    pub(crate) path: PathUri,
    pub(crate) cloud_root: Option<RegisteredPath>,
}

impl From<PathUri> for ResolvedDocument {
    fn from(path: PathUri) -> Self {
        Self {
            path,
            cloud_root: None,
        }
    }
}

impl AppServerFileSystem {
    pub(crate) async fn read_cloud_preview(
        &self,
        _root: &RegisteredPath,
        _path: &PathUri,
    ) -> Result<Vec<u8>> {
        Err(eyre!("Cloud computer is no longer available."))
    }

    pub(crate) async fn resolve_document(
        &self,
        source: ThreadId,
        path: &AppServerPath,
        _environment: Option<&MessageFileEnvironment>,
    ) -> Result<ResolvedDocument> {
        self.resolve_thread_file(source, path).await.map(Into::into)
    }
}
