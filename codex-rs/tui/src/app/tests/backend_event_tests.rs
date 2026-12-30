//! Incoming events cannot use a colliding native thread ID to mutate another backend's state.

use super::*;
use crate::app::agents_overview::tests::overview_thread;
use crate::app_event::AgentsOverviewThreadRefresh;
use crate::app_server_session::AppServerSessionEvent;
use crate::backend_id::BackendId;
use codex_app_server_client::AppServerEvent;
use codex_app_server_protocol::AccountRateLimitsUpdatedNotification;
use codex_app_server_protocol::AccountUpdatedNotification;
use codex_app_server_protocol::ThreadStatus;
use pretty_assertions::assert_eq;
use std::collections::HashMap;

#[tokio::test]
async fn background_archive_and_delete_remove_only_owned_rows() -> Result<()> {
    let (mut app, _events, _) = make_test_app_with_channels().await;
    let (server, _, proxy) =
        session_lifecycle_requests::start_recording_remote_app_server(&app.config).await?;
    let owner = server.backend_id();
    let displayed = app.selected_backend_id();
    let collision = ThreadId::new();
    assert!(app.backend_registry.observe(displayed, collision));
    let collision_row = overview_thread(
        collision,
        /*parent_thread_id*/ None,
        "other backend",
        ThreadStatus::Idle,
    );
    app.threads
        .overview
        .threads
        .insert(collision, Some(collision_row.clone()));

    for (index, deleted) in [false, true].into_iter().enumerate() {
        let id = ThreadId::new();
        assert!(app.backend_registry.observe(owner, id));
        let row = overview_thread(
            id,
            /*parent_thread_id*/ None,
            "owned row",
            ThreadStatus::Idle,
        );
        app.threads.overview.threads.insert(id, Some(row.clone()));
        let request_id = uuid::Uuid::new_v4();
        app.agents_overview.active_refresh = Some((request_id, owner));
        for target in [id, collision] {
            let notification = if deleted {
                ServerNotification::ThreadDeleted(serde_json::from_value(
                    serde_json::json!({ "threadId": target.to_string() }),
                )?)
            } else {
                ServerNotification::ThreadArchived(serde_json::from_value(
                    serde_json::json!({ "threadId": target.to_string() }),
                )?)
            };
            app.handle_polled_backend_event(
                &server,
                AppServerSessionEvent {
                    backend_id: owner,
                    event: AppServerEvent::ServerNotification(Box::new(notification)),
                },
            )
            .await;
        }
        assert!(!app.threads.overview.threads.contains_key(&id));
        assert!(app.threads.overview.threads.contains_key(&collision));
        assert!(app.agents_overview.active_refresh.is_none());
        assert_eq!(app.agents_overview.refill_count(displayed), 0);
        assert_eq!(app.agents_overview.refill_count(owner), index + 1);
        app.apply_agents_overview_thread_refresh(
            &server,
            request_id,
            Ok(AgentsOverviewThreadRefresh {
                cleared_unread: Vec::new(),
                threads: HashMap::from([(id, Some((row, false, None)))]),
                last_messages: HashMap::new(),
                recent_seed_complete: true,
                discovery: None,
                pinned_thread_ids: None,
            }),
        );
        assert!(!app.threads.overview.threads.contains_key(&id));
        assert_eq!(
            app.threads.overview.threads.get(&collision),
            Some(&Some(collision_row.clone()))
        );
        if !deleted {
            let notification = ServerNotification::ThreadUnarchived(serde_json::from_value(
                serde_json::json!({ "threadId": id.to_string() }),
            )?);
            app.handle_polled_backend_event(
                &server,
                AppServerSessionEvent {
                    backend_id: owner,
                    event: AppServerEvent::ServerNotification(Box::new(notification)),
                },
            )
            .await;
            assert!(!app.threads.overview.removed_threads.contains(&id));
        }
    }
    let owned = ThreadId::new();
    assert!(app.backend_registry.observe(owner, owned));
    for target in [collision, owned] {
        let request = exec_approval_request(target, "turn", "item", /*approval_id*/ None);
        app.threads
            .pending_app_server_requests
            .note_server_request(&request);
        app.threads.overview.dispatched_requests.insert(
            target,
            vec![
                super::super::app_server_requests::BufferedServerRequest::new(
                    request.clone(),
                    &server.request_handle(),
                ),
            ],
        );
        let channel = ThreadEventChannel::new(/*capacity*/ 4);
        channel.store.lock().await.push_request(request.clone());
        app.threads.thread_event_channels.insert(target, channel);
        app.handle_polled_backend_event(
            &server,
            AppServerSessionEvent {
                backend_id: owner,
                event: AppServerEvent::ServerNotification(Box::new(
                    ServerNotification::ServerRequestResolved(
                        codex_app_server_protocol::ServerRequestResolvedNotification {
                            thread_id: target.to_string(),
                            request_id: request.id().clone(),
                        },
                    ),
                )),
            },
        )
        .await;
        let remains = target == collision;
        assert_eq!(
            (
                app.threads
                    .pending_app_server_requests
                    .contains_server_request(&request),
                !app.threads.overview.dispatched_requests[&target].is_empty(),
                !app.threads.thread_event_channels[&target]
                    .store
                    .lock()
                    .await
                    .pending_replay_requests()
                    .is_empty()
            ),
            (remains, remains, remains),
        );
    }
    app.backend_registry.connect(&server);
    app.agents_overview
        .discovery
        .insert(owner, Default::default());
    app.show_more_agents_overview(&server);
    assert_eq!(
        app.agents_overview.active_refresh.map(|(_, id)| id),
        Some(owner)
    );
    assert!(!app.agents_overview.refresh_show_more);
    if let Some(task) = app.agents_overview.refresh_task.take() {
        task.abort();
    }
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}


#[tokio::test]
async fn transport_events_retain_the_session_backend() -> Result<()> {
    let app = make_test_app().await;
    let (mut server, _, proxy) =
        session_lifecycle_requests::start_recording_remote_app_server(&app.config).await?;
    let started = server.start_thread(&app.config).await?;
    server
        .thread_settings_update(codex_app_server_protocol::ThreadSettingsUpdateParams {
            thread_id: started.session.thread_id.to_string(),
            permissions: Some(":read-only".into()),
            ..Default::default()
        })
        .await?;
    let event = tokio::time::timeout(
        std::time::Duration::from_secs(/*secs*/ 5),
        server.next_event(),
    )
    .await?
    .expect("settings update emits an event");
    assert_eq!(event.backend_id, server.backend_id());
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}
