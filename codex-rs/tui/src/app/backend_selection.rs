//! Manage local embedded session lifecycle and blank-startup cleanup.

use super::agents_overview::BlankRelease;
use super::backend_sessions::BackendSessions;
use super::*;
use crate::backend_id::ThreadKey;

impl App {
    pub(super) async fn release_abandoned_startup(&mut self, backends: &mut BackendSessions) {
        let Some(current) = self.thread_ledger.current_mut().task_root else {
            return;
        };
        let overview = &mut self.threads.overview;
        let pending = &mut overview.pending_blank_releases;
        pending.remove(&current);
        if self.agents_overview.pending_pin_change.is_some() {
            return;
        }
        if let Some((owner, id)) = overview.unused_startup_thread
            && id != current.thread_id
            && !overview.removed_threads.contains(&id)
        {
            pending.entry(owner.thread(id)).or_default();
        }
        let ready: Vec<_> = pending
            .extract_if(|key, release| {
                backends.is_listening(key.backend_id)
                    && match release {
                        BlankRelease::Queued | BlankRelease::Released => true,
                        BlankRelease::Unsubscribing(_) => false,
                        BlankRelease::RetryAfter(root) => *root != Some(current),
                    }
            })
            .collect();
        for (key, release) in ready {
            self.release_blank_session(backends, key, release).await;
        }
    }

    async fn release_blank_session(
        &mut self,
        backends: &mut BackendSessions,
        key: ThreadKey,
        release: BlankRelease,
    ) {
        let (owner, thread_id) = (key.backend_id, key.thread_id);
        if self.threads.overview.removed_threads.contains(&thread_id)
            || self.current_displayed_thread_id() == Some(thread_id)
        {
            return;
        }
        let tasks = &self.threads.overview;
        let overview = &self.agents_overview;
        if self.side_thread_for_parent(thread_id).is_some()
            || self
                .thread_ledger
                .input_states
                .get(&owner.thread(thread_id))
                .is_some_and(ThreadInputState::has_unsent_input)
            || matches!(self.threads.overview.dispatched_requests.get(&thread_id), Some(requests) if !requests.is_empty())
            || overview
                .pins_by_backend
                .get(&owner)
                .is_some_and(|pins| pins.ids(self, owner).any(|id| *id == thread_id))
            || tasks.established_tasks.contains(&thread_id)
            || matches!(tasks.listed(thread_id), Some(row) if super::agents_overview::has_task_content(row))
        {
            self.threads.overview.clear_unused_startup(thread_id);
            return;
        }
        if matches!(release, BlankRelease::Released) {
            self.discard_blank_session(key).await;
            return;
        }
        if !tasks.blank_sessions.contains_key(&thread_id) {
            // A superseded launch was already unsubscribed before attachment.
            if tasks.is_unused_startup(thread_id) {
                self.remove_agents_overview_thread(thread_id);
            }
            return;
        }
        self.threads.overview.clear_unused_startup(thread_id);
        let server = backends.session_at_mut(backends.registered_slot(owner));
        let release = BlankRelease::Unsubscribing(server.blank_unsubscribe(thread_id));
        self.threads
            .overview
            .pending_blank_releases
            .insert(key, release);
    }

    async fn discard_blank_session(&mut self, key: ThreadKey) {
        let id = key.thread_id;
        self.thread_ledger.input_states.remove(&key);
        if let Some(ids) = self.agents_overview.retry_reads.get_mut(&key.backend_id) {
            ids.remove(&id);
        }
        let overview = &mut self.threads.overview;
        overview.blank_sessions.remove(&id);
        overview.pending_blank_releases.remove(&key);
        overview.threads.remove(&id);
        overview.refresh_thread_ids.remove(&id);
        overview.refresh_notifications.remove(&id);
        overview.dispatched_requests.remove(&id);
        overview.selected_permission_profiles.remove(&id);
        overview.requested_permission_profiles.remove(&id);
        overview.usage.remove(&id);
        overview.update_draft(id, /*has_draft*/ false);
        self.discard_thread_local_state(id).await;
        self.repaint_agents_overview();
    }

    pub(super) fn current_blank_editor(&self) -> Option<ThreadId> {
        let thread_id = self.current_displayed_thread_id()?;
        let store = self
            .thread_ledger
            .channels
            .get(&thread_id)?
            .store
            .try_lock()
            .ok()?;
        (store.session.is_some() && store.latest_turn_id.is_none()).then_some(thread_id)
    }

    pub(super) async fn claim_started_thread(
        &mut self,
        server: &mut AppServerSession,
        thread_id: ThreadId,
    ) -> Result<()> {
        let result = self.claim_thread_owner(server.backend_id().thread(thread_id));
        if result.is_err()
            && let Err(err) = server.thread_unsubscribe(thread_id).await
        {
            tracing::warn!(%err, "failed to release conflicting conversation");
        }
        result
    }

    /// Check a start or fork response before it can replace the selected conversation.
    pub(super) async fn accept_primary_session(
        &mut self,
        server: &mut AppServerSession,
        result: Result<AppServerStartedThread>,
    ) -> Result<AppServerStartedThread> {
        let started = result?;
        self.claim_started_thread(server, started.session.thread_id)
            .await?;
        Ok(started)
    }

    pub(super) fn bind_account(&mut self, host: &AppServerSession, bootstrap: AppServerBootstrap) {
        self.thread_ledger.current_mut().chat_widget.statusline_blocked_by_policy =
            bootstrap.required_statusline_enabled == Some(false);
        self.model_catalog = Arc::new(
            ModelCatalog::from_catalogs(host.catalogs.clone())
                .for_backend(host.backend_id(), &mut self.provider_writes)
                .with_collaboration_modes(bootstrap.collaboration_modes),
        );
        self.feedback_audience = bootstrap.feedback_audience;
        self.thread_ledger.current_mut().chat_widget.requires_openai_auth =
            bootstrap.requires_openai_auth;
        self.thread_ledger.current_mut().chat_widget.invalidate_security_setup();
        self.thread_ledger
            .current_mut()
            .chat_widget
            .forget_inherited_quota_provider();
        self.thread_ledger.current_mut().chat_widget.update_account_state(
            bootstrap.status_account_display,
            bootstrap.plan_type,
            bootstrap.has_chatgpt_account,
            matches!(
                bootstrap.auth_mode,
                Some(omc_app_server_protocol::AuthMode::Chatgpt)
            ),
        );
    }

    pub(super) fn resume_backend_session<'a>(
        &'a mut self,
        tui: &'a mut tui::Tui,
        backends: &'a mut BackendSessions,
        target: SessionTarget,
    ) -> futures::future::LocalBoxFuture<'a, Result<AppRunControl>> {
        Box::pin(async move {
            let owner = target.backend_id;
            let opening = self.agents_overview.view().opening_task;
            let selection = opening
                .filter(|task| {
                    task.thread_id == target.thread_id && self.workspace_center_owns_input()
                })
                .map(|task| self.docked_selection(task.thread_id));
            let result = self
                .resume_backend_session_inner(tui, backends, target)
                .await;
            if let Some(selection) = selection
                && matches!(result, Ok(AppRunControl::Continue))
                && self.selected_backend_id() == owner
                && let Some(server) = backends.session(owner)
            {
                self.finish_docked_selection(tui, server, selection).await;
            }
            result
        })
    }

    fn resume_backend_session_inner<'a>(
        &'a mut self,
        tui: &'a mut tui::Tui,
        backends: &'a mut BackendSessions,
        target: SessionTarget,
    ) -> futures::future::LocalBoxFuture<'a, Result<AppRunControl>> {
        Box::pin(async move {
            if let Ok(mut state) = self.agents_overview.view_state.lock()
                && let Some(search) = &mut state.history
            {
                search.task = None;
                search.starts.clear();
                search.scan_id = uuid::Uuid::new_v4();
                search.loading = false;
            }
            let owner = target.backend_id;
            let outgoing = self.selected_backend_id();
            let key = owner.thread(target.thread_id);
            if let Err(error) = self.check_thread_owner(key) {
                self.add_session_picker_error(error.to_string());
                return Ok(AppRunControl::Continue);
            }
            if owner != outgoing {
                self.add_session_picker_error(
                    "The connection for this conversation is unavailable. Open the session picker again.".into(),
                );
                return Ok(AppRunControl::Continue);
            }
            self.apply_resume_picker_selection(
                tui,
                backends.session_at_mut(backends.registered_slot(outgoing)),
                SessionSelection::Resume(target),
            )
            .await
        })
    }
}
