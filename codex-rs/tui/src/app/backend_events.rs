//! Dispatches incoming embedded app-server events to active and parked thread views.

use super::App;
use crate::app_server_session::AppServerSession;
use crate::app_server_session::AppServerSessionEvent;
use omc_app_server_client::AppServerEvent;
use omc_app_server_protocol::ServerNotification;

impl App {
    pub(super) async fn handle_polled_backend_event(
        &mut self,
        app_server: &AppServerSession,
        event: AppServerSessionEvent,
    ) {
        if event.backend_id == app_server.backend_id()
            && let AppServerEvent::ServerNotification(notification) = &event.event
        {
            let notification = notification.as_ref();
            if let ServerNotification::ExternalAgentConfigImportCompleted(_) = notification {
                self.refresh_parked_plugin_inventory(event.backend_id);
            } else if let ServerNotification::SkillsChanged(_) = notification {
                let selected = self.thread_ledger.current_key();
                for (key, view) in self.thread_ledger.iter_mut() {
                    if key != selected && key.is_some_and(|key| key.backend_id == event.backend_id)
                    {
                        view.chat_widget.handle_server_notification(
                            notification.clone(),
                            /*replay_kind*/ None,
                        );
                    }
                }
            }
        }
        self.handle_backend_event(app_server, event).await;
    }

    pub(super) async fn handle_backend_event(
        &mut self,
        app_server: &AppServerSession,
        event: AppServerSessionEvent,
    ) {
        if event.backend_id != app_server.backend_id() {
            tracing::warn!("ignoring server event from a different backend");
            return;
        }
        self.handle_app_server_event(app_server, event.event).await;
    }
}
