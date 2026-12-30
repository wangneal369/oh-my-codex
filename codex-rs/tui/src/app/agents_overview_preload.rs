//! Preloads the highlighted Cloud task's recent transcript for immediate read-only display.
//! The bounded reactive cache belongs to the overview and is invalidated with its discovery scope.

use super::App;
use crate::backend_id::ThreadKey;
use crate::reactive::Resource;
use crate::reactive::Resources;
use crate::resume_picker::SessionTarget;
use crate::tui::FrameRequester;
use codex_app_server_protocol::ThreadItem;

#[derive(Eq, PartialEq)]
pub(super) struct PreviewKey {
    thread: ThreadKey,
    updated_at: i64,
    recency_at: Option<i64>,
}

pub(super) type CloudPreviews = Resources<PreviewKey, Vec<ThreadItem>>;

impl App {
    pub(super) fn preload_cloud_overview_thread(&mut self, frames: FrameRequester) {
        let Some(thread_id) = self.overview_selected_thread_id() else {
            return;
        };
        let key = self.thread_view_key(thread_id);
        let rows = &self.agents_overview.cloud_rows;
        let preview = self.local_settings.transcript_mode.is_owned() && rows.needs_preview(key);
        if rows.manages(key.backend_id) && !preview {
            return;
        }
        self.bind_cloud_preview(thread_id, frames);
    }

    pub(super) fn bind_cloud_preview(
        &mut self,
        _thread_id: codex_protocol::ThreadId,
        _frames: FrameRequester,
    ) {
    }

    pub(super) fn cloud_open_preview(
        &self,
        _target: &SessionTarget,
        _frames: FrameRequester,
    ) -> Option<Resource<Vec<ThreadItem>>> {
        None
    }
}
