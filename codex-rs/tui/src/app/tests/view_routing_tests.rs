#![cfg(test)]

//! Exercise the production mailbox across widget binding, replacement and recovery.

use super::*;
use crate::app::thread_attachment::ChannelMode;
use crate::app::thread_attachment::PreparedAttachment;
use crate::app::thread_views::ThreadView;
use crate::backend_id::ThreadKey;
use crate::bottom_pane::QueuedInputAction;
use crate::tui::test_support::make_test_tui;
use codex_app_server_client::AppServerEvent;
use codex_core_plugins::remote::AccountSkill;
use codex_core_plugins::remote::AccountSkillCatalog;
use pretty_assertions::assert_eq;

pub(super) fn widget(app: &App, tui: &mut tui::Tui) -> ChatWidget {
    ChatWidget::new_with_app_event(app.chatwidget_init_for_forked_or_resumed_thread(
        tui,
        app.config.clone(),
        /*initial_user_message*/ None,
    ))
}

pub(in crate::app) async fn make_routed_test_app()
-> Result<(Box<App>, tui::Tui, mpsc::UnboundedReceiver<AppEvent>)> {
    let mut app = make_test_app().await;
    let mut tui = make_test_tui()?;
    let (tx, events) = mpsc::unbounded_channel();
    app.app_event_tx = AppEventSender::for_app(tx);
    app.thread_ledger.current_mut().chat_widget = widget(&app, &mut tui);
    Ok((app, tui, events))
}

pub(super) async fn live_app() -> Result<(
    Box<App>,
    tui::Tui,
    AppServerSession,
    mpsc::UnboundedReceiver<AppEvent>,
)> {
    let (mut app, tui, events) = make_routed_test_app().await?;
    let server = Box::pin(crate::start_embedded_app_server_for_picker(&app.config)).await?;
    app.bind_test_backend(server.backend_id());
    Ok((app, tui, server, events))
}

pub(super) async fn park_root(
    app: &mut App,
    tui: &mut tui::Tui,
    key: ThreadKey,
) -> Result<ThreadId> {
    app.bind_test_backend(key.backend_id);
    let session = test_thread_session(key.thread_id, app.config.cwd.to_path_buf());
    app.enqueue_primary_thread_session(session, Vec::new())
        .await?;
    app.record_main_view();
    // A running child can keep its idle parent subscribed before it has a channel.
    let child = ThreadId::new();
    app.agents_mut().upsert(
        child, /*agent_nickname*/ None, /*agent_role*/ None, /*is_closed*/ false,
    );
    app.agents_mut().mark_running(child);
    app.capture_root_for_navigation().await;
    let requests = &app.threads.overview.dispatched_requests;
    assert!(requests.contains_key(&child));
    let next = crate::backend_id::BackendId::new().thread(ThreadId::new());
    assert!(app.reset_thread_event_state_for(Some(next)).await);
    app.insert_attached_widget(next, widget(app, tui), /*task_root*/ None);
    app.select_loaded_view(next);
    Ok(child)
}

#[tokio::test]
async fn navigation_releases_older_idle_roots_but_keeps_working_roots() -> Result<()> {
    check_idle_root_eviction(/*retain_current*/ false).await
}

#[tokio::test]
async fn cold_open_releases_idle_roots_while_retaining_the_current_task() -> Result<()> {
    check_idle_root_eviction(/*retain_current*/ true).await
}

async fn check_idle_root_eviction(retain_current: bool) -> Result<()> {
    let (mut receiver, _tui, mut server, _events) = Box::pin(live_app()).await?;
    let owner = server.backend_id();
    let oldest = owner.thread(ThreadId::new());
    let newest = owner.thread(ThreadId::new());
    let running = owner.thread(ThreadId::new());
    let finished = owner.thread(
        server
            .start_thread(&receiver.config)
            .await?
            .session
            .thread_id,
    );
    let warm_agent = owner.thread(ThreadId::new());
    let drafting = owner.thread(ThreadId::new());
    let orphan = owner.thread(ThreadId::new());
    let next = crate::backend_id::BackendId::new().thread(ThreadId::new());

    for (key, completed, root) in [
        (oldest, true, None),
        (newest, true, None),
        (running, false, None),
        (finished, true, Some(oldest)),
        (warm_agent, true, Some(newest)),
        (drafting, true, Some(oldest)),
        (orphan, false, Some(owner.thread(ThreadId::new()))),
    ] {
        // Collect views with independent turn state under the same backend.
        let mut app = make_test_app().await;
        let mut tui = make_test_tui()?;
        app.bind_test_backend(owner);
        let session = test_thread_session(key.thread_id, app.config.cwd.to_path_buf());
        app.enqueue_primary_thread_session(session, Vec::new())
            .await?;
        app.enqueue_thread_notification(
            key.thread_id,
            turn_started_notification(key.thread_id, "turn"),
        )
        .await?;
        while let Some(event) = app.pop_active_thread_event() {
            app.handle_thread_event_now(event);
        }
        app.capture_root_for_navigation().await;
        app.detach_idle_threads_for_navigation(&mut server, next)
            .await;
        assert!(app.reset_thread_event_state_for(Some(next)).await);
        app.insert_attached_widget(next, widget(&app, &mut tui), /*task_root*/ None);
        app.select_loaded_view(next);

        if completed {
            let event = AppServerEvent::ServerNotification(Box::new(turn_completed_notification(
                key.thread_id,
                "turn",
                TurnStatus::Completed,
            )));
            app.observe_parked_root_event(owner, &event).await;
        }
        let parked = app
            .thread_ledger
            .parked_stores
            .remove(&key)
            .expect("parked store");
        assert_eq!(parked.store.lock().await.has_parked_turn(), !completed);
        let mut view = app.thread_ledger.remove(key).expect("parked view");
        assert_eq!(
            view.chat_widget.is_user_turn_pending_or_running(),
            !completed
        );
        if let Some(root) = root {
            view.task_root = Some(root);
            view.parked = Some(ParkedView::Agent);
        }
        if root.is_none() {
            let tree = app.threads.agents.roots.remove(&key).expect("parked tree");
            receiver.threads.agents.roots.insert(key, tree);
        }
        if key == drafting {
            view.chat_widget.insert_str("keep my draft");
        }
        receiver.thread_ledger.insert(key, *view);
        receiver.thread_ledger.parked_stores.insert(key, parked);
    }

    let older = receiver
        .thread_ledger
        .get_mut(oldest)
        .expect("older idle view");
    let Some(ParkedView::Root(root)) = older.parked.as_mut() else {
        panic!("expected parked root");
    };
    root.parked_at -= std::time::Duration::from_secs(1);
    let target = owner.thread(ThreadId::new());
    if retain_current {
        // Losing the editor must not lose the subscription before cleanup.
        receiver.note_thread_stream_gap(finished);
        receiver
            .thread_ledger
            .prune_parked_stores(&mut receiver.threads.agents)
            .await;
        receiver
            .release_idle_threads(&mut server, target, /*detach_current*/ false)
            .await;
    } else {
        receiver
            .detach_idle_threads_for_navigation(&mut server, target)
            .await;
    }

    assert_unsubscribed(&mut server, finished.thread_id).await?;
    assert_eq!(
        receiver
            .threads
            .agents
            .roots
            .keys()
            .copied()
            .collect::<std::collections::HashSet<_>>(),
        std::collections::HashSet::from([newest, running])
    );
    for key in [oldest, finished] {
        assert!(!receiver.thread_ledger.parked_stores.contains_key(&key));
        assert!(receiver.thread_ledger.get(key).is_none());
    }
    for key in [newest, running, warm_agent, drafting, orphan] {
        assert!(
            receiver
                .thread_ledger
                .owns_parked_view(key, receiver.thread_ledger.parked_stores[&key].store_id)
        );
    }
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn connector_changes_invalidate_parked_views_on_their_backend() -> Result<()> {
    use crate::backend_id::BackendId;
    let mut app = make_test_app().await;
    let mut tui = make_test_tui()?;
    let key = BackendId::new().thread(ThreadId::new());
    let child = park_root(&mut app, &mut tui, key).await?;
    app.thread_ledger
        .side_threads
        .insert(ThreadId::new(), SideThreadState::new(key.thread_id));
    app.handle_background_notification(key, turn_started_notification(key.thread_id, "running"));
    let store_id = app.thread_ledger.parked_stores[&key].store_id;
    let update = AppServerEvent::ServerNotification(Box::new(ServerNotification::AppListUpdated(
        codex_app_server_protocol::AppListUpdatedNotification { data: Vec::new() },
    )));
    for (owner, retained) in [(BackendId::new(), true), (key.backend_id, false)] {
        app.observe_parked_root_event(owner, &update).await;
        let view = app.thread_ledger.get(key).unwrap();
        assert_eq!(view.parked.is_some(), retained);
        assert_eq!(view.chat_widget.is_agent_turn_running(), retained);
        assert_eq!(app.thread_ledger.parked_stores[&key].store_id, store_id);
    }
    // Cold-open the same task before discovery. Its known children must
    // still be available when buffered requests are replayed.
    app.bind_test_backend(key.backend_id);
    app.mark_primary_thread_parent_owned(key.thread_id);
    let session = test_thread_session(key.thread_id, app.config.cwd.to_path_buf());
    app.enqueue_primary_thread_session(session, Vec::new())
        .await?;
    assert!(app.agents().is_parent_owned(key.thread_id));
    assert!(app.agents().get(&child).unwrap().is_running);
    Ok(())
}

#[tokio::test]
async fn invalidated_root_unsubscribes_only_after_its_child_and_request_finish() -> Result<()> {
    use super::session_lifecycle_requests::recorded_params;
    use super::session_lifecycle_requests::start_recording_app_server;

    core_test_support::skip_if_no_network!(Ok(()));
    let (mut app, mut tui, _events) = make_routed_test_app().await?;
    let (mut server, requests, proxy) = start_recording_app_server(
        &app.config,
        /*blocked_thread_list*/ None,
        /*failed_thread_name*/ None,
    )
    .await?;
    let owner = server.backend_id();
    let key = owner.thread(ThreadId::new());
    let child = park_root(&mut app, &mut tui, key).await?;
    let target = owner.thread(ThreadId::new());
    let update =
        ServerNotification::AppListUpdated(codex_app_server_protocol::AppListUpdatedNotification {
            data: Vec::new(),
        });
    app.observe_parked_root_event(owner, &AppServerEvent::ServerNotification(Box::new(update)))
        .await;
    assert!(app.thread_ledger.get(key).is_none());
    app.thread_ledger
        .prune_parked_stores(&mut app.threads.agents)
        .await;
    app.detach_idle_threads_for_navigation(&mut server, target)
        .await;
    assert!(recorded_params(&requests, "thread/unsubscribe").is_empty());

    let request = exec_approval_request(key.thread_id, "turn", "item", /*approval_id*/ None);
    app.handle_app_server_event(
        &server,
        AppServerEvent::ServerRequest(Box::new(request.clone())),
    )
    .await;
    let done = turn_completed_notification(child, "work", TurnStatus::Completed);
    app.observe_parked_root_event(owner, &AppServerEvent::ServerNotification(Box::new(done)))
        .await;
    app.detach_idle_threads_for_navigation(&mut server, target)
        .await;
    assert!(recorded_params(&requests, "thread/unsubscribe").is_empty());

    // The retired tree can still discover a worker while handling the request.
    let worker = ThreadId::new();
    let thread = crate::app::agents_overview::tests::overview_thread(
        worker,
        Some(key.thread_id),
        "Worker",
        codex_app_server_protocol::ThreadStatus::Active {
            active_flags: Vec::new(),
        },
    );
    let started = ServerNotification::ThreadStarted(ThreadStartedNotification { thread });
    app.observe_parked_root_event(
        owner,
        &AppServerEvent::ServerNotification(Box::new(started)),
    )
    .await;
    let resolved = ServerNotification::ServerRequestResolved(
        codex_app_server_protocol::ServerRequestResolvedNotification {
            thread_id: key.thread_id.to_string(),
            request_id: request.id().clone(),
        },
    );
    app.handle_app_server_event(
        &server,
        AppServerEvent::ServerNotification(Box::new(resolved)),
    )
    .await;
    app.detach_idle_threads_for_navigation(&mut server, target)
        .await;
    assert!(recorded_params(&requests, "thread/unsubscribe").is_empty());

    let done = turn_completed_notification(worker, "new work", TurnStatus::Completed);
    app.observe_parked_root_event(owner, &AppServerEvent::ServerNotification(Box::new(done)))
        .await;
    app.detach_idle_threads_for_navigation(&mut server, target)
        .await;
    assert_eq!(
        recorded_params(&requests, "thread/unsubscribe"),
        [serde_json::json!({"threadId": key.thread_id.to_string()})]
    );
    assert!(!app.thread_ledger.parked_stores.contains_key(&key));
    server.shutdown().await?;
    proxy.await??;
    Ok(())
}

fn add_parked_widget(app: &mut App, tui: &mut tui::Tui) -> (ThreadKey, AppEventSender) {
    let key = app.thread_view_key(ThreadId::new());
    let widget = widget(app, tui);
    let sender = widget.event_sender().clone();
    app.insert_attached_widget(key, widget, app.thread_ledger.current().task_root);
    (key, sender)
}

fn queued_updates(app: &App, key: ThreadKey, include: fn(&AppEvent) -> bool) -> Vec<&AppEvent> {
    let updates = &app.thread_ledger.get(key).unwrap().focus_updates;
    updates.iter().filter(|event| include(event)).collect()
}

fn row(text: &str) -> AppEvent {
    let line = Line::from(text.to_owned());
    AppEvent::InsertHistoryCell(Box::new(PlainHistoryCell::new(vec![line])))
}

fn rows(view: &ThreadView) -> Vec<String> {
    view.transcript_cells
        .iter()
        .flat_map(|cell| cell.raw_lines())
        .map(|line| line.to_string())
        .collect()
}

#[tokio::test]
async fn callbacks_follow_the_original_widget_until_replaced() -> Result<()> {
    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    let original = app.thread_ledger.current_mut().chat_widget.event_sender().clone();
    original.send(row("before binding"));

    let first = app.thread_view_key(ThreadId::new());
    app.bind_thread_view(Some(first.thread_id));
    let (second, _) = add_parked_widget(&mut app, &mut tui);
    assert!(app.thread_ledger.switch(second).is_some());
    original.send(row("after parking"));
    app.thread_ledger.current_mut().chat_widget.event_sender().send(row("foreground"));
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    assert_eq!(
        rows(app.thread_ledger.get(first).expect("parked")),
        ["before binding", "after parking"]
    );
    assert_eq!(rows(app.thread_ledger.current()), ["foreground"]);

    let replacement = ThreadView::new(widget(&app, &mut tui));
    let fresh = replacement.chat_widget.event_sender().clone();
    app.thread_ledger.insert(first, replacement);
    original.send(row("obsolete"));
    fresh.send(row("new subscription"));
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    assert_eq!(
        rows(app.thread_ledger.get(first).expect("replacement")),
        ["new subscription"]
    );
    assert_eq!(rows(app.thread_ledger.current()), ["foreground"]);
    assert!(app.thread_ledger.switch(first).is_some());
    assert_eq!(app.current_displayed_thread_id(), Some(first.thread_id));
    assert_eq!(app.active_thread_id(), None);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn parked_editors_apply_account_updates_only_to_compatible_providers() -> Result<()> {
    use codex_app_server_protocol::AccountUpdatedNotification;
    use codex_protocol::account::PlanType;

    let (mut app, mut tui, server, _events) = Box::pin(live_app()).await?;
    let compatible = server.backend_id().thread(ThreadId::new());
    let external = server.backend_id().thread(ThreadId::new());
    let provider = app.config.model_providers["openai"].clone();
    app.config.model_providers.insert("alias".into(), provider);
    for (key, provider, requires_openai_auth) in [
        (compatible, "alias", true),
        (external, "amazon-bedrock", false),
    ] {
        let mut widget = widget(&app, &mut tui);
        let mut session = test_thread_session(key.thread_id, app.config.cwd.to_path_buf());
        session.model_provider_id = provider.into();
        widget.handle_thread_session(session);
        widget.requires_openai_auth = requires_openai_auth;
        widget.update_account_state(
            /*status_account_display*/ None, /*plan_type*/ None,
            /*has_chatgpt_account*/ false, /*has_codex_backend_auth*/ false,
        );
        app.thread_ledger.insert(key, ThreadView::new(widget));
    }
    let generation = |app: &App| {
        app.thread_ledger
            .get(external)
            .unwrap()
            .chat_widget
            .connector_scope_generation()
    };
    let before = generation(&app);
    let notification = ServerNotification::AccountUpdated(AccountUpdatedNotification {
        reason: None,
        auth_mode: Some(codex_app_server_protocol::AuthMode::Chatgpt),
        plan_type: Some(PlanType::Plus),
    });
    app.handle_app_server_event(
        &server,
        AppServerEvent::ServerNotification(Box::new(notification)),
    )
    .await;
    assert_ne!(generation(&app), before);
    let account = |key| {
        let widget = &app.thread_ledger.get(key).unwrap().chat_widget;
        (
            widget.current_plan_type(),
            widget.has_chatgpt_account(),
            widget.has_codex_backend_auth(),
        )
    };
    assert_eq!(account(compatible), (Some(PlanType::Plus), true, true));
    assert_eq!(account(external), (None, false, false));
    for (key, provider) in [(external, "amazon-bedrock"), (compatible, "alias")] {
        app.switch_resident_view(&mut tui, key, /*retain_previous*/ true);
        assert_eq!(app.thread_ledger.current_mut().chat_widget.model_catalog().provider(), Some(provider));
        assert_eq!(app.model_catalog.provider(), Some(provider));
    }
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn parked_tool_preserves_native_output_order() -> Result<()> {
    use codex_app_server_protocol::DynamicToolCallOutputContentItem;
    use codex_app_server_protocol::DynamicToolCallStatus;

    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    assert!(!tui.is_owned_screen());
    let (main, agent) =
        agents_navigation_tests::start_agent_thread_pair(&mut app, &mut server).await?;
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    let sender = app.thread_ledger.current_mut().chat_widget.event_sender().clone();
    let before = app.render_transcript_lines_for_reflow(/*width*/ 80).lines;
    let initial_cells = app.thread_ledger.current().transcript_cells.len();
    app.select_agent_thread(&mut tui, &mut server, agent)
        .await?;
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    assert_eq!(app.current_displayed_thread_id(), Some(agent));
    let agent_lines = tui.pending_history_lines_for_test();

    let item = |status, result: Option<&str>| ThreadItemPayload::DynamicToolCall {
        id: "search".into(),
        namespace: None,
        tool: "search".into(),
        arguments: serde_json::json!({}),
        status,
        success: None,
        duration_ms: None,
        content_items: result
            .map(|text| vec![DynamicToolCallOutputContentItem::InputText { text: text.into() }]),
    };
    let tool = history_cell::DynamicToolCallCell::from_item(item(
        DynamicToolCallStatus::InProgress,
        /*result*/ None,
    ))
    .unwrap();
    sender.send(AppEvent::InsertHistoryCell(Box::new(tool.clone())));
    sender.send(row("after search"));
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    assert_eq!(tui.pending_history_lines_for_test(), agent_lines);

    app.select_agent_thread(&mut tui, &mut server, main).await?;
    assert_eq!(app.thread_ledger.current_mut().chat_widget.view_id(), sender.view_id());
    assert_eq!(app.thread_ledger.current().transcript_cells.len(), initial_cells + 2);
    let rendered = app.render_transcript_lines_for_reflow(/*width*/ 80);
    assert_eq!(rendered.lines, before);
    app.flush_native_history(&mut tui);
    assert!(tui.pending_history_lines_for_test().is_empty());

    assert!(tool.update_from_item(item(
        DynamicToolCallStatus::Completed,
        Some("search result")
    )));
    app.flush_native_history(&mut tui);
    app.flush_native_history(&mut tui);
    let output = tui
        .pending_history_lines_for_test()
        .iter()
        .map(rendered_line_text)
        .filter_map(|line| {
            ["search result", "after search"]
                .into_iter()
                .find(|marker| line.contains(*marker))
        })
        .collect::<Vec<_>>();
    assert_eq!(output, ["search result", "after search"]);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn parked_view_coalesces_refreshes_and_expires_navigation() -> Result<()> {
    use AppEvent::RefreshStatusLineWorkspaceHeadline;
    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    let owner = server.backend_id();
    let (key, sender) = add_parked_widget(&mut app, &mut tui);
    let widget = &mut app.thread_ledger.get_mut(key).unwrap().chat_widget;
    widget.update_account_state(
        Some(crate::status::StatusAccountDisplay::ApiKey),
        /*plan_type*/ None,
        /*has_chatgpt_account*/ false,
        /*has_codex_backend_auth*/ false,
    );
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    let fetch = queued_updates(&app, key, |_| true);
    let [AppEvent::FetchModels { request_id }] = fetch.as_slice() else {
        panic!("expected one deferred account model refresh");
    };
    let current = *request_id;
    let stale = Uuid::new_v4();
    sender.send(AppEvent::FetchModels { request_id: stale });
    for request_id in [current, stale] {
        sender.send(AppEvent::ModelsLoaded {
            request_id,
            result: Ok(Vec::new()),
        });
        sender.send(AppEvent::ApiKeyCompatModelsLoaded {
            request_id,
            result: Ok(Vec::new()),
        });
    }

    for _ in 0..2 {
        let notification = ServerNotification::SkillsChanged(
            codex_app_server_protocol::SkillsChangedNotification {},
        );
        let event = crate::app_server_session::AppServerSessionEvent {
            backend_id: owner,
            event: AppServerEvent::ServerNotification(Box::new(notification)),
        };
        app.handle_polled_backend_event(&server, event).await;
    }
    sender.send(RefreshStatusLineWorkspaceHeadline {
        request_id: Uuid::new_v4(),
    });
    sender.send(AppEvent::NewSession { name: None });
    let latest = Uuid::new_v4();
    sender.send(RefreshStatusLineWorkspaceHeadline { request_id: latest });
    let widget = &mut app.thread_ledger.get_mut(key).unwrap().chat_widget;
    let old_scope = widget.connector_scope_generation();
    widget.invalidate_connector_scope();
    let current_scope = widget.connector_scope_generation();
    for generation in [current_scope, old_scope] {
        sender.send(AppEvent::InstalledConnectorMentionsLoaded {
            thread_id: Some(key.thread_id),
            cwd: app.config.cwd.to_path_buf(),
            generation,
            result: Ok(crate::app_event::ConnectorsSnapshot {
                connectors: Vec::new(),
            }),
        });
    }
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;

    let updates = queued_updates(&app, key, |_| true);
    assert_matches!(updates.as_slice(), [
        AppEvent::FetchModels { request_id: fetch },
        AppEvent::ModelsLoaded { request_id: loaded, .. },
        AppEvent::ApiKeyCompatModelsLoaded { request_id: checked, .. },
        AppEvent::CodexOp(AppCommand::ListSkills { cwd, force_reload: true }),
        RefreshStatusLineWorkspaceHeadline { request_id },
        AppEvent::InstalledConnectorMentionsLoaded { generation, .. },
    ] if *fetch == current && *loaded == current && *checked == current
        && cwd == app.thread_ledger.get(key).unwrap().chat_widget.session_cwd()
        && *request_id == latest && *generation == current_scope);
    server.shutdown().await?;
    Ok(())
}

fn cloud_catalog(name: &str) -> AccountSkillCatalog {
    let skill = AccountSkill {
        name: name.into(),
        uri: Some(format!("skill://user/demo/{name}")),
        description: None,
        plugin_name: None,
    };
    AccountSkillCatalog {
        linked: Some((vec![skill], Default::default())),
        chatgpt: Some(Vec::new()),
    }
}


#[tokio::test]
async fn parked_inventory_keeps_every_request_and_result() -> Result<()> {
    use codex_app_server_protocol::McpServerStatusDetail::Full;
    use codex_app_server_protocol::McpServerStatusDetail::ToolsAndAuthOnly;

    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    let (key, sender) = add_parked_widget(&mut app, &mut tui);
    let thread_id = Some(key.thread_id);
    let cwd = app.config.cwd.to_path_buf();
    for detail in [ToolsAndAuthOnly, Full] {
        sender.send(AppEvent::FetchMcpInventory { detail, thread_id });
    }
    for detail in [Full, ToolsAndAuthOnly] {
        sender.send(AppEvent::McpInventoryLoaded {
            detail,
            thread_id,
            result: Ok(vec![]),
        });
    }
    let widget = &app.thread_ledger.get(key).unwrap().chat_widget;
    let generation = widget.plugin_account_generation;
    sender.send(AppEvent::FetchPluginsList { cwd: cwd.clone() });
    sender.send(AppEvent::PluginsLoaded {
        generation,
        cwd: cwd.clone(),
        result: Err("offline".into()),
    });
    sender.send(AppEvent::PluginRemoteSectionsLoaded {
        generation,
        cwd,
        marketplaces: vec![],
        section_errors: vec![],
    });
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;

    let updates = queued_updates(&app, key, |_| true);
    assert_matches!(updates.as_slice(), [
        AppEvent::FetchMcpInventory { detail: ToolsAndAuthOnly, thread_id: a },
        AppEvent::FetchMcpInventory { detail: Full, thread_id: b },
        AppEvent::McpInventoryLoaded { detail: Full, thread_id: c, .. },
        AppEvent::McpInventoryLoaded { detail: ToolsAndAuthOnly, thread_id: d, .. },
        AppEvent::FetchPluginsList { .. },
        AppEvent::PluginsLoaded { result: Err(_), .. },
        AppEvent::PluginRemoteSectionsLoaded { .. },
    ] if [*a, *b, *c, *d] == [thread_id; 4]);
    server.shutdown().await?;
    Ok(())
}




#[tokio::test]
async fn parked_editors_revalidate_account_and_app_changes_on_their_backend() -> Result<()> {
    use crate::app_event::ConnectorsSnapshot;
    use codex_app_server_protocol::AccountUpdatedNotification;
    use codex_app_server_protocol::AppListUpdatedNotification;

    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    let own = server.backend_id().thread(ThreadId::new());
    let other = crate::backend_id::BackendId::new().thread(own.thread_id);
    let event = |notification| AppServerEvent::ServerNotification(Box::new(notification));
    let account = ServerNotification::AccountUpdated(AccountUpdatedNotification {
        reason: None,
        auth_mode: Some(codex_app_server_protocol::AuthMode::Chatgpt),
        plan_type: Some(codex_protocol::account::PlanType::Plus),
    });
    app.handle_app_server_event(&server, event(account.clone()))
        .await;
    let docs = r#"{"id":"docs","name":"Docs","isAccessible":true}"#;
    let installed = ConnectorsSnapshot {
        connectors: vec![serde_json::from_str(docs)?],
    };
    let plugins = || serde_json::from_str(r#"{"marketplaces":[]}"#).unwrap();
    let mut session = test_thread_session(own.thread_id, app.config.cwd.to_path_buf());
    for key in [own, other] {
        let mut widget = widget(&app, &mut tui);
        widget.handle_thread_session(session.clone());
        widget.on_plugins_loaded(app.config.cwd.to_path_buf(), Ok(plugins()));
        widget.on_connector_mentions_loaded(
            widget.connector_scope_generation(),
            Ok(installed.clone()),
        );
        widget.insert_str("$");
        assert!(render_bottom_popup(&widget, /*width*/ 80).contains("Docs"));
        app.thread_ledger.insert(key, ThreadView::new(widget));
    }
    fn parked(app: &App, key: ThreadKey) -> &ChatWidget {
        &app.thread_ledger.get(key).unwrap().chat_widget
    }
    let scope = |app: &App, key| {
        let widget = parked(app, key);
        (
            widget.security_setup_request_id,
            widget.connector_scope_generation(),
        )
    };
    let previous = parked(&app, own).plugin_account_generation;
    let late_list = AppEvent::PluginsLoaded {
        generation: previous,
        cwd: app.config.cwd.to_path_buf(),
        result: Ok(plugins()),
    };
    let (old_request, old_generation) = scope(&app, own);
    let other_scope = scope(&app, other);
    // Another account can report the same display and plan.
    app.handle_app_server_event(&server, event(account)).await;
    assert_eq!(scope(&app, other), other_scope);
    let (request, generation) = scope(&app, own);
    assert_ne!(request, old_request);
    assert_ne!(generation, old_generation);

    let identity = AppEvent::AccountEmailLoaded {
        chatgpt_identity: None,
        request_id: app.account_email_request_id.as_ref().unwrap().id,
        email: Some("account@example.test".into()),
        workspace: None,
        plan_type: codex_protocol::account::PlanType::Plus,
    };
    // The selected provider changes before the original account read completes.
    session.thread_id = ThreadId::new();
    session.model_provider_id = "custom".into();
    app.thread_ledger.current_mut().chat_widget.handle_thread_session(session);
    app.handle_event(&mut tui, &mut server, identity).await?;
    let display = |key| parked(&app, key).status_account_display();
    assert_eq!(display(other), app.thread_ledger.current().chat_widget.status_account_display());
    assert_ne!(display(other), display(own));

    let widget = &mut app.thread_ledger.get_mut(own).unwrap().chat_widget;
    widget.on_connector_mentions_loaded(old_generation, Ok(installed.clone()));
    assert!(!render_bottom_popup(widget, /*width*/ 80).contains("Docs"));
    widget.on_connector_mentions_loaded(generation, Ok(installed));
    assert!(render_bottom_popup(widget, /*width*/ 80).contains("Docs"));
    assert!(render_bottom_popup(parked(&app, other), /*width*/ 80).contains("Docs"));

    while events.try_recv().is_ok() {}
    let apps = ServerNotification::AppListUpdated(AppListUpdatedNotification { data: vec![] });
    app.bind_test_backend(other.backend_id);
    app.handle_polled_backend_event(
        &server,
        crate::app_server_session::AppServerSessionEvent {
            backend_id: own.backend_id,
            event: event(apps),
        },
    )
    .await;
    let request_id = uuid::Uuid::new_v4();
    app.thread_ledger
        .get_mut(own)
        .unwrap()
        .chat_widget
        .pending_plugin_mentions_refresh = Some(request_id);
    let sender = parked(&app, own).event_sender();
    for generation in [generation, previous] {
        sender.send(AppEvent::PluginMentionsLoaded {
            generation,
            backend: server.backend_id(),
            request_id,
            cwd: app.config.cwd.to_path_buf(),
            result: Ok(None),
        });
    }
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    let foreign = &app.thread_ledger.get(other).unwrap().focus_updates;
    assert!(foreign.is_empty());
    activate_view(&mut app, own).await;
    let event = app.pop_deferred_view_event().expect("connector request");
    assert_matches!(app.route_thread_view_event(&tui, &server, event),
        Some(AppEvent::FetchInstalledConnectorMentions { force_refresh: true, generation: active }) if active == generation);
    assert_matches!(app.thread_ledger.current_mut().focus_updates.back(),
        Some(AppEvent::PluginMentionsLoaded { generation: active, .. }) if *active == generation);
    app.handle_event(&mut tui, &mut server, late_list).await?;
    app.thread_ledger.current_mut().chat_widget.add_plugins_output();
    assert!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80).contains("Loading plugins"));
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn restoring_or_replacing_an_editor_recovers_undispatched_input_once() -> Result<()> {
    for (prompt, replace) in [("!local prompt", true), ("/status", true), ("steer", false)] {
        Box::pin(check_input_recovery(prompt, replace)).await?;
    }
    Ok(())
}

async fn check_input_recovery(prompt: &str, replace: bool) -> Result<()> {
    let mode = crate::chatwidget::ThreadInputStateRestoreMode {
        preserve_in_flight_turn: false,
    };
    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    let source = server.start_thread(&app.config).await?;
    let id = source.session.thread_id;
    app.enqueue_primary_thread_session(source.session, source.turns)
        .await?;
    assert!(!app.threads.overview.blank_sessions.contains_key(&id));
    if !replace {
        app.handle_thread_event_now(ThreadBufferedEvent::Notification(Box::new(
            turn_started_notification(id, "turn"),
        )));
    }
    app.thread_ledger.current_mut().chat_widget
        .submit_user_message_as_plain_user_turn(prompt.into())
        .expect("queued input");
    assert!(app.thread_ledger.current_mut().chat_widget.has_undispatched_input());
    if replace {
        let mut replay = app.snapshot_for_replay(id).await.unwrap();
        replay
            .turns
            .push(test_turn("old", TurnStatus::Interrupted, Vec::new()));
        Box::pin(app.handle_event(&mut tui, &mut server, AppEvent::ClearUi { name: None })).await?;
        assert_ne!(app.current_displayed_thread_id().unwrap(), id);
        app.thread_ledger.current_mut().chat_widget = widget(&app, &mut tui);
        app.bind_thread_view(Some(id));
        replay.input_state = app.thread_ledger.input_states.remove(&app.thread_view_key(id));
        app.replay_thread_snapshot(replay, /*resume_restored_queue*/ true);
    } else {
        let saved = app.thread_ledger.current_mut().chat_widget.capture_thread_input_state();
        app.thread_ledger.current_mut().chat_widget.restore_thread_input_state(saved, mode);
    }
    assert_eq!(app.thread_ledger.current_mut().chat_widget.queued_user_message_texts(), [prompt]);
    assert!(!app.thread_ledger.current_mut().chat_widget.maybe_send_next_queued_input());
    app.thread_ledger.current_mut().chat_widget
        .handle_key_event(KeyEvent::new(KeyCode::Up, KeyModifiers::ALT));
    assert_eq!(app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(), prompt);
    app.thread_ledger.current_mut().chat_widget
        .handle_key_event(KeyEvent::from(KeyCode::Home));
    app.thread_ledger.current_mut().chat_widget.handle_paste("é ".into());
    assert_eq!(
        app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(),
        format!("é {prompt}")
    );
    let recalled = app.thread_ledger.current_mut().chat_widget.capture_thread_input_state();
    app.thread_ledger.current_mut().chat_widget.restore_thread_input_state(recalled, mode);
    for key in [KeyCode::Home, KeyCode::Delete, KeyCode::Delete] {
        app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyEvent::from(key));
    }
    assert_eq!(app.thread_ledger.current_mut().chat_widget.composer_text_with_pending(), prompt);
    app.thread_ledger.current_mut().chat_widget
        .handle_key_event(KeyEvent::from(KeyCode::Enter));
    app.thread_ledger.current_mut().chat_widget.queue_user_message_with_options(
        "next".into(),
        QueuedInputAction::Plain,
        Vec::new(),
    );
    let mut snapshot = app.thread_ledger.current_mut().chat_widget.capture_thread_input_state().unwrap();
    let mut submitted = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let Some(AppEvent::CodexOp(AppCommand::UserTurn {
            items,
            client_user_message_id,
            ..
        })) = app.route_thread_view_event(&tui, &server, event)
        {
            assert_matches!(items.as_slice(), [UserInput::Text { text, .. }] if text == prompt);
            submitted.push(client_user_message_id);
        }
    }
    assert_eq!(submitted.len(), 1);
    assert!(snapshot.has_unconfirmed_messages());
    app.thread_ledger.current_mut().chat_widget
        .restore_thread_input_state(Some(snapshot.clone()), mode);
    assert!(!app.thread_ledger.current_mut().chat_widget.maybe_send_next_queued_input());
    snapshot.reconcile_confirmed_messages(&submitted);
    app.thread_ledger.current_mut().chat_widget
        .restore_thread_input_state(Some(snapshot), mode);
    assert_eq!(app.thread_ledger.current_mut().chat_widget.queued_user_message_texts(), ["next"]);
    assert!(app.thread_ledger.current_mut().chat_widget.maybe_send_next_queued_input());
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn switching_as_a_turn_finishes_keeps_its_queued_side_command() -> Result<()> {
    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    let source = server.start_thread(&app.config).await?;
    let parent = source.session.thread_id;
    app.enqueue_primary_thread_session(source.session, source.turns)
        .await?;
    let session = server.start_thread(&app.config).await?.session;
    let destination = session.thread_id;
    let channel = app.ensure_thread_channel(destination);
    channel.store.lock().await.session = Some(session);

    app.handle_thread_event_now(ThreadBufferedEvent::Notification(Box::new(
        turn_started_notification(parent, "turn"),
    )));
    app.thread_ledger.current_mut().chat_widget.queue_user_message_with_options(
        "/side investigate this".into(),
        QueuedInputAction::ParseSlash,
        Vec::new(),
    );
    app.enqueue_thread_notification(
        parent,
        turn_completed_notification(parent, "turn", TurnStatus::Completed),
    )
    .await?;
    for id in [destination, parent] {
        // A StartSide issued by the previous view will expire while it lacks focus.
        while events.try_recv().is_ok() {}
        Box::pin(app.select_agent_thread(&mut tui, &mut server, id)).await?;
        assert_eq!(app.active_thread_id(), Some(id));
    }

    let mut side_prompts = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let AppEvent::ThreadViewEvent { view_id, event } = event
            && let AppEvent::StartSide {
                parent_thread_id,
                user_message: Some(message),
                ..
            } = *event
        {
            assert_eq!(&view_id, app.thread_ledger.current_mut().chat_widget.view_id());
            side_prompts.push((parent_thread_id, message.text));
        }
    }
    assert_eq!(side_prompts, [(parent, "investigate this".to_string())]);
    server.shutdown().await?;
    Ok(())
}



#[tokio::test]
async fn local_history_reads_keep_their_address_after_switching_backends() -> Result<()> {
    let (mut app, tui, server, mut events) = Box::pin(live_app()).await?;
    let origin = crate::backend_id::BackendId::new();
    let sender = app.app_event_tx.for_widget(Some(origin));
    while events.try_recv().is_ok() {}
    let mut route = |event| {
        sender.send(event);
        app.route_thread_view_event(&tui, &server, events.try_recv().unwrap())
    };
    let id = ThreadId::new();
    let entry = AppEvent::LookupMessageHistoryEntry {
        thread_id: id,
        offset: 3,
        log_id: 7,
    };
    let batch = AppEvent::LookupMessageHistoryBatch {
        thread_id: id,
        cursor: codex_message_history::HistoryBatchCursor::new(/*end_offset*/ 3),
        log_id: 7,
    };
    assert_matches!(route(entry), Some(AppEvent::LookupMessageHistoryEntry {thread_id, ..}) if thread_id == id);
    assert_matches!(route(batch), Some(AppEvent::LookupMessageHistoryBatch {thread_id, ..}) if thread_id == id);
    let interrupt = AppEvent::SubmitThreadOp {
        thread_id: id,
        op: AppCommand::Interrupt,
    };
    assert!(route(interrupt).is_none());
    server.shutdown().await?;
    Ok(())
}


#[tokio::test]
async fn activation_presents_only_requests_still_pending_in_the_ledger() -> Result<()> {
    for (resolved, reattach) in [(false, false), (true, false), (false, true), (true, true)] {
        let (mut app, mut tui, mut server, _events) = Box::pin(live_app()).await?;
        let mut started = server.start_thread(&app.config).await?;
        let id = started.session.thread_id;
        app.enqueue_primary_thread_session(started.session.clone(), started.turns.clone())
            .await?;
        let first = app.thread_view_key(id);
        let (second, _) = add_parked_widget(&mut app, &mut tui);
        assert!(app.thread_ledger.switch(second).is_some());
        let request = exec_approval_request(id, "turn", "item", /*approval_id*/ None);
        let ledger = &mut app.threads.pending_app_server_requests;
        assert!(ledger.note_server_request(&request).is_none());
        app.enqueue_thread_request(id, request).await?;
        if resolved && reattach {
            started.turns = vec![test_turn("turn", TurnStatus::Completed, Vec::new())];
        } else if resolved {
            let completed = turn_completed_notification(id, "turn", TurnStatus::Completed);
            app.enqueue_thread_notification(id, completed).await?;
        }
        assert!(app.thread_ledger.switch(first).is_some());
        if reattach {
            let replacement = PreparedAttachment::Live(Box::new(started));
            app.install_thread_attachment(&mut server, id, replacement, ChannelMode::ReplaceLive)
                .await;
        }
        app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Char('x').into());
        app.startup_protected_input_boundary = false;
        app.finish_resident_selection(&mut tui, &mut server, id)
            .await;
        assert!(app.startup_protected_input_boundary);
        assert_eq!(app.startup_pending_protected_request, !resolved);
        let visible =
            app.thread_ledger.current_mut().chat_widget.has_active_modal() || app.thread_ledger.current_mut().chat_widget.has_pending_protected_request();
        assert_eq!(visible, !resolved);
        server.shutdown().await?;
    }
    Ok(())
}


async fn activate_view(app: &mut App, key: ThreadKey) {
    assert!(app.thread_ledger.switch(key).is_some());
    app.bind_thread_view(Some(key.thread_id));
    app.resume_thread_view_events().await;
}

async fn assert_one_submission(
    app: &mut App,
    tui: &mut tui::Tui,
    server: &mut AppServerSession,
    events: &mut mpsc::UnboundedReceiver<AppEvent>,
) -> Result<()> {
    let mut submissions = 0;
    while let Some(event) = next_app_event(app, events) {
        match app.route_thread_view_event(tui, server, event) {
            Some(AppEvent::CodexOp(AppCommand::UserTurn { .. })) => submissions += 1,
            Some(event) => {
                Box::pin(app.handle_event(tui, server, event)).await?;
            }
            None => {}
        }
    }
    assert_eq!(submissions, 1);
    assert!(app.thread_ledger.current_mut().chat_widget.queued_user_message_texts().is_empty());
    Ok(())
}

#[tokio::test]
async fn closing_settings_before_switching_settles_only_the_original_queue() -> Result<()> {
    for command in ["/model", "/permissions"] {
        let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
        let first = start_primary(&mut app, &mut server).await?;
        let (second, _) = add_parked_widget(&mut app, &mut tui);
        let prompt = "after settings";
        let chat = &mut app.thread_ledger.current_mut().chat_widget;
        chat.queue_user_message_with_options(command.into(), QueuedInputAction::ParseSlash, vec![]);
        chat.queue_user_message_with_options(prompt.into(), QueuedInputAction::Plain, vec![]);
        if command == "/permissions" {
            assert!(app.thread_ledger.current_mut().chat_widget.permission_popup_pending);
            assert!(app.thread_ledger.switch(second).is_some());
            drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
            activate_view(&mut app, first).await;
            assert!(app.thread_ledger.current_mut().chat_widget.permission_popup_pending);
            assert!(!app.thread_ledger.current_mut().chat_widget.maybe_send_next_queued_input());
            drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
        }
        assert!(!app.thread_ledger.current_mut().chat_widget.no_modal_or_popup_active());
        app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Esc.into());
        assert!(app.thread_ledger.current_mut().chat_widget.no_modal_or_popup_active());
        assert!(app.thread_ledger.switch(second).is_some());
        drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
        let closed = |event: &AppEvent| matches!(event, AppEvent::SettingsSelectionClosed);
        assert_eq!(queued_updates(&app, first, closed).len(), 1);

        activate_view(&mut app, first).await;
        loop {
            let event = next_app_event(&mut app, &mut events).expect("settings closed");
            if let Some(event) = app.route_thread_view_event(&tui, &server, event)
                && matches!(event, AppEvent::SettingsSelectionClosed)
            {
                Box::pin(app.handle_event(&mut tui, &mut server, event)).await?;
                break;
            }
        }
        // Another switch can intervene between the close and its settlement.
        assert!(app.thread_ledger.switch(second).is_some());
        drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
        let settled = |event: &AppEvent| matches!(event, AppEvent::SettingsSelectionSettled);
        assert_eq!(queued_updates(&app, first, settled).len(), 1);
        assert!(app.thread_ledger.current_mut().chat_widget.queued_user_message_texts().is_empty());
        assert!(app.thread_ledger.switch(first).is_some());
        app.bind_thread_view(Some(first.thread_id));
        assert_eq!(app.thread_ledger.current_mut().chat_widget.queued_user_message_texts(), [prompt]);
        app.resume_thread_view_events().await;
        assert_one_submission(&mut app, &mut tui, &mut server, &mut events).await?;
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn server_permission_confirmation_settles_its_editor_after_switching() -> Result<()> {
    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    let first = start_primary(&mut app, &mut server).await?;
    let destination = server.start_thread(&app.config).await?;
    let second = app.thread_view_key(destination.session.thread_id);
    let mut other = widget(&app, &mut tui);
    other.handle_thread_session(destination.session);
    app.insert_attached_widget(second, other, app.thread_ledger.current().task_root);
    let prompt = "after confirmation";
    for key in [first, second] {
        let chat = &mut app.thread_ledger.get_mut(key).unwrap().chat_widget;
        chat.set_queue_autosend_suppressed(/*suppressed*/ true);
        chat.queue_user_message_with_options(prompt.into(), QueuedInputAction::Plain, Vec::new());
    }
    let params = ThreadSettingsUpdateParams {
        thread_id: first.thread_id.to_string(),
        permissions: Some(":read-only".into()),
        approval_policy: Some(AskForApproval::UnlessTrusted),
        ..Default::default()
    };
    assert!(app.send_model_settings_update(&mut server, params).await);
    let settings = next_thread_settings_updated(&mut server, first.thread_id).await;
    let pending = &app.threads.pending_server_profiles;
    assert!(pending.contains_key(&first.thread_id));
    while events.try_recv().is_ok() {}
    let confirmed = ServerNotification::ThreadSettingsUpdated(settings);
    app.enqueue_thread_notification(first.thread_id, confirmed)
        .await?;
    let pending = &app.threads.pending_server_profiles;
    assert!(!pending.contains_key(&first.thread_id));
    assert!(app.thread_ledger.switch(second).is_some());
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    assert_eq!(app.thread_ledger.current_mut().chat_widget.queued_user_message_texts(), [prompt]);
    assert!(!app.thread_ledger.current_mut().chat_widget.maybe_send_next_queued_input());
    activate_view(&mut app, first).await;
    assert_one_submission(&mut app, &mut tui, &mut server, &mut events).await?;
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn parked_editor_keeps_accepted_permission_actions_in_order() -> Result<()> {
    let (mut app, mut tui, mut server, mut events) = Box::pin(live_app()).await?;
    let first = start_primary(&mut app, &mut server).await?;
    let (second, _) = add_parked_widget(&mut app, &mut tui);
    app.thread_ledger.current_mut().chat_widget.request_permission_profiles();
    let request_id = loop {
        if let Some(AppEvent::FetchPermissionProfiles { request_id, .. }) =
            app.route_thread_view_event(&tui, &server, events.try_recv()?)
        {
            break request_id;
        }
    };
    let sender = app.thread_ledger.current_mut().chat_widget.event_sender().clone();
    let discovery = crate::permission_discovery::PermissionDiscovery::local(&app.config);
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Esc.into());
    sender.send(AppEvent::PermissionProfilesLoaded {
        request_id,
        result: Ok(discovery),
    });
    sender.send(AppEvent::PermissionProfilesLoaded {
        request_id: uuid::Uuid::new_v4(),
        result: Err("obsolete".into()),
    });
    assert!(app.thread_ledger.switch(second).is_some());
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    let loaded = queued_updates(&app, first, |_| true);
    assert_matches!(
        loaded.as_slice(),
        [AppEvent::PermissionProfilesLoaded { .. }]
    );
    activate_view(&mut app, first).await;
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Esc.into());
    let keys = toml::from_str("[chat]\nnext_permission_mode = 'f8'")?;
    let runtime = crate::keymap::RuntimeKeymap::from_config(&keys).unwrap();
    app.thread_ledger.current_mut().chat_widget.apply_keymap_update(keys, &runtime);
    #[cfg(target_os = "windows")]
    {
        app.thread_ledger.current_mut().chat_widget.windows_sandbox_host = WindowsSandboxHost::Local;
        app.thread_ledger.current_mut().chat_widget.set_windows_sandbox_mode(Some(
            codex_app_server_protocol::WindowsSandboxSetupMode::Unelevated,
        ));
    }
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::F(8).into());
    let writable = ":workspace";
    let read_only = ":read-only";
    for profile in [writable, read_only] {
        app.thread_ledger.current_mut().chat_widget.select_permission_profile(profile);
    }
    sender.send(AppEvent::CodexOp(AppCommand::Compact));
    sender.send(AppEvent::CodexOp(AppCommand::list_skills(
        app.thread_ledger.current_mut().chat_widget.session_cwd().clone(),
        /*force_reload*/ true,
    )));
    assert!(app.thread_ledger.switch(second).is_some());
    drain_app_events(&mut app, &mut tui, &mut server, &mut events).await?;
    let view = app.thread_ledger.get_mut(first).unwrap();
    view.chat_widget.select_permission_profile(writable);
    activate_view(&mut app, first).await;
    let mut actions = Vec::new();
    while let Some(event) = next_app_event(&mut app, &mut events) {
        match app.route_thread_view_event(&tui, &server, event) {
            Some(event @ AppEvent::ApplyPermissionShortcut { .. }) => {
                actions.push("shortcut".into());
                Box::pin(app.handle_event(&mut tui, &mut server, event)).await?;
            }
            Some(AppEvent::SelectPermissionProfile(profile)) => actions.push(profile.profile_id),
            Some(AppEvent::CodexOp(AppCommand::Compact)) => actions.push("compact".into()),
            Some(AppEvent::CodexOp(AppCommand::ListSkills { .. })) => actions.push("skills".into()),
            _ => {}
        }
    }
    let expected = [
        "shortcut", writable, read_only, "compact", "skills", writable,
    ];
    assert_eq!(actions, expected);
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::F(8).into());
    loop {
        let event = next_app_event(&mut app, &mut events).expect("shortcut is available again");
        let next = app.route_thread_view_event(&tui, &server, event);
        if matches!(next, Some(AppEvent::ApplyPermissionShortcut { .. })) {
            break;
        }
    }
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn history_search_uses_the_retained_editors_store_without_its_channel() -> Result<()> {
    for replace_channel in [false, true] {
        let (mut app, mut events, _ops) = make_test_app_with_channels().await;
        let mut tui = make_test_tui()?;
        let id = ThreadId::new();
        let mut session = test_thread_session(id, app.config.cwd.to_path_buf());
        session.message_history = Some(crate::session_state::MessageHistoryMetadata {
            log_id: 1,
            entry_count: 1,
        });
        app.enqueue_primary_thread_session(session, Vec::new())
            .await?;
        let key = app.thread_view_key(id);
        let store = Arc::clone(&app.ensure_thread_channel(id).store);
        app.thread_ledger.current_mut().chat_widget
            .handle_key_event(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
        app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Char('n').into());
        let (offset, log_id) = std::iter::from_fn(|| events.try_recv().ok())
            .find_map(|event| match event {
                AppEvent::LookupMessageHistoryEntry { offset, log_id, .. } => {
                    Some((offset, log_id))
                }
                _ => None,
            })
            .expect("composer search requested history");
        let (other, _) = add_parked_widget(&mut app, &mut tui);
        assert!(app.thread_ledger.switch(other).is_some());
        app.thread_ledger.channels.remove(&id);
        if replace_channel {
            app.ensure_thread_channel(id);
        }
        app.enqueue_thread_history_entry_response(
            id,
            HistoryLookupResponse::Entry {
                offset,
                log_id,
                entry: Some("needle from history".into()),
            },
        )
        .await?;
        assert_eq!(
            app.thread_ledger.channels.contains_key(&id),
            replace_channel
        );
        assert_eq!(store.lock().await.buffer.len(), 1);
        if let Some(channel) = app.thread_ledger.channels.get(&id) {
            assert!(channel.store.lock().await.buffer.is_empty());
            assert!(channel.pending_events.is_empty());
        }
        assert!(
            !render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 80).contains("needle from history")
        );
        let view = app.thread_ledger.get_mut(key).unwrap();
        assert!(
            render_bottom_popup(&view.chat_widget, /*width*/ 80).contains("needle from history")
        );
        view.chat_widget.handle_key_event(KeyCode::Enter.into());
        assert_eq!(
            view.chat_widget.composer_text_with_pending(),
            "needle from history"
        );
    }
    Ok(())
}

#[tokio::test]
async fn invalidated_root_unsubscribes_after_its_child_finishes() -> Result<()> {
    let (mut app, mut tui, mut server, _events) = Box::pin(live_app()).await?;
    let thread_id = server.start_thread(&app.config).await?.session.thread_id;
    let owner = server.backend_id();
    let key = owner.thread(thread_id);
    let child = park_root(&mut app, &mut tui, key).await?;
    let target = owner.thread(ThreadId::new());
    let update =
        ServerNotification::AppListUpdated(codex_app_server_protocol::AppListUpdatedNotification {
            data: Vec::new(),
        });
    app.observe_parked_root_event(owner, &AppServerEvent::ServerNotification(Box::new(update)))
        .await;
    app.release_idle_threads(&mut server, target, /*detach_current*/ false)
        .await;
    assert!(app.thread_ledger.parked_stores.contains_key(&key));
    let approval = exec_approval_request(child, "child", "item", /*approval_id*/ None);
    let request = crate::app::app_server_requests::BufferedServerRequest::new(
        approval,
        &server.request_handle(),
    );
    app.threads
        .overview
        .dispatched_requests
        .get_mut(&child)
        .unwrap()
        .push(request);
    let done = turn_completed_notification(child, "child", TurnStatus::Completed);
    app.observe_parked_root_event(owner, &AppServerEvent::ServerNotification(Box::new(done)))
        .await;
    app.release_idle_threads(&mut server, target, /*detach_current*/ false)
        .await;
    assert!(app.thread_ledger.parked_stores.contains_key(&key));
    app.threads.overview.dispatched_requests.remove(&child);
    app.thread_ledger
        .prune_parked_stores(&mut app.threads.agents)
        .await;
    app.release_idle_threads(&mut server, target, /*detach_current*/ false)
        .await;

    assert_unsubscribed(&mut server, thread_id).await?;
    assert!(!app.thread_ledger.parked_stores.contains_key(&key));
    server.shutdown().await?;
    Ok(())
}

// A second unsubscribe reports whether the first one reached the server.
async fn assert_unsubscribed(server: &mut AppServerSession, thread_id: ThreadId) -> Result<()> {
    use codex_app_server_protocol::ClientRequest;
    use codex_app_server_protocol::ThreadUnsubscribeParams;
    use codex_app_server_protocol::ThreadUnsubscribeResponse;
    use codex_app_server_protocol::ThreadUnsubscribeStatus;

    let request = ClientRequest::ThreadUnsubscribe {
        request_id: server.next_request_id(),
        params: ThreadUnsubscribeParams {
            thread_id: thread_id.to_string(),
        },
    };
    let response: ThreadUnsubscribeResponse =
        server.request_handle().request_typed(request).await?;
    assert_ne!(response.status, ThreadUnsubscribeStatus::Unsubscribed);
    Ok(())
}


