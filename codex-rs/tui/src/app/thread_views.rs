//! The selected conversation's identity and local presentation. The selection identifies
//! the visible transcript even while its event channel is detached.

use super::InitialHistoryReplayBuffer;
use super::native_history::NativeHistory;
use super::recap::RecapState;
use super::startup_prompts::SkillLoadWarningState;
use super::thread_events::StoreId;
use super::thread_events::ThreadEventStore;
use super::thread_events::ViewSource;
use crate::app_backtrack::BacktrackState;
use crate::backend_id::BackendId;
use crate::backend_id::ThreadKey;
use crate::chatwidget::ChatWidget;
use crate::history_cell::HistoryCell;
use crate::terminal_hyperlinks::HyperlinkLine;
use crate::transcript_reflow::TranscriptReflowState;
use crate::transcript_view::TranscriptBookmark;
use crate::transcript_view::TranscriptView;
use codex_protocol::ThreadId;
use std::collections::VecDeque;
use std::sync::Arc;
use tokio::sync::Mutex;

pub(super) enum ParkedView {
    Root(Box<super::root_view::RootContext>),
    Agent,
}

/// A widget and the history it has committed share one lifetime.
pub(crate) struct ThreadView {
    /// None while detached. An attached view can keep receiving events after
    /// a gap, but only a matching store permits reusing it after a switch.
    source: Option<ViewSource>,
    /// The task this editor was opened from. A directly resumed agent can be
    /// its own root even when the server reports a parent. Detaching a stream
    /// preserves this relationship.
    pub(super) task_root: Option<ThreadKey>,
    /// Events arriving before this editor has a confirmed root session.
    pub(super) startup_events: VecDeque<super::ThreadBufferedEvent>,
    /// Accepted editor actions awaiting focus, replayed in arrival order.
    /// Redundant refreshes coalesce; accepted actions and their replies do not.
    pub(super) focus_updates: VecDeque<super::AppEvent>,
    pub(super) parked: Option<ParkedView>,
    pub(crate) chat_widget: ChatWidget,
    pub(super) provider_fallback: Option<crate::app_server_session::ProviderModelFallback>,
    pub(crate) transcript_cells: Vec<Arc<dyn HistoryCell>>,
    pub(crate) transcript_view: TranscriptView,
    /// Reading revision to rebind when the new snapshot has finished replaying.
    pub(super) before_replay: Option<TranscriptView>,
    pub(super) native_history: NativeHistory,
    pub(crate) deferred_history_lines: Vec<HyperlinkLine>,
    pub(super) has_emitted_history_lines: bool,
    pub(super) transcript_reflow: TranscriptReflowState,
    pub(super) initial_history_replay_buffer: Option<InitialHistoryReplayBuffer>,
    pub(crate) scrollback_has_older_history: bool,
    /// The foreground loop owns stream pacing; stopped animations have no timer.
    pub(crate) commit_animation: Option<tokio::time::Interval>,
    pub(super) skill_load_warnings: SkillLoadWarningState,
    pub(crate) backtrack: BacktrackState,
    /// Rebuild terminal scrollback from retained cells on the next draw after backtracking.
    pub(crate) backtrack_render_pending: bool,
    pub(super) recap: RecapState,
}

impl ThreadView {
    pub(super) fn root_thread_id(&self) -> Option<ThreadId> {
        self.task_root.map(|key| key.thread_id)
    }

    pub(super) fn detach(&mut self) {
        self.source = None;
    }

    /// A missing completion can leave a passive editor holding its sleep inhibitor.
    pub(super) fn retire_subscription(&mut self) {
        self.detach();
        if self.chat_widget.is_agent_turn_running() {
            self.chat_widget.finish_closed_turn();
        }
    }

    pub(super) fn take_reading_for_replay(&mut self) -> TranscriptView {
        self.before_replay
            .take()
            .unwrap_or_else(|| self.transcript_view.take_for_replay(&self.transcript_cells))
    }

    /// These interactions are completed by foreground handlers. Approvals
    /// still pending on return can be recovered from the request ledger.
    pub(super) fn can_park(&self) -> bool {
        self.chat_widget.external_editor_state() == super::ExternalEditorState::Closed
            && !self.chat_widget.has_active_modal()
            && !self.chat_widget.has_pending_protected_request()
            && !self.chat_widget.fork_in_progress
            && !self.recap.has_in_flight_request()
    }

    pub(super) fn matches_backend_config(&self, config: &super::Config) -> bool {
        let retained = self.chat_widget.config_ref();
        retained.features == config.features && retained.model_providers == config.model_providers
    }

    pub(super) fn matches_account(&self, account: &ChatWidget) -> bool {
        let widget = &self.chat_widget;
        widget.quota_provider_id() == account.quota_provider_id()
            && widget.status_account_display() == account.status_account_display()
            && widget.account_plan == account.account_plan
            && widget.has_chatgpt_account() == account.has_chatgpt_account()
    }

    pub(super) fn set_source(&mut self, source: Option<ViewSource>) {
        self.source = source;
    }

    pub(super) fn invalidate_source(&mut self) {
        if let Some(source) = &mut self.source {
            source.invalidate();
        }
    }

    #[cfg(test)]
    pub(super) fn view_source(&self) -> Option<ViewSource> {
        self.source.clone()
    }

    pub(super) fn has_source(&self) -> bool {
        self.source.is_some()
    }

    pub(super) fn event_store(&self) -> Option<Arc<Mutex<ThreadEventStore>>> {
        self.source.as_ref()?.upgrade()
    }

    pub(super) fn event_store_with_id(&self) -> Option<(StoreId, Arc<Mutex<ThreadEventStore>>)> {
        let source = self.source.as_ref()?;
        let store_id = source.store_id?;
        Some((store_id, source.upgrade()?))
    }

    pub(super) fn receives_from(&self, store_id: StoreId) -> bool {
        self.source
            .as_ref()
            .is_some_and(|source| source.matches_store(store_id))
    }

    pub(super) fn new(chat_widget: ChatWidget) -> Self {
        Self {
            source: None,
            task_root: None,
            startup_events: VecDeque::new(),
            focus_updates: VecDeque::new(),
            parked: None,
            chat_widget,
            provider_fallback: None,
            transcript_cells: Vec::new(),
            transcript_view: TranscriptView::default(),
            before_replay: None,
            native_history: NativeHistory::default(),
            deferred_history_lines: Vec::new(),
            has_emitted_history_lines: false,
            transcript_reflow: TranscriptReflowState::default(),
            initial_history_replay_buffer: None,
            scrollback_has_older_history: false,
            commit_animation: None,
            skill_load_warnings: SkillLoadWarningState::default(),
            backtrack: BacktrackState::default(),
            backtrack_render_pending: false,
            recap: RecapState::default(),
        }
    }

    pub(super) fn open_warnings(&mut self) {
        self.chat_widget.open_warnings(&self.transcript_cells);
    }

    pub(super) fn sync_warnings(&mut self) {
        self.chat_widget.sync_warnings(&self.transcript_cells);
    }

    pub(super) fn retain_native_history(&mut self) {
        self.native_history.retain(&self.transcript_cells);
    }

    pub(super) fn transcript_needs_history(&mut self) -> bool {
        self.transcript_view.needs_history(&self.transcript_cells)
    }

    pub(crate) fn scroll_transcript(&mut self, rows: isize) {
        self.transcript_view.scroll(&self.transcript_cells, rows);
    }

    pub(crate) fn jump_to_transcript_entry(&mut self, index: usize) {
        self.transcript_view
            .jump_to_entry(&self.transcript_cells, index);
    }

    pub(crate) fn transcript_bookmark(&mut self) -> TranscriptBookmark {
        self.transcript_view.bookmark(&self.transcript_cells)
    }

    pub(super) fn begin_transcript_selection(&mut self) -> bool {
        self.transcript_view
            .begin_select_mode(&self.transcript_cells)
    }

    pub(super) fn end_transcript_selection(&mut self) {
        self.transcript_view.end_selection(&self.transcript_cells);
    }

    pub(super) fn tick_transcript_selection(&mut self) -> bool {
        self.transcript_view.tick_selection(&self.transcript_cells)
    }
}

/// The startup editor has a backend before it receives a thread ID.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum ViewAddress {
    Pending(BackendId),
    Thread(ThreadKey),
}

impl ViewAddress {
    pub(super) fn key(self) -> Option<ThreadKey> {
        match self {
            Self::Pending(_) => None,
            Self::Thread(key) => Some(key),
        }
    }
}
