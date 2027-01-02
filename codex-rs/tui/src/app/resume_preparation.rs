//! Prepare saved-thread attachment before replacing the active conversation UI.
//!
//! Stored-backend preparation leaves active settings unchanged; active-backend resume retains its
//! eager preference refresh. Neither detaches the active thread or replaces its composer. The
//! prepared result retains the connection identity and any provider error for read-only history.

use super::*;
use omc_app_server_client::TypedRequestError;

/// Settings retained for a backend that is not currently displayed.
#[derive(Clone)]
pub(super) struct BackendSettings {
    pub(super) config: Config,
    pub(super) local_settings: crate::local_settings::LocalSettings,
    pub(super) runtime: RuntimeOverrides,
}

/// Interactive overrides belong to the backend where they were selected. Launch flags
/// remain on App. Stage a snapshot so a failed switch leaves the current choices intact.
#[derive(Clone, Default)]
pub(super) struct RuntimeOverrides {
    pub(super) working_directory: Option<PathBuf>,
    pub(super) approval_policy: Option<RuntimeApprovalPolicyOverride>,
    pub(super) approvals_reviewer: Option<ApprovalsReviewer>,
    pub(super) permission_profile: Option<RuntimePermissionProfileOverride>,
}

/// The settings source for a resume attempt.
///
/// The active source may refresh the displayed conversation's settings eagerly. A stored backend
/// is refreshed without adopting its settings until attachment succeeds.
#[derive(Clone, Copy)]
pub(super) enum ResumeSource<'a> {
    Active,
    /// A direct switch may proceed only if it does not take over the terminal.
    DuringTurn,
    Backend(&'a BackendSettings),
}

impl ResumeSource<'_> {
    pub(super) fn runtime_overrides(self, app: &App) -> RuntimeOverrides {
        match self {
            Self::Active | Self::DuringTurn => app.runtime_overrides(),
            Self::Backend(settings) => settings.runtime.clone(),
        }
    }
}

pub(super) struct PreparedResume {
    pub(super) backend_id: crate::backend_id::BackendId,
    pub(super) config: Config,
    pub(super) local_settings: crate::local_settings::LocalSettings,
    pub(super) thread: AppServerStartedThread,
    pub(super) restored_blank_session: bool,
    pub(super) view: ThreadOpenState,
}

impl App {
    pub(super) fn backend_settings(&self) -> BackendSettings {
        BackendSettings {
            config: self.config.clone(),
            local_settings: self.local_settings.clone(),
            runtime: self.runtime_overrides(),
        }
    }

    pub(super) async fn live_blank_session(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        thread_id: ThreadId,
        thread: &omc_app_server_protocol::Thread,
    ) -> Option<AppServerStartedThread> {
        let key = app_server.backend_id().thread(thread_id);
        if !matches!(thread.status, omc_app_server_protocol::ThreadStatus::Idle)
            || matches!(
                self.threads.overview.pending_blank_releases.get(&key),
                Some(agents_overview::BlankRelease::Unsubscribing(_))
            )
        {
            return None;
        }
        if let Some(parked) = self.thread_ledger.parked_stores.get(&key)
            && parked.store.lock().await.has_parked_turn()
        {
            return None;
        }
        let mut blank = self
            .threads
            .overview
            .blank_sessions
            .get(&thread_id)?
            .clone();

        let paginated = matches!(
            thread.history_mode,
            omc_app_server_protocol::ThreadHistoryMode::Paginated
        ) && app_server.supports_paginated_history();
        let untouched = if paginated {
            let page =
                app_server.thread_turns_page(thread_id, /*cursor*/ None, /*limit*/ 1);
            match self.wait_for_opening_task(tui, page).await {
                Ok(page) => Some(page.data.is_empty() && page.next_cursor.is_none()),
                Err(error) if Self::can_fallback_from_include_turns_error(&error) => Some(true),
                Err(error)
                    if error.chain().any(|cause| {
                        matches!(
                            cause.downcast_ref::<TypedRequestError>(),
                            Some(TypedRequestError::Server { source, .. })
                                if crate::app_server_session::is_history_pagination_unsupported(
                                    source
                                )
                        )
                    }) =>
                {
                    None
                }
                Err(_) => Some(false),
            }
        } else {
            None
        };
        let untouched = match untouched {
            Some(untouched) => untouched,
            None => match self
                .wait_for_opening_task(
                    tui,
                    app_server.thread_read(thread_id, /*include_turns*/ true),
                )
                .await
            {
                Ok(thread) => {
                    thread.turns.is_empty()
                        && matches!(thread.status, omc_app_server_protocol::ThreadStatus::Idle)
                }
                Err(error) => Self::can_fallback_from_include_turns_error(&error),
            },
        };
        if !untouched {
            return None;
        }
        blank.session.thread_name.clone_from(&thread.name);
        Some(blank)
    }

    pub(super) async fn open_thread_for_navigation(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        (config, local_settings): (&Config, &crate::local_settings::LocalSettings),
        thread_id: ThreadId,
        model: crate::app_server_session::ResumeModelSettings,
    ) -> Result<(AppServerStartedThread, ThreadOpenState)> {
        let key = app_server.backend_id().thread(thread_id);
        let parked_pagination = self
            .thread_ledger
            .parked_stores
            .contains_key(&key)
            .then(|| app_server.history_pagination(thread_id));
        let resume = crate::boxed_future!(app_server.prepare_thread_for_navigation(
            local_settings,
            config.clone(),
            thread_id,
            model,
            crate::app_server_session::HistoryHydrationScope::PreparedCloud,
            /*fork_parent*/ None,
        ));
        let prepared = self.wait_for_opening_task(tui, resume).await;
        let resumed = match prepared {
            Ok(crate::app_server_session::PreparedNavigation::Attached(resumed)) => Ok(*resumed),
            Err(error) => Err(error),
        };
        let resumed = match resumed {
            Ok(resumed) => resumed,
            Err(error) => {
                let Some(mut view) = ThreadOpenState::from_error(&error, thread_id) else {
                    return Err(error);
                };
                let history = crate::boxed_future!(view.read_history(
                    app_server,
                    config,
                    local_settings,
                    thread_id
                ));
                let thread = self.wait_for_opening_task(tui, history).await?;
                return Ok((thread, view));
            }
        };
        if self.threads.overview.archived_threads.contains(&thread_id) {
            self.unarchive_agents_overview_thread(thread_id);
        }
        if !resumed.replaced_stream
            && let Some(page) = parked_pagination
            && let Some(parked) = self.thread_ledger.parked_stores.get(&key)
            && parked
                .store
                .lock()
                .await
                .can_resume_parked_turn(&resumed.thread.session)
        {
            app_server.restore_history_pagination(thread_id, page);
        } else {
            self.forget_parked_root(key);
        }
        Ok((resumed.thread, ThreadOpenState::default()))
    }

    pub(super) async fn prepare_target_session(
        &mut self,
        tui: &mut tui::Tui,
        app_server: &mut AppServerSession,
        target_session: &SessionTarget,
        source: ResumeSource<'_>,
    ) -> std::result::Result<PreparedResume, AppRunControl> {
        if self.threads.overview.blocks_open(&target_session.thread_id) {
            self.add_session_picker_error("This task is still being archived.".into());
            return Err(AppRunControl::Continue);
        }
        let key = target_session.backend_id.thread(target_session.thread_id);
        if let Err(error) = self.check_thread_owner(key) {
            self.add_session_picker_error(error.to_string());
            return Err(AppRunControl::Continue);
        }
        let (resume_config, local_settings) = self
            .resume_config_for_target(tui, app_server, target_session, source)
            .await?;
        if let Some(history_mode) = target_session.history_mode {
            app_server.remember_thread_history_mode(target_session.thread_id, history_mode);
        }
        let thread_id = target_session.thread_id;
        let live_blank = if matches!(source, ResumeSource::Backend(_))
            && app_server.remote_cwd_override().is_none()
            && self.backend_registry.owner(thread_id) == Some(app_server.backend_id())
            && self
                .threads
                .overview
                .blank_sessions
                .contains_key(&thread_id)
            && let Ok(thread) = self
                .wait_for_opening_task(
                    tui,
                    app_server.thread_read(thread_id, /*include_turns*/ false),
                )
                .await
        {
            self.live_blank_session(tui, app_server, thread_id, &thread)
                .await
        } else {
            None
        };
        let restored_blank_session = live_blank.is_some();
        let resumed = match live_blank {
            Some(thread) => Ok((thread, ThreadOpenState::default())),
            None => {
                crate::boxed_future!(self.open_thread_for_navigation(
                    tui,
                    app_server,
                    (&resume_config, &local_settings),
                    thread_id,
                    crate::app_server_session::ResumeModelSettings::Navigate,
                ))
                .await
            }
        };
        let (resumed, view) = match resumed {
            Ok(opened) => opened,
            Err(err) if err.is::<thread_open::HistoryReadError>() => {
                self.add_session_picker_error(err.to_string());
                return Err(AppRunControl::Continue);
            }
            Err(err) => {
                let path_display = target_session.display_label();
                self.add_session_picker_error(format!(
                    "Failed to resume session from {path_display}: {err}"
                ));
                return Err(AppRunControl::Continue);
            }
        };
        Ok(PreparedResume {
            backend_id: app_server.backend_id(),
            config: resume_config,
            local_settings,
            thread: resumed,
            restored_blank_session,
            view,
        })
    }
}
