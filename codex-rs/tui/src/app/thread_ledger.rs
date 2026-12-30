//! Unified per-thread state ledger for the TUI app.
//!
//! Consolidates active/parked views, event channels, parked replay stores,
//! saved composer drafts, listener tasks, and side-thread metadata under one
//! module keyed by thread identity with monotonic `StoreId` matching rather
//! than raw pointer comparisons.

use super::App;
use super::SideThreadState;
use super::ThreadEventAttachment;
use super::ThreadEventChannel;
use super::ThreadInputState;
use super::backend_threads::ParkedSubscription;
use super::task_agents::TaskAgents;
use super::thread_events::StoreId;
use super::thread_events::ViewSource;
use super::thread_views::ThreadView;
use super::thread_views::ViewAddress;
use super::voice_owner::BackgroundVoice;
use crate::backend_id::BackendId;
use crate::backend_id::ThreadKey;
use crate::chatwidget::ChatWidget;
use codex_app_server_protocol::ServerNotification;
use codex_protocol::ThreadId;
use std::collections::HashMap;
use std::sync::Weak;
use tokio::task::JoinHandle;

/// Single owner for TUI thread views and per-thread lifecycle bookkeeping.
pub(crate) struct ThreadLedger {
    pub(super) selected: ViewAddress,
    pub(super) views: HashMap<ViewAddress, Box<ThreadView>>,
    /// The link opener holds the target alive for the duration of navigation.
    pub(super) linked_child: Weak<ThreadKey>,
    pub(super) channels: HashMap<ThreadId, ThreadEventChannel>,
    /// Saved composer input for conversations that may need a fresh editor.
    pub(super) input_states: HashMap<ThreadKey, ThreadInputState>,
    /// Subscribed root views and replay buffers for running turns across navigation.
    pub(super) parked_stores: HashMap<ThreadKey, ParkedSubscription>,
    pub(super) listener_tasks: HashMap<ThreadId, JoinHandle<()>>,
    pub(super) side_threads: HashMap<ThreadId, SideThreadState>,
}

impl ThreadLedger {
    pub(super) fn new(backend_id: BackendId, chat_widget: ChatWidget) -> Self {
        let selected = ViewAddress::Pending(backend_id);
        Self {
            selected,
            views: HashMap::from([(selected, Box::new(ThreadView::new(chat_widget)))]),
            linked_child: Weak::new(),
            channels: HashMap::new(),
            input_states: HashMap::new(),
            parked_stores: HashMap::new(),
            listener_tasks: HashMap::new(),
            side_threads: HashMap::new(),
        }
    }

    pub(super) fn current_key(&self) -> Option<ThreadKey> {
        self.selected.key()
    }

    pub(super) fn selected_backend_id(&self) -> BackendId {
        match self.selected {
            ViewAddress::Pending(backend_id) => backend_id,
            ViewAddress::Thread(key) => key.backend_id,
        }
    }

    pub(super) fn bind_pending(&mut self, backend_id: BackendId) {
        self.current_mut().task_root = None;
        self.current_mut().startup_events.clear();
        self.bind_current(ViewAddress::Pending(backend_id), /*source*/ None);
    }

    /// Stop routing events to the view while continuing to display its transcript.
    pub(super) fn detach(&mut self) {
        self.current_mut().detach();
    }

    pub(crate) fn current(&self) -> &ThreadView {
        &self.views[&self.selected]
    }

    pub(crate) fn current_mut(&mut self) -> &mut ThreadView {
        let Some(view) = self.views.get_mut(&self.selected) else {
            unreachable!("the selected key always has a view");
        };
        view
    }

    pub(super) fn get(&self, key: ThreadKey) -> Option<&ThreadView> {
        self.views.get(&ViewAddress::Thread(key)).map(Box::as_ref)
    }

    pub(super) fn get_mut(&mut self, key: ThreadKey) -> Option<&mut ThreadView> {
        self.views
            .get_mut(&ViewAddress::Thread(key))
            .map(Box::as_mut)
    }

    pub(super) fn retire_passive_subscription(&mut self, key: ThreadKey) {
        if self.current_key() != Some(key)
            && let Some(view) = self.get_mut(key)
        {
            view.retire_subscription();
        }
    }

    pub(super) fn iter_mut(
        &mut self,
    ) -> impl Iterator<Item = (Option<ThreadKey>, &mut ThreadView)> {
        self.views
            .iter_mut()
            .map(|(address, view)| (address.key(), view.as_mut()))
    }

    pub(super) fn iter_including_voice_mut<'a>(
        &'a mut self,
        voice: &'a mut Option<BackgroundVoice>,
    ) -> impl Iterator<Item = (Option<ThreadKey>, &'a mut ThreadView)> {
        let voice = voice.as_mut().and_then(|voice| {
            let key = voice.view_id().parked_key()?;
            self.get(key)
                .is_none()
                .then_some((Some(key), voice.0.as_mut()))
        });
        self.iter_mut().chain(voice)
    }

    pub(super) fn get_including_voice<'a>(
        &'a self,
        key: ThreadKey,
        voice: &'a Option<BackgroundVoice>,
    ) -> Option<&'a ThreadView> {
        self.get(key).or_else(|| {
            voice
                .as_ref()
                .filter(|v| v.view_id().parked_key() == Some(key))
                .map(|v| v.0.as_ref())
        })
    }

    pub(super) fn get_including_voice_mut<'a>(
        &'a mut self,
        key: ThreadKey,
        voice: &'a mut Option<BackgroundVoice>,
    ) -> Option<&'a mut ThreadView> {
        self.get_mut(key).or_else(|| {
            voice
                .as_mut()
                .filter(|v| v.view_id().parked_key() == Some(key))
                .map(|v| v.0.as_mut())
        })
    }

    pub(super) fn insert(&mut self, key: ThreadKey, mut view: ThreadView) {
        if self.current_key() != Some(key) {
            view.chat_widget.park_view(key);
        }
        self.views.insert(ViewAddress::Thread(key), Box::new(view));
    }

    /// Select another resident view and borrow both widgets to hand off terminal state.
    pub(super) fn switch(&mut self, key: ThreadKey) -> Option<(&mut ThreadView, &mut ThreadView)> {
        let destination = ViewAddress::Thread(key);
        if destination == self.selected {
            return None;
        }
        let [Some(previous), Some(next)] =
            self.views.get_disjoint_mut([&self.selected, &destination])
        else {
            return None;
        };
        if let Some(key) = self.selected.key() {
            previous.transcript_view.document_links = false;
            previous.chat_widget.leave_focus(key);
        }
        next.chat_widget.view_id().set_parked_key(/*key*/ None);
        self.selected = destination;
        Some((previous, next))
    }

    pub(super) fn remove(&mut self, key: ThreadKey) -> Option<Box<ThreadView>> {
        if self.current_key() == Some(key) {
            return None;
        }
        self.views.remove(&ViewAddress::Thread(key))
    }

    pub(super) fn owns_parked_view(&self, key: ThreadKey, store_id: StoreId) -> bool {
        self.get(key)
            .is_some_and(|view| view.parked.is_some() && view.receives_from(store_id))
    }

    pub(super) fn bind_current(&mut self, address: ViewAddress, source: Option<ViewSource>) {
        self.current_mut().set_source(source);
        if address != self.selected {
            let Some(view) = self.views.remove(&self.selected) else {
                unreachable!("the selected key always has a view");
            };
            self.views.insert(address, view);
            self.selected = address;
        }
    }

    pub(super) fn event_source(&self, key: ThreadKey) -> ViewSource {
        self.channels
            .get(&key.thread_id)
            .filter(|channel| {
                channel
                    .backend_id
                    .is_none_or(|owner| owner == key.backend_id)
            })
            .map(ViewSource::from_channel)
            .unwrap_or_else(ViewSource::detached)
    }

    pub(super) fn side_channel(&self, key: ThreadKey) -> Option<&ThreadEventChannel> {
        self.channels.get(&key.thread_id).filter(|channel| {
            channel.backend_id == Some(key.backend_id)
                && self.side_threads.contains_key(&key.thread_id)
        })
    }

    pub(super) fn live_side_channel(&self, key: ThreadKey) -> Option<&ThreadEventChannel> {
        self.side_channel(key).filter(|channel| {
            channel.attachment() == ThreadEventAttachment::Live
                && !channel.archived
                && !channel.history_may_be_incomplete
        })
    }

    pub(super) fn retains_side_view(&self, key: ThreadKey, view: &ThreadView) -> bool {
        Self::view_matches_live_side(&self.channels, &self.side_threads, key, view)
    }

    pub(super) fn view_matches_live_side(
        channels: &HashMap<ThreadId, ThreadEventChannel>,
        side_threads: &HashMap<ThreadId, SideThreadState>,
        key: ThreadKey,
        view: &ThreadView,
    ) -> bool {
        channels
            .get(&key.thread_id)
            .filter(|channel| {
                channel.backend_id == Some(key.backend_id)
                    && side_threads.contains_key(&key.thread_id)
                    && channel.attachment() == ThreadEventAttachment::Live
                    && !channel.archived
                    && !channel.history_may_be_incomplete
            })
            .is_some_and(|channel| view.receives_from(channel.store_id) && view.can_park())
    }

    /// An outgoing Cloud probe can settle idle without another notification.
    pub(super) async fn prune_parked_stores(&mut self, agents: &mut TaskAgents) {
        let mut idle = Vec::new();
        for (key, parked) in &self.parked_stores {
            if parked.invalidated.is_none()
                && !self.owns_parked_view(*key, parked.store_id)
                && !parked.store.lock().await.has_parked_turn()
            {
                idle.push(*key);
            }
        }
        for key in idle {
            self.retire_parked_subscription(key, agents);
        }
    }

    /// Successful handoffs take the original store and keep the tree. All
    /// other releases retire both, including when the editor is already gone.
    pub(super) fn retire_parked_subscription(&mut self, key: ThreadKey, agents: &mut TaskAgents) {
        if self.parked_stores.remove(&key).is_some() {
            agents.roots.remove(&key);
        }
    }

    pub(super) fn forget_parked_stores(&mut self, owner: BackendId, agents: &mut TaskAgents) {
        let keys: Vec<_> = self
            .parked_stores
            .keys()
            .copied()
            .filter(|key| key.backend_id == owner)
            .collect();
        for key in keys {
            self.retire_parked_subscription(key, agents);
        }
    }

    /// Replay-only stores end with their original turn. A subscribed root view
    /// continues across turn boundaries until its stream detaches or loses events.
    pub(super) async fn observe_parked_notification(
        &mut self,
        key: ThreadKey,
        notification: &ServerNotification,
        agents: &mut TaskAgents,
    ) -> bool {
        let Some(parked) = self.parked_stores.get(&key) else {
            return false;
        };
        let has_view = self.owns_parked_view(key, parked.store_id);
        let subscribed = has_view || parked.invalidated.is_some();
        let mut store = parked.store.lock().await;
        store.poll_cloud_turn();
        let ended = matches!(
            notification,
            ServerNotification::ThreadArchived(_)
                | ServerNotification::ThreadClosed(_)
                | ServerNotification::ThreadDeleted(_)
        );
        // A resident view can start a new turn after observing the previous completion.
        let unexpected_start = matches!(notification, ServerNotification::TurnStarted(start)
            if store.parked_cloud_probe.is_none()
                && store.active_turn_id().map_or(!subscribed, |active| active != start.turn.id));
        store.push_notification_ref(notification);
        if unexpected_start && subscribed {
            // A missing completion invalidates replay, but the server still owns this stream.
            store.buffer_truncated = true;
            return false;
        }
        if ended
            || unexpected_start
            || (!subscribed && (store.buffer_truncated || !store.has_parked_turn()))
        {
            drop(store);
            self.retire_parked_subscription(key, agents);
            return false;
        }
        has_view
    }
}

impl App {
    pub(super) fn view_for_thread(&self, id: ThreadId) -> Option<&ThreadView> {
        self.thread_ledger
            .get_including_voice(self.thread_view_key(id), &self.background_voice)
    }

    pub(super) fn view_for_thread_mut(&mut self, id: ThreadId) -> Option<&mut ThreadView> {
        let key = self.thread_view_key(id);
        self.thread_ledger
            .get_including_voice_mut(key, &mut self.background_voice)
    }

    /// A detached peer can still be visible beside the selected conversation.
    pub(super) fn invalidate_thread_view(&mut self, key: ThreadKey) {
        if self.thread_ledger.current_key() == Some(key) {
            self.thread_ledger.current_mut().invalidate_source();
        } else if self.side_pair_key(key.thread_id).is_some() {
            if let Some(view) = self.thread_ledger.get_mut(key) {
                view.detach();
            }
        } else {
            self.thread_ledger.remove(key);
        }
    }

    pub(super) fn retains_current_side(&self) -> bool {
        self.thread_ledger.current_key().is_some_and(|key| {
            self.thread_ledger
                .retains_side_view(key, self.thread_ledger.current())
        })
    }

    pub(super) fn retain_views_for_reset(&mut self, keep_subscribed_views: bool) {
        let peers: std::collections::HashSet<_> = self
            .thread_ledger
            .side_threads
            .iter()
            .map(|(child, side)| (side.parent_thread_id, *child))
            .chain(self.docked_agent())
            .flat_map(|(parent, child)| [self.thread_view_key(parent), self.thread_view_key(child)])
            .collect();
        let selected = self.thread_ledger.selected;
        let channels = &self.thread_ledger.channels;
        let side_threads = &self.thread_ledger.side_threads;
        let parked_stores = &self.thread_ledger.parked_stores;
        self.thread_ledger.views.retain(|key, view| {
            if *key == selected
                || (keep_subscribed_views && view.chat_widget.cloud_connection_pending())
            {
                return true;
            }
            if keep_subscribed_views
                && view.parked.is_some()
                && key
                    .key()
                    .and_then(|key| parked_stores.get(&key))
                    .is_some_and(|parked| view.receives_from(parked.store_id))
            {
                return true;
            }
            view.parked = None;
            if key.key().is_some_and(|key| {
                channels
                    .get(&key.thread_id)
                    .filter(|channel| {
                        channel.backend_id == Some(key.backend_id)
                            && side_threads.contains_key(&key.thread_id)
                            && channel.attachment() == ThreadEventAttachment::Live
                            && !channel.archived
                            && !channel.history_may_be_incomplete
                    })
                    .is_some_and(|channel| view.receives_from(channel.store_id) && view.can_park())
            }) {
                return true;
            }
            view.retire_subscription();
            key.key().is_some_and(|key| peers.contains(&key))
        });
    }

    /// Keep the receiver, but require a fresh snapshot before returning to a
    /// view whose subscription skipped events.
    pub(super) fn note_thread_stream_gap(&mut self, key: ThreadKey) {
        if let Some(channel) = self.thread_ledger.channels.get_mut(&key.thread_id)
            && channel
                .backend_id
                .is_none_or(|owner| owner == key.backend_id)
        {
            channel.mark_history_gap();
        }
        if self
            .thread_ledger
            .get(key)
            .is_some_and(|view| view.parked.is_some())
        {
            self.invalidate_parked_view(key);
        } else {
            self.invalidate_thread_view(key);
        }
    }

    pub(super) fn note_backend_stream_gap(&mut self, owner: BackendId) {
        let channels = self
            .thread_ledger
            .channels
            .keys()
            .map(|id| self.thread_view_key(*id));
        let views = self
            .thread_ledger
            .views
            .keys()
            .filter_map(|address| address.key());
        let keys: std::collections::HashSet<_> = channels
            .chain(views)
            .filter(|key| key.backend_id == owner)
            .collect();
        for key in keys {
            self.note_thread_stream_gap(key);
            self.thread_ledger.retire_passive_subscription(key);
        }
    }

    pub(super) fn selected_backend_id(&self) -> BackendId {
        self.thread_ledger.selected_backend_id()
    }

    #[cfg(test)]
    pub(super) fn bind_test_backend(&mut self, backend_id: BackendId) {
        let address = match self.thread_ledger.selected {
            ViewAddress::Pending(_) => ViewAddress::Pending(backend_id),
            ViewAddress::Thread(key) => ViewAddress::Thread(backend_id.thread(key.thread_id)),
        };
        if let Some(root) = self.thread_ledger.current().task_root
            && root.backend_id != backend_id
        {
            let key = backend_id.thread(root.thread_id);
            if let Some(agents) = self.threads.agents.roots.remove(&root) {
                self.threads.agents.roots.insert(key, agents);
            }
            self.thread_ledger.current_mut().task_root = Some(key);
        }
        let source = self.thread_ledger.current().view_source();
        self.thread_ledger.bind_current(address, source);
    }

    /// A confirmed task starts a navigation tree even when the stream
    /// has not yet attached or the server reports a different ancestor.
    pub(super) fn bind_task_root(&mut self, thread_id: ThreadId) -> ThreadKey {
        let key = self.thread_view_key(thread_id);
        if self.thread_ledger.current().task_root != Some(key) {
            let pending = std::mem::take(&mut self.threads.agents.pending);
            if self.thread_ledger.parked_stores.contains_key(&key)
                && let Some(agents) = self.threads.agents.roots.get_mut(&key)
            {
                agents.begin_visit(thread_id, pending.is_parent_owned(thread_id));
            } else {
                self.threads.agents.roots.insert(key, pending);
            }
            self.thread_ledger
                .current_mut()
                .recap
                .reset_for_new_thread(std::time::Instant::now());
            self.thread_ledger.current_mut().task_root = Some(key);
        }
        key
    }

    pub(super) fn active_thread_id(&self) -> Option<ThreadId> {
        if !self.thread_ledger.current().has_source() {
            return None;
        }
        self.current_displayed_thread_id()
    }

    pub(super) fn current_displayed_thread_id(&self) -> Option<ThreadId> {
        self.thread_ledger.current_key().map(|key| key.thread_id)
    }

    /// Foreground notifications also affect parked editors on the same server.
    pub(super) fn displayed_backend_editors(
        &mut self,
        owner: BackendId,
    ) -> impl Iterator<Item = (Option<ThreadKey>, &mut ChatWidget)> {
        let selected = self.thread_ledger.current_key();
        self.thread_ledger
            .iter_including_voice_mut(&mut self.background_voice)
            .filter(move |(key, _)| {
                *key == selected || key.is_some_and(|key| key.backend_id == owner)
            })
            .map(|(key, view)| (key, &mut view.chat_widget))
    }

    pub(super) fn refresh_parked_plugin_inventory(&mut self, owner: BackendId) {
        self.invalidate_cloud_account_skills(owner);
        let selected = self.thread_ledger.current_key();
        for (key, widget) in self.displayed_backend_editors(owner) {
            if key != selected {
                widget.invalidate_plugin_inventory();
                widget.refresh_connector_mentions(/*force_refresh*/ true);
                widget.refresh_plugin_mentions();
            }
        }
    }

    pub(super) fn thread_view_key(&self, thread_id: ThreadId) -> ThreadKey {
        self.thread_backend_id(thread_id)
            .unwrap_or_else(|| self.selected_backend_id())
            .thread(thread_id)
    }

    pub(super) fn insert_attached_widget(
        &mut self,
        key: ThreadKey,
        widget: ChatWidget,
        task_root: Option<ThreadKey>,
    ) {
        let mut view = ThreadView::new(widget);
        view.task_root = task_root;
        view.set_source(Some(self.thread_ledger.event_source(key)));
        self.thread_ledger.insert(key, view);
    }

    /// Attach a thread or install a pending selection on the current backend.
    pub(super) fn bind_thread_view(&mut self, thread_id: Option<ThreadId>) {
        let address = match thread_id {
            Some(id) => ViewAddress::Thread(self.thread_view_key(id)),
            None => ViewAddress::Pending(self.selected_backend_id()),
        };
        let source = address.key().map(|key| self.thread_ledger.event_source(key));
        self.thread_ledger.bind_current(address, source);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::thread_events::ThreadEventStore;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[test]
    fn store_id_is_monotonic_and_distinct() {
        let first = StoreId::next();
        let second = StoreId::next();
        assert_ne!(first, second);
    }

    #[test]
    fn view_source_invalidation_keeps_slot_while_stopping_store_match() {
        let channel = ThreadEventChannel::new(/*capacity*/ 4);
        let mut source = ViewSource::from_channel(&channel);
        assert!(source.matches_store(channel.store_id));
        assert!(source.upgrade().is_some());

        source.invalidate();
        assert!(!source.matches_store(channel.store_id));
        assert!(source.upgrade().is_none());
    }

    #[test]
    fn retire_parked_subscription_clears_store_and_agent_root() {
        let store = ThreadEventStore::new(/*capacity*/ 4);
        let store_id = store.id;
        let _ = store.active_turn_id();
        let key = BackendId::new().thread(ThreadId::new());
        let mut ledger = ThreadLedger {
            selected: ViewAddress::Pending(key.backend_id),
            views: HashMap::new(),
            linked_child: Weak::new(),
            channels: HashMap::new(),
            input_states: HashMap::new(),
            parked_stores: HashMap::from([(
                key,
                ParkedSubscription::new(store_id, Arc::new(Mutex::new(store))),
            )]),
            listener_tasks: HashMap::new(),
            side_threads: HashMap::new(),
        };
        let mut agents = TaskAgents::default();
        agents.roots.insert(key, Default::default());

        assert!(!ledger.owns_parked_view(key, store_id));
        ledger.retire_parked_subscription(key, &mut agents);
        assert!(ledger.parked_stores.is_empty());
        assert!(!agents.roots.contains_key(&key));
    }
}


