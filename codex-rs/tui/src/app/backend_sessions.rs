//! Owns the embedded app-server session independently of the displayed conversation's UI state.

use super::resume_preparation::BackendSettings;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::AppServerSessionEvent;
use crate::backend_id::BackendId;
use omc_app_server_client::AppServerEvent;
use omc_app_server_protocol::ServerNotification;
use std::collections::HashMap;
use std::collections::VecDeque;
use std::future::Future;
use std::task::Poll;

/// Initial embedded session handed into the TUI event loop.
pub(crate) struct InitialBackendSessions {
    pub(super) initial: AppServerSession,
}

impl InitialBackendSessions {
    pub(crate) fn singleton(initial: AppServerSession) -> Self {
        Self { initial }
    }
}

struct SessionEntry {
    session: AppServerSession,
    listening: bool,
    pending_events: VecDeque<AppServerSessionEvent>,
    side_startup: Vec<AppServerSessionEvent>,
}

/// A session's stable position in the backend collection.
#[derive(Clone, Copy)]
pub(super) struct SessionSlot(usize);

pub(super) struct BackendSessions {
    entries: Vec<SessionEntry>,
    pub(super) settings: HashMap<BackendId, BackendSettings>,
    next_source: usize,
}

impl BackendSessions {
    pub(super) fn from_initial(initial: AppServerSession) -> Self {
        Self::new(initial)
    }

    pub(super) fn new(session: AppServerSession) -> Self {
        let mut sessions = Self {
            entries: Vec::new(),
            settings: HashMap::new(),
            next_source: 0,
        };
        sessions.insert(session);
        sessions
    }

    pub(super) fn insert(&mut self, session: AppServerSession) {
        assert!(self.session(session.backend_id()).is_none());
        self.entries.push(SessionEntry {
            session,
            listening: true,
            pending_events: VecDeque::new(),
            side_startup: Vec::new(),
        });
    }

    pub(super) fn session(&self, owner: BackendId) -> Option<&AppServerSession> {
        self.slot(owner).map(|slot| self.session_at(slot))
    }

    pub(super) fn slot(&self, owner: BackendId) -> Option<SessionSlot> {
        self.entries
            .iter()
            .position(|entry| entry.session.backend_id() == owner)
            .map(SessionSlot)
    }

    pub(super) fn session_at(&self, slot: SessionSlot) -> &AppServerSession {
        &self.entries[slot.0].session
    }

    pub(super) fn registered_slot(&self, owner: BackendId) -> SessionSlot {
        let Some(slot) = self.slot(owner) else {
            unreachable!("the selected backend is registered");
        };
        slot
    }

    pub(super) fn picker_views(&self) -> Vec<AppServerSession> {
        self.entries
            .iter()
            .filter(|entry| entry.listening)
            .map(|entry| entry.session.request_view())
            .collect()
    }

    pub(super) fn session_at_mut(&mut self, slot: SessionSlot) -> &mut AppServerSession {
        &mut self.entries[slot.0].session
    }

    pub(super) fn local_slot(&self) -> Option<SessionSlot> {
        self.entries
            .iter()
            .position(|entry| entry.listening)
            .map(SessionSlot)
    }

    pub(super) fn listening_slot(&self, owner: BackendId) -> Option<SessionSlot> {
        self.slot(owner)
            .filter(|slot| self.entries[slot.0].listening)
    }

    pub(super) fn is_listening(&self, owner: BackendId) -> bool {
        self.listening_slot(owner).is_some()
    }

    #[cfg(test)]
    pub(super) fn stop_events(&mut self, slot: SessionSlot) {
        self.entries[slot.0].listening = false;
    }

    pub(super) fn replay_ready_side_startup(&mut self, app: &super::App) {
        let owner = app.selected_backend_id();
        let slot = self.registered_slot(owner);
        let entry = &mut self.entries[slot.0];
        entry.pending_events.extend(
            entry
                .side_startup
                .extract_if(.., |event| !app.defer_side_startup_notification(event)),
        );
    }

    pub(super) fn defer_side_startup(&mut self, event: AppServerSessionEvent) {
        if let Some(slot) = self.slot(event.backend_id) {
            self.entries[slot.0].side_startup.push(event);
        }
    }

    pub(super) async fn next_event(
        &mut self,
        request_owner: BackendId,
        paused_backend: Option<BackendId>,
    ) -> (BackendId, Option<AppServerSessionEvent>) {
        std::future::poll_fn(|cx| {
            for offset in 0..self.entries.len() {
                let index = (self.next_source + offset) % self.entries.len();
                let entry = &mut self.entries[index];
                let owner = entry.session.backend_id();
                if !entry.listening || paused_backend == Some(owner) {
                    continue;
                }
                let event = if owner == request_owner
                    && let Some(event) = entry.pending_events.pop_front()
                {
                    Some(event)
                } else {
                    let Poll::Ready(event) = std::pin::pin!(entry.session.next_event()).poll(cx)
                    else {
                        continue;
                    };
                    event
                };
                if let Some(AppServerSessionEvent {
                    event: AppServerEvent::ServerNotification(notification),
                    ..
                }) = &event
                    && let ServerNotification::ServerRequestResolved(resolved) =
                        notification.as_ref()
                {
                    entry.pending_events.retain(|pending| {
                        !matches!(
                            &pending.event,
                            AppServerEvent::ServerRequest(request)
                                if request.id() == &resolved.request_id
                        )
                    });
                }
                if event.is_none() {
                    entry.pending_events.clear();
                }
                entry.listening = event.is_some();
                self.next_source = (index + 1) % self.entries.len();
                return Poll::Ready((owner, event));
            }
            Poll::Pending
        })
        .await
    }

    pub(super) async fn shutdown(self) -> std::io::Result<()> {
        let mut first_error = None;
        for entry in self.entries {
            if let Err(error) = entry.session.shutdown().await {
                first_error.get_or_insert(error);
            }
        }
        first_error.map_or(Ok(()), Err)
    }
}
