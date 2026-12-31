//! Demand-driven discovery, cursor retry, and visible Show more behavior.

#![cfg(test)]

use super::*;
use crate::app::agents_overview_discovery::AgentsOverviewDiscovery;
use crate::app::agents_overview_discovery::list_pinned_threads;
use crate::app::backend_sessions::BackendSessions;
use crate::app::resume_preparation::BackendSettings;
use crate::app::tests::test_thread_session;
use crate::app::tests::test_turn;
use crate::app::thread_events::ThreadEventStore;
use crate::app::view_navigation::Direction;
use crate::app_event::AgentsOverviewAction;
use crate::app_server_session::AppServerSessionEvent;
use crate::app_server_session::ThreadParamsMode;
use crate::chatwidget::tests::helpers::normalize_agent_center_snapshot;
use codex_app_server_protocol::ClientRequest;
use codex_app_server_protocol::JSONRPCErrorError;
use codex_app_server_protocol::ThreadHistoryMode;
use codex_app_server_protocol::ThreadItemsListCursor;
use codex_app_server_protocol::ThreadSortKey;
use codex_app_server_protocol::ThreadStatus::Idle;
use codex_app_server_protocol::ThreadUnarchivedNotification;
use pretty_assertions::assert_eq;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use tokio::sync::mpsc;




#[derive(Clone, Copy, PartialEq)]
enum CloudOpen {
    Active,
    Archived,
    ResumeUnknownAfterUnarchive,
}






fn attach_current_cloud_chat(
    app: &mut App,
    cloud: &AppServerSession,
    owner: BackendId,
    originator: &str,
) -> (ThreadId, Thread) {
    let thread_id = ThreadId::new();
    attach_thread(app, thread_id);
    app.app_server_target = AppServerTarget::Cloud;
    app.bind_test_backend(owner);
    app.backend_registry.connect(cloud);
    assert!(app.backend_registry.observe(owner, thread_id));
    let mut current = overview_thread(
        thread_id,
        /*parent_thread_id*/ None,
        "Current Cloud chat",
        ThreadStatus::Idle,
    );
    current.originator = Some(originator.to_string());
    current.history_mode = ThreadHistoryMode::Paginated;
    app.threads
        .overview
        .threads
        .insert(thread_id, Some(current.clone()));
    (thread_id, current)
}










async fn enter_overview_thread(
    app: &mut App,
    tui: &mut crate::tui::Tui,
    backends: &mut BackendSessions,
    events: &mut mpsc::UnboundedReceiver<AppEvent>,
    expected: ThreadId,
) -> Result<SessionTarget> {
    // This fixture injects keys directly and has no terminal input source.
    tui.pause_events();
    let index = app
        .agents_overview
        .visible_thread_ids
        .iter()
        .position(|id| *id == expected)
        .unwrap();
    for _ in 0..app.agents_overview.visible_thread_ids.len() {
        if app
            .thread_ledger.current_mut().chat_widget
            .selected_index_for_present_view(AGENTS_OVERVIEW_VIEW_ID)
            == Some(index)
        {
            break;
        }
        app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Down.into());
    }
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Enter.into());
    tokio::time::timeout(Duration::from_secs(/*secs*/ 10), async {
        loop {
            if let AppEvent::SelectAgentsOverviewThread { thread_id } =
                events.recv().await.expect("overview selection event")
            {
                assert_eq!(thread_id, expected);
                break;
            }
        }
        let displayed = backends.registered_slot(app.selected_backend_id());
        app.select_agents_overview_thread(tui, backends.session_at_mut(displayed), expected)
            .await?;
        loop {
            if let AppEvent::ResumeBackendSession(target) =
                events.recv().await.expect("owner-routed resume event")
            {
                return Ok(target);
            }
        }
    })
    .await?
}



fn cloud_pinned_list_error() -> JSONRPCErrorError {
    JSONRPCErrorError {
        code: -32601,
        message: "Thread sections are not enabled.".to_string(),
        data: None,
    }
}



#[tokio::test]
async fn overview_show_more_refills_archived_rows_and_retries_without_losing_rows() -> Result<()> {
    check_discovery(/*mixed_sources*/ false).await?;
    check_discovery(/*mixed_sources*/ true).await
}

async fn check_discovery(mixed_sources: bool) -> Result<()> {
    let mut app = make_test_app().await;
    let rows: Vec<_> = (0..24)
        .map(|index| {
            let mut thread = overview_thread(
                ThreadId::new(),
                /*parent_thread_id*/ None,
                &format!("Task {index}"),
                ThreadStatus::NotLoaded,
            );
            if mixed_sources && (index == 0 || index >= 21) {
                thread.source = SessionSource::Exec;
            }
            if index == 23 {
                thread.name = None;
                thread.history_mode = ThreadHistoryMode::Paginated;
            }
            thread.created_at -= 24 - index;
            thread.updated_at += 24 - index;
            thread.recency_at = Some(thread.updated_at);
            thread
        })
        .collect();
    let ids: Vec<_> = rows
        .iter()
        .map(|row| ThreadId::from_string(&row.id).unwrap())
        .collect();
    let mut expected: HashMap<_, _> = rows
        .iter()
        .map(|thread| {
            (
                ThreadId::from_string(&thread.id).unwrap(),
                Some(thread.clone()),
            )
        })
        .collect();
    let reopened_pin_id =
        ThreadId::from_u128(/*value*/ 0xda7aba5e_0000_4000_8000_000000000001);
    let mut reopened_pin = overview_thread(
        reopened_pin_id,
        /*parent_thread_id*/ None,
        "Pinned after reopen",
        ThreadStatus::NotLoaded,
    );
    reopened_pin.updated_at = rows[0].updated_at + 11;
    reopened_pin.recency_at = Some(reopened_pin.updated_at);
    let reopened_recent: Vec<_> = (1..=10)
        .map(|rank| {
            let mut row = reopened_pin.clone();
            row.id = ThreadId::new().to_string();
            row.session_id = row.id.clone();
            row.updated_at -= rank;
            row.recency_at = Some(row.updated_at);
            row
        })
        .collect();
    let last_recent_id = ThreadId::from_string(&reopened_recent.last().unwrap().id)?;
    let shelf_id = ThreadId::new();
    let mut shelf = overview_thread(
        shelf_id,
        /*parent_thread_id*/ None,
        "Shelf",
        ThreadStatus::NotLoaded,
    );
    if mixed_sources {
        shelf.source = SessionSource::Exec;
    }
    let indexed_archive = overview_thread(
        ThreadId::new(),
        /*parent_thread_id*/ None,
        "Indexed archive",
        ThreadStatus::NotLoaded,
    );
    let cached_shelf = shelf.clone();
    let moving_id = ThreadId::new();
    let mut moving = shelf.clone();
    moving.id = moving_id.to_string();
    let moving_pin = moving.clone();
    let moved = Arc::new(AtomicBool::new(false));
    let server_moved = Arc::clone(&moved);
    let show_reopened_pin = Arc::new(AtomicBool::new(false));
    let expected_first_twenty: HashSet<_> = rows[1..21]
        .iter()
        .map(|row| ThreadId::from_string(&row.id).unwrap())
        .collect();
    let (client, mut commands, _events) =
        codex_app_server_client::InProcessAppServerClient::channel(/*capacity*/ 8);
    let server_show_reopened_pin = Arc::clone(&show_reopened_pin);
    let server = tokio::spawn(async move {
        let mut cursors = Vec::new();
        let mut created_first_pages = 0;
        let mut fail_loaded_list = mixed_sources;
        let mut fail_refresh = true;
        while let Some(command) = commands.recv().await {
            let codex_app_server_client::InProcessCommand::Request {
                request,
                response_tx,
            } = command
            else {
                if let codex_app_server_client::InProcessCommand::Shutdown { response_tx } = command
                {
                    let _ = response_tx.send(Ok(()));
                    break;
                }
                continue;
            };
            let req_json = serde_json::to_value(&*request)?;
            let method = req_json["method"].as_str().unwrap_or_default();
            let params = req_json.get("params").cloned().unwrap_or_default();
            let result = match method {
                "thread/loaded/list" if std::mem::take(&mut fail_loaded_list) => {
                    let _ = response_tx.send(Ok(Err(
                        codex_app_server_protocol::JSONRPCErrorError {
                            code: -32603,
                            message: "transient".into(),
                            data: None,
                        },
                    )));
                    continue;
                }
                "thread/loaded/list" => json!({"data": [], "nextCursor": null}),
                // SQLite can list the indexed archive. Only the rollout-aware listing
                // can page through to Shelf in the same source.
                "thread/list"
                    if params["archived"] == true
                        && params["sourceKinds"] == json!([])
                        && params["sortKey"] != "section_position"
                        && !mixed_sources =>
                {
                    assert!(params["currentAccountOnly"] == true);
                    let scans_rollouts = params["useStateDbOnly"] != true;
                    if params["cursor"] == "disk-only-archive" && scans_rollouts {
                        json!({"data": [&shelf], "nextCursor": null})
                    } else {
                        json!({
                            "data": [&indexed_archive],
                            "nextCursor": scans_rollouts.then_some("disk-only-archive"),
                        })
                    }
                }
                "thread/list" if params["archived"] == true => {
                    let interactive = params["sourceKinds"] == json!([]);
                    let pinned = params["sortKey"] == "section_position";
                    assert!(params["currentAccountOnly"] == true);
                    let found = mixed_sources && !interactive;
                    let mut data = if found { vec![&shelf] } else { vec![] };
                    if found && pinned && server_moved.load(Ordering::SeqCst) {
                        if std::mem::take(&mut fail_refresh) {
                            let _ = response_tx.send(Ok(Err(
                                codex_app_server_protocol::JSONRPCErrorError {
                                    code: -32603,
                                    message: "transient".into(),
                                    data: None,
                                },
                            )));
                            continue;
                        }
                        data.push(&moving_pin);
                    }
                    json!({"data": data, "nextCursor": null})
                }
                "thread/list" => {
                    assert!(params["originators"].is_null());
                    if params["sortKey"] == "section_position" {
                        assert_eq!(params["sectionId"], codex_state::PINNED_THREAD_SECTION_ID);
                        let interactive = params["sourceKinds"] == json!([]);
                        let cursor = params["cursor"].as_str();
                        let reopened = server_show_reopened_pin.load(Ordering::SeqCst);
                        let data = if reopened && interactive && cursor.is_none() {
                            vec![reopened_pin.clone()]
                        } else if interactive && cursor == Some("pinned-page-2") {
                            vec![rows[1].clone()]
                        } else {
                            Vec::new()
                        };
                        let _ = response_tx.send(Ok(Ok(json!({
                            "data": data,
                            "nextCursor": (!reopened && interactive && cursor.is_none())
                                .then_some("pinned-page-2"),
                        }))));
                        continue;
                    }
                    let limit = params["limit"].as_u64().unwrap() as usize;
                    if limit == 100 {
                        assert!(matches!(
                            params["sortKey"].as_str(),
                            Some("updated_at" | "created_at")
                        ));
                    } else {
                        assert_eq!(params["sortKey"], "recency_at");
                    }
                    assert!(params["searchTerm"].is_null());
                    {
                        let interactive = params["sourceKinds"] == json!([]);
                        let mut source_rows: Vec<_> = rows
                            .iter()
                            .filter(|row| matches!(row.source, SessionSource::Exec) != interactive)
                            .collect();
                        if params["sortKey"] == "created_at" {
                            if interactive && params["cursor"].is_null() {
                                created_first_pages += 1;
                            }
                            source_rows.sort_by_key(|row| std::cmp::Reverse(row.created_at));
                        }
                        if interactive && server_show_reopened_pin.load(Ordering::SeqCst) {
                            source_rows.insert(0, &reopened_pin);
                            if !mixed_sources {
                                drop(source_rows.splice(1..1, &reopened_recent));
                            }
                        }
                        let cursor = params["cursor"].as_str().unwrap_or("0").parse::<usize>()?;
                        if interactive && limit == 10 {
                            cursors.push(cursor);
                        }
                        if limit == 10 && !mixed_sources && interactive && cursors == [0, 10] {
                            let _ = response_tx.send(Ok(Err(
                                codex_app_server_protocol::JSONRPCErrorError {
                                    code: -32603,
                                    message: "transient".into(),
                                    data: None,
                                },
                            )));
                            continue;
                        }
                        let end = (cursor + limit).min(source_rows.len());
                        json!({"data": source_rows[cursor..end], "nextCursor": (end < source_rows.len()).then(|| end.to_string())})
                    }
                }
                "thread/read" if params["threadId"] == shelf.id => {
                    let _ = response_tx.send(Ok(Err(
                        codex_app_server_protocol::JSONRPCErrorError {
                            code: -32603,
                            message: "cannot open".into(),
                            data: None,
                        },
                    )));
                    continue;
                }
                "thread/read" => {
                    assert_ne!(params["includeTurns"], true);
                    let thread = rows
                        .iter()
                        .chain(std::iter::once(&reopened_pin))
                        .chain(&reopened_recent)
                        .find(|thread| thread.id == params["threadId"])
                        .unwrap();
                    json!({"thread": thread, "readState": {"revision": "read", "firstUnread": null}})
                }
                "thread/turns/list" if params["threadId"] == rows[23].id => json!({"data": [{
                    "id":"latest", "status":"completed", "items":[{"type":"userMessage","id":"prompt",
                    "content":[{"type":"text","text":"A later prompt","textElements":[]}]},
                    {"type":"agentMessage","id":"reply","text":"A saved reply"}]
                }], "nextCursor":null}),
                "thread/turns/list" => panic!("overview requested legacy transcript: {params}"),
                "thread/archive" | "thread/delete" => {
                    let _ = response_tx.send(Ok(Err(
                        codex_app_server_protocol::JSONRPCErrorError {
                            code: -32603,
                            message: "try again".into(),
                            data: None,
                        },
                    )));
                    continue;
                }
                other => panic!("unexpected request: {other}"),
            };
            let _ = response_tx.send(Ok(Ok(result)));
        }
        // One switch to Created, one search typed in several edits, then the archive query.
        assert_eq!(created_first_pages, 3);
        Ok::<_, color_eyre::Report>(cursors)
    });
    let mut session = AppServerSession::new(
        crate::backend_id::BackendId::new(),
        codex_app_server_client::AppServerClient::InProcess(client),
        ThreadParamsMode::Embedded,
    );
    let owner = session.backend_id();
    app.bind_test_backend(owner);
    app.backend_registry.connect(&session);
    let view = app.agents_overview_view(Vec::new(), /*selected_thread_id*/ None);
    app.thread_ledger.current_mut().chat_widget.show_bottom_pane_view(Box::new(view));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    app.app_event_tx = AppEventSender::new(tx);
    app.refresh_agents_overview_threads(&session);
    if mixed_sources {
        let Some(AppEvent::AgentsOverviewThreadsLoaded { request_id, result }) = rx.recv().await
        else {
            panic!("expected failed initial discovery");
        };
        assert!(result.is_err());
        app.apply_agents_overview_thread_refresh(&session, request_id, result);
        {
            let state = app.agents_overview.view_state.lock().unwrap();
            assert!(state.refresh_failed && state.has_more);
        }
        app.show_more_agents_overview(&session);
    }
    finish_overview_refresh(&mut app, &session, &mut rx).await;
    assert!(
        !app.agents_overview
            .view_state
            .lock()
            .unwrap()
            .refresh_failed
    );
    assert_eq!(app.threads.overview.threads.len(), 10);
    assert_eq!(
        app.agents_overview.pins_by_backend[&session.backend_id()].shared,
        SharedPins::Listed(vec![ids[1]])
    );
    assert!(app.agents_overview.has_more(&app.backend_registry));
    let browse = app.threads.overview.threads.clone();
    let browse_rows = || browse.values().flatten().cloned().collect();
    let mut view = app.agents_overview_view(browse_rows(), Some(ids[4]));
    view.handle_key_event(KeyCode::Char('/').into());
    view.handle_paste("TASK 23".into());
    let mut tui = crate::tui::test_support::make_test_tui()?;
    tui.pause_events();
    finish_history_search(&mut app, &mut tui, &mut session, &mut rx).await?;
    assert_eq!(app.threads.overview.search_matches.len(), 1);
    view = app.agents_overview_view(browse_rows(), /*selected_thread_id*/ None);
    assert_eq!(view.thread_ids()[view.selected_index().unwrap()], ids[23]);
    let action = if mixed_sources {
        AgentsOverviewAction::Archive
    } else {
        AgentsOverviewAction::Delete
    };
    Box::pin(app.run_agents_overview_action(&mut tui, &mut session, ids[23], action)).await?;
    app.drain_archives(&mut tui, &mut session).await?;
    finish_overview_refresh(&mut app, &session, &mut rx).await;
    app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Enter.into());
    assert!(render_bottom_popup(&app.thread_ledger.current_mut().chat_widget, /*width*/ 100).contains("Task 23"));
    view.handle_key_event(KeyCode::Esc.into());
    assert_eq!(view.thread_ids()[view.selected_index().unwrap()], ids[4]);
    assert_eq!(app.threads.overview.threads, browse);
    view.handle_key_event(KeyCode::Char('/').into());
    view.handle_paste("TASK 22".into());
    assert!(super::command_center::screen(&view, /*width*/ 100, /*height*/ 16).contains("All 10 "));
    finish_history_search(&mut app, &mut tui, &mut session, &mut rx).await?;
    view = app.agents_overview_view(browse_rows(), /*selected_thread_id*/ None);
    let rendered = super::command_center::screen(&view, /*width*/ 100, /*height*/ 16);
    assert!(rendered.contains("All 11 "));
    assert!(rendered.contains("1 of 10"), "{rendered}"); // The pinned task has its own group.
    view.handle_key_event(KeyCode::Esc.into());

    // The newest-created task is outside the first screen in updated order.
    // Retain that screen and its selection while fetching the new first page.
    view.handle_key_event(KeyCode::Char('/').into());
    view.handle_paste("Task".into());
    finish_history_search(&mut app, &mut tui, &mut session, &mut rx).await?;
    view = app.agents_overview_view(browse_rows(), Some(ids[12]));
    assert_eq!(view.thread_ids()[view.selected_index().unwrap()], ids[12]);
    assert!(!view.thread_ids().contains(&ids[23]));
    // A rescan must also recover a missed unarchive of a retained result.
    let stale = expected[&ids[23]].clone().unwrap();
    app.threads.overview.search_matches.insert(ids[23], stale);
    app.archive_agents_overview_thread(ids[23]);
    let old_id = app.agents_overview.search_id;
    view.handle_key_event(KeyCode::Tab.into());
    app.apply_agents_overview_search_page(
        old_id,
        owner,
        Vec::new(),
        Default::default(),
        /*ok*/ false,
    );
    assert_eq!(view.thread_ids()[view.selected_index().unwrap()], ids[12]);
    finish_history_search(&mut app, &mut tui, &mut session, &mut rx).await?;
    view = app.agents_overview_view(browse_rows(), Some(ids[12]));
    let order: Vec<_> = view
        .visible_indices()
        .into_iter()
        .map(|index| view.rows[index].thread_id)
        .collect();
    assert_eq!(&order[..3], &[ids[1], ids[23], ids[22]]);
    assert_eq!(view.thread_ids()[view.selected_index().unwrap()], ids[12]);
    view.handle_key_event(KeyCode::Esc.into());
    assert_eq!(app.threads.overview.threads, browse);

    if mixed_sources {
        // Queue Show more behind a metadata refresh before the archive creates a vacancy.
        app.refresh_agents_overview_threads(&session);
        app.show_more_agents_overview(&session);
    }
    app.track_agents_overview_notification(&ServerNotification::ThreadArchived(
        ThreadArchivedNotification {
            thread_id: ids[0].to_string(),
        },
    ));
    app.remove_agents_overview_thread(ids[0]); // Duplicate local completion must not refill twice.
    expected.remove(&ids[0]);
    app.refresh_agents_overview_threads(&session);
    finish_overview_refresh(&mut app, &session, &mut rx).await;
    if mixed_sources {
        finish_overview_refresh(&mut app, &session, &mut rx).await;
    } else {
        assert_eq!(app.threads.overview.threads.len(), 9);
        assert!(
            app.agents_overview
                .view_state
                .lock()
                .unwrap()
                .refresh_failed
        );
        app.show_more_agents_overview(&session);
        finish_overview_refresh(&mut app, &session, &mut rx).await;
    }
    assert_eq!(app.threads.overview.threads.len(), 10);
    assert!(app.threads.overview.threads.contains_key(&ids[10]));
    let retained_id = ids[14];
    let mut retained = expected[&retained_id].clone().unwrap();
    retained.name = Some("Earlier task name".to_string());
    assert!(app.backend_registry.observe(owner, retained_id));
    app.threads
        .overview
        .threads
        .insert(retained_id, Some(retained));
    let other = Box::pin(crate::start_embedded_app_server_for_picker(&app.config)).await?;
    let other_owner = other.backend_id();
    if mixed_sources {
        let archived = ids[22];
        app.backend_registry.observe(owner, archived);
        app.track_agents_overview_notification(&ServerNotification::ThreadArchived(
            ThreadArchivedNotification {
                thread_id: archived.to_string(),
            },
        ));
        expected.remove(&archived);
    } else {
        app.show_more_agents_overview(&session);
    }
    assert!(
        app.agents_overview.active_refresh.is_some(),
        "Show more should load a page after the vacancy is filled"
    );
    assert_eq!(
        app.agents_overview.active_refresh.map(|(_, owner)| owner),
        Some(owner)
    );
    // The page may finish while another backend is displayed, or after returning.
    app.bind_test_backend(other_owner);
    if mixed_sources {
        app.backend_registry.connect(&other);
        assert!(app.backend_registry.request_handle(owner).is_some());
        app.start_agents_overview_refresh_for_backend(other_owner, other.request_handle());
        app.bind_test_backend(owner);
        finish_overview_refresh(&mut app, &session, &mut rx).await;
        finish_overview_refresh(&mut app, &session, &mut rx).await;
        assert!(app.agents_overview.initialized.contains(&other_owner));
    } else {
        finish_overview_refresh(&mut app, &other, &mut rx).await;
        app.bind_test_backend(owner);
    }
    app.backend_registry.disconnect(other_owner);
    other.shutdown().await?;
    assert_eq!(
        app.threads.overview.threads[&retained_id],
        expected[&retained_id]
    );
    assert_eq!(
        app.threads
            .overview
            .threads
            .keys()
            .copied()
            .collect::<HashSet<_>>(),
        expected_first_twenty
    );
    if !mixed_sources {
        app.agents_overview.refresh_recent_backends.insert(owner);
        app.refresh_agents_overview_threads(&session);
        finish_overview_refresh(&mut app, &session, &mut rx).await;
        assert_eq!(app.threads.overview.threads.len(), 20);
    }
    // Another client read this older, unloaded task while the center was closed.
    app.threads.overview.unread.insert(ids[19]);
    app.remove_agents_overview_thread(ids[1]);
    expected.remove(&ids[1]);
    app.refresh_agents_overview_threads(&session);
    finish_overview_refresh(&mut app, &session, &mut rx).await;
    assert!(!app.threads.overview.unread.contains(&ids[19]));
    assert_eq!(app.threads.overview.threads.len(), 20);
    assert!(app.threads.overview.threads.contains_key(&ids[21]));
    for &id in &ids[2..22] {
        app.remove_agents_overview_thread(id);
        expected.remove(&id);
    }
    assert!(app.threads.overview.threads.is_empty());
    app.refresh_agents_overview_threads(&session);
    finish_overview_refresh(&mut app, &session, &mut rx).await;
    assert_eq!(app.threads.overview.threads, expected);
    assert!(!app.agents_overview.has_more(&app.backend_registry));
    if !mixed_sources {
        app.agents_overview.refresh_recent_backends.insert(owner);
        app.refresh_agents_overview_threads(&session);
        finish_overview_refresh(&mut app, &session, &mut rx).await;
        assert!(!app.agents_overview.has_more(&app.backend_registry));
    }
    let old = app.threads.overview.threads[&ids[23]].as_ref().unwrap();
    assert_eq!(old.preview, "Task 23");
    assert_eq!(
        app.agents_overview_details(old, &HashMap::new())
            .latest_prompt
            .as_deref(),
        Some("A later prompt")
    );
    assert_eq!(
        app.threads
            .overview
            .last_messages
            .get(&ids[23])
            .map(String::as_str),
        Some("A saved reply")
    );
    // Another CLI inserts a matching session ahead of the exhausted browse cursor.
    show_reopened_pin.store(true, Ordering::SeqCst);
    view.handle_key_event(KeyCode::Char('/').into());
    for c in "DA7ABA5E-0000-4000".chars() {
        view.handle_key_event(KeyCode::Char(c).into());
    }
    finish_history_search(&mut app, &mut tui, &mut session, &mut rx).await?;
    assert_eq!(
        app.threads
            .overview
            .search_matches
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        [reopened_pin_id],
    );
    view.handle_key_event(KeyCode::Esc.into());
    app.threads.overview.threads.clear();
    app.agents_overview.pins_by_backend =
        [(session.backend_id(), OverviewPins::shared(Vec::new()))].into();
    app.agents_overview.refill_by_backend.clear();
    app.agents_overview.refresh_recent_backends.insert(owner);
    app.refresh_agents_overview_threads(&session);
    finish_overview_refresh(&mut app, &session, &mut rx).await;
    assert_eq!(
        app.agents_overview.pins_by_backend[&session.backend_id()].shared,
        SharedPins::Listed(vec![reopened_pin_id])
    );
    assert!(app.threads.overview.threads.contains_key(&reopened_pin_id));
    if !mixed_sources {
        assert!(!app.threads.overview.threads.contains_key(&last_recent_id));
        assert!(app.agents_overview.has_more(&app.backend_registry));
        app.show_more_agents_overview(&session);
        finish_overview_refresh(&mut app, &session, &mut rx).await;
        assert!(app.threads.overview.threads.contains_key(&last_recent_id));
    } else {
        assert!(!app.agents_overview.has_more(&app.backend_registry));
    }
    view.handle_key_event(KeyCode::Char('/').into());
    // The cached active copy predates an archive by a different process.
    app.threads
        .overview
        .threads
        .insert(shelf_id, Some(cached_shelf));
    if mixed_sources {
        // This client released the launch task before the other client saved and archived it.
        app.threads.overview.unused_startup_thread = Some((owner, shelf_id));
        app.remove_agents_overview_thread(shelf_id);
    }
    view.handle_paste("Shelf".into());
    finish_history_search(&mut app, &mut tui, &mut session, &mut rx).await?;
    assert!(app.threads.overview.archived_threads.contains(&shelf_id));
    assert!(!app.threads.overview.threads.contains_key(&shelf_id));
    assert_eq!(
        app.threads.overview.archived_pins.contains(&shelf_id),
        mixed_sources
    );
    if mixed_sources {
        // The first active pin belongs after the existing archived pin. Refresh
        // that order even when the scan is exhausted and the screen is full.
        app.backend_registry.observe(owner, moving_id);
        app.threads.overview.threads.insert(moving_id, Some(moving));
        app.agents_overview.pins_by_backend.insert(
            owner,
            OverviewPins::shared(vec![moving_id, reopened_pin_id]),
        );
        app.agents_overview
            .view_state
            .lock()
            .unwrap()
            .history
            .as_mut()
            .unwrap()
            .target = 1;
        moved.store(true, Ordering::SeqCst);
        app.archive_agents_overview_thread(moving_id);
        app.repaint_agents_overview();
        finish_history_search(&mut app, &mut tui, &mut session, &mut rx).await?;
        view = app.agents_overview_view(Vec::new(), Some(moving_id));
        assert!(
            super::command_center::screen(&view, /*width*/ 100, /*height*/ 16)
                .contains("Show more (retry)")
        );
        view.load_search_matches(/*additional*/ 10);
        finish_history_search(&mut app, &mut tui, &mut session, &mut rx).await?;
        assert_eq!(app.threads.overview.archived_pins, [shelf_id, moving_id]);
        let state = app.agents_overview.view_state.lock().unwrap();
        let search = state.history.as_ref().unwrap();
        assert_eq!(search.target, 1);
        assert!(!search.cursor.has_more());
    }
    // First block switching with a pending permission, then let the read fail.
    app.threads.pending_server_profiles.insert(
        reopened_pin_id,
        crate::app_event::PermissionProfileSelection {
            profile_id: "pending".into(),
            approval_policy: None,
            approvals_reviewer: None,
            display_label: "pending".into(),
        },
    );
    for _ in 0..2 {
        view = app.agents_overview_view(Vec::new(), Some(shelf_id));
        assert!(view.rows[view.selected_index().unwrap()].archived);
        view.handle_key_event(KeyCode::Enter.into());
        let event = std::iter::from_fn(|| rx.try_recv().ok())
            .find(|e| matches!(e, AppEvent::SelectAgentsOverviewThread { thread_id } if *thread_id == shelf_id))
            .expect("open selected archive");
        Box::pin(app.handle_event(&mut tui, &mut session, event)).await?;
        app.threads.pending_server_profiles.remove(&reopened_pin_id);
        assert_eq!(
            app.agents_overview.view_state.lock().unwrap().search,
            "Shelf"
        );
        assert!(app.threads.overview.archived_threads.contains(&shelf_id));
        app.thread_ledger.current_mut().chat_widget.handle_key_event(KeyCode::Enter.into());
    }
    session.shutdown().await?;
    assert_eq!(
        server.await??,
        if mixed_sources {
            vec![0, 0, 10, 0]
        } else {
            // Show more buffers page three before reopening. The refill uses that buffer.
            vec![0, 10, 10, 20, 0, 0, 0, 10]
        }
    );
    Ok(())
}

#[tokio::test]
async fn query_changes_keep_known_archives_out_of_delayed_dashboard_pages() -> Result<()> {
    use crate::app::agents_overview_discovery::HistoryCursor;
    use crate::app::agents_overview_discovery::HistorySearch;
    use crate::app::agents_overview_discovery::HistorySort;

    let mut app = make_test_app().await;
    let session = crate::start_embedded_app_server_for_picker(&app.config).await?;
    let owner = session.backend_id();
    app.bind_test_backend(owner);
    app.backend_registry.connect(&session);
    let id = ThreadId::new();
    let thread = overview_thread(
        id,
        /*parent_thread_id*/ None,
        "Archived task",
        ThreadStatus::NotLoaded,
    );
    let scan = Uuid::new_v4();
    app.agents_overview.search_id = scan;
    app.agents_overview.view_state.lock().unwrap().history = Some(HistorySearch {
        id: scan,
        scan_id: scan,
        ..Default::default()
    });
    app.backend_registry.observe(owner, id);
    app.threads.overview.unused_startup_thread = Some((owner, id));
    app.remove_agents_overview_thread(id);
    app.track_agents_overview_notification(&ServerNotification::ThreadArchived(
        ThreadArchivedNotification {
            thread_id: id.to_string(),
        },
    ));
    assert!(app.threads.overview.archived_threads.contains(&id));

    // A match first discovered in archived search has only the archive marker.
    app.threads.overview.removed_threads.remove(&id);
    app.threads
        .overview
        .search_matches
        .insert(id, thread.clone());

    // Editing the query evicts cached rows, not the known lifecycle state.
    let next_scan = Uuid::new_v4();
    app.agents_overview.view_state.lock().unwrap().history = Some(HistorySearch {
        id: next_scan,
        scan_id: next_scan,
        ..Default::default()
    });
    app.search_agents_overview(
        crate::tui::FrameRequester::test_dummy(),
        &session,
        next_scan,
        /*limit*/ 10,
    );
    assert!(app.threads.overview.search_matches.is_empty());
    assert!(app.threads.overview.archived_threads.contains(&id));

    // This active dashboard page predates discovering the archive.
    let refresh_id = Uuid::new_v4();
    app.agents_overview.active_refresh = Some((refresh_id, owner));
    app.apply_agents_overview_thread_refresh(
        &session,
        refresh_id,
        Ok(AgentsOverviewThreadRefresh {
            cleared_unread: Vec::new(),
            threads: HashMap::from([(id, Some((thread.clone(), false, /*latest_prompt*/ None)))]),
            last_messages: HashMap::new(),
            recent_seed_complete: true,
            discovery: None,
            pinned_thread_ids: None,
        }),
    );
    assert!(!app.threads.overview.threads.contains_key(&id));
    assert!(app.threads.overview.archived_threads.contains(&id));

    let frames = crate::tui::FrameRequester::test_dummy();
    let key = (owner, HistorySort::Updated, 10, true);
    let view_state = app.agents_overview.view_state.clone();
    let bind = |rows| {
        let mut state = view_state.lock().unwrap();
        let search = state.history.as_mut().unwrap();
        search.starts.bind(key, frames.clone(), async move {
            Ok((rows, true, HistoryCursor::default()))
        })
    };
    bind(Vec::new()).ready().await.unwrap();

    // A status update from another backend leaves this backend's first page warm.
    let other_id = ThreadId::new();
    app.backend_registry.observe(BackendId::new(), other_id);
    app.track_agents_overview_notification(&ServerNotification::ThreadStatusChanged(
        codex_app_server_protocol::ThreadStatusChangedNotification {
            thread_id: other_id.to_string(),
            status: ThreadStatus::Idle,
        },
    ));
    let rows = vec![(thread.clone(), false)];
    assert!(bind(rows.clone()).ready().await.unwrap().0.is_empty());

    // A fresh active search page can observe another process restoring it.
    app.apply_agents_overview_search_page(
        next_scan,
        owner,
        vec![(thread, false)],
        HistoryCursor::default(),
        /*ok*/ true,
    );
    assert!(!app.threads.overview.archived_threads.contains(&id));
    assert!(app.threads.overview.search_matches.contains_key(&id));
    assert_eq!(bind(rows.clone()).ready().await.unwrap().0, rows);
    app.track_agents_overview_notification(&ServerNotification::ThreadSettingsUpdated(
        codex_app_server_protocol::ThreadSettingsUpdatedNotification {
            thread_id: id.to_string(),
            thread_settings: crate::app::app_server_event_targets::tests::test_thread_settings(),
        },
    ));
    assert!(bind(Vec::new()).ready().await.unwrap().0.is_empty());
    app.agents_overview.view_state.lock().unwrap().history = None;
    session.shutdown().await?;
    Ok(())
}

async fn finish_history_search(
    app: &mut App,
    tui: &mut crate::tui::Tui,
    session: &mut AppServerSession,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<AppEvent>,
) -> Result<()> {
    while app
        .agents_overview
        .view_state
        .lock()
        .unwrap()
        .history
        .as_ref()
        .is_some_and(|s| s.loading)
    {
        let event = tokio::time::timeout(Duration::from_secs(10), rx.recv())
            .await?
            .expect("search event");
        app.handle_event(tui, session, event).await?;
    }
    Ok(())
}




fn cloud_preload_response(row: Thread) -> serde_json::Value {
    json!({
        "thread": row, "model": "gpt-5.5", "modelProvider": row.model_provider,
        "cwd": row.cwd, "approvalPolicy": "never", "approvalsReviewer": "user",
        "sandbox": {"type": "readOnly"},
    })
}


